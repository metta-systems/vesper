#![no_std]
#![no_main]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(qemu, feature(format_args_nl))]

//! uart-test's writer: a client of the PL011's `console_v1`, run as two
//! programs of one image.
//!
//! Each writer posts its input buffers and turns the loopback on
//! (`set_loopback`, COMPONENTS-58), then sends [`LINES`] lines, one output
//! packet each, tagged with its data area's base (which differs between the
//! writers) and numbered. Meanwhile it reads the console's records back:
//! every line of both writers must arrive whole, each writer's in order, and
//! nothing may be dropped. Then it reports on the key uart-test installed.
//! Any failure panics, which ends the QEMU run.

use {
    console_client::console_v1::{
        Bindings, CHANNEL_PAGES, ChannelQueues, Client, INPUT_SLOTS, OUTPUT_SLOTS,
    },
    core::fmt::Write as _,
    libdevice_driver::{driver_init, report},
    libio_channel::{Consumer, IoRec, NoEvent, Packet, Producer},
    libobject::{EventCountKey, NotificationKey, RawKey},
    libuser::semihosting as semi,
    vesper_input_event::{
        console::FRAME_BYTES,
        record::{EVENT_SIZE, Event, KEY_UP, Kind, text_of},
        usage::{code, keyboard, page},
    },
};

libuser::entry!(main);

// The imports this component records in its ELF (`interfaces/imports.if`).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

/// Lines each writer sends.
const LINES: u32 = 32;

/// Writers in uart-test's image.
const WRITERS: usize = 2;

/// Bytes of a line: its tag in hex, a space, its number and a carriage
/// return.
const LINE_BYTES: usize = 32;

/// Input buffers kept posted, each holding any frame, from the second page
/// of the data pages; the output buffer is the start of the first.
const RECEIVE_BUFFERS: usize = INPUT_SLOTS / 2;
const RECEIVE_BYTES: u64 = FRAME_BYTES as u64;
const RECEIVE_OFFSET: u64 = 4096;

const _: () =
    assert!(RECEIVE_OFFSET + RECEIVE_BUFFERS as u64 * RECEIVE_BYTES <= CHANNEL_PAGES * 4096);
const _: () = assert!(LINE_BYTES as u64 <= RECEIVE_OFFSET);

/// One line being written or read.
struct Line {
    bytes: [u8; LINE_BYTES],
    len: usize,
}

impl Line {
    const fn new() -> Self {
        Self {
            bytes: [0; LINE_BYTES],
            len: 0,
        }
    }

    fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).expect("a line of ASCII")
    }
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len + text.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(core::fmt::Error)?
            .copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// The lines a writer has had back so far.
#[derive(Clone, Copy)]
struct Seen {
    tag: u64,
    lines: u32,
}

/// The reading side: the line being collected and every writer's progress.
struct Reader {
    line: Line,
    writers: [Option<Seen>; WRITERS],
}

impl Reader {
    /// Take one record of the console.
    fn take(&mut self, record: &Event) {
        const ENTER: u32 = code(page::KEYBOARD, keyboard::ENTER);
        match record.kind {
            Kind::Text => {
                let character = text_of(record.value).expect("a character");
                let mut utf8 = [0; 4];
                self.line
                    .write_str(character.encode_utf8(&mut utf8))
                    .expect("a line fits its buffer");
            }
            Kind::Key if record.code == ENTER => {
                if record.value != KEY_UP {
                    self.end_line();
                }
            }
            Kind::Sync => {}
            Kind::Dropped => panic!("uart-test-writer: the console dropped records in loopback"),
            kind => panic!("uart-test-writer: an unexpected {kind:?} record"),
        }
    }

    /// A line ended: it is the next of its writer's.
    fn end_line(&mut self) {
        let (tag, number) =
            self.line.text().split_once(' ').unwrap_or_else(|| {
                panic!("uart-test-writer: a garbled line {:?}", self.line.text())
            });
        let tag = u64::from_str_radix(tag, 16).expect("a tag in hex");
        let number: u32 = number.parse().expect("a line number");
        let slot = self
            .writers
            .iter_mut()
            .find(|slot| slot.is_none_or(|seen| seen.tag == tag))
            .expect("at most two writers");
        let seen = slot.get_or_insert(Seen { tag, lines: 0 });
        assert_eq!(number, seen.lines, "writer {tag:#x}'s lines in order");
        seen.lines += 1;
        self.line.len = 0;
    }

    fn done(&self) -> bool {
        self.writers
            .iter()
            .all(|slot| slot.is_some_and(|seen| seen.lines == LINES))
    }
}

/// The console's queues and where its data pages are.
struct Console {
    data: u64,
    submit: Producer<'static, OUTPUT_SLOTS, NoEvent>,
    sent: Consumer<'static, OUTPUT_SLOTS, EventCountKey>,
    give_buffer: Producer<'static, INPUT_SLOTS, NoEvent>,
    filled: Consumer<'static, INPUT_SLOTS, EventCountKey>,
}

impl Console {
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

    /// Put `line` in the output buffer and queue it as one packet.
    fn send(&mut self, line: &Line) {
        for (offset, &byte) in line.bytes[..line.len].iter().enumerate() {
            // SAFETY: the data pages are mapped read/write for this
            // component's lifetime, and the console holds no packet in the
            // output buffer: one line is out at a time.
            unsafe {
                ((self.data + offset as u64) as *mut u8).write_volatile(byte);
            }
        }
        let packet = Packet::new(
            line.len as u64,
            &[IoRec {
                base: self.data,
                len: line.len as u64,
            }],
        )
        .expect("one record");
        self.submit
            .put(&packet)
            .expect("room for the one output packet");
    }

    /// Give every record of input buffer `packet` to `reader`, then post the
    /// buffer again.
    fn read(&mut self, packet: &Packet, reader: &mut Reader) {
        let index = usize::try_from(packet.value()).expect("a buffer index");
        assert!(index < RECEIVE_BUFFERS, "an input buffer never posted");
        let [rec] = packet.recs() else {
            panic!("input buffer {index} came back with other records");
        };
        let start = self.data + RECEIVE_OFFSET + index as u64 * RECEIVE_BYTES;
        assert_eq!(rec.base, start, "input buffer {index} moved");
        assert_eq!(rec.len % EVENT_SIZE as u64, 0, "whole records");
        for record_start in (start..start + rec.len).step_by(EVENT_SIZE) {
            let mut bytes = [0; EVENT_SIZE];
            for (address, byte) in (record_start..).zip(&mut bytes) {
                // SAFETY: the console returned this buffer, which lies in the
                // data pages mapped read/write for this component's lifetime.
                *byte = unsafe { (address as *const u8).read_volatile() };
            }
            reader.take(&Event::from_bytes(&bytes).expect("a well-formed record"));
        }
        self.post(index);
    }
}

fn main(init_va: u64) -> ! {
    // SAFETY: Kickstart passes the init page's address in x0.
    let init = unsafe { driver_init(init_va) };
    let client = Client::new(Bindings::from_imports(init.imports()));
    let area = client.channel().expect("uart-test binds console_v1");
    // SAFETY: Kickstart mapped the channel's control pages read/write at
    // `area.control` for this component's lifetime.
    let queues = unsafe { ChannelQueues::at(area.control) };
    let event = || EventCountKey::from_key(RawKey::from_wire(area.event));
    let (submit, sent) = queues.output.client(NoEvent, event());
    let (give_buffer, filled) = queues.input.client(NoEvent, event());
    let completions = event();
    let mut console = Console {
        data: area.data.base,
        submit,
        sent,
        give_buffer,
        filled,
    };
    for index in 0..RECEIVE_BUFFERS {
        console.post(index);
    }
    client
        .set_loopback(true)
        .unwrap_or_else(|error| panic!("set_loopback failed: {error:?}"));

    let tag = area.data.base;
    let mut reader = Reader {
        line: Line::new(),
        writers: [None; WRITERS],
    };
    let mut written = 0;
    let mut writing = false;
    let mut waits = 0_u32;
    while writing || written < LINES || !reader.done() {
        let before = completions
            .read()
            .unwrap_or_else(|error| panic!("completion Read failed: {:?}", error.code()));
        let mut progressed = false;
        while let Some(packet) = console.sent.get().expect("a consistent output queue") {
            assert_eq!(
                packet.recs().first().map(|rec| rec.len),
                Some(packet.value()),
                "the line went out whole"
            );
            writing = false;
            progressed = true;
        }
        while let Some(packet) = console.filled.get().expect("a consistent input queue") {
            console.read(&packet, &mut reader);
            progressed = true;
        }
        if !writing && written < LINES {
            let mut line = Line::new();
            write!(line, "{tag:x} {written}\r").expect("a line fits its buffer");
            console.send(&line);
            client
                .flush()
                .unwrap_or_else(|error| panic!("flush failed: {error:?}"));
            writing = true;
            written += 1;
            progressed = true;
        }
        if !progressed {
            waits += 1;
            completions
                .await_ge(before + 1, EventCountKey::WAIT_INFINITE)
                .unwrap_or_else(|error| panic!("completion Await failed: {:?}", error.code()));
        }
    }
    // More lines than the driver sends at once: the writer had to wait for it.
    assert!(waits > 0, "the writer never waited for the driver");
    semi::println!(
        "uart-test-writer {tag:#x}: {LINES} lines of each of {WRITERS} writers back in order, {waits} waits"
    );

    report(init, 0).unwrap_or_else(|error| panic!("report failed: {:?}", error.code()));
    let park = NotificationKey::from_key(RawKey::from_wire(init.notification));
    loop {
        let _bits = park.await_bits(NotificationKey::WAIT_INFINITE);
    }
}
