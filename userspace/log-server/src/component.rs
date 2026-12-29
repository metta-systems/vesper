//! The component's Thread and its `log_v1` and `log_server_v1` exports (see
//! the crate documentation in `main.rs`).

use {
    console_client::serial_output_v1::{
        self, Bindings as SerialBindings, ChannelQueues as SerialQueues, Client as SerialClient,
        OUTPUT_SLOTS,
    },
    core::sync::atomic::{AtomicU64, Ordering},
    libdevice_driver::{DriverInit, INIT_VA, driver_init},
    libio_channel::{Consumer, DataArea, IoRec, NoEvent, Packet, Producer},
    liblog_protocol::{
        CHANNEL_PAGES, CHANNEL_SLOTS, Header, LINE_BYTES, Level, OUTPUT_LINE_BYTES, buffer_of,
        buffer_record, channel_at, format_line, level_number,
    },
    libobject::{
        CapError, EventCountKey, RawKey, export::init_return_key, thread::ThreadReturnKey,
    },
    log_interface::{
        log_server_v1::LogServerV1,
        log_v1::{CHANNEL_CONTROL_PAGES, LogV1},
    },
};

// The imports this component records in its ELF (`interfaces/imports.if`).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

/// The least severe level written ([`level_number`]), for every client
/// (LOGGING-15): `trace`, every line, until `log_server_v1.set_level`.
static LEVEL: AtomicU64 = AtomicU64::new(level_number(Level::Trace));

/// Whether a line of `level` is written at the level set now; a line
/// without one always is.
fn written(level: Option<Level>) -> bool {
    level.is_none_or(|level| level_number(level) <= LEVEL.load(Ordering::Relaxed))
}

libuser::entry!(main);

// Under QEMU the server's Thread runs ahead of its clients, so their lines
// reach the semihosting console before a test ends the run (LOGGING-9).
#[cfg(qemu)]
libdevice_driver::entry_priority!(libdevice_driver::Priority::HIGH);

fn init() -> &'static DriverInit {
    // SAFETY: Kickstart maps every component's init record at `INIT_VA`; it
    // is read in this component's own `AddressSpace` only.
    unsafe { driver_init(INIT_VA) }
}

/// How long the Thread sleeps when nothing wakes it: a line put without a
/// `flush` waits at most this long.
const POLL_NS: u64 = 20_000_000;

/// Bytes of one serial buffer: several lines go to the driver in one packet.
const SERIAL_BUFFER_BYTES: u64 = 1024;

/// Serial buffers in the serial output's data pages.
const SERIAL_BUFFERS: u32 = 16;

const _: () = assert!(
    SERIAL_BUFFERS as u64 * SERIAL_BUFFER_BYTES == serial_output_v1::CHANNEL_PAGES * 4096,
    "the buffers fill the data pages"
);
const _: () = assert!(
    SERIAL_BUFFERS as usize * 2 <= OUTPUT_SLOTS,
    "every serial buffer fits the output queue at once"
);
const _: () = assert!(SERIAL_BUFFER_BYTES >= OUTPUT_LINE_BYTES as u64);

/// One client's channel, server side.
struct Client {
    lines: Consumer<'static, CHANNEL_SLOTS, NoEvent>,
    returns: Producer<'static, CHANNEL_SLOTS, NoEvent>,
    data: DataArea,
    /// The client's buffers whose last lines (`Header::last`) each serial
    /// buffer carries, one bit per client buffer: they go back once the
    /// driver sent that serial buffer, so a client that has every buffer back
    /// knows its last line left for the UART. Other lines go back at once: a
    /// client holding all its buffers through the UART's backlog would drop
    /// lines in a burst.
    held: [u32; SERIAL_BUFFERS as usize],
}

impl Client {
    /// Give back the buffers whose lines went out in the serial buffers of
    /// `sent`, one bit each.
    fn release(&mut self, sent: u32) {
        let mut sent = sent;
        while sent != 0 {
            let serial_index = sent.trailing_zeros();
            sent &= sent - 1;
            let mut held = core::mem::take(&mut self.held[serial_index as usize]);
            while held != 0 {
                let index = held.trailing_zeros();
                held &= held - 1;
                let packet =
                    Packet::new(0, &[buffer_record(self.data.base, index, 0)]).expect("one record");
                // The return FIFO holds every buffer the client has.
                let _returned = self.returns.put(&packet);
            }
        }
    }
}

/// The output queue of the console UART's `serial_output_v1` (LOGGING-21),
/// with the buffer being filled.
struct Serial {
    client: SerialClient,
    submit: Producer<'static, OUTPUT_SLOTS, NoEvent>,
    sent: Consumer<'static, OUTPUT_SLOTS, EventCountKey>,
    sent_count: EventCountKey,
    /// Where the data pages start
    data_base: u64,
    /// Buffers not in flight, one bit each
    free: u32,
    /// Buffers back from the driver whose clients' lines are not given back
    /// yet, one bit each
    sent_back: u32,
    /// The buffer being filled and its bytes so far
    filling: Option<(u32, u64)>,
    /// Packets put since the last signal
    unsignalled: bool,
}

impl Serial {
    /// The serial output Kickstart linked, if the image has a UART the
    /// `console` role names. None under QEMU, where the lines go to the
    /// semihosting console ([`print_semihosting`]).
    fn attach(init: &DriverInit) -> Option<Self> {
        if cfg!(qemu) {
            return None;
        }
        let client = SerialClient::new(SerialBindings::from_imports(init.imports()));
        let area = client.channel()?;
        // SAFETY: Kickstart mapped the channel's control pages read/write at
        // `area.control` for this component's lifetime.
        let channel = unsafe { SerialQueues::at(area.control) };
        let event = || EventCountKey::from_key(RawKey::from_wire(area.event));
        let (submit, sent) = channel.output.client(NoEvent, event());
        let sent_count = event();
        Some(Self {
            client,
            submit,
            sent,
            sent_count,
            data_base: area.data.base,
            free: (1 << SERIAL_BUFFERS) - 1,
            sent_back: 0,
            filling: None,
            unsignalled: false,
        })
    }

    /// Take back the buffers the driver is done with; those whose clients'
    /// lines are to be given back now, one bit each.
    fn reclaim(&mut self) -> u32 {
        while let Ok(Some(back)) = self.sent.get() {
            if let Ok(index) = u32::try_from(back.value())
                && index < SERIAL_BUFFERS
            {
                self.free |= 1 << index;
                self.sent_back |= 1 << index;
            }
        }
        core::mem::take(&mut self.sent_back)
    }

    /// Room for one more output line: the buffer being filled has it, or
    /// a free one does.
    fn has_room(&self) -> bool {
        self.free != 0
            || self
                .filling
                .is_some_and(|(_index, len)| len + OUTPUT_LINE_BYTES as u64 <= SERIAL_BUFFER_BYTES)
    }

    /// Where buffer `index` lies.
    const fn buffer_base(&self, index: u32) -> u64 {
        self.data_base + index as u64 * SERIAL_BUFFER_BYTES
    }

    /// Format a line into the buffer being filled (starting one if needed);
    /// that buffer's index. The caller checked [`has_room`](Self::has_room).
    fn write(&mut self, header: Header, text: &[u8]) -> Option<u32> {
        let (index, len) = match self.filling {
            Some((index, len)) if len + OUTPUT_LINE_BYTES as u64 <= SERIAL_BUFFER_BYTES => {
                (index, len)
            }
            _ => {
                self.put();
                let index = self.free.trailing_zeros();
                if index >= SERIAL_BUFFERS {
                    return None;
                }
                self.free &= !(1 << index);
                (index, 0)
            }
        };
        let address = usize::try_from(self.buffer_base(index) + len).unwrap_or(usize::MAX);
        // SAFETY: the buffer lies in the serial data pages, mapped read/write
        // for good; the driver reads a buffer only while it holds the packet
        // naming it, and this one is not in flight. `has_room` checked
        // `OUTPUT_LINE_BYTES` fit after `len`.
        let out = unsafe {
            core::slice::from_raw_parts_mut(
                core::ptr::with_exposed_provenance_mut::<u8>(address),
                OUTPUT_LINE_BYTES,
            )
        };
        let written = format_line(header, text, out);
        self.filling = Some((index, len + written as u64));
        Some(index)
    }

    /// Hand the buffer being filled to the driver.
    fn put(&mut self) {
        let Some((index, len)) = self.filling.take() else {
            return;
        };
        let record = IoRec {
            base: self.buffer_base(index),
            len,
        };
        let packet = Packet::new(u64::from(index), &[record]).expect("one record");
        // The FIFO holds every buffer at once, so this never fails.
        if self.submit.put(&packet).is_err() {
            self.free |= 1 << index;
            self.sent_back |= 1 << index;
            return;
        }
        self.unsignalled = true;
    }

    /// Put the buffer being filled and tell the driver about what was put.
    fn send(&mut self) {
        self.put();
        if core::mem::take(&mut self.unsignalled) {
            // A refused call leaves the buffers in the queue until the next
            // `flush`.
            let _flushed = self.client.flush();
        }
    }
}

/// The server's own line: on the UART, or on the semihosting console under
/// QEMU.
fn own_line(serial: &mut Option<Serial>, text: &str) {
    let header = Header {
        level: Some(Level::Info),
        cut: false,
        last: false,
        dropped: 0,
        micros: libuser::clock::now_ns() / 1000,
    };
    match serial {
        Some(serial) if serial.has_room() => {
            let _index = serial.write(header, text.as_bytes());
            serial.send();
        }
        Some(_full) => {}
        None => print_semihosting(header, text.as_bytes()),
    }
}

/// A line on the semihosting console, formatted as on the UART: where the
/// lines go under QEMU (LOGGING-9). Nothing on the board.
#[cfg_attr(
    not(qemu),
    expect(unused_variables, reason = "semihosting prints nothing on the board")
)]
fn print_semihosting(header: Header, text: &[u8]) {
    #[cfg(qemu)]
    {
        let mut out = [0_u8; OUTPUT_LINE_BYTES + 1];
        let mut len = format_line(header, text, &mut out[..OUTPUT_LINE_BYTES]);
        // The UART's line end is "\r\n"; the console's is "\n". The text has
        // no NUL: `format_line` replaced control bytes.
        if out[..len].ends_with(b"\r\n") {
            len -= 1;
            out[len - 1] = b'\n';
        }
        out[len] = 0;
        if let Ok(line) = core::ffi::CStr::from_bytes_until_nul(&out) {
            libuser::semihosting::sys_write0_call(line);
        }
    }
}

/// Attach the channels of the clients whose areas come after the first
/// `attached`: every one at start, later the ones the component loader added
/// (COMPONENTS-64). How many areas there are now.
fn attach_clients(clients: &mut [Option<Client>], init: &DriverInit, attached: usize) -> usize {
    let areas = init.areas();
    for (slot, area) in clients.iter_mut().zip(areas).skip(attached) {
        if area.channel_base == 0 {
            continue;
        }
        // SAFETY: Kickstart mapped the client's control pages read/write for
        // good, shared with that client only.
        let channel = unsafe { channel_at(area.channel_base) };
        let (lines, returns) = channel.lines.server(NoEvent, NoEvent);
        *slot = Some(Client {
            lines,
            returns,
            data: DataArea {
                base: area.channel_base + CHANNEL_CONTROL_PAGES * 4096,
                len: CHANNEL_PAGES * 4096,
            },
            held: [0; SERIAL_BUFFERS as usize],
        });
    }
    areas.len()
}

fn main(_init_va: u64) -> ! {
    let init = init();
    let wake = EventCountKey::from_key(RawKey::from_wire(init.event_count));
    let mut serial = Serial::attach(init);
    let mut clients = [const { None }; libdevice_driver::MAX_AREAS];
    let mut attached = attach_clients(&mut clients, init, 0);
    let count = clients.iter().flatten().count();
    let mut line = [0_u8; 64];
    let text = {
        use core::fmt::Write;
        let mut writer = liblog_protocol::LineWriter::new(&mut line);
        let output = if cfg!(qemu) {
            "semihosting output"
        } else if serial.is_some() {
            "serial output attached"
        } else {
            "serial output missing"
        };
        let _written = write!(writer, "log-server: {count} clients, {output}");
        writer.finish().0
    };
    own_line(
        &mut serial,
        core::str::from_utf8(&line[..text]).unwrap_or("log-server: started"),
    );
    let mut seen = wake.read().unwrap_or(0);
    loop {
        attached = attach_clients(&mut clients, init, attached);
        let moved = serve_once(&mut clients, serial.as_mut());
        if let Some(serial) = &mut serial
            && !serial.has_room()
        {
            // Every serial buffer is in flight: wait for the driver.
            let done = serial.sent_count.read().unwrap_or(0);
            let _woken = serial.sent_count.await_ge(done + 1, POLL_NS);
            continue;
        }
        if moved {
            continue;
        }
        seen = match wake.await_ge(seen + 1, POLL_NS) {
            Ok(value) | Err(CapError::TimedOut { value }) => value,
            Err(_error) => seen,
        };
    }
}

/// One pass over the clients: at most one line from each, in turn. Whether
/// any line was taken.
fn serve_once(clients: &mut [Option<Client>], mut serial: Option<&mut Serial>) -> bool {
    if let Some(serial) = serial.as_deref_mut() {
        let sent = serial.reclaim();
        for client in clients.iter_mut().flatten() {
            client.release(sent);
        }
    }
    let mut moved = false;
    for client in clients.iter_mut().flatten() {
        if serial.as_deref().is_some_and(|serial| !serial.has_room()) {
            break;
        }
        let Ok(Some(mut packet)) = client.lines.get() else {
            continue;
        };
        moved = true;
        let record = packet.recs().first().copied();
        if let Some(record) = record
            && packet.recs().len() == 1
            && record.len <= LINE_BYTES
            && client.data.contains(&record)
        {
            let address = usize::try_from(record.base).unwrap_or(usize::MAX);
            let len = usize::try_from(record.len).unwrap_or(0);
            // SAFETY: the client's data area holds the record; it is mapped
            // read/write for good, and the client leaves a buffer alone while
            // its packet is here. A client that does not only garbles its own
            // line.
            let text = unsafe {
                core::slice::from_raw_parts(core::ptr::with_exposed_provenance::<u8>(address), len)
            };
            let header = Header::decode(packet.value());
            match serial.as_deref_mut() {
                // Below the level set: back unwritten, at once.
                _ if !written(header.level) => {}
                Some(serial) => {
                    if let Some(serial_index) = serial.write(header, text)
                        && header.last
                        && let Some(index) = buffer_of(client.data.base, record)
                    {
                        // A last line: back once the driver sent the serial
                        // buffer.
                        client.held[serial_index as usize] |= 1 << index;
                        continue;
                    }
                }
                // Written at once: a last line can go back now.
                None => print_semihosting(header, text),
            }
        } else if let Some(record) = packet.recs_mut().first_mut() {
            // Malformed: back unwritten.
            record.len = 0;
        }
        // The return FIFO holds every buffer the client has, so this never
        // fails for a client that keeps to the protocol.
        let _returned = client.returns.put(&packet);
    }
    if let Some(serial) = serial {
        serial.send();
    }
    moved
}

/// The log server, behind `log_v1`. The calls run on their callers' Threads.
struct Server;

impl LogV1 for Server {
    fn enter(_badge: u64) {
        init_return_key(&ThreadReturnKey::from_key(RawKey::from_wire(
            init().return_key,
        )));
    }

    fn flush(_badge: u64) {
        // A failed advance only delays the lines until the next poll.
        let _advanced = EventCountKey::from_key(RawKey::from_wire(init().event_count)).advance(1);
    }
}

log_interface::log_v1_export!(Server);

impl LogServerV1 for Server {
    fn enter(_badge: u64) {
        init_return_key(&ThreadReturnKey::from_key(RawKey::from_wire(
            init().return_key,
        )));
    }

    fn set_level(level: Level) {
        LEVEL.store(level_number(level), Ordering::Relaxed);
    }
}

log_interface::log_server_v1_export!(Server);
