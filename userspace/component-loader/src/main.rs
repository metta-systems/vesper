#![no_std]
#![no_main]

//! The EL0 component loader (COMPONENTS-61 of
//! `doc/agentic/components-design.md`): Kickstart's primary process, which
//! loads the rest of the system from `boot.archive`.
//!
//! Kickstart hands it everything it did not use itself, and a record of each
//! instance it started (`libcomponent_loader::handoff`). The loader takes the
//! unpacked archive chainboot sent, when Kickstart has one, or else reads
//! `boot.archive` from the card's root directory through `fs_v1` and unpacks
//! it. It then runs the same pass over it that Kickstart ran over its own
//! archive (`libcomponent_loader::plan` and `wiring`), beside the running
//! instances: their exports serve the new clients, and the root dispatcher
//! adopts the new Threads.
//!
//! Without an archive it can load, it stops with the reason in the log. The
//! memory of the file as it was read stays taken.

mod files;

use {
    crate::files::Files,
    core::{cell::UnsafeCell, fmt, slice},
    dispatcher_client::dispatcher_v1,
    libcomponent_loader::{
        component::{Component, PageSource},
        handoff::{
            BOOT_ARCHIVE_GUARD, BOOT_ARCHIVE_SPAN, BOOT_ARCHIVE_VA, DeviceRecord,
            EARLY_ARCHIVE_SPAN, EARLY_ARCHIVE_VA, HANDOFF_VA, Handoff,
        },
        keys::{SlotCursor, TABLE_SIZE_BITS, bare_slot, table_guard},
        loader::{ArchiveTable, ArchiveWindow, Loader, Pages},
        plan::Plan,
        wiring::{self, Authority, CoreRoot, DeviceTreeCopy, Environment, Piece},
    },
    libdevice_driver::{
        CoreSet, DEVICE_TREE_VA, DriverInit, INIT_PAGES, INIT_VA, Priority, driver_init,
    },
    libdevicetree::{DevTreeIndex, DeviceTree, INDEX_BUFFER_BYTES},
    libimage::{
        PAGE_BYTES,
        archive::{self, Archive},
    },
    liblog_client::{Level, line},
    libobject::{
        EventCountKey, FrameAttribute, FrameKey, KeyTableKey, ObjectType, RawKey, Rights,
        UntypedKey,
    },
};

libuser::entry!(main);

// The imports this component records in its ELF (`interfaces/imports.if`).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

const PAGE: u64 = 4096;

/// The file to load, in the root directory of the card.
const ARCHIVE_NAME: &str = "boot.archive";

/// Where the file is read to, compressed: after Kickstart's archive.
const STORED_VA: u64 = EARLY_ARCHIVE_VA + EARLY_ARCHIVE_SPAN;

/// Bytes of address space for it.
const STORED_SPAN: u64 = INIT_VA - STORED_VA;

/// Guard of the table that keeps its Frames.
const STORED_GUARD: u32 = 0x2C00;

/// Where the pages of other components are mapped while the loader writes
/// them: past the handoff, under the page table Kickstart made for it.
const SCRATCH_VA: u64 = HANDOFF_VA + 0x10_0000;

/// The device tree's index: its buffer and, once built, the tree.
#[repr(C, align(16))]
struct TreeIndex {
    buffer: UnsafeCell<[u8; INDEX_BUFFER_BYTES]>,
    tree: UnsafeCell<Option<DeviceTree<'static, 'static>>>,
}

// SAFETY: the component has one Thread, which builds the index once, before
// it reads it.
unsafe impl Sync for TreeIndex {}

static TREE: TreeIndex = TreeIndex {
    buffer: UnsafeCell::new([0; INDEX_BUFFER_BYTES]),
    tree: UnsafeCell::new(None),
};

/// Index the copy of the device tree Kickstart mapped. To be called once.
fn index_tree() -> &'static DevTreeIndex<'static, 'static> {
    // SAFETY: Kickstart mapped the copy read-only for a `device-tree #true`
    // component, and the loader never unmaps it.
    let blob = unsafe { DeviceTree::blob_from_raw(DEVICE_TREE_VA as *const u8) }
        .unwrap_or_else(|error| panic!("the device tree's header does not read: {error:?}"));
    // SAFETY: called once, so nothing else borrows the buffer or the tree.
    unsafe {
        let tree = DeviceTree::new(blob, &mut *TREE.buffer.get())
            .unwrap_or_else(|error| panic!("the device tree does not index: {error:?}"));
        (*TREE.tree.get()).insert(tree).index()
    }
}

/// `len` bytes mapped at `address` for good.
///
/// # Safety
///
/// They are mapped readable and nothing writes them any more.
unsafe fn mapped(address: u64, len: u64) -> &'static [u8] {
    let len = usize::try_from(len).expect("a mapped length");
    // SAFETY: the caller's contract.
    unsafe { slice::from_raw_parts(address as *const u8, len) }
}

/// The pages of the components in the unpacked `boot.archive`.
struct ArchivePages<'l> {
    self_table: &'l KeyTableKey,
    address_space: RawKey,
    table: ArchiveTable,
}

impl PageSource for ArchivePages<'_> {
    fn read_only_page(&mut self, pages: &[u8], index: u64, scratch: u32) -> RawKey {
        let page = (pages.as_ptr() as u64 - BOOT_ARCHIVE_VA) / PAGE + index;
        let page = u32::try_from(page).expect("a page of the archive");
        let frame = self.table.frame(page, self.self_table, scratch);
        // It was written through a data mapping and may hold code.
        FrameKey::from_key(frame)
            .unify_instruction(0, PAGE)
            .unwrap_or_else(|error| panic!("Frame.UnifyInstruction failed: {:?}", error.code()));
        frame
    }

    fn copy_page(&mut self, pages: &[u8], index: u64, frame: RawKey) {
        let index = usize::try_from(index).expect("a page of a segment");
        let (page_chunks, _) = pages.as_chunks::<PAGE_BYTES>();
        let page = &page_chunks[index];
        let frame = FrameKey::from_key(frame);
        map_scratch(&frame, self.address_space, 0);
        // SAFETY: the page just mapped at the scratch address, which nothing
        // else maps or borrows.
        unsafe { slice::from_raw_parts_mut(SCRATCH_VA as *mut u8, page.len()) }
            .copy_from_slice(page);
        unmap(&frame);
    }
}

/// Map `frame` read/write in `address_space`, the loader's own, at scratch
/// page `page`.
fn map_scratch(frame: &FrameKey, address_space: RawKey, page: u64) {
    frame
        .map(
            address_space,
            SCRATCH_VA + page * PAGE,
            Rights(Rights::READ | Rights::WRITE),
            FrameAttribute::Default,
        )
        .unwrap_or_else(|error| panic!("scratch Frame.Map failed: {:?}", error.code()));
}

fn unmap(frame: &FrameKey) {
    frame
        .unmap()
        .unwrap_or_else(|error| panic!("scratch Frame.Unmap failed: {:?}", error.code()));
}

/// The loader's environment for the shared wiring.
struct CardEnvironment<'l> {
    init: &'static DriverInit,
    handoff: &'static Handoff,
    tree: &'static DevTreeIndex<'static, 'static>,
    dispatcher: dispatcher_v1::Client,
    self_table: &'l KeyTableKey,
    /// The table with the Frames of the unpacked archive
    archive_table: ArchiveTable,
    /// `INIT_PAGES` slots of the loader's table for the pages it writes
    scratch_slots: u32,
}

impl CardEnvironment<'_> {
    fn address_space(&self) -> RawKey {
        RawKey::from_wire(self.init.address_space)
    }

    /// Run `act` on the first `bytes` of `pages`, mapped at the scratch
    /// address through copies of their keys: a Frame key maps once, and
    /// `pages` map the component's.
    fn with_pages<Output>(
        &self,
        pages: Pages,
        bytes: u64,
        act: impl FnOnce(u64) -> Output,
    ) -> Output {
        let count = u32::try_from(bytes.div_ceil(PAGE)).unwrap_or(u32::MAX);
        assert!(count <= INIT_PAGES, "more than a component's init pages");
        let guard = table_guard(self.self_table.raw());
        let copies: [Option<RawKey>; INIT_PAGES as usize] = core::array::from_fn(|page| {
            let page = u32::try_from(page).ok().filter(|&page| page < count)?;
            let frame = self
                .self_table
                .copy_derive(
                    RawKey::from_parts(
                        guard,
                        TABLE_SIZE_BITS,
                        pages.first + page,
                        pages.incarnation,
                    ),
                    self.self_table,
                    self.scratch_slots + page,
                    Rights(Rights::READ | Rights::WRITE),
                )
                .unwrap_or_else(|error| panic!("init page CopyDerive failed: {:?}", error.code()));
            map_scratch(
                &FrameKey::from_key(frame),
                self.address_space(),
                u64::from(page),
            );
            Some(frame)
        });
        let output = act(SCRATCH_VA);
        for frame in copies.into_iter().flatten() {
            unmap(&FrameKey::from_key(frame));
            KeyTableKey::from_key(self.self_table.raw())
                .delete(frame)
                .unwrap_or_else(|error| panic!("init page Delete failed: {:?}", error.code()));
        }
        output
    }
}

/// The piece of device memory `record` names.
fn piece(record: &DeviceRecord) -> Piece {
    Piece {
        key: RawKey::from_wire(record.key),
        base: record.base,
        size_bits: u8::try_from(record.size_bits).unwrap_or(u8::MAX),
        used: record.used,
    }
}

impl Environment for CardEnvironment<'_> {
    fn tree(&self) -> &'static DevTreeIndex<'static, 'static> {
        self.tree
    }

    fn write<T>(&self, pages: Pages, offset: u64, value: T) {
        self.with_pages(pages, offset + size_of::<T>() as u64, |address| {
            // SAFETY: the pages are mapped read/write there, hold `offset`
            // and a `T`, and nothing else uses them yet.
            unsafe {
                ((address + offset) as *mut T).write_volatile(value);
            }
        });
    }

    fn update<T, Output>(&self, pages: Pages, update: impl FnOnce(&mut T) -> Output) -> Output {
        self.with_pages(pages, size_of::<T>() as u64, |address| {
            // SAFETY: the pages are mapped read/write there and start with the
            // `T` a loader wrote. A running component only reads it, and reads
            // what `update` adds only after the count `update` raises last
            // (`DriverInit::areas`).
            update(unsafe { &mut *(address as *mut T) })
        })
    }

    fn load_component(
        &self,
        loader: &Loader<'_>,
        component: &Component,
        image: archive::Component<'_>,
        archive_guard: u32,
        slots: &mut SlotCursor,
    ) {
        let mut pages = ArchivePages {
            self_table: self.self_table,
            address_space: self.address_space(),
            table: self.archive_table,
        };
        loader.load_component(component, image, archive_guard, slots, &mut pages);
    }

    fn device_untypeds(&self) -> impl Iterator<Item = Piece> {
        self.handoff.devices().iter().map(piece)
    }

    fn video_untypeds(&self) -> impl Iterator<Item = Piece> {
        self.handoff.video().iter().map(piece)
    }

    fn device_tree_copy(&self, _loader: &Loader<'_>, _slots: &mut SlotCursor) -> DeviceTreeCopy {
        // The loader's own copy, which its table holds keys to.
        let first = RawKey::from_wire(self.init.device_tree_key);
        DeviceTreeCopy {
            first: bare_slot(first),
            incarnation: first.incarnation(),
            pages: u32::try_from(self.init.device_tree_len.div_ceil(PAGE)).unwrap_or(u32::MAX),
            len: self.init.device_tree_len,
        }
    }

    fn kernel_owned(&self, page: u64) -> bool {
        self.handoff.kernel_owned(page, PAGE)
    }

    fn kernel_page_frame(&self, _component: &Component, page: u64, _slot: u32) -> RawKey {
        // Only Kickstart can make a Frame over it.
        panic!("the kernel keeps page {page:#x}: its driver belongs in Kickstart's archive");
    }

    fn interrupt_controller(&self, phandle: u32) -> Option<u8> {
        self.handoff.interrupt_controller(phandle)
    }

    fn boot_core(&self) -> usize {
        usize::try_from(self.handoff.boot_core).expect("a core's index")
    }

    fn thread_address(&self, _thread: RawKey) -> Option<u64> {
        None
    }

    fn join_boot_thread(&self) -> bool {
        false
    }

    fn adopt_thread(
        &self,
        thread_slot: u32,
        time_slot: u32,
        priority: Priority,
        core: usize,
        cores: CoreSet,
    ) {
        let core = u32::try_from(core).expect("a core's index");
        self.dispatcher
            .adopt(
                thread_slot,
                time_slot,
                u32::from(priority.0),
                core,
                cores.mask(),
            )
            .unwrap_or_else(|_error| panic!("the root dispatcher does not adopt a Thread"));
    }

    fn log(&self, message: fmt::Arguments<'_>) {
        line(Level::Info, message);
    }
}

/// Fresh memory for `bytes` bytes at `vaddr` in the loader's own
/// `AddressSpace`, its Frames in a table with `guard`.
fn memory(
    loader: &Loader<'_>,
    init: &DriverInit,
    l2: RawKey,
    vaddr: u64,
    bytes: u64,
    guard: u32,
    slots: &mut SlotCursor,
) -> (ArchiveTable, &'static mut [u8]) {
    let table = loader.archive_window(
        &ArchiveWindow {
            address_space: RawKey::from_wire(init.address_space),
            l2,
            vaddr,
            pages: u32::try_from(bytes.div_ceil(PAGE)).expect("a file in RAM"),
            rights: Rights(Rights::READ | Rights::WRITE),
            guard,
        },
        slots,
        |_index, slot| {
            loader
                .untyped
                .retype(
                    ObjectType::FRAME,
                    12,
                    0,
                    1,
                    loader.self_table,
                    slot,
                    Rights::all(),
                )
                .unwrap_or_else(|error| panic!("no memory for {ARCHIVE_NAME}: {:?}", error.code()))
        },
    );
    let len = usize::try_from(bytes).expect("a file in RAM");
    // SAFETY: the Frames just mapped there, zeroed, for good, and named by
    // nothing else.
    let mapped = unsafe { slice::from_raw_parts_mut(vaddr as *mut u8, len) };
    (table, mapped)
}

/// Read `boot.archive` from the card and unpack it at [`BOOT_ARCHIVE_VA`].
///
/// # Panics
///
/// When the card has none, or it does not read or unpack.
fn read_card(
    loader: &Loader<'_>,
    init: &DriverInit,
    l2: RawKey,
    slots: &mut SlotCursor,
) -> (ArchiveTable, &'static [u8]) {
    let files = Files::new(init);
    let file = files
        .find(ARCHIVE_NAME)
        .unwrap_or_else(|status| panic!("the card has no {ARCHIVE_NAME} to load: {status:?}"));
    assert!(
        (archive::PREFIX_BYTES as u64..=STORED_SPAN).contains(&file.bytes),
        "{ARCHIVE_NAME} is {} bytes long",
        file.bytes
    );
    let (_, stored) = memory(loader, init, l2, STORED_VA, file.bytes, STORED_GUARD, slots);
    files
        .read(&file, stored)
        .unwrap_or_else(|status| panic!("{ARCHIVE_NAME} does not read: {status:?}"));
    let unpacked_bytes = archive::unpacked_bytes(stored)
        .unwrap_or_else(|error| panic!("{ARCHIVE_NAME} is no archive: {error:?}"))
        as u64;
    assert!(
        unpacked_bytes <= BOOT_ARCHIVE_SPAN,
        "{ARCHIVE_NAME} unpacks to {unpacked_bytes} bytes"
    );
    let (table, unpacked) = memory(
        loader,
        init,
        l2,
        BOOT_ARCHIVE_VA,
        unpacked_bytes,
        BOOT_ARCHIVE_GUARD,
        slots,
    );
    archive::unpack(stored, unpacked)
        .unwrap_or_else(|error| panic!("{ARCHIVE_NAME} does not unpack: {error:?}"));
    line(
        Level::Info,
        format_args!(
            "{ARCHIVE_NAME}: {} bytes read from the card, {unpacked_bytes} unpacked",
            file.bytes
        ),
    );
    (table, unpacked)
}

/// The unpacked archive Kickstart handed over.
fn handed_archive(handoff: &Handoff) -> (ArchiveTable, &'static [u8]) {
    let bytes = handoff.boot_archive_bytes;
    line(
        Level::Info,
        format_args!("{ARCHIVE_NAME}: {bytes} bytes from chainboot"),
    );
    let table = ArchiveTable::of(
        RawKey::from_wire(handoff.boot_archive_table),
        u32::try_from(bytes.div_ceil(PAGE)).expect("a file in RAM"),
        BOOT_ARCHIVE_GUARD,
    );
    // SAFETY: Kickstart mapped it there read-only, for good.
    (table, unsafe { mapped(BOOT_ARCHIVE_VA, bytes) })
}

fn main(init_va: u64) -> ! {
    // SAFETY: Kickstart passes the init page's address in x0, and maps the
    // handoff, which it wrote before it started this Thread.
    let (init, handoff) = unsafe { (driver_init(init_va), &*(HANDOFF_VA as *const Handoff)) };
    let untyped = UntypedKey::from_key(RawKey::from_wire(handoff.untyped));
    let self_table = KeyTableKey::from_key(RawKey::from_wire(init.table));
    let loader = Loader {
        untyped: &untyped,
        self_table: &self_table,
        guard: table_guard(self_table.raw()),
        asid_pool: RawKey::from_wire(handoff.asid_pool),
    };
    let mut slots =
        SlotCursor::starting_at(u32::try_from(init.first_free_slot).expect("a slot fits in u32"));

    let (archive_table, bytes) = if handoff.boot_archive_bytes == 0 {
        read_card(&loader, init, RawKey::from_wire(handoff.l2), &mut slots)
    } else {
        handed_archive(handoff)
    };
    let boot_archive = Archive::open(bytes)
        .unwrap_or_else(|error| panic!("{ARCHIVE_NAME} does not open: {error:?}"));
    // SAFETY: Kickstart mapped its archive's records there read-only, for good.
    let early_archive =
        Archive::open_records(unsafe { mapped(EARLY_ARCHIVE_VA, handoff.early_archive_bytes) })
            .unwrap_or_else(|error| panic!("Kickstart's archive does not open: {error:?}"));

    // ── The plan: what runs, then what the archive adds ─────────────────
    let tree = index_tree();
    let mut plan = Plan::new();
    for record in handoff.instances() {
        let component = usize::try_from(record.component)
            .ok()
            .and_then(|index| early_archive.components().nth(index))
            .expect("a component of Kickstart's archive");
        plan.restore(
            tree,
            component,
            usize::try_from(record.compatible_index).unwrap_or(0),
            record.node_path(),
        );
    }
    plan.require(early_archive.tcb());
    plan.add(
        tree,
        boot_archive.components(),
        boot_archive.primary(),
        boot_archive.tcb(),
        |page| handoff.kernel_owned(page, PAGE),
        |skipped| line(Level::Info, format_args!("{skipped}")),
    );
    if let Some(role) = plan.unfilled() {
        panic!("no component fills the tcb role {role}");
    }

    // ── The pass ────────────────────────────────────────────────────────
    let core_roots = handoff.cores.map(|core| {
        (core.time != 0).then(|| CoreRoot {
            time: RawKey::from_wire(core.time),
            scheduler: RawKey::from_wire(core.scheduler),
        })
    });
    let environment = CardEnvironment {
        init,
        handoff,
        tree,
        dispatcher: dispatcher_v1::Client::new(dispatcher_v1::Bindings::from_imports(
            init.imports(),
        )),
        self_table: &self_table,
        archive_table,
        scratch_slots: slots.take(INIT_PAGES),
    };
    let boot_root = core_roots[environment.boot_core()].expect("the boot core is online");
    let started = wiring::load(
        &environment,
        &loader,
        &Authority {
            untyped: RawKey::from_wire(handoff.untyped),
            boot_time: boot_root.time,
            root_scheduler: boot_root.scheduler,
            core_roots: &core_roots,
            irq_control: RawKey::from_wire(handoff.irq_control),
            boot_thread: RawKey::from_wire(0),
            #[cfg(debug_kernel)]
            debug_console: RawKey::from_wire(init.debug_console),
        },
        &plan,
        Some(handoff),
        &mut slots,
        |_loaded| {},
    );
    line(
        Level::Info,
        format_args!(
            "{ARCHIVE_NAME}: {started} instances started, primary {}",
            boot_archive
                .primary()
                .map_or("none", |primary| primary.name())
        ),
    );
    let idle = EventCountKey::from_key(RawKey::from_wire(init.event_count));
    loop {
        let _parked = idle.await_ge(u64::MAX, EventCountKey::WAIT_INFINITE);
    }
}
