#![no_std]
#![no_main]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(qemu, feature(format_args_nl))]

//! The program of fs-test. It calls the filesystem server through the `fs_v1`
//! import Kickstart wired to the `fat_fs` component, and drives the request
//! queue on the io-channel against the card `just _test-fs` builds: it finds
//! paths without regard to case, long names and nested ones, reads a file of
//! many clusters in chunks from several requests at once, lists the root and a
//! directory of many entries a few entries per request, and checks the
//! requests the server must refuse. It then reports on the key the test
//! granted (`DriverInit::report`).

use {
    core::{ptr, slice},
    fs_client::fs_v1::{Bindings, Client},
    libdevice_driver::{driver_init, report},
    libfs_channel::{FsChannel, HEADER_BYTES, Header, Op, ROOT, Status, entries, request},
    libio_channel::{IoRec, NoEvent, Packet},
    libobject::{EventCountKey, NotificationKey, RawKey},
    libuser::semihosting as semi,
};

libuser::entry!(main);

// The imports this component records in its ELF (`interfaces/imports.if`).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

/// What `just _test-fs` puts in `hello.txt`.
const HELLO: &[u8] = b"vesper fs hello\n";

/// The lines of `numbers.txt`: `seq 1 NUMBERS`.
const NUMBERS: u32 = 5000;

/// The files `just _test-fs` puts in `many/`: `f00.txt` to `f39.txt`.
const MANY: usize = 40;

/// Bytes of each read of `numbers.txt`: an odd size, so reads start and end
/// inside sectors.
const CHUNK: u64 = 1001;

/// Bytes of the slot each request's buffer gets after the header page.
const SLOT_BYTES: u64 = 4096;

/// The channel and its data pages, as the program lays them out: request
/// headers in the first page, one buffer slot per request after it.
struct Files {
    client: Client,
    channel: &'static FsChannel,
    completed: u64,
    base: u64,
    len: u64,
}

/// A request's outcome: its status and header.
struct Answer {
    status: Status,
    header: Header,
}

impl Files {
    fn header_address(&self, index: u64) -> u64 {
        let address = self.base + index * HEADER_BYTES;
        assert!(address + HEADER_BYTES <= self.base + 4096);
        address
    }

    /// Slot `index`, `len` bytes of it.
    fn slot(&self, index: u64, len: u64) -> IoRec {
        assert!(len <= SLOT_BYTES);
        let rec = IoRec {
            base: self.base + 4096 + index * SLOT_BYTES,
            len,
        };
        assert!(rec.base + rec.len <= self.base + self.len);
        rec
    }

    /// The bytes of `rec`.
    fn bytes(rec: IoRec) -> &'static mut [u8] {
        // SAFETY: `slot` keeps every record inside the data pages, which are
        // mapped read/write for good; the program only looks at a buffer
        // while the server does not hold it.
        unsafe {
            slice::from_raw_parts_mut(
                rec.base as *mut u8,
                usize::try_from(rec.len).unwrap_or_default(),
            )
        }
    }

    /// Submit `requests` (op, node, position, buffer) at once, call the server,
    /// and give each request's outcome back in order.
    fn run<const COUNT: usize>(
        &self,
        requests: [(u32, u64, u64, IoRec); COUNT],
    ) -> [Answer; COUNT] {
        let (mut submit, mut completions) = self.channel.requests.client(
            NoEvent,
            EventCountKey::from_key(RawKey::from_wire(self.completed)),
        );
        let packets: [Packet; COUNT] = core::array::from_fn(|index| {
            let (op, node, position, buffer) = requests[index];
            let address = self.header_address(index as u64);
            // SAFETY: the header lies in the first data page, which the
            // server does not hold until the request is submitted.
            unsafe {
                ptr::write_volatile(
                    address as *mut Header,
                    Header {
                        op,
                        node,
                        position,
                        ..Header::default()
                    },
                );
            }
            request(index as u64, address, buffer).expect("a request packet")
        });
        for packet in &packets {
            submit.put(packet).expect("the FIFO has room");
        }
        self.client.submitted().expect("submitted");
        packets.map(|packet| {
            let back = completions
                .wait()
                .unwrap_or_else(|_| panic!("waiting for a completion failed"));
            assert_eq!(back, packet, "requests come back in order, unchanged");
            // SAFETY: a header this program laid out, back from the server.
            let header = unsafe { Header::read(packet.recs()[0].base) };
            Answer {
                status: Status::from_raw(header.status).expect("a known status"),
                header,
            }
        })
    }

    /// Find `path`: its node, size and whether it is a directory.
    fn find(&self, path: &[u8]) -> Result<(u64, u64, bool), Status> {
        let buffer = self.slot(0, path.len() as u64);
        Self::bytes(buffer).copy_from_slice(path);
        let [answer] = self.run([(Op::Find as u32, 0, 0, buffer)]);
        match answer.status {
            Status::Done => Ok((
                answer.header.node,
                answer.header.amount,
                answer.header.directory != 0,
            )),
            status => Err(status),
        }
    }
}

/// Check `bytes` is `numbers.txt` from `offset` on: the lines of `seq 1
/// NUMBERS`.
fn check_numbers(offset: usize, bytes: &[u8]) {
    let mut position = 0;
    let mut line = [0_u8; 8];
    for number in 1..=NUMBERS {
        let mut digits = number;
        let mut length = 0;
        loop {
            line[length] = b'0' + (digits % 10) as u8;
            length += 1;
            digits /= 10;
            if digits == 0 {
                break;
            }
        }
        line[..length].reverse();
        line[length] = b'\n';
        for byte in &line[..=length] {
            if (offset..offset + bytes.len()).contains(&position) {
                assert_eq!(bytes[position - offset], *byte, "numbers.txt at {position}");
            }
            position += 1;
        }
    }
}

fn main(init_va: u64) -> ! {
    // SAFETY: Kickstart passes the init page's address in x0.
    let init = unsafe { driver_init(init_va) };
    let client = Client::new(Bindings::from_imports(init.imports()));
    let channel_area = client
        .channel()
        .expect("the client shares an io-channel with the server");
    let files = Files {
        client,
        // SAFETY: Kickstart mapped the channel's control page read/write.
        channel: unsafe { FsChannel::at(channel_area.control) },
        completed: channel_area.event,
        base: channel_area.data.base,
        len: channel_area.data.len,
    };
    let read = Op::Read as u32;
    let list = Op::List as u32;

    // ── Finding ───────────────────────────────────────────────────────────
    assert_eq!(files.find(b"/"), Ok((ROOT, 0, true)));
    let (hello, hello_size, directory) = files.find(b"HELLO.TXT").expect("hello.txt");
    assert_eq!((hello_size, directory), (HELLO.len() as u64, false));
    let (long, long_size, _) = files.find(b"a long FILE name.txt").expect("the long name");
    let (nested, nested_size, _) = files.find(b"/Docs/nested.TXT").expect("the nested file");
    assert_eq!(files.find(b"missing.txt"), Err(Status::NotFound));
    assert_eq!(files.find(b"hello.txt/inside"), Err(Status::NotADirectory));
    semi::println!("fs-test: found the paths");

    // ── Reading ───────────────────────────────────────────────────────────
    let answers = files.run([
        (read, hello, 0, files.slot(0, 100)),
        (read, long, 0, files.slot(1, 100)),
        (read, nested, 0, files.slot(2, 100)),
        (read, hello, 7, files.slot(3, 3)),
    ]);
    let expected: [&[u8]; 4] = [HELLO, b"long name\n", b"nested\n", b"fs "];
    for (index, (answer, text)) in answers.iter().zip(expected).enumerate() {
        assert_eq!(answer.status, Status::Done);
        assert_eq!(answer.header.amount, text.len() as u64);
        let buffer = files.slot(index as u64, text.len() as u64);
        assert_eq!(Files::bytes(buffer), text);
    }
    assert_eq!(long_size, 10);
    assert_eq!(nested_size, 7);

    // A file of many clusters, in chunks of an odd size, eight per call.
    let (numbers, numbers_size, _) = files.find(b"numbers.txt").expect("numbers.txt");
    let mut offset = 0;
    while offset < numbers_size {
        let answers = files.run(core::array::from_fn::<_, 8, _>(|index| {
            (
                read,
                numbers,
                offset + index as u64 * CHUNK,
                files.slot(index as u64, CHUNK),
            )
        }));
        for (index, answer) in answers.iter().enumerate() {
            assert_eq!(answer.status, Status::Done);
            let start = offset + index as u64 * CHUNK;
            assert_eq!(
                answer.header.amount,
                CHUNK.min(numbers_size.saturating_sub(start))
            );
            let bytes = Files::bytes(files.slot(index as u64, answer.header.amount));
            check_numbers(usize::try_from(start).unwrap_or(usize::MAX), bytes);
        }
        offset += 8 * CHUNK;
    }
    let [at_end] = files.run([(read, numbers, numbers_size, files.slot(0, 10))]);
    assert_eq!((at_end.status, at_end.header.amount), (Status::Done, 0));
    semi::println!("fs-test: read {numbers_size} bytes of numbers.txt");

    // ── Listing ───────────────────────────────────────────────────────────
    let [root] = files.run([(list, ROOT, 0, files.slot(0, SLOT_BYTES))]);
    assert_eq!(root.status, Status::Done);
    let listed = Files::bytes(files.slot(0, SLOT_BYTES));
    let expected_root: [(&[u8], bool); 5] = [
        (b"hello.txt", false),
        (b"A Long File Name.txt", false),
        (b"docs", true),
        (b"many", true),
        (b"numbers.txt", false),
    ];
    assert_eq!(
        root.header.amount,
        expected_root.len() as u64,
        "the root's entries"
    );
    for (name, is_directory) in expected_root {
        let entry = entries(listed, root.header.amount)
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("the root lists {:?}", core::str::from_utf8(name)));
        assert_eq!(entry.directory, is_directory);
        if name == b"hello.txt" {
            assert_eq!((entry.node, u64::from(entry.size)), (hello, hello_size));
        }
    }

    // `many/` a few entries per request.
    let (many, _, _) = files.find(b"many").expect("many/");
    let mut seen = [false; MANY];
    let mut from = 0;
    loop {
        let [answer] = files.run([(list, many, from, files.slot(0, 128))]);
        assert_eq!(answer.status, Status::Done);
        if answer.header.amount == 0 {
            break;
        }
        // An entry of `fNN.txt` takes 16 bytes and its name, 24 in all.
        assert!(answer.header.amount <= 5, "128 bytes hold five entries");
        for entry in entries(Files::bytes(files.slot(0, 128)), answer.header.amount) {
            let name = core::str::from_utf8(entry.name).expect("an ASCII name");
            let index: usize = name
                .strip_prefix('f')
                .and_then(|rest| rest.strip_suffix(".txt"))
                .and_then(|digits| digits.parse().ok())
                .unwrap_or_else(|| panic!("many/ lists {name}"));
            assert!(!seen[index], "many/{name} listed once");
            seen[index] = true;
        }
        from += answer.header.amount;
    }
    assert!(
        seen.iter().all(|seen| *seen),
        "many/ lists all {MANY} files"
    );
    semi::println!("fs-test: listed the root and {MANY} entries of many/");

    // ── Refusals ──────────────────────────────────────────────────────────
    let answers = files.run([
        (read, many, 0, files.slot(0, 16)),
        (list, hello, 0, files.slot(1, 16)),
        (read, hello + 1, 0, files.slot(2, 16)),
        (9, hello, 0, files.slot(3, 16)),
    ]);
    let refusals = [
        Status::IsADirectory,
        Status::NotADirectory,
        Status::BadNode,
        Status::Invalid,
    ];
    for (answer, status) in answers.iter().zip(refusals) {
        assert_eq!(answer.status, status);
    }
    semi::println!("fs-test: the server refused the malformed requests");

    report(init, 0).unwrap_or_else(|error| panic!("report failed: {:?}", error.code()));
    let park = NotificationKey::from_key(RawKey::from_wire(init.notification));
    loop {
        let _bits = park.await_bits(NotificationKey::WAIT_INFINITE);
    }
}
