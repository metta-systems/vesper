// Host builds only check the command interpreter; the program itself runs on
// Vesper.
#![cfg_attr(target_os = "vesper", no_std, no_main)]

//! The shell: a command prompt on a console.
//!
//! Kickstart loads it as a program (a `program` manifest entry) and links
//! its `console_v1` import where the entry's binding says (COMPONENTS-56):
//! the PL011's front in the images today. The shell reads the console's
//! `Text` and `Key` records, echoes what it is typed, collects lines
//! (`shell::LineEditor`),
//! and runs the commands of `shell::parse` against the mailbox (the LED), the
//! power component (resetting the board), the compositor (the layout of its
//! displays) and the filesystem server (the card's files, through `fs_v1`).

#[cfg(target_os = "vesper")]
mod program {
    use {
        compositor_client::{
            compositor_v1::{Bindings as CompositorBindings, Client as CompositorClient},
            display_layout_v1::{
                Bindings as LayoutBindings, Client as LayoutClient, Error as LayoutError,
                Exception as LayoutException, Rotation,
            },
        },
        console_client::console_v1::{
            Bindings as ConsoleBindings, CHANNEL_PAGES, ChannelQueues as ConsoleQueues,
            Client as ConsoleClient, INPUT_SLOTS, OUTPUT_SLOTS,
        },
        core::{ptr, slice},
        fs_client::fs_v1::{Bindings as FsBindings, Client as FsClient, Error as FsError},
        libdevice_driver::{DriverInit, driver_init},
        libfs_channel::{FsChannel, Header, Op, Status, entries, request},
        libio_channel::{Consumer, IoRec, NoEvent, Packet, Producer},
        libmeddle_runtime::{ChannelArea, IoRec as StageRec},
        libobject::{EventCountKey, KeyTableKey, RawKey},
        mailbox_client::mailbox_v1::{
            Bindings as MailboxBindings, Client as MailboxClient, Error as MailboxError,
            Exception as MailboxException,
        },
        power_client::power_v1::{Bindings as PowerBindings, Client as PowerClient},
        shell::{
            Board, Console, Edit, Failure, FileError, Found, LineEditor, Listed, MAX_OUTPUTS,
            Outcome, Output, PROMPT, execute, parse,
        },
        vesper_input_event::{
            console::FRAME_BYTES,
            record::{EVENT_SIZE, Event, Kind},
        },
    };

    /// Keys of `display_layout_v1`: one per function.
    const LAYOUT_KEYS: usize = 7;

    /// `Failure::status` of the layout's own refusals; `detail` says which.
    const LAYOUT_REFUSED: u64 = 0x4000;
    /// `detail` of a layout refusal: no such display, not allowed (the
    /// shell's manifest entry lacks `layout #true`), it would overlap
    /// another, or the display failed to turn.
    const NO_OUTPUT: u64 = 1;
    const LAYOUT_NOT_PERMITTED: u64 = 2;
    const OVERLAPS: u64 = 3;
    const TURN_FAILED: u64 = 4;

    libuser::entry!(main);

    // The imports this component records in its ELF (`interfaces/imports.if`).
    include!(concat!(env!("OUT_DIR"), "/imports.rs"));

    /// Bytes one output packet carries: the output buffer is the start of the
    /// console's data pages.
    const TRANSMIT_BYTES: usize = 256;

    /// Input buffers kept posted, each holding any frame, from the middle of
    /// the data pages.
    const RECEIVE_BUFFERS: usize = 8;
    const RECEIVE_BYTES: u64 = FRAME_BYTES as u64;
    const RECEIVE_OFFSET: u64 = CHANNEL_PAGES * 4096 / 2;

    const _: () = assert!(TRANSMIT_BYTES as u64 <= RECEIVE_OFFSET);
    const _: () =
        assert!(RECEIVE_OFFSET + RECEIVE_BUFFERS as u64 * RECEIVE_BYTES <= CHANNEL_PAGES * 4096);
    // Every input buffer can be out at once.
    const _: () = assert!(RECEIVE_BUFFERS * 2 <= INPUT_SLOTS);

    /// `Failure::status` of a call the kernel refused, or an answer it could
    /// not decode.
    const CALL_REFUSED: u64 = 0x1000;
    const UNEXPECTED: u64 = 0x1001;
    /// `Failure::status` of the firmware's own errors; `detail` is its code.
    const FIRMWARE_ERROR: u64 = 0x2000;
    const MAILBOX_BUSY: u64 = 0x2001;
    const NOT_PERMITTED: u64 = 0x2002;
    /// `Failure::status` of a service the shell has no binding for, or does
    /// not provide yet.
    const NOT_GRANTED: u64 = 0x3000;
    /// `Failure::status` of the filesystem server's other refusals; `detail`
    /// is its `libfs_channel::Status`.
    const FILES_REFUSED: u64 = 0x5000;

    /// Bytes of the listing buffer of an `ls` request: a few dozen entries.
    const LIST_BYTES: usize = 1024;

    /// The console: `console_v1`'s two queues (COMPONENTS-53), which share
    /// the console's completion `EventCount`.
    struct ConsoleChannel {
        client: ConsoleClient,
        /// Where the channel's data pages start
        data: u64,
        submit: Producer<'static, OUTPUT_SLOTS, NoEvent>,
        sent: Consumer<'static, OUTPUT_SLOTS, EventCountKey>,
        give_buffer: Producer<'static, INPUT_SLOTS, NoEvent>,
        filled: Consumer<'static, INPUT_SLOTS, EventCountKey>,
        /// Records of the last returned buffer not read yet: the buffer's
        /// index, the next record's offset and the end.
        pending: Option<(usize, u64, u64)>,
    }

    impl ConsoleChannel {
        /// The console the image bound, with every input buffer posted.
        fn new(init: &DriverInit) -> Self {
            let client = ConsoleClient::new(ConsoleBindings::from_imports(init.imports()));
            let area = client.channel().unwrap_or_else(|| {
                panic!(
                    "the shell has no console: its image list entry needs `binding \"console_v1\"`"
                )
            });
            // SAFETY: Kickstart mapped the channel's control pages read/write
            // at `area.control` for this component's lifetime.
            let queues = unsafe { ConsoleQueues::at(area.control) };
            let event = || EventCountKey::from_key(RawKey::from_wire(area.event));
            let (submit, sent) = queues.output.client(NoEvent, event());
            let (give_buffer, filled) = queues.input.client(NoEvent, event());
            let mut console = Self {
                client,
                data: area.data.base,
                submit,
                sent,
                give_buffer,
                filled,
                pending: None,
            };
            for index in 0..RECEIVE_BUFFERS {
                console.post(index);
            }
            console
        }

        /// Post input buffer `index`, empty.
        fn post(&mut self, index: usize) {
            let buffer = Packet::new(
                index as u64,
                &[IoRec {
                    base: self.data + RECEIVE_OFFSET + index as u64 * RECEIVE_BYTES,
                    len: RECEIVE_BYTES,
                }],
            )
            .expect("one record");
            self.give_buffer
                .put(&buffer)
                .expect("room for every input buffer");
        }

        /// Send `bytes`, a packet at a time, each handed back before the next.
        fn send(&mut self, bytes: &[u8]) {
            for chunk in bytes.chunks(TRANSMIT_BYTES) {
                for (offset, &byte) in chunk.iter().enumerate() {
                    // SAFETY: the data pages are mapped read/write for this
                    // component's lifetime, and the console holds no packet
                    // in the output buffer: each packet is waited for.
                    unsafe {
                        ((self.data + offset as u64) as *mut u8).write_volatile(byte);
                    }
                }
                let packet = Packet::new(
                    0,
                    &[IoRec {
                        base: self.data,
                        len: chunk.len() as u64,
                    }],
                )
                .expect("one record");
                self.submit
                    .put(&packet)
                    .expect("room for the one output packet");
                self.client
                    .flush()
                    .unwrap_or_else(|error| panic!("the console's flush failed: {error:?}"));
                self.sent
                    .wait()
                    .unwrap_or_else(|_| panic!("the console's output failed"));
            }
        }

        /// The next record the console sent, waiting for one.
        fn next_record(&mut self) -> Event {
            loop {
                if let Some((index, next, end)) = self.pending {
                    if next + EVENT_SIZE as u64 <= end {
                        let mut bytes = [0; EVENT_SIZE];
                        let start = self.data + RECEIVE_OFFSET + index as u64 * RECEIVE_BYTES;
                        for (offset, byte) in (start + next..).zip(&mut bytes) {
                            // SAFETY: the console returned this buffer, which
                            // lies in the data pages mapped read/write for this
                            // component's lifetime.
                            *byte = unsafe { (offset as *const u8).read_volatile() };
                        }
                        self.pending = Some((index, next + EVENT_SIZE as u64, end));
                        // A malformed record is skipped.
                        if let Ok(record) = Event::from_bytes(&bytes) {
                            return record;
                        }
                        continue;
                    }
                    self.post(index);
                    self.pending = None;
                }
                let packet = self
                    .filled
                    .wait()
                    .unwrap_or_else(|_| panic!("the console's input failed"));
                let index = usize::try_from(packet.value()).unwrap_or(usize::MAX);
                let len = packet.recs().first().map_or(0, |rec| rec.len);
                assert!(
                    index < RECEIVE_BUFFERS,
                    "an input buffer the shell never posted"
                );
                self.pending = Some((index, 0, len.min(RECEIVE_BYTES)));
            }
        }

        /// After a `Dropped`, read the keys the console holds (INPUT-13). The
        /// line editor tracks no held keys, so the snapshot only says the
        /// console is in step again.
        fn resynchronise(&self) {
            if let Some(area) = self.client.data_area() {
                let _held = self.client.snapshot(StageRec {
                    base: area.base,
                    len: area.len,
                });
            }
        }
    }

    impl Console for ConsoleChannel {
        fn print(&mut self, text: &str) {
            self.send(text.as_bytes());
        }

        fn write(&mut self, bytes: &[u8]) {
            self.send(bytes);
        }
    }

    /// The filesystem server's request queue, one request at a time: its
    /// header at the start of the data area, its buffer in the pages after.
    struct Files {
        client: FsClient,
        /// None when the image binds no `fs_v1` (no `fat_fs` program).
        channel: Option<ChannelArea>,
    }

    const fn not_granted() -> FileError {
        FileError::Failed(Failure {
            status: NOT_GRANTED,
            detail: 0,
        })
    }

    impl Files {
        /// Send one request with `input` in its buffer, wait for it, copy
        /// the buffer's start into `output`, and give its header back. The
        /// buffer is as long as the longer of the two.
        fn run(
            &self,
            op: Op,
            node: u64,
            position: u64,
            input: &[u8],
            output: &mut [u8],
        ) -> Result<Header, FileError> {
            let area = self.channel.ok_or_else(not_granted)?;
            let header_address = area.data.base;
            let buffer = IoRec {
                base: area.data.base + 4096,
                len: input.len().max(output.len()) as u64,
            };
            assert!(
                buffer.base + buffer.len <= area.data.base + area.data.len,
                "a request buffer inside the data area"
            );
            // SAFETY: the header and the buffer lie in the data area, mapped
            // read/write for good, and the server holds neither between
            // requests: each request is waited for.
            unsafe {
                Header {
                    op: op as u32,
                    node,
                    position,
                    ..Header::default()
                }
                .write(header_address);
                ptr::copy_nonoverlapping(input.as_ptr(), buffer.base as *mut u8, input.len());
            }
            // SAFETY: Kickstart mapped the channel's control page read/write.
            let channel = unsafe { FsChannel::at(area.control) };
            let (mut submit, mut completions) = channel.requests.client(
                NoEvent,
                EventCountKey::from_key(RawKey::from_wire(area.event)),
            );
            let packet = request(0, header_address, buffer).expect("a request packet");
            submit
                .put(&packet)
                .expect("the FIFO has room for one request");
            self.client.submitted().map_err(|error| {
                FileError::Failed(match error {
                    FsError::NotGranted => Failure {
                        status: NOT_GRANTED,
                        detail: 0,
                    },
                    FsError::Call { status, detail } => Failure {
                        status: CALL_REFUSED,
                        detail: status << 32 | detail[0] & 0xffff_ffff,
                    },
                    FsError::Malformed | FsError::UnexpectedAnswer { .. } => Failure {
                        status: UNEXPECTED,
                        detail: 0,
                    },
                })
            })?;
            completions
                .wait()
                .unwrap_or_else(|_| panic!("the filesystem channel failed"));
            // SAFETY: the header this request laid out, back from the server.
            let header = unsafe { Header::read(header_address) };
            // SAFETY: the buffer lies in the data area, the server no longer
            // holds it, and `output` is no longer than it.
            unsafe {
                output.copy_from_slice(slice::from_raw_parts(
                    buffer.base as *const u8,
                    output.len(),
                ));
            }
            match Status::from_raw(header.status) {
                Some(Status::Done) => Ok(header),
                Some(Status::NotFound) => Err(FileError::NotFound),
                Some(Status::NotADirectory) => Err(FileError::NotADirectory),
                Some(Status::IsADirectory) => Err(FileError::IsADirectory),
                Some(Status::NoVolume) => Err(FileError::NoVolume),
                _ => Err(FileError::Failed(Failure {
                    status: FILES_REFUSED,
                    detail: u64::from(header.status),
                })),
            }
        }
    }

    /// What the commands act on: the components the shell imports from.
    struct Services {
        mailbox: MailboxClient,
        compositor: CompositorClient,
        /// The compositor's layout, once a `layout` command asked for it.
        layout: Option<LayoutClient>,
        files: Files,
        init: &'static DriverInit,
        /// Resets the board; under QEMU `end` exits it instead.
        #[cfg_attr(qemu, allow(dead_code))]
        power: PowerClient,
    }

    fn mailbox_failure(error: MailboxError) -> Failure {
        match error {
            MailboxError::Call { status, detail } => Failure {
                status: CALL_REFUSED,
                detail: status << 32 | detail[0] & 0xffff_ffff,
            },
            MailboxError::Exception(MailboxException::FirmwareError { code }) => Failure {
                status: FIRMWARE_ERROR,
                detail: u64::from(code),
            },
            MailboxError::Exception(MailboxException::Busy) => Failure {
                status: MAILBOX_BUSY,
                detail: 0,
            },
            MailboxError::Exception(MailboxException::NotPermitted) => Failure {
                status: NOT_PERMITTED,
                detail: 0,
            },
            MailboxError::NotGranted => Failure {
                status: NOT_GRANTED,
                detail: 0,
            },
            MailboxError::Malformed | MailboxError::UnexpectedAnswer { .. } => Failure {
                status: UNEXPECTED,
                detail: 0,
            },
        }
    }

    fn layout_failure(error: LayoutError) -> Failure {
        let refused = |detail| Failure {
            status: LAYOUT_REFUSED,
            detail,
        };
        match error {
            LayoutError::Exception(LayoutException::NoOutput) => refused(NO_OUTPUT),
            LayoutError::Exception(LayoutException::NotPermitted) => refused(LAYOUT_NOT_PERMITTED),
            LayoutError::Exception(LayoutException::Overlaps) => refused(OVERLAPS),
            LayoutError::Exception(LayoutException::Failed) => refused(TURN_FAILED),
            LayoutError::Call { status, detail } => Failure {
                status: CALL_REFUSED,
                detail: status << 32 | detail[0] & 0xffff_ffff,
            },
            LayoutError::NotGranted => Failure {
                status: NOT_GRANTED,
                detail: 0,
            },
            LayoutError::Malformed | LayoutError::UnexpectedAnswer { .. } => Failure {
                status: UNEXPECTED,
                detail: 0,
            },
        }
    }

    const fn rotation(turns: u8) -> Rotation {
        match turns % 4 {
            1 => Rotation::R90,
            2 => Rotation::R180,
            3 => Rotation::R270,
            _ => Rotation::R0,
        }
    }

    const fn turns(rotation: Rotation) -> u8 {
        match rotation {
            Rotation::R0 => 0,
            Rotation::R90 => 1,
            Rotation::R180 => 2,
            Rotation::R270 => 3,
        }
    }

    impl Services {
        /// The compositor's layout: the first time, ask the compositor to
        /// install its keys in the shell's table, and read their wire keys
        /// back from the data area.
        fn layout(&mut self) -> Result<&LayoutClient, Failure> {
            if self.layout.is_none() {
                let not_granted = Failure {
                    status: NOT_GRANTED,
                    detail: 0,
                };
                let own = KeyTableKey::from_key(RawKey::from_wire(self.init.table));
                // The layout keys go in the shell's first free slots.
                let first_slot =
                    u32::try_from(self.init.first_free_slot).map_err(|_overflow| not_granted)?;
                self.compositor
                    .display_layout(&own, first_slot)
                    .map_err(|_error| not_granted)?;
                let area = self.compositor.data_area().ok_or(not_granted)?;
                let mut keys = [0_u64; LAYOUT_KEYS];
                if !area.read_u64s(0, &mut keys) {
                    return Err(not_granted);
                }
                self.layout = LayoutBindings::from_installed(&keys, None).map(LayoutClient::new);
            }
            self.layout.as_ref().ok_or(Failure {
                status: NOT_GRANTED,
                detail: 0,
            })
        }
    }

    impl Board for Services {
        fn set_led(&mut self, on: bool) -> Result<(), Failure> {
            self.mailbox.set_led(on).map_err(mailbox_failure)
        }

        fn outputs(&mut self, into: &mut [Output; MAX_OUTPUTS]) -> Result<usize, Failure> {
            let layout = self.layout()?;
            let count = usize::try_from(layout.count().map_err(layout_failure)?)
                .unwrap_or(0)
                .min(MAX_OUTPUTS);
            for (index, slot) in (0_u32..).zip(into.iter_mut().take(count)) {
                let (id, x, y, width, height) = layout.output(index).map_err(layout_failure)?;
                let (rotation, width_mm, height_mm) =
                    layout.output_details(index).map_err(layout_failure)?;
                *slot = Output {
                    id,
                    x,
                    y,
                    width,
                    height,
                    turns: turns(rotation),
                    width_mm,
                    height_mm,
                };
            }
            Ok(count)
        }

        fn turn_output(&mut self, id: u32, turns: u8) -> Result<(), Failure> {
            self.layout()?
                .set_rotation(id, rotation(turns))
                .map_err(layout_failure)
        }

        fn move_output(&mut self, id: u32, x: i32, y: i32) -> Result<(), Failure> {
            self.layout()?
                .set_position(id, x, y)
                .map_err(layout_failure)
        }

        fn find(&mut self, path: &[u8]) -> Result<Found, FileError> {
            let header = self.files.run(Op::Find, 0, 0, path, &mut [])?;
            Ok(Found {
                node: header.node,
                size: header.amount,
                directory: header.directory != 0,
            })
        }

        fn read(&mut self, node: u64, position: u64, into: &mut [u8]) -> Result<usize, FileError> {
            let header = self.files.run(Op::Read, node, position, &[], into)?;
            Ok(usize::try_from(header.amount)
                .unwrap_or(usize::MAX)
                .min(into.len()))
        }

        fn list(
            &mut self,
            node: u64,
            from: u64,
            each: &mut dyn FnMut(Listed<'_>),
        ) -> Result<u64, FileError> {
            let mut buffer = [0_u8; LIST_BYTES];
            let header = self.files.run(Op::List, node, from, &[], &mut buffer)?;
            let mut count = 0;
            for entry in entries(&buffer, header.amount) {
                each(Listed {
                    name: entry.name,
                    size: u64::from(entry.size),
                    directory: entry.directory,
                });
                count += 1;
            }
            Ok(count)
        }
    }

    /// Leave the shell: shut QEMU down.
    #[cfg(qemu)]
    fn end(_services: &Services) -> ! {
        libuser::semihosting::exit_success()
    }

    /// Leave the shell: reset the board.
    #[cfg(not(qemu))]
    fn end(services: &Services) -> ! {
        // A reset that works never returns; if it is refused there is nothing
        // left to do but stop.
        let _refused = services.power.reset().is_err();
        libuser::halt()
    }

    fn main(init_va: u64) -> ! {
        // SAFETY: Kickstart passes the init page's address in x0.
        let init = unsafe { driver_init(init_va) };
        let mut console = ConsoleChannel::new(init);
        let mut services = Services {
            compositor: CompositorClient::new(CompositorBindings::from_imports(init.imports())),
            layout: None,
            files: {
                let client = FsClient::new(FsBindings::from_imports(init.imports()));
                Files {
                    channel: client.channel(),
                    client,
                }
            },
            init,
            mailbox: MailboxClient::new(MailboxBindings::from_imports(init.imports())),
            power: PowerClient::new(PowerBindings::from_imports(init.imports())),
        };

        console.print("Vesper shell, type 'help'\r\n");
        console.print(PROMPT);
        let mut editor = LineEditor::new();
        loop {
            let record = console.next_record();
            if record.kind == Kind::Dropped {
                console.resynchronise();
            }
            match editor.push(&record) {
                Edit::Nothing => {}
                Edit::Echo(character) => {
                    let mut utf8 = [0; 4];
                    console.print(character.encode_utf8(&mut utf8));
                }
                Edit::Erase => console.print(LineEditor::ERASE),
                Edit::Line => {
                    console.print("\r\n");
                    let outcome = execute(parse(editor.line()), &mut console, &mut services);
                    editor.clear();
                    if outcome == Outcome::End {
                        console.print("Bye\r\n");
                        end(&services);
                    }
                    console.print(PROMPT);
                }
            }
        }
    }
}

#[cfg(not(target_os = "vesper"))]
fn main() {}
