#![no_std]
#![no_main]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(feature = "qemu", feature(format_args_nl))]

//! The program of sd-test and sdhci-test. It calls the SDHOST or the SDHCI
//! component through the `block_v1` import Kickstart wired along the
//! controller's compatible string (each test's own `imports.if`), and drives
//! the request queue on the io-channel: it reads marked blocks of the card
//! image the test attaches, writes blocks and reads them back, one and several
//! per request, and checks the requests the driver must refuse. Where the
//! image wires `gpio_v1` (sd-test), it also checks the gpio component refuses
//! a pin this program does not own. It then
//! reports on the key the test installed (`driver_protocol::REPORT_SLOT`).

use {
    block_client::block_v1::{Bindings, Client},
    core::{ptr, slice},
    driver_protocol::report_key,
    gpio_client::gpio_v1,
    libblock_channel::{BLOCK_BYTES, BlockChannel, HEADER_BYTES, Header, Op, Status, request},
    libdevice_driver::{driver_init, driver_threads},
    libio_channel::{IoRec, NoEvent, Packet},
    libobject::{EventCountKey, NotificationKey, RawKey},
    libuser::semihosting as semi,
};

libuser::entry!(main);

// The imports this component records in its ELF (`interfaces/imports.if`).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

driver_threads!(background);

/// Blocks of the card image `just _test-sd` attaches: 4 MiB.
const IMAGE_BLOCKS: u64 = 8192;

/// A block `just _test-sd` writes the marker `vesper sd block <n>` at the start of.
const MARKED: [u64; 4] = [0, 5, 6, IMAGE_BLOCKS - 1];

/// The block the program writes and reads back.
const SCRATCH_BLOCK: u64 = 100;

/// Blocks of the run written and read back in one request each.
const MULTIPLE_BLOCKS: u64 = 3;

/// A GPIO pin no device of the board uses, for the ownership check.
const UNUSED_PIN: u32 = 26;

/// The program's second Thread: it reports in on the component's own
/// `EventCount`, which the first Thread waits for before it starts calling.
fn background(init_va: u64) -> ! {
    // SAFETY: Kickstart passes the init page's address in x0.
    let init = unsafe { driver_init(init_va) };
    EventCountKey::from_key(RawKey::from_wire(init.event_count))
        .advance(1)
        .unwrap_or_else(|error| panic!("background advance failed: {:?}", error.code()));
    let park = NotificationKey::from_key(RawKey::from_wire(init.notification));
    loop {
        let _bits = park.await_bits(NotificationKey::WAIT_INFINITE);
    }
}

/// The channel's data pages, as the program lays them out: request headers in
/// the first page, block buffers after it.
struct Area {
    base: u64,
    len: u64,
}

impl Area {
    /// Header `index`, zeroed and filled in for `op` from `block`.
    fn header(&self, index: u64, op: u32, block: u64) -> u64 {
        let address = self.base + index * HEADER_BYTES;
        assert!(address + HEADER_BYTES <= self.base + 4096);
        // SAFETY: the header lies in the first data page, which the driver
        // does not hold until the request is submitted.
        unsafe {
            ptr::write_volatile(
                address as *mut Header,
                Header {
                    op,
                    status: Status::Pending as u32,
                    block,
                },
            );
        }
        address
    }

    /// The status the driver wrote in the header at `address`.
    fn status(address: u64) -> Option<Status> {
        // SAFETY: a header this program laid out, back from the driver.
        Status::from_raw(unsafe { Header::read(address) }.status)
    }

    /// Buffer `index` of `blocks` blocks, block-sized slots after the first page.
    fn buffer(&self, index: u64, blocks: u64) -> IoRec {
        let rec = IoRec {
            base: self.base + 4096 + index * BLOCK_BYTES,
            len: blocks * BLOCK_BYTES,
        };
        assert!(rec.base + rec.len <= self.base + self.len);
        rec
    }

    /// The bytes of `rec`.
    fn bytes(rec: &IoRec) -> &'static mut [u8] {
        // SAFETY: `buffer` keeps every record inside the data pages, which are
        // mapped read/write for good; the program only looks at a buffer
        // while the driver does not hold it.
        unsafe {
            slice::from_raw_parts_mut(
                rec.base as *mut u8,
                usize::try_from(rec.len).unwrap_or_default(),
            )
        }
    }
}

/// The marker `just _test-sd` wrote at the start of `block`.
fn marker(block: u64, text: &mut [u8; 32]) -> &[u8] {
    use core::fmt::Write;
    struct Cursor<'text>(&'text mut [u8], usize);
    impl Write for Cursor<'_> {
        fn write_str(&mut self, part: &str) -> core::fmt::Result {
            let end = self.1 + part.len();
            self.0
                .get_mut(self.1..end)
                .ok_or(core::fmt::Error)?
                .copy_from_slice(part.as_bytes());
            self.1 = end;
            Ok(())
        }
    }
    let mut cursor = Cursor(text, 0);
    write!(cursor, "vesper sd block {block}").expect("the marker fits");
    let length = cursor.1;
    &text[..length]
}

/// Submit `requests`, ring the driver once, and check each comes back in
/// order and unchanged.
fn run(client: &Client, channel: &BlockChannel, completed: u64, requests: &[Packet]) {
    let (mut submit, mut completions) = channel.requests.client(
        NoEvent,
        EventCountKey::from_key(RawKey::from_wire(completed)),
    );
    for packet in requests {
        submit.put(packet).expect("the FIFO has room");
    }
    client.submitted().expect("submitted");
    for packet in requests {
        let back = completions
            .wait()
            .unwrap_or_else(|_| panic!("waiting for a completion failed"));
        assert_eq!(&back, packet, "requests come back in order, unchanged");
    }
}

fn main(init_va: u64) -> ! {
    // SAFETY: Kickstart passes the init page's address in x0.
    let init = unsafe { driver_init(init_va) };
    EventCountKey::from_key(RawKey::from_wire(init.event_count))
        .await_ge(1, EventCountKey::WAIT_INFINITE)
        .unwrap_or_else(|error| {
            panic!(
                "waiting for the background Thread failed: {:?}",
                error.code()
            )
        });
    let client = Client::new(Bindings::from_imports(init.imports()));
    let blocks = client.blocks().expect("the card is up");
    assert_eq!(blocks, IMAGE_BLOCKS, "the size of the card image");

    let channel_area = client
        .channel()
        .expect("the client shares an io-channel with the driver");
    assert_ne!(channel_area.event, 0, "the channel has an EventCount");
    // SAFETY: Kickstart mapped the channel's control page read/write.
    let channel = unsafe { BlockChannel::at(channel_area.control) };
    let completed = channel_area.event;
    let area = Area {
        base: channel_area.data.base,
        len: channel_area.data.len,
    };
    let read = Op::Read as u32;
    let write = Op::Write as u32;

    // Every marked block: the first alone, the next two as two buffers of one
    // request, the last one alone.
    let first = area.buffer(0, 1);
    let pair = [area.buffer(1, 1), area.buffer(2, 1)];
    let last = area.buffer(3, 1);
    let headers = [
        area.header(0, read, MARKED[0]),
        area.header(1, read, MARKED[1]),
        area.header(2, read, MARKED[3]),
    ];
    run(
        &client,
        channel,
        completed,
        &[
            request(1, headers[0], &[first]).unwrap(),
            request(2, headers[1], &pair).unwrap(),
            request(3, headers[2], &[last]).unwrap(),
        ],
    );
    for header in headers {
        assert_eq!(Area::status(header), Some(Status::Done));
    }
    for (rec, block) in [
        (first, MARKED[0]),
        (pair[0], MARKED[1]),
        (pair[1], MARKED[2]),
        (last, MARKED[3]),
    ] {
        let mut text = [0; 32];
        let expected = marker(block, &mut text);
        assert_eq!(
            &Area::bytes(&rec)[..expected.len()],
            expected,
            "block {block}"
        );
    }
    semi::println!("sd-test: read the marked blocks");

    // Write a pattern, read it back into another buffer.
    let outgoing = area.buffer(4, 1);
    let incoming = area.buffer(5, 1);
    for (index, byte) in Area::bytes(&outgoing).iter_mut().enumerate() {
        *byte = index.to_le_bytes()[0] ^ 0x5a;
    }
    Area::bytes(&incoming).fill(0);
    let headers = [
        area.header(3, write, SCRATCH_BLOCK),
        area.header(4, read, SCRATCH_BLOCK),
    ];
    run(
        &client,
        channel,
        completed,
        &[
            request(4, headers[0], &[outgoing]).unwrap(),
            request(5, headers[1], &[incoming]).unwrap(),
        ],
    );
    for header in headers {
        assert_eq!(Area::status(header), Some(Status::Done));
    }
    assert_eq!(
        Area::bytes(&incoming),
        Area::bytes(&outgoing),
        "the block written reads back"
    );
    semi::println!("sd-test: wrote block {SCRATCH_BLOCK} and read it back");

    // Several blocks in one buffer: the two adjacent marked blocks read at
    // once, and a run written and read back at once (one multiple-block
    // command each on a controller that has them).
    let adjacent = area.buffer(6, 2);
    let run_out = area.buffer(8, MULTIPLE_BLOCKS);
    let run_in = area.buffer(8 + MULTIPLE_BLOCKS, MULTIPLE_BLOCKS);
    for (index, byte) in Area::bytes(&run_out).iter_mut().enumerate() {
        *byte = (index / 7).to_le_bytes()[0] ^ 0xa5;
    }
    Area::bytes(&run_in).fill(0);
    let headers = [
        area.header(9, read, MARKED[1]),
        area.header(10, write, SCRATCH_BLOCK + 1),
        area.header(11, read, SCRATCH_BLOCK + 1),
    ];
    run(
        &client,
        channel,
        completed,
        &[
            request(10, headers[0], &[adjacent]).unwrap(),
            request(11, headers[1], &[run_out]).unwrap(),
            request(12, headers[2], &[run_in]).unwrap(),
        ],
    );
    for header in headers {
        assert_eq!(Area::status(header), Some(Status::Done));
    }
    let bytes = Area::bytes(&adjacent);
    let second = usize::try_from(BLOCK_BYTES).unwrap_or_default();
    for (offset, block) in [(0, MARKED[1]), (second, MARKED[2])] {
        let mut text = [0; 32];
        let expected = marker(block, &mut text);
        assert_eq!(
            &bytes[offset..offset + expected.len()],
            expected,
            "block {block} of a two-block read"
        );
    }
    assert_eq!(
        Area::bytes(&run_in),
        Area::bytes(&run_out),
        "the blocks written at once read back"
    );
    semi::println!("sd-test: moved several blocks per request");

    // The requests the driver refuses.
    let past_end = area.header(5, read, IMAGE_BLOCKS - 1);
    let unknown_op = area.header(6, 9, 0);
    let short_buffer = area.header(7, read, 0);
    let outside = area.header(8, read, 0);
    let ragged = IoRec {
        len: 100,
        ..area.buffer(6, 1)
    };
    let beyond = IoRec {
        base: area.base + area.len,
        len: BLOCK_BYTES,
    };
    run(
        &client,
        channel,
        completed,
        &[
            request(6, past_end, &[area.buffer(6, 2)]).unwrap(),
            request(7, unknown_op, &[area.buffer(6, 1)]).unwrap(),
            request(8, short_buffer, &[ragged]).unwrap(),
            request(9, outside, &[beyond]).unwrap(),
        ],
    );
    assert_eq!(Area::status(past_end), Some(Status::OutOfRange));
    assert_eq!(Area::status(unknown_op), Some(Status::Invalid));
    assert_eq!(Area::status(short_buffer), Some(Status::Invalid));
    assert_eq!(
        Area::status(outside),
        Some(Status::Pending),
        "a buffer outside the data area leaves the request untouched"
    );
    semi::println!("sd-test: the driver refused the malformed requests");

    // Pin ownership through the gpio component, where the image wires
    // `gpio_v1` (the SDHOST image does): this program has no device tree
    // node, so its key owns no pin, and the component refuses a pull on any
    // pin of the block; a pin the block does not have is refused as such.
    if init
        .imports()
        .iter()
        .any(|record| record.type_code == gpio_v1::TYPE_CODE)
    {
        let gpio = gpio_v1::Client::new(gpio_v1::Bindings::from_imports(init.imports()));
        assert!(
            matches!(
                gpio.set_pull(UNUSED_PIN, gpio_v1::PinPull::Up),
                Err(gpio_v1::Error::Exception(gpio_v1::Exception::NotOwned {
                    pin: UNUSED_PIN
                }))
            ),
            "a program without a node owns no pin"
        );
        assert!(
            matches!(
                gpio.set_pull(54, gpio_v1::PinPull::Up),
                Err(gpio_v1::Error::Exception(gpio_v1::Exception::InvalidPin {
                    pin: 54
                }))
            ),
            "the block has 54 pins"
        );
        semi::println!(
            "sd-test: the gpio component refused GPIO {UNUSED_PIN}, a pin this program does not own"
        );
    }

    NotificationKey::from_key(report_key(init.table))
        .signal(0)
        .unwrap_or_else(|error| panic!("report failed: {:?}", error.code()));
    let park = NotificationKey::from_key(RawKey::from_wire(init.notification));
    loop {
        let _bits = park.await_bits(NotificationKey::WAIT_INFINITE);
    }
}
