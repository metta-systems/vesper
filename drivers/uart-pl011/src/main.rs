// Host tests (`host-tests`) build this binary natively too; it is only an
// empty `main` there.
#![cfg_attr(target_os = "vesper", no_std, no_main)]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(all(target_os = "vesper", qemu), feature(format_args_nl))]

//! EL0 driver component for the Arm PL011 UART and its front (LOGGING-16).
//!
//! Kickstart loads one instance per enabled `arm,pl011` node (see
//! `libdevice-driver`). The instance exports `console_v1` to the shells an
//! image list binds to it (COMPONENTS-54) and `serial_output_v1` to the log
//! server (LOGGING-19), any number of each, and runs two Threads:
//!
//! - the interrupt Thread, at the component's entry, maps the register page,
//!   brings the UART up and then serves the interrupts: each wakeup on its
//!   Notification takes the received bytes, decodes them into console
//!   records and gives each frame to every console client (LOGGING-17,
//!   LOGGING-20), tells the transmit Thread when the transmit FIFO drained,
//!   and acks the interrupts it was woken for. While the decoder holds a lone
//!   ESC it waits at most [`ESCAPE_TIMEOUT_NS`], then ends it as Escape;
//! - the transmit Thread waits for the interrupt Thread to finish that setup,
//!   then takes the clients' output packets in the order it finds them and
//!   writes each whole to the transmit FIFO, one burst at a time (LOGGING-18),
//!   and completes it back.
//!
//! The interrupt Notification stays inside the driver: the clients only ever
//! see their channels' `EventCount`s. The two Threads share the driver's own
//! `EventCount` (`DriverInit::event_count`): its first advance says the setup
//! is done, and every later one that the transmit FIFO drained or a client
//! called `flush`. The exports wait for the first advance before they touch
//! the UART or advance the count.
//!
//! Both Threads run at input priority (`libdevice_driver::Priority::INPUT`),
//! ahead of CPU-bound programs: a burst drains in 40 us at 2 Mbaud, and at
//! normal priority each transmit interrupt waited behind the running
//! program's slice, sending one burst per scheduling round.
//!
//! Without a client the UART stays quiet and received bytes are dropped.

#[cfg(target_os = "vesper")]
mod component {
    use {
        console::{
            console_v1::{self, ConsoleV1, Exception},
            serial_output_v1::{self, SerialOutputV1},
        },
        core::sync::atomic::{AtomicBool, AtomicU64, Ordering},
        libdevice_driver::{
            DriverInit, ExportedArea, INIT_VA, MAX_AREAS, Priority, device_address,
            driver_compatible, driver_init, driver_threads, entry_priority, map_device_pages,
        },
        libio_channel::{Channel, Cursor, DataArea},
        libmeddle_runtime::{DataArea as StageArea, IoRec as StageRec},
        libobject::{
            CapError, EventCountKey, IrqHandlerKey, NotificationKey, RawKey,
            export::init_return_key, thread::ThreadReturnKey,
        },
        libuser::semihosting as semi,
        uart_pl011::{
            Arrivals, CONSOLE_SUBJECT, ConsoleInput, Frame, INPUT_SLOTS, OUTPUT_SLOTS, Output,
            Pl011, RECEIVE_BURST, RegisterBlock, TRANSMIT_BURST, id_names_pl011, loopback_burst,
        },
        vesper_input_event::{
            console::ConsoleDecoder,
            record::{EVENT_SIZE, Event},
        },
    };

    libuser::entry!(main);

    driver_compatible!("arm,pl011");

    entry_priority!(Priority::INPUT);
    driver_threads!(transmit_main => Priority::INPUT);

    fn init() -> &'static DriverInit {
        // SAFETY: Kickstart maps every component's init record at `INIT_VA`;
        // it is read in this component's own `AddressSpace` only.
        unsafe { driver_init(INIT_VA) }
    }

    /// How long the interrupt Thread waits for the rest of an escape sequence
    /// or a character before it ends what it holds: a terminal sends a
    /// sequence in one write, its bytes 87 us apart at 115 200 baud.
    const ESCAPE_TIMEOUT_NS: u64 = 50_000_000;

    /// Output packets the transmit Thread holds in the order it found them.
    const ARRIVALS: usize = 16;

    /// Whether the UART loops back (`console_v1.set_loopback`, COMPONENTS-58).
    static LOOPBACK: AtomicBool = AtomicBool::new(false);

    /// What the last `set_loopback` asked for; [`LOOPBACK`] follows once the
    /// UART is switched.
    static LOOPBACK_REQUESTED: AtomicBool = AtomicBool::new(false);

    /// Bytes written to the transmit FIFO and taken from the receive FIFO
    /// while in loopback: their difference is still on its way back.
    static LOOPBACK_SENT: AtomicU64 = AtomicU64::new(0);
    static LOOPBACK_RECEIVED: AtomicU64 = AtomicU64::new(0);

    /// The physical address of the UART's registers.
    fn registers_paddr(init: &DriverInit) -> u64 {
        init.regions()
            .first()
            .unwrap_or_else(|| panic!("uart-pl011: no register range"))
            .start
    }

    /// The UART, once `map_device_pages` mapped its registers.
    fn uart(init: &DriverInit) -> Pl011<'static> {
        let registers = device_address(init, registers_paddr(init)).expect("registers mapped");
        // SAFETY: the interrupt Thread's `map_device_pages` mapped the
        // node's register page read/write as device memory at `registers`
        // for the driver's lifetime. Each Thread and export makes its own
        // handle; once the UART is configured they touch disjoint registers,
        // except the data register, where the interrupt Thread's reads pop
        // the receive FIFO and the transmit Thread's writes push the transmit
        // FIFO, and `set_loopback`'s control and line control writes, which a
        // test makes before it sends.
        Pl011::new(unsafe { RegisterBlock::new_mmio(registers as *mut RegisterBlock) })
    }

    /// The driver's own `EventCount`.
    fn own_count() -> EventCountKey {
        EventCountKey::from_key(RawKey::from_wire(init().event_count))
    }

    /// Wait until the interrupt Thread brought the UART up.
    fn wait_until_up() {
        own_count()
            .await_ge(1, EventCountKey::WAIT_INFINITE)
            .unwrap_or_else(|error| panic!("uart-pl011: ready wait failed: {:?}", error.code()));
    }

    fn is_console(area: &ExportedArea) -> bool {
        area.type_code == console_v1::TYPE_CODE && area.channel_base != 0
    }

    fn is_serial_output(area: &ExportedArea) -> bool {
        area.type_code == serial_output_v1::TYPE_CODE && area.channel_base != 0
    }

    /// The data pages after a channel's control pages.
    const fn channel_data(channel_base: u64, control_pages: u64, pages: u64) -> DataArea {
        DataArea {
            base: channel_base + control_pages * 4096,
            len: pages * 4096,
        }
    }

    /// The control pages of console client `area`'s channel.
    fn console_queues(area: &ExportedArea) -> &'static console_v1::ChannelQueues {
        // SAFETY: Kickstart mapped the channel's control pages read/write at
        // `channel_base` for the driver's lifetime, shared with that client
        // only.
        unsafe { console_v1::ChannelQueues::at(area.channel_base) }
    }

    /// The output queue and data pages of client `area`, if it is a client
    /// of either interface.
    fn output_of(area: &ExportedArea) -> Option<(&'static Channel<OUTPUT_SLOTS>, DataArea)> {
        if is_console(area) {
            Some((
                &console_queues(area).output,
                channel_data(
                    area.channel_base,
                    console_v1::CHANNEL_CONTROL_PAGES,
                    console_v1::CHANNEL_PAGES,
                ),
            ))
        } else if is_serial_output(area) {
            // SAFETY: as for `console_queues`.
            let queues = unsafe { serial_output_v1::ChannelQueues::at(area.channel_base) };
            Some((
                &queues.output,
                channel_data(
                    area.channel_base,
                    serial_output_v1::CHANNEL_CONTROL_PAGES,
                    serial_output_v1::CHANNEL_PAGES,
                ),
            ))
        } else {
            None
        }
    }

    fn main(_init_va: u64) -> ! {
        let init = init();
        map_device_pages(init).unwrap_or_else(|error| {
            panic!("uart-pl011: mapping registers failed: {:?}", error.code())
        });
        let mut uart = uart(init);
        // A node may state the ID instead (`arm,primecell-periphid`): the
        // Raspberry Pi 5's uart10 implements only the first 0x200 bytes of its
        // page, so its ID registers at 0xFE0 read back something else.
        let is_pl011 = match u32::try_from(init.primecell_id) {
            Ok(0) => uart.is_pl011(),
            Ok(stated) => id_names_pl011(stated),
            Err(_) => false,
        };
        assert!(
            is_pl011,
            "uart-pl011: not a PL011 (stated peripheral ID {:#x})",
            init.primecell_id
        );
        uart.configure(false);

        semi::println!(
            "uart-pl011: {:#x} up, {} console and {} serial output clients",
            registers_paddr(init),
            init.areas().iter().filter(|area| is_console(area)).count(),
            init.areas()
                .iter()
                .filter(|area| is_serial_output(area))
                .count()
        );
        // The setup is done: let the transmit Thread and the exports in.
        own_count()
            .advance(1)
            .unwrap_or_else(|error| panic!("uart-pl011: Advance failed: {:?}", error.code()));
        serve_interrupts(init, &mut uart)
    }

    type Inputs = [Option<ConsoleInput<'static, EventCountKey>>; MAX_AREAS];

    /// Attach the input queues of the console clients whose areas come after
    /// the first `attached`: every one at start, later the ones the component
    /// loader added (COMPONENTS-64). How many areas there are now.
    fn attach_inputs(inputs: &mut Inputs, init: &DriverInit, attached: usize) -> usize {
        let areas = init.areas();
        for (input, area) in inputs.iter_mut().zip(areas).skip(attached) {
            if is_console(area) {
                let area_data = channel_data(
                    area.channel_base,
                    console_v1::CHANNEL_CONTROL_PAGES,
                    console_v1::CHANNEL_PAGES,
                );
                let completed = EventCountKey::from_key(RawKey::from_wire(area.channel_event));
                // SAFETY: the loader mapped the data pages read/write for the
                // driver's lifetime.
                *input = Some(unsafe {
                    ConsoleInput::new(&console_queues(area).input, completed, area_data)
                });
            }
        }
        areas.len()
    }

    /// Give `frame` to every console client; the ones with no buffer posted
    /// see `Dropped` with their next frame.
    fn publish(frame: &Frame, inputs: &mut Inputs, now: u64) {
        for input in inputs.iter_mut().flatten() {
            let _delivered = input.deliver(frame, now);
        }
    }

    /// Add `record` to `frame`, publishing the frame first when it is full.
    fn add(record: Event, frame: &mut Frame, inputs: &mut Inputs, now: u64) {
        if !frame.push(record) {
            publish(frame, inputs, now);
            frame.clear();
            assert!(frame.push(record), "an empty frame takes a record");
        }
    }

    /// The interrupt Thread's loop: on each wakeup, decode what was received
    /// and give it to the console clients, tell the transmit Thread through
    /// the driver's `EventCount` when the transmit FIFO drained, and ack the
    /// interrupts that woke it.
    fn serve_interrupts(init: &DriverInit, uart: &mut Pl011<'_>) -> ! {
        let mut inputs: Inputs = [const { None }; MAX_AREAS];
        let inputs = &mut inputs;
        let mut attached = 0;
        let handlers = || {
            init.interrupts().iter().map(|interrupt| {
                (
                    IrqHandlerKey::from_key(RawKey::from_wire(interrupt.handler)),
                    interrupt.bits,
                )
            })
        };
        // A newly issued line stays masked until its first Ack.
        for (handler, _bits) in handlers() {
            handler
                .ack()
                .unwrap_or_else(|error| panic!("uart-pl011: Ack failed: {:?}", error.code()));
        }

        let wakeups = NotificationKey::from_key(RawKey::from_wire(init.notification));
        let transmit_room = own_count();
        let mut decoder = ConsoleDecoder::new(CONSOLE_SUBJECT);
        let mut bytes = [0; RECEIVE_BURST];
        let mut frame = Frame::new();
        loop {
            let timeout = if decoder.waiting() {
                ESCAPE_TIMEOUT_NS
            } else {
                NotificationKey::WAIT_INFINITE
            };
            let (woken, quiet) = match wakeups.await_bits(timeout) {
                Ok(woken) => (woken, false),
                Err(CapError::TimedOut { .. }) => (0, true),
                Err(error) => panic!("uart-pl011: Wait failed: {:?}", error.code()),
            };
            attached = attach_inputs(inputs, init, attached);
            let interrupts = uart.take_interrupts();
            // Drain the receive FIFO before the transmit Thread sends more:
            // in loopback its next burst lands there.
            let count = uart.receive(&mut bytes);
            let now = libuser::clock::now_ns();
            decoder.feed(&bytes[..count], now, |record| {
                add(record, &mut frame, inputs, now);
            });
            if quiet {
                decoder.flush(now, |record| add(record, &mut frame, inputs, now));
            }
            if !frame.is_empty() {
                publish(&frame, inputs, now);
                frame.clear();
            }
            for input in inputs.iter_mut().flatten() {
                // Only a client's EventCount can fail to advance.
                let _signalled = input.signal();
            }
            // Published after the frames, so the transmit Thread sees the
            // buffers they took.
            if LOOPBACK.load(Ordering::Acquire) {
                LOOPBACK_RECEIVED.fetch_add(count as u64, Ordering::Release);
            }
            if interrupts.transmit {
                transmit_room.advance(1).unwrap_or_else(|error| {
                    panic!("uart-pl011: transmit Advance failed: {:?}", error.code())
                });
            }
            // The interrupts that woke us are serviced: let them in again.
            for (handler, bits) in handlers() {
                if woken & bits != 0 {
                    handler.ack().unwrap_or_else(|error| {
                        panic!("uart-pl011: Ack failed: {:?}", error.code())
                    });
                }
            }
        }
    }

    /// How long the transmit Thread waits for a burst to drain before it
    /// sends on without the transmit interrupt: a burst takes 40 us at
    /// 2 Mbaud and 0.7 ms at 115 200 baud. Sending early is safe, since
    /// [`Pl011::transmit`] stops at a full FIFO; the wait only paces the
    /// bursts. Without the bound a transmit interrupt served late or never
    /// stopped the output for good.
    const ROOM_TIMEOUT_NS: u64 = 10_000_000;

    /// How long the transmit Thread naps, in loopback, while a console client
    /// has no input buffer posted for the next burst: clients post them
    /// without a signal.
    const LOOPBACK_POLL_NS: u64 = 100_000;

    /// The transmit FIFO's room, as the interrupt Thread reports it by
    /// advancing the driver's `EventCount` on each transmit interrupt.
    struct TransmitRoom {
        count: EventCountKey,
        /// The count that says the last full burst drained, if the
        /// transmit Thread has not waited for it yet
        awaiting: Option<u64>,
        /// Bursts sent on after [`ROOM_TIMEOUT_NS`] without their transmit
        /// interrupt
        missed: u64,
    }

    impl TransmitRoom {
        fn read(&self) -> u64 {
            self.count
                .read()
                .unwrap_or_else(|error| panic!("uart-pl011: Read failed: {:?}", error.code()))
        }

        /// Wait for the last full burst to drain, at most
        /// [`ROOM_TIMEOUT_NS`]. A `flush` advances the count too, which only
        /// sends the next burst early.
        fn wait(&mut self) {
            let Some(target) = self.awaiting.take() else {
                return;
            };
            match self.count.await_ge(target, ROOM_TIMEOUT_NS) {
                Ok(_) => {}
                Err(CapError::TimedOut { .. }) => {
                    self.missed += 1;
                    // On the semihosting console only: a line on the UART
                    // would land in the middle of a client's.
                    semi::println!(
                        "uart-pl011: sent on without a transmit interrupt ({} so far)",
                        self.missed
                    );
                }
                Err(error) => panic!("uart-pl011: Await failed: {:?}", error.code()),
            }
        }

        /// In loopback, wait until a burst can come back whole and return its
        /// size ([`loopback_burst`]), napping so the console clients get the
        /// CPU to post input buffers. An advance of the count ends a nap
        /// early, which only means looking again.
        fn wait_for_loopback_room(&self, consoles: &Consoles) -> usize {
            loop {
                let received = LOOPBACK_RECEIVED.load(Ordering::Acquire);
                let sent = LOOPBACK_SENT.load(Ordering::Relaxed);
                let fewest_posted = consoles
                    .iter()
                    .flatten()
                    .map(|queue| queue.submit.queued_slots())
                    .min();
                let burst = loopback_burst(sent.saturating_sub(received), fewest_posted);
                if burst > 0 {
                    return burst;
                }
                match self.count.await_ge(u64::MAX, LOOPBACK_POLL_NS) {
                    Ok(_) | Err(CapError::TimedOut { .. }) => {}
                    Err(error) => panic!("uart-pl011: Await failed: {:?}", error.code()),
                }
            }
        }
    }

    type Outputs = [Option<Output<'static, EventCountKey>>; MAX_AREAS];
    type Consoles = [Option<&'static Channel<INPUT_SLOTS>>; MAX_AREAS];

    /// Send every byte of `packet`, which lies in its client's data area, one
    /// burst at a time, gathering the packets that arrive meanwhile into
    /// `arrivals` so they keep their order. How far it got.
    ///
    /// Each burst waits for the one before to drain, even across packets:
    /// in loopback, the interrupt Thread empties the receive FIFO before it
    /// reports the room, so the FIFO never holds more than one burst. A
    /// burst short of [`TRANSMIT_BURST`] that ends the packet may never
    /// drain through the FIFO's trigger level, so nothing waits for it.
    ///
    /// In loopback a burst instead waits until every byte sent came back,
    /// which also means the FIFO drained, and is no larger than every console
    /// client's posted buffers can take
    /// ([`TransmitRoom::wait_for_loopback_room`]).
    fn send(
        uart: &mut Pl011<'_>,
        packet: &libio_channel::Packet,
        room: &mut TransmitRoom,
        arrivals: &mut Arrivals<ARRIVALS>,
        outputs: &mut Outputs,
        consoles: &Consoles,
    ) -> Cursor {
        let mut cursor = Cursor::START;
        while !cursor.is_at_end(packet) {
            let loopback = LOOPBACK.load(Ordering::Acquire);
            let limit = if loopback {
                room.wait_for_loopback_room(consoles)
            } else {
                room.wait();
                TRANSMIT_BURST
            };
            arrivals.gather(outputs);
            let before = room.read();
            let mut taken = 0;
            let written = uart.transmit(|| {
                if taken == limit {
                    return None;
                }
                taken += 1;
                cursor.next_address(packet).map(|address| {
                    // SAFETY: the client's data area holds the packet and is
                    // mapped; the client gave the buffer to the driver until
                    // it comes back.
                    unsafe { (address as *const u8).read_volatile() }
                })
            });
            if loopback {
                LOOPBACK_SENT.fetch_add(written as u64, Ordering::Relaxed);
            } else if written == TRANSMIT_BURST || !cursor.is_at_end(packet) {
                room.awaiting = Some(before + 1);
            }
        }
        cursor
    }

    /// The transmit Thread: once the interrupt Thread advanced the driver's
    /// `EventCount` the first time, write the clients' output packets.
    fn transmit_main(_init_va: u64) -> ! {
        let init = init();
        let mut room = TransmitRoom {
            count: own_count(),
            awaiting: None,
            missed: 0,
        };
        // The setup's advance: the interrupt Thread brings the UART up first.
        wait_until_up();
        let mut uart = uart(init);
        let mut outputs: Outputs = [const { None }; MAX_AREAS];
        let mut consoles: Consoles = [None; MAX_AREAS];
        let mut attached = 0;
        let mut arrivals = Arrivals::<ARRIVALS>::new();
        loop {
            let before = room.read();
            // Every client at first, later the ones the component loader
            // added, which advanced the count (COMPONENTS-64).
            let areas = init.areas();
            for ((output, console), area) in outputs
                .iter_mut()
                .zip(&mut consoles)
                .zip(areas)
                .skip(attached)
            {
                if let Some((queue, data)) = output_of(area) {
                    let completed = EventCountKey::from_key(RawKey::from_wire(area.channel_event));
                    // SAFETY: the loader mapped the data pages read/write for
                    // the driver's lifetime.
                    *output = Some(unsafe { Output::new(queue, completed, data) });
                }
                if is_console(area) {
                    *console = Some(&console_queues(area).input);
                }
            }
            attached = areas.len();
            arrivals.gather(&mut outputs);
            let Some((client, packet)) = arrivals.take() else {
                // A `flush` or a drained FIFO after `before` ends the wait.
                room.count
                    .await_ge(before + 1, EventCountKey::WAIT_INFINITE)
                    .unwrap_or_else(|error| panic!("uart-pl011: Await failed: {:?}", error.code()));
                continue;
            };
            let holds = outputs[client]
                .as_ref()
                .is_some_and(|output| output.holds(&packet));
            // A packet outside the client's data area comes back with nothing
            // sent.
            let sent = if holds {
                send(
                    &mut uart,
                    &packet,
                    &mut room,
                    &mut arrivals,
                    &mut outputs,
                    &consoles,
                )
            } else {
                Cursor::START
            };
            if let Some(output) = outputs[client].as_mut() {
                // Only a client's EventCount can fail to advance.
                let _signalled = output.complete(packet, sent);
            }
        }
    }

    /// The front, behind `console_v1` and `serial_output_v1`. The calls run
    /// on their callers' Threads.
    struct Front;

    /// Bytes of the front's snapshot: its `Sync`.
    const SNAPSHOT_BYTES: u32 = {
        assert!(EVENT_SIZE <= u32::MAX as usize);
        #[expect(clippy::cast_possible_truncation, reason = "checked just above")]
        let bytes = EVENT_SIZE as u32;
        bytes
    };

    fn enter_export() {
        init_return_key(&ThreadReturnKey::from_key(RawKey::from_wire(
            init().return_key,
        )));
    }

    /// Wake the transmit Thread once the UART is up.
    fn flushed() {
        wait_until_up();
        // A failed advance only delays the output until the next drain.
        let _advanced = own_count().advance(1);
    }

    impl ConsoleV1 for Front {
        fn enter(_badge: u64) {
            enter_export();
        }

        fn flush(_badge: u64) {
            flushed();
        }

        fn snapshot(badge: u64, stage: StageRec) -> Result<u32, Exception> {
            let (_, exported) = init()
                .area_for_badge(badge)
                .ok_or(Exception::NotPermitted)?;
            let area = StageArea {
                base: exported.base,
                len: exported.len,
            };
            // A serial line holds no keys (INPUT-13): the snapshot is its Sync.
            let sync = Event::sync(libuser::clock::now_ns(), CONSOLE_SUBJECT).to_bytes();
            if !area.contains(&stage)
                || stage.len < EVENT_SIZE as u64
                || !area.write_bytes(stage.base - area.base, &sync)
            {
                return Err(Exception::NotPermitted);
            }
            Ok(SNAPSHOT_BYTES)
        }

        fn set_loopback(_badge: u64, on: bool) {
            wait_until_up();
            // Several clients may ask: only the call that changes the request
            // touches the UART, and the others wait until it took effect, so
            // none sends while the FIFOs are switched (which empties them).
            if LOOPBACK_REQUESTED.swap(on, Ordering::AcqRel) == on {
                // shortcut: spins on the caller's Thread; the switch takes a
                // few register writes.
                while LOOPBACK.load(Ordering::Acquire) != on {
                    core::hint::spin_loop();
                }
                return;
            }
            if on {
                // Neither Thread counts while loopback is off.
                LOOPBACK_SENT.store(0, Ordering::Relaxed);
                LOOPBACK_RECEIVED.store(0, Ordering::Relaxed);
            }
            uart(init()).set_loopback(on);
            LOOPBACK.store(on, Ordering::Release);
            semi::println!("uart-pl011: loopback {}", if on { "on" } else { "off" });
        }
    }

    console::console_v1_export!(Front);

    impl SerialOutputV1 for Front {
        fn enter(_badge: u64) {
            enter_export();
        }

        fn flush() {
            flushed();
        }
    }

    console::serial_output_v1_export!(Front);
}

#[cfg(not(target_os = "vesper"))]
fn main() {}
