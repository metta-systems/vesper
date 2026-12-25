#![no_std]
#![no_main]

//! The read-only filesystem server (COMPONENTS-47 and COMPONENTS-48 of
//! `doc/agentic/components-design.md`). It reads the card through the
//! `block_v1` import of the `sd_card` role, picks the first FAT32 partition of
//! the card's master boot record (`libmbr`) and reads it with `libfat`, and
//! exports `fs_v1` (see `interfaces/fs/fs_v1.if`): each client's requests travel
//! on its io-channel as a queue (`libfs-channel`).
//!
//! At start its Thread mounts the volume and says the exports can be served;
//! it then sleeps for good. A client's `submitted` runs on the client's Thread
//! and serves that client's requests in order. One volume serves every client,
//! behind a spin lock, and so does the one channel to the card. Without a
//! volume every request answers `NoVolume`.

use {
    block_client::block_v1,
    core::{
        cell::UnsafeCell,
        ops::ControlFlow,
        ptr, slice,
        sync::atomic::{AtomicBool, Ordering},
    },
    fs::fs_v1::{CHANNEL_CONTROL_PAGES, CHANNEL_PAGES, FsV1},
    libblock_channel::{self as block, BLOCK_BYTES, BlockChannel},
    libdevice_driver::{DriverInit, INIT_VA, driver_init},
    libfat::{Error, Node, Sectors, Volume},
    libfs_channel::{Entry, FsChannel, Header, Op, Refusal, Status, shape},
    libio_channel::{DataArea, IoRec, NoEvent},
    liblog_client::{Level, line},
    libmeddle_runtime::PAGE_BYTES,
    libobject::{EventCountKey, RawKey, export::init_return_key, thread::ThreadReturnKey},
};

libuser::entry!(main);

// The imports this component records in its ELF (`interfaces/imports.if`).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

fn init() -> &'static DriverInit {
    // SAFETY: Kickstart maps every component's init record at `INIT_VA`; it
    // is read in this component's own `AddressSpace` only.
    unsafe { driver_init(INIT_VA) }
}

/// The card, read through the `block_v1` channel: a request's header in the
/// first data page, its blocks in the pages after it.
struct Card {
    client: block_v1::Client,
    channel: &'static BlockChannel,
    /// The `EventCount` the driver advances after completing requests, as its
    /// wire key
    completed: u64,
    data: libmeddle_runtime::DataArea,
}

impl Card {
    /// Bytes one request moves at most: the data pages after the header's.
    fn most_bytes(&self) -> usize {
        usize::try_from(self.data.len - PAGE_BYTES).unwrap_or(0)
    }

    /// Read `buffer.len()` bytes of blocks from `first` on, in one request.
    fn read_once(&self, first: u64, buffer: &mut [u8]) -> Result<(), block::Status> {
        let header = self.data.base;
        let blocks = IoRec {
            base: self.data.base + PAGE_BYTES,
            len: buffer.len() as u64,
        };
        // SAFETY: the header lies in the first data page, which the driver
        // does not hold until the request is submitted.
        unsafe {
            ptr::write_volatile(
                header as *mut block::Header,
                block::Header {
                    op: block::Op::Read as u32,
                    status: block::Status::Pending as u32,
                    block: first,
                },
            );
        }
        let packet = block::request(0, header, &[blocks]).ok_or(block::Status::Invalid)?;
        let (mut submit, mut completions) = self.channel.requests.client(
            NoEvent,
            EventCountKey::from_key(RawKey::from_wire(self.completed)),
        );
        submit
            .put(&packet)
            .map_err(|_full| block::Status::DeviceFailed)?;
        self.client
            .submitted()
            .map_err(|_call| block::Status::DeviceFailed)?;
        completions
            .wait()
            .map_err(|_wait| block::Status::DeviceFailed)?;
        // SAFETY: the header is back from the driver.
        let status = block::Status::from_raw(unsafe { block::Header::read(header) }.status)
            .unwrap_or(block::Status::DeviceFailed);
        if status != block::Status::Done {
            return Err(status);
        }
        // SAFETY: the blocks lie in the data pages, mapped read/write for
        // good, and are back from the driver.
        let read = unsafe { slice::from_raw_parts(blocks.base as *const u8, buffer.len()) };
        buffer.copy_from_slice(read);
        Ok(())
    }
}

impl Sectors for Card {
    type Error = block::Status;

    fn read(&mut self, first: u64, buffer: &mut [u8]) -> Result<(), block::Status> {
        let most = self.most_bytes();
        let mut block = first;
        for chunk in buffer.chunks_mut(most) {
            self.read_once(block, chunk)?;
            block += chunk.len() as u64 / BLOCK_BYTES;
        }
        Ok(())
    }
}

/// The volume, behind a spin lock: mounted by the component's Thread at
/// start, read by `submitted` on the clients' Threads afterwards.
struct Shared {
    locked: AtomicBool,
    volume: UnsafeCell<Option<Volume<Card>>>,
}

// SAFETY: `volume` is touched only while `locked` is held.
unsafe impl Sync for Shared {}

impl Shared {
    /// Run `body` on the volume, holding the lock.
    fn with<Answer>(&self, body: impl FnOnce(&mut Option<Volume<Card>>) -> Answer) -> Answer {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        // SAFETY: the lock is held, so this is the only reference.
        let answer = body(unsafe { &mut *self.volume.get() });
        self.locked.store(false, Ordering::Release);
        answer
    }
}

static SHARED: Shared = Shared {
    locked: AtomicBool::new(false),
    volume: UnsafeCell::new(None),
};

fn main(_init_va: u64) -> ! {
    let init = init();
    let ready = EventCountKey::from_key(RawKey::from_wire(init.event_count));
    match mount(init) {
        Ok(volume) => SHARED.with(|shared| *shared = Some(volume)),
        Err(reason) => line(
            Level::Info,
            format_args!("fat-fs: {reason}; every request answers NoVolume"),
        ),
    }
    // Say the exports can be served.
    ready
        .advance(1)
        .unwrap_or_else(|error| panic!("fat-fs: ready advance failed: {:?}", error.code()));
    loop {
        let _parked = ready.await_ge(u64::MAX, EventCountKey::WAIT_INFINITE);
    }
}

/// Find the card's first FAT32 partition and open it.
fn mount(init: &DriverInit) -> Result<Volume<Card>, &'static str> {
    let client = block_v1::Client::new(block_v1::Bindings::from_imports(init.imports()));
    let _blocks = client.blocks().map_err(|_error| "no card")?;
    let area = client.channel().ok_or("no channel to the card")?;
    let mut card = Card {
        client,
        // SAFETY: Kickstart mapped the channel's control page read/write for
        // good.
        channel: unsafe { BlockChannel::at(area.control) },
        completed: area.event,
        data: area.data,
    };
    let mut boot_sector = [0; libmbr::SECTOR_SIZE];
    card.read(0, &mut boot_sector)
        .map_err(|_status| "the card's first block does not read")?;
    let slots =
        libmbr::partitions(&boot_sector).map_err(|_none| "the card has no partition table")?;
    let mut found = None;
    for (index, slot) in slots.iter().enumerate() {
        match slot {
            Ok(Some(entry)) if entry.is_fat32() && found.is_none() => {
                found = Some((index + 1, *entry));
            }
            Ok(_) => {}
            Err(_inconsistent) => line(
                Level::Info,
                format_args!("fat-fs: partition {} is inconsistent, skipped", index + 1),
            ),
        }
    }
    let (partition, entry) = found.ok_or("the card has no FAT32 partition")?;
    let volume =
        Volume::open(card, entry.first_sector.into(), entry.sectors.into()).map_err(|error| {
            match error {
                Error::Device(_status) => "the volume does not read",
                Error::NotFat32(_why) => "the FAT32 partition holds no FAT32 volume",
                _ => "the FAT32 volume is corrupt",
            }
        })?;
    line(
        Level::Info,
        format_args!(
            "fat-fs: partition {partition}, FAT32 from sector {} for {} sectors",
            entry.first_sector, entry.sectors
        ),
    );
    Ok(volume)
}

/// The status a reader's error answers with.
fn status_of(error: Error<block::Status>) -> Status {
    match error {
        Error::Device(_status) => Status::DeviceFailed,
        Error::NotFat32(_why) | Error::Corrupt(_why) => Status::Corrupt,
        Error::NotFound => Status::NotFound,
        Error::NotADirectory => Status::NotADirectory,
        Error::IsADirectory => Status::IsADirectory,
        Error::BadId => Status::BadNode,
    }
}

/// The node a request names.
fn node(volume: &mut Volume<Card>, header: &Header) -> Result<Node, Status> {
    volume.node(header.node).map_err(status_of)
}

/// Answer the request `header` with its buffer `bytes`.
fn answer(volume: &mut Volume<Card>, header: &mut Header, bytes: &mut [u8]) -> Result<(), Status> {
    match Op::try_from(header.op)? {
        Op::Find => {
            let found = volume.find(bytes).map_err(status_of)?;
            header.node = found.id();
            header.amount = found.size().into();
            header.directory = found.is_directory().into();
        }
        Op::Read => {
            let file = node(volume, header)?;
            header.amount = volume
                .read(&file, header.position, bytes)
                .map_err(status_of)? as u64;
        }
        Op::List => {
            let directory = node(volume, header)?;
            let from = u32::try_from(header.position).unwrap_or(u32::MAX);
            let mut at = 0;
            let mut put = 0_u64;
            volume
                .list(&directory, from, |listed| {
                    let entry = Entry {
                        node: listed.node().id(),
                        size: listed.node().size(),
                        directory: listed.node().is_directory(),
                        name: listed.name(),
                    };
                    match entry.put(bytes, at) {
                        Some(next) => {
                            at = next;
                            put += 1;
                            ControlFlow::Continue(())
                        }
                        None => ControlFlow::Break(()),
                    }
                })
                .map_err(status_of)?;
            header.amount = put;
        }
    }
    Ok(())
}

/// Serve every request the client of `badge` put.
fn serve(badge: u64) {
    let Some((_client, area)) = init().area_for_badge(badge) else {
        return;
    };
    if area.channel_base == 0 {
        return;
    }
    // SAFETY: Kickstart mapped the client's control page read/write for good,
    // shared with that client only.
    let channel = unsafe { FsChannel::at(area.channel_base) };
    let (mut requests, mut completions) = channel.requests.server(
        NoEvent,
        EventCountKey::from_key(RawKey::from_wire(area.channel_event)),
    );
    let data = DataArea {
        base: area.channel_base + CHANNEL_CONTROL_PAGES * PAGE_BYTES,
        len: CHANNEL_PAGES * PAGE_BYTES,
    };
    SHARED.with(|volume| {
        loop {
            let packet = match requests.get() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                // The client garbled its FIFO; what it published is gone.
                Err(_corrupt) => continue,
            };
            match shape(&packet, &data) {
                Ok((address, buffer)) => {
                    // SAFETY: `shape` checked the header lies in the data
                    // pages, mapped read/write for good, 8-byte aligned and a
                    // header long, and the buffer in them; the client leaves
                    // both alone while the packet is here.
                    let (mut header, bytes) = unsafe {
                        (
                            Header::read(address),
                            slice::from_raw_parts_mut(
                                buffer.base as *mut u8,
                                usize::try_from(buffer.len).unwrap_or(0),
                            ),
                        )
                    };
                    let status = match volume.as_mut() {
                        None => Status::NoVolume,
                        Some(volume) => answer(volume, &mut header, bytes)
                            .err()
                            .unwrap_or(Status::Done),
                    };
                    header.status = status as u32;
                    // SAFETY: as above.
                    unsafe {
                        header.write(address);
                    }
                }
                Err(Refusal::Status(status)) => {
                    let address = packet.recs()[0].base;
                    // SAFETY: `shape` checked the header record lies in the
                    // data pages, 8-byte aligned and a header long.
                    let mut header = unsafe { Header::read(address) };
                    header.status = status as u32;
                    // SAFETY: as above.
                    unsafe {
                        header.write(address);
                    }
                }
                Err(Refusal::Untouched) => {}
            }
            // A client with more requests out than the FIFO holds loses the
            // extra ones.
            let _lost = completions.put(&packet);
        }
    });
    if completions.signal().is_err() {
        line(
            Level::Info,
            format_args!("fat-fs: signalling completions failed"),
        );
    }
}

/// Wait until start-up finished.
fn wait_ready() {
    EventCountKey::from_key(RawKey::from_wire(init().event_count))
        .await_ge(1, EventCountKey::WAIT_INFINITE)
        .unwrap_or_else(|error| panic!("fat-fs: ready wait failed: {:?}", error.code()));
}

/// The filesystem, behind `fs_v1`. The calls run on their callers' Threads.
struct Filesystem;

impl FsV1 for Filesystem {
    fn enter(_badge: u64) {
        init_return_key(&ThreadReturnKey::from_key(RawKey::from_wire(
            init().return_key,
        )));
    }

    fn submitted(badge: u64) {
        wait_ready();
        serve(badge);
    }
}

fs::fs_v1_export!(Filesystem);
