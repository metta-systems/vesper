//! Wiring the instances a [`Plan`] holds (split item 6b): loading each, handing
//! it its objects, linking its imports, and starting its Threads, on
//! invocations only. What only the loader's own environment can do goes
//! through an [`Environment`]: Kickstart's bootstrap layer, or the EL0 loader.
//!
//! For each instance the loader builds a component `AddressSpace`, loads the
//! driver's image and hands it, through its init page
//! (`libdevice_driver::DriverInit`):
//!
//! - its register pages as page-sized device Untypeds carved out of the
//!   device Untypeds handed out at boot, or, for a page several matched nodes
//!   touch, a copy of one device Frame;
//! - one `IRQHandler` per interrupt line of the node, issued through the boot
//!   `IRQControl` and bound to the driver's Notification and Thread, interrupt
//!   *i* signalling bit *i*; a line the node lists more than once (the DMA
//!   node's line shared by channels 11 to 14) is issued once, at its first
//!   position (`libdevicetree::interrupts::distinct_interrupts`);
//! - the rate of the node's first clock, when it is a `fixed-clock`
//!   (`libdevicetree::fixed_clock_rate`);
//! - the AMBA peripheral ID a `PrimeCell` node states in place of its ID
//!   registers (`arm,primecell-periphid`, `libdevicetree::primecell_periphid`);
//! - for a driver whose manifest entry says `video-memory #true`, the device
//!   Untypeds over the `VideoCore` memory the firmware allocates framebuffers
//!   in, outside every other Untyped (see `video_untypeds`);
//! - a RAM Untyped, with its physical base and the bus address the node's
//!   device reaches it at (`libdevicetree::dma_address`), a Time with the
//!   budget of its manifest entry, and one Thread configured on
//!   that Time and started at the driver's entry with the init page's address
//!   in `x0`;
//! - an `EventCount` for the driver's own Threads;
//! - its manifest name and its Threads' stacks, for reports;
//! - when its image exports `FAULT_HANDLER_EXPORT` (`liblog_client` does),
//!   an Invocation of it at the table's `FAULT_HANDLER` slot, on a one-stack
//!   pool of its own, so the kernel delivers the component's faults to it.
//!
//! Each further Thread the driver declares (`driver_threads!`) gets its own
//! stack and a Time with the same budget, and starts at its
//! entry with the init page's address in `x0`, right after the first. The
//! root dispatcher receives the priority each declares (the first Thread's
//! with `entry_priority!`, normal without it); the kernel never sees it.
//!
//! Once every instance is loaded, the loader wires their imports: for each
//! function a driver's `interfaces/imports.if` uses, it follows the `via`
//! properties from the driver's node to an instance exporting the interface,
//! creates the function's Invocation into the driver's table on a target stack
//! that instance reserves for this driver, and records it in the init page,
//! which also carries the driver's own Return key for the functions it
//! exports. A driver importing `pci_v1` from the PCI host bridge driver its
//! node lies below is listed in that driver's record (`PciHost::children`):
//! the badge of its keys, its node's function, and a key signalling its
//! Notification's MSI bit, the bit after its interrupts'. Then the Threads
//! start.
//!
//! A program, a `program` manifest entry, is a driver
//! without a device tree node: one instance of it loads when the archive's
//! primary leads to it ([`crate::plan`]), with no register
//! pages, interrupts or DMA view, and the import chains of its
//! `interfaces/imports.if` start from a `compatible` step. Its further Threads
//! (`driver_threads!`) are declared and started like a driver's.
//!
//! A node whose registers touch a page the kernel keeps is skipped, unless its
//! driver's image list entry says `shares-kernel-page #true`: that driver
//! receives a device Frame minted for the page. A node with a child node is
//! skipped too when its driver serves only leaf nodes
//! (`driver_leaf_nodes_only!`, an SD host controller whose node may hold an
//! SDIO device). The loader never calls into a driver.
//!
//! The loader hands every object over with `Move`, or with `CopyDerive` where
//! it keeps a key of its own (Threads, Times, the Notification, channel
//! `EventCount`s); only a device Frame over a page the kernel keeps, which no
//! key of the loader names, comes from the environment
//! ([`Environment::kernel_page_frame`]).

use {
    crate::{
        component::Component,
        handoff::{
            BOOT_ARCHIVE_GUARD, BOOT_ARCHIVE_SPAN, BOOT_ARCHIVE_VA, CoreRecord, DeviceRecord,
            EARLY_ARCHIVE_GUARD, EARLY_ARCHIVE_SPAN, EARLY_ARCHIVE_VA, HANDOFF_VA, Handoff,
            InstanceRecord, MAX_CORES, MAX_PIECES,
        },
        keys::{FIRST_LATE_SLOT, SlotCursor, TABLE_SIZE_BITS, bare_slot},
        loader::{ArchiveWindow, Loader, Pages, StackRegion},
        plan::{
            Instance, MAX_EVERY_EXPORTERS, MAX_INSTANCES, PciLinks, Plan, Provided, every_exporter,
            same_node, single_exporter,
        },
    },
    core::{
        fmt,
        sync::atomic::{AtomicU64, Ordering},
    },
    libdevice_driver::{
        CoreDispatch, CoreSet, DATA_WINDOW_VA, DEVICE_TREE_VA, DEVICE_WINDOW_VA,
        DISPATCH_CORE_BYTES, DISPATCH_VA, DeviceBlock, DevicePage, DispatchInit, DriverInit,
        ExportedArea, FAULT_HANDLER_EXPORT, FB_WINDOW_SPANS, INIT_PAGES, INIT_VA, Interrupt,
        LAYOUT_BADGE, MAX_AREAS, MAX_DEVICE_PAGES, MAX_DISPATCHED_THREADS, MAX_FURTHER_THREADS,
        MAX_IMPORTS, MAX_INTERRUPTS, MAX_PCI_CHILDREN, MAX_RESOURCES, MAX_VIDEO_BLOCKS,
        MAX_WINDOW_BLOCKS, MSI_CONTROLLER, MSI_OWN, MapWindow, NO_BUS_ADDRESS, NODE_PATH_BYTES,
        NONE_INDEX, NodeBadge, PAGE_FRAME, PAGE_UNTYPED, PCI_SPACE_IO, PCI_SPACE_MEMORY32,
        PCI_SPACE_MEMORY64, PciChild, PciHost, PciWindow, Priority, ResourceRecord, STACK_REGION,
        StackSpan,
    },
    libdevicetree::{
        DevTreeIndex, Node, Tree, dma_address, fixed_clock_rate,
        interrupts::{MAX_INTERRUPT_CELLS, distinct_interrupts, interrupt_named},
        pci::{
            PciRange, PciSpace, host_bridge_of, msi_parent, msi_range, pci_dma_ranges,
            pci_function, pci_ranges,
        },
        primecell_periphid, reg, write_path,
    },
    libimage::archive::{self, Extra, Provider},
    libmeddle_runtime::ImportRecord,
    libobject::{
        CapError, EventCountKey, FrameKey, IrqControlKey, IrqHandlerKey, KeySlot, KeyTableKey,
        ObjectType, PlacementWindow, RawKey, Rights, StackPoolHandle, TimeKey, UntypedKey,
        address_space::AddressSpaceKey,
        irq::MAX_ISSUE_CELLS,
        scheduler::{SchedulerKey, ThreadStart},
        thread::ThreadReturnKey,
        time::INFINITE_BUDGET,
    },
};

/// Log through `environment` ([`Environment::log`]).
macro_rules! log {
    ($environment:expr, $($argument:tt)*) => {
        $environment.log(format_args!($($argument)*))
    };
}

const PAGE: u64 = 4096;
const PAGE_BITS: u8 = 12;

/// The tables of a framebuffer window.
const FB_WINDOW_TABLES: u32 = 9;
const _: () = assert!(FB_WINDOW_TABLES as usize == FB_WINDOW_SPANS);

/// The interfaces whose importers get a framebuffer window: the mailbox
/// framebuffer's own, and the one every display output exports.
const FB_INTERFACES: [&str; 2] = ["fb_v1", "display_v1"];

/// The interface whose importers get a surface window.
const SURFACE_INTERFACE: &str = "compositor_v1";

/// The interface a PCI host bridge driver serves its children through.
const PCI_INTERFACE: &str = "pci_v1";

/// Most driver instances one boot loads: the platform's drivers and programs
/// (card.compdl and platform.compdl in kernel/kickstart) and an image's own, with room to grow.
pub const MAX_DRIVER_INSTANCES: usize = MAX_INSTANCES;

/// Pages of each driver Thread's stack: 32 KiB (approved by the maintainer).
/// `usb-core`'s Thread runs the hub loop, an enumeration (its descriptor
/// buffers), a trace line and the log channel's send in one chain, which
/// overflowed 16 KiB under QEMU.
const STACK_PAGES: u32 = 8;

/// Pages of the one stack a component's fault handler runs on: 16 KiB, room
/// for a log line and its semihosting copy under QEMU.
const FAULT_STACK_PAGES: u32 = 4;

/// First slot of a driver's table Kickstart fills: the one after the
/// well-known slots, which end at the debug console in a `debug_kernel` build
/// and at the fault handler otherwise.
#[cfg(debug_kernel)]
const FIRST_DRIVER_SLOT: u32 = KeySlot::DEBUG_CONSOLE.0 + 1;
#[cfg(not(debug_kernel))]
const FIRST_DRIVER_SLOT: u32 = KeySlot::FAULT_HANDLER.0 + 1;

/// Guard of the first driver instance's table; later instances count up.
const FIRST_DRIVER_GUARD: u32 = 0x0D_0000;

/// Guard of the first driver instance's archive table; later instances count
/// up. A key holds the guard above `size_bits` slot bits in 32 bits, so this
/// 14-bit guard leaves an archive up to 2^18 slots (the `KeyTable` limit is
/// 2^20): segments and resources up to 1 GiB, which the 32-bit key would
/// not allow with archive guards derived from the 20-bit driver guards.
const FIRST_ARCHIVE_GUARD: u32 = 0x3A00;

/// Rights of the keys to the per-core root Times: the only keys that carry
/// `WEAVE`, the authority to weave Times of that core from any core
/// (SCHEDULING-46). The root dispatcher's copies carry them too.
pub const ROOT_TIME_RIGHTS: Rights = Rights(Rights::READ | Rights::WRITE | Rights::WEAVE);

/// The keys of an online core's own boot Time and root Scheduler.
#[derive(Clone, Copy)]
pub struct CoreRoot {
    pub time: RawKey,
    pub scheduler: RawKey,
}

/// The keys loading draws on, in the loader's own table.
#[derive(Clone, Copy)]
pub struct Authority<'a> {
    pub untyped: RawKey,
    pub boot_time: RawKey,
    pub root_scheduler: RawKey,
    /// Each online core's boot Time and root Scheduler, by logical index
    pub core_roots: &'a [Option<CoreRoot>],
    pub irq_control: RawKey,
    pub boot_thread: RawKey,
    /// The debug console, which every component gets a `WRITE` copy of
    #[cfg(debug_kernel)]
    pub debug_console: RawKey,
}

/// A loaded instance, before its Threads start.
pub struct Loaded<'a> {
    /// The driver or program, from the image's archive
    pub driver: archive::Component<'static>,
    /// The node it drives
    pub node: &'a str,
    pub component: &'a Component,
    /// The driver's first Thread, the one its interrupts wake, in the
    /// loader's table
    pub thread: RawKey,
    /// What the driver's init page holds
    pub init: &'a DriverInit,
    /// First slot of the driver's table nothing occupies
    pub first_free_slot: u32,
    /// The driver's init pages
    pub init_page: Pages,
}

/// One device Untyped the loader holds: its key, where it lies and how many
/// of its bytes are carved.
#[derive(Clone, Copy)]
pub struct Piece {
    pub key: RawKey,
    pub base: u64,
    pub size_bits: u8,
    pub used: u64,
}

impl Piece {
    fn end(&self) -> u64 {
        self.base + (1 << self.size_bits)
    }
}

/// The one read-only copy of the device tree that every `device-tree #true`
/// component maps: `pages` fresh Frames in the loader's table from slot
/// `first`, holding `len` bytes.
#[derive(Clone, Copy)]
pub struct DeviceTreeCopy {
    pub first: u32,
    pub incarnation: u32,
    pub pages: u32,
    pub len: u64,
}

/// What only the loader's own environment can do: reading and writing the
/// pages it carved, the segments' pages, the device Untypeds it holds, and the
/// board it boots on. Kickstart's bootstrap layer is one, the EL0 component
/// loader another.
pub trait Environment {
    /// The device tree instances are planned and wired on.
    fn tree(&self) -> &'static DevTreeIndex<'static, 'static>;

    /// Write `value` at `offset` into `pages`, which the loader carved and
    /// nothing runs on yet.
    fn write<T>(&self, pages: Pages, offset: u64, value: T);

    /// Let `update` change the `T` at the start of `pages`: a component's init
    /// record. A component that runs already only reads it, and what `update`
    /// adds only after the count it stores last.
    fn update<T, Output>(&self, pages: Pages, update: impl FnOnce(&mut T) -> Output) -> Output;

    /// Map `image`'s segments into `component` at its link addresses
    /// ([`Loader::load_component`] with the environment's page source).
    fn load_component(
        &self,
        loader: &Loader<'_>,
        component: &Component,
        image: archive::Component<'_>,
        archive_guard: u32,
        slots: &mut SlotCursor,
    );

    /// The device Untypeds the loader holds, without [`Self::video_untypeds`].
    fn device_untypeds(&self) -> impl Iterator<Item = Piece>;

    /// The device Untypeds over the `VideoCore` memory the firmware allocates
    /// framebuffers in.
    fn video_untypeds(&self) -> impl Iterator<Item = Piece>;

    /// A copy of the device tree in fresh Frames from `slots`.
    fn device_tree_copy(&self, loader: &Loader<'_>, slots: &mut SlotCursor) -> DeviceTreeCopy;

    /// Whether `page` touches a range the kernel drives itself.
    fn kernel_owned(&self, page: u64) -> bool;

    /// A device Frame over the kernel-kept `page`, read/write, in
    /// `component`'s table at `slot`: the component-local key.
    fn kernel_page_frame(&self, component: &Component, page: u64, slot: u32) -> RawKey;

    /// The index of the interrupt controller with `phandle`, when the kernel
    /// drives it.
    fn interrupt_controller(&self, phandle: u32) -> Option<u8>;

    /// The logical index of the core the loader runs on.
    fn boot_core(&self) -> usize;

    /// The address the kernel names `thread` by, for reports, if the loader
    /// can know it.
    fn thread_address(&self, thread: RawKey) -> Option<u64>;

    /// Make the loader's own Thread one of the root Scheduler's, dispatched
    /// like the others: whether it is.
    fn join_boot_thread(&self) -> bool;

    /// Have the running root dispatcher take in a Thread configured on the
    /// root Scheduler of `core`, not started yet, whose key and whose Time's
    /// key are in slots `thread_slot` and `time_slot` of its table, with its
    /// `priority` and the `cores` it may run on (COMPONENTS-63). For a loader
    /// that was handed over to.
    fn adopt_thread(
        &self,
        _thread_slot: u32,
        _time_slot: u32,
        _priority: Priority,
        _core: usize,
        _cores: CoreSet,
    ) {
        unreachable!("this loader binds the root dispatcher after its Threads started");
    }

    /// The archive this loader's own components come from, page-aligned, to
    /// hand to a component loader. This and the next three are for a loader
    /// that hands over.
    fn own_archive(&self) -> &'static [u8] {
        unreachable!("this loader hands over to none");
    }

    /// The unpacked `boot.archive` this loader has and leaves to the component
    /// loader, page-aligned; empty without one.
    fn boot_archive(&self) -> &'static [u8] {
        unreachable!("this loader hands over to none");
    }

    /// A Frame of page `index` of `archive`, one of those two, in `slot` of
    /// the loader's table.
    fn archive_page(&self, _archive: &[u8], _index: u32, _slot: u32) -> RawKey {
        unreachable!("this loader hands over to none");
    }

    /// Note in `handoff` what the kernel keeps: its interrupt controllers and
    /// device ranges.
    fn describe_kernel(&self, _handoff: &mut Handoff) {
        unreachable!("this loader hands over to none");
    }

    /// Report `message`.
    fn log(&self, message: fmt::Arguments<'_>);
}

/// The device-tree part of a PCI host bridge's record: its windows, its MSI
/// controller and its resets (the window memory and the MSI interrupt are
/// filled in as they are handed over).
fn pci_host_record(
    tree: &'static DevTreeIndex<'static, 'static>,
    node: &Node<'static, 'static, 'static>,
    links: &PciLinks,
) -> PciHost {
    let mut record = PciHost::EMPTY;
    let window = |range: PciRange| PciWindow {
        pci: range.pci,
        cpu: range.cpu,
        size: range.size,
        space: match range.space {
            PciSpace::Io => PCI_SPACE_IO,
            PciSpace::Memory64 => PCI_SPACE_MEMORY64,
            PciSpace::Configuration | PciSpace::Memory32 => PCI_SPACE_MEMORY32,
        },
        prefetchable: u64::from(range.prefetchable),
    };
    for (slot, range) in record
        .windows
        .iter_mut()
        .zip(pci_ranges(node).filter(|range| range.space != PciSpace::Configuration))
    {
        *slot = window(range);
        record.window_count += 1;
    }
    for (slot, range) in record.inbound.iter_mut().zip(pci_dma_ranges(node)) {
        *slot = window(range);
        record.inbound_count += 1;
    }
    if let Some(controller) = msi_parent(tree, node) {
        record.msi.kind = if same_node(&controller, node) {
            MSI_OWN
        } else {
            MSI_CONTROLLER
        };
        if let (Some(region), Some(_)) = (links.msi_region, msi_range(tree, &controller)) {
            record.msi.region = region as u64;
            // The doorbell is a PCI address: its `reg` entry is kept as
            // written, untranslated.
            record.msi.doorbell = reg(&controller).nth(1).map_or(0, |doorbell| doorbell.start);
        }
    }
    record.reset_count = links.reset_count as u64;
    record.resets = links.resets;
    record
}

/// The environment's device Untypeds, split into page-sized device Untypeds
/// on demand.
struct DeviceMemory {
    pieces: [Option<Piece>; MAX_PIECES],
}

impl DeviceMemory {
    fn new(environment: &impl Environment) -> Self {
        let mut memory = Self {
            pieces: [None; MAX_PIECES],
        };
        for piece in environment.device_untypeds() {
            memory.add(piece);
        }
        memory
    }

    /// Take every uncarved piece lying inside `[start, end)` out of the
    /// pool, up to `pieces.len()` of them; how many were taken.
    fn take_within(&mut self, start: u64, end: u64, pieces: &mut [Piece]) -> usize {
        let mut taken = 0;
        for entry in &mut self.pieces {
            let Some(piece) = *entry else { continue };
            if taken == pieces.len() || piece.used != 0 || piece.base < start || piece.end() > end {
                continue;
            }
            pieces[taken] = piece;
            taken += 1;
            *entry = None;
        }
        taken
    }

    fn add(&mut self, piece: Piece) {
        let free = self
            .pieces
            .iter_mut()
            .find(|candidate| candidate.is_none())
            .expect("too many device memory pieces");
        *free = Some(piece);
    }

    /// A page-sized device Untyped over `page`, in a fresh boot slot: the
    /// smallest piece holding `page` uncarved is carved up to it, each skipped
    /// stretch becoming its own aligned piece for later pages.
    fn take_page(
        &mut self,
        page: u64,
        untyped_table: &KeyTableKey,
        slots: &mut SlotCursor,
    ) -> RawKey {
        let index = self
            .pieces
            .iter()
            .enumerate()
            .filter_map(|(index, piece)| piece.map(|piece| (index, piece)))
            .filter(|(_, piece)| piece.base + piece.used <= page && page < piece.end())
            .min_by_key(|(_, piece)| piece.size_bits)
            .map_or_else(
                || panic!("no device Untyped holds page {page:#x}"),
                |(index, _)| index,
            );
        loop {
            let mut piece = self.pieces[index].expect("piece present");
            let next = piece.base + piece.used;
            let (size_bits, is_page) = if next == page {
                (PAGE_BITS, true)
            } else {
                // The largest aligned block from `next` that stops at `page`.
                let alignment = next.trailing_zeros();
                let room = 63 - (page - next).leading_zeros();
                (
                    u8::try_from(alignment.min(room)).unwrap_or(PAGE_BITS),
                    false,
                )
            };
            let child = UntypedKey::from_key(piece.key)
                .retype(
                    ObjectType::UNTYPED,
                    size_bits,
                    0,
                    1,
                    untyped_table,
                    slots.take(1),
                    Rights::all(),
                )
                .unwrap_or_else(|error| panic!("device Untyped split failed: {:?}", error.code()));
            piece.used += 1 << size_bits;
            self.pieces[index] = Some(piece);
            if is_page {
                return child;
            }
            self.add(Piece {
                key: child,
                base: next,
                size_bits,
                used: 0,
            });
        }
    }
}

/// `CopyDerive` the loader's key `key` into `component`'s table at `slot`
/// with `rights`; the component-local key.
fn copy_to(
    self_table: &KeyTableKey,
    component: &Component,
    key: RawKey,
    slot: u32,
    rights: Rights,
) -> RawKey {
    self_table
        .copy_derive(key, &component.table(), slot, rights)
        .unwrap_or_else(|error| panic!("CopyDerive to a component failed: {:?}", error.code()))
}

/// `Move` the loader's key `key` into `component`'s table at `slot`; the
/// component-local key.
fn move_to(self_table: &KeyTableKey, component: &Component, key: RawKey, slot: u32) -> RawKey {
    self_table
        .transfer(key, &component.table(), slot)
        .unwrap_or_else(|error| panic!("Move to a component failed: {:?}", error.code()))
}

/// List `client`, which imports `pci_v1` from the PCI host bridge driver
/// `exporter` through keys badged `badge`, in the bridge driver's record: the
/// function its node stands for, and a key, derived into the bridge driver's
/// table, that signals the client's Notification with the bit after its
/// interrupts' bits, for the MSIs the bridge driver hands on. A client whose
/// node lies below another bridge, or names no function, is reported and left
/// out, so its calls find no function.
fn record_pci_child(
    environment: &impl Environment,
    self_table: &KeyTableKey,
    prepared: &mut [Option<Prepared<'_>>],
    client: usize,
    exporter: usize,
    badge: u64,
) {
    let calling = prepared[client].as_ref().expect("a loaded client");
    let exporting = prepared[exporter].as_ref().expect("a loaded exporter");
    // The bridge driver reads its children once, as it starts.
    assert!(
        exporting.stacks.is_some(),
        "{} loads after its PCI host bridge driver started",
        calling.instance.driver.name()
    );
    let name = calling.instance.name();
    let image = calling.instance.driver.name();
    let below = calling.instance.node.as_ref().and_then(host_bridge_of);
    let is_child = exporting.instance.driver.extra() == Extra::PciHost
        && below
            .zip(exporting.instance.node.as_ref())
            .is_some_and(|(bridge, own)| same_node(&bridge, own));
    let function = calling.instance.node.as_ref().and_then(pci_function);
    let (Some(function), true, true) = (function, is_child, badge != 0) else {
        log!(
            environment,
            "Driver {image}: {name} is no function behind its pci_v1 exporter"
        );
        return;
    };
    let Some(msi_bits) = 1_u64.checked_shl(u32::try_from(calling.interrupt_count).unwrap_or(64))
    else {
        log!(
            environment,
            "Driver {image}: {name} has no Notification bit left for its MSI"
        );
        return;
    };
    let notification = calling.notification;
    let exporting = prepared[exporter].as_mut().expect("a loaded exporter");
    let slot = exporting.next_slot;
    exporting.next_slot += 1;
    let msi_key = self_table
        .copy_derive_badged(
            notification,
            &exporting.component.table(),
            slot,
            Rights(Rights::SEND),
            msi_bits,
        )
        .unwrap_or_else(|error| panic!("MSI key CopyDerive failed: {:?}", error.code()));
    environment.update(exporting.init_page, |init: &mut DriverInit| {
        let index = usize::try_from(init.pci.child_count).unwrap_or(MAX_PCI_CHILDREN);
        let record = init
            .pci
            .children
            .get_mut(index)
            .unwrap_or_else(|| panic!("more than {MAX_PCI_CHILDREN} PCI children"));
        *record = PciChild {
            badge,
            function: u64::from(function),
            msi_key: msi_key.to_wire(),
            msi_bits,
        };
        init.pci.child_count += 1;
    });
}

/// What a client shares with an exporter for one interface (COMPONENTS-55): a
/// data area, and the io-channel that follows it, at one address in both.
#[derive(Clone, Copy, Debug, Default)]
struct PairArea {
    base: u64,
    /// Bytes of the data area (zero: none)
    data_bytes: u64,
    /// Base of the channel's control page (zero: no channel)
    channel_base: u64,
    /// Key of the channel's `EventCount` in the client's table (zero: none)
    channel_event: u64,
}

/// Bytes of the window data areas are mapped in: one 2 MiB span.
const DATA_WINDOW_BYTES: u64 = 2 * 1024 * 1024;

/// Map the `bytes` data area at `base` read/write in both `participants`,
/// from Frames carved from the loader's Untyped. The first participant maps the
/// Frames themselves, the second a copy of each (a Frame capability tracks one
/// mapping); the loader keeps the capabilities, so neither participant can
/// unmap the area.
fn share_data_area(
    loader: &Loader<'_>,
    self_table: &KeyTableKey,
    slots: &mut SlotCursor,
    base: u64,
    bytes: u64,
    participants: [&Component; 2],
) {
    let pages = u32::try_from(bytes / PAGE).expect("a data area of a few pages");
    let first = slots.take(pages);
    let frames = loader.retype_frames(first, pages);
    let rights = Rights(Rights::READ | Rights::WRITE);
    let [first_participant, second_participant] = participants;
    loader.map_frames(
        first,
        frames.incarnation(),
        pages,
        first_participant.address_space_key,
        base,
        rights,
    );
    for page in 0..pages {
        let original = loader.key(first + page, frames.incarnation());
        let copy = self_table
            .copy_derive(original, loader.self_table, slots.take(1), rights)
            .unwrap_or_else(|error| panic!("data area Frame copy failed: {:?}", error.code()));
        FrameKey::from_key(copy)
            .map(
                second_participant.address_space_key,
                base + u64::from(page) * PAGE,
                rights,
                libobject::FrameAttribute::Default,
            )
            .unwrap_or_else(|error| panic!("data area Frame.Map failed: {:?}", error.code()));
    }
}

/// Where the root dispatcher sees the record table of core 0's root
/// Scheduler; core `i`'s follows at `RECORD_VA + i * CORE_RECORD_SPAN`.
const RECORD_VA: u64 = 0x3c00_0000;

/// Bytes between records: the nucleus's part of a record and nothing more.
const RECORD_STRIDE: u32 = 128;

/// Records a Frame holds.
const RECORDS_PER_FRAME: u32 = 4096 / RECORD_STRIDE;

/// Most Frames of one core's record table: every managed Thread and the
/// Scheduler's own record.
#[expect(clippy::cast_possible_truncation, reason = "a few dozen Threads")]
const CORE_RECORD_FRAMES: u32 = (MAX_MANAGED_THREADS as u32 + 1).div_ceil(RECORDS_PER_FRAME);

/// Bytes of the dispatcher's address range each core's record table has.
const CORE_RECORD_SPAN: u64 = CORE_RECORD_FRAMES as u64 * PAGE;
const _: () = assert!(MAX_CORES as u64 * CORE_RECORD_SPAN <= 1 << 21);
const _: () = assert!(RECORD_VA + (1 << 21) <= DISPATCH_VA);

/// Most Threads the root dispatcher manages: the driver instances' Threads
/// (their first and up to `MAX_FURTHER_THREADS` further ones each) and the
/// boot Thread, checked as they start.
const MAX_MANAGED_THREADS: usize = MAX_DISPATCHED_THREADS;

/// A Thread the root dispatcher dispatches, its own Time (none for the boot
/// Thread), its priority, the core it starts on and the cores it may run on.
#[derive(Clone, Copy)]
struct ManagedThread {
    thread: RawKey,
    time: Option<RawKey>,
    priority: Priority,
    core: usize,
    cores: CoreSet,
}

/// The online cores, a mask by logical index: those with a root Scheduler.
fn online_mask(keys: &Authority<'_>) -> u64 {
    keys.core_roots
        .iter()
        .enumerate()
        .filter(|(_, root)| root.is_some())
        .fold(0, |mask, (core, _)| mask | (1 << core))
}

/// Where a Thread whose cores are `cores` (a `CoreSet` mask) starts, and its
/// set as the dispatchers get it: the cores of `cores` that are online
/// (SMP-34), and the lowest of them (SMP-35); the boot core for an unpinned
/// Thread or one whose cores are all offline.
fn placement(cores: u64, online: u64, boot_core: usize) -> (usize, CoreSet) {
    let set = CoreSet::from_mask(cores).within(online);
    (set.lowest().unwrap_or(boot_core), set)
}

/// Log the cores a Thread of `name` names but cannot run on: those not
/// online, the ones beyond the system's cores among them.
fn log_dropped_cores(environment: &impl Environment, name: &str, cores: u64, online: u64) {
    let dropped = cores & !CoreSet::from_mask(cores).within(online).mask();
    if dropped != 0 {
        log!(
            environment,
            "{name}: cores {dropped:#x} are not online, left out of its set {cores:#x}"
        );
    }
}

/// Rights of the Time each driver Thread runs on, woven from its core's root
/// Time, and of the dispatcher's copy of it.
const THREAD_TIME_RIGHTS: Rights = Rights(Rights::READ | Rights::WRITE);

/// Slot of the dispatcher's table where the key of the managed Thread of
/// index `i` sits at `FIRST_THREAD_KEY_SLOT + 1 + i`.
const FIRST_THREAD_KEY_SLOT: u32 = 256;

/// Slot of the dispatcher's table where the key of the own Time of the
/// managed Thread of index `i` sits at `FIRST_TIME_KEY_SLOT + 1 + i`.
const FIRST_TIME_KEY_SLOT: u32 = 512;

/// The dispatcher's table slots left free for the Times it weaves when it
/// moves Threads between cores (SMP-38).
const FIRST_SPARE_SLOT: u32 = 1024;
const SPARE_SLOT_COUNT: u32 = 1024;

const _: () = assert!(
    FIRST_THREAD_KEY_SLOT as usize + 1 + MAX_DISPATCHED_THREADS <= FIRST_TIME_KEY_SLOT as usize
);
const _: () =
    assert!(FIRST_TIME_KEY_SLOT as usize + 1 + MAX_DISPATCHED_THREADS <= FIRST_SPARE_SLOT as usize);
const _: () = assert!(FIRST_SPARE_SLOT + SPARE_SLOT_COUNT <= 1 << TABLE_SIZE_BITS);

/// Share `frames` Frames of `scheduler`'s record table with the dispatcher,
/// mapped read-only at `va` in its `AddressSpace`.
fn share_records(
    loader: &Loader<'_>,
    scheduler: &SchedulerKey,
    slots: &mut SlotCursor,
    component: &Component,
    va: u64,
    frames: u32,
) {
    let first = slots.take(frames);
    let incarnation = loader.retype_frames(first, frames).incarnation();
    loader.map_frames(
        first,
        incarnation,
        frames,
        component.address_space_key,
        va,
        Rights(Rights::READ),
    );
    for frame in 0..frames {
        scheduler
            .share_region(
                loader.key(first + frame, incarnation),
                frame * RECORDS_PER_FRAME,
                RECORD_STRIDE,
            )
            .unwrap_or_else(|error| panic!("ShareRegion failed: {:?}", error.code()));
    }
}

/// Where the dispatcher sees core `core`'s record table.
fn core_records_va(core: usize) -> u64 {
    RECORD_VA + core as u64 * CORE_RECORD_SPAN
}

/// Bind the loaded component `dispatcher` as the dispatcher of every online
/// core's root Scheduler: its first Thread the boot core's, and one more
/// Thread for each other core, configured on that core's root Scheduler and
/// boot Time with the core's logical index in `x0` (the first Thread gets the
/// boot core's).
///
/// Each Scheduler's record table is shared first, in Frames mapped read-only
/// in the dispatcher's `AddressSpace`: its records for the `managed` Threads
/// that start on its core (SMP-35), in slots 1 up. Every managed Thread has
/// an index among all of them, core by core. The dispatcher receives the
/// Schedulers and root Times, one key to each managed Thread, each one's
/// priority and cores, and where all of that is, in a dispatch area of its
/// own at `DISPATCH_VA` (`libdevice_driver::Dispatch`), which also holds each
/// core's zeroed state.
/// Binding starts each dispatcher Thread on its core and takes the managed
/// Threads off the kernel's queue.
fn bind_root_dispatcher(
    environment: &impl Environment,
    loader: &Loader<'_>,
    keys: &Authority<'_>,
    slots: &mut SlotCursor,
    dispatcher: &mut Prepared<'_>,
    managed: &[Option<ManagedThread>],
) {
    let self_table = loader.self_table;
    let boot_core = environment.boot_core();
    let component = &dispatcher.component;
    Loader::map_table(
        loader.carve_tables(slots.take(1), 1),
        component.l2,
        RECORD_VA,
    );
    let mut priorities = [Priority::NORMAL; MAX_DISPATCHED_THREADS];
    let mut core_sets = [CoreSet::ANY; MAX_DISPATCHED_THREADS];
    assert!(
        keys.core_roots.len() <= MAX_CORES,
        "more cores than a CoreSet holds"
    );
    let mut first_index = [0_u32; MAX_CORES];
    let mut slot_count = [0_u32; MAX_CORES];
    let mut index = 0_u32;
    for (core, root) in keys.core_roots.iter().enumerate() {
        let Some(root) = root else { continue };
        let scheduler = SchedulerKey::from_key(root.scheduler);
        let own = || {
            managed
                .iter()
                .flatten()
                .filter(move |thread| thread.core == core)
        };
        let count = u32::try_from(own().count()).expect("a few managed Threads");
        // Slot 0 is the dispatcher Thread's own record. Every core's table
        // holds a record for every Thread the dispatcher can manage, so the
        // dispatchers can move any of them to any core (SMP-36) and take in
        // the ones that start after boot (COMPONENTS-63).
        share_records(
            loader,
            &scheduler,
            slots,
            component,
            core_records_va(core),
            CORE_RECORD_FRAMES,
        );
        first_index[core] = index;
        slot_count[core] = count;
        for (slot, thread) in (1..).zip(own()) {
            let at = index as usize;
            priorities[at] = thread.priority;
            core_sets[at] = thread.cores;
            scheduler
                .assign_record(thread.thread, slot)
                .unwrap_or_else(|error| panic!("AssignRecord failed: {:?}", error.code()));
            let local = copy_to(
                self_table,
                component,
                thread.thread,
                FIRST_THREAD_KEY_SLOT + 1 + index,
                Rights::all(),
            );
            assert_eq!(local.incarnation(), 1, "a fresh slot's first incarnation");
            // Its own Time, whose budget a move carries to the new core
            // (SMP-38).
            if let Some(time) = thread.time {
                copy_to(
                    self_table,
                    component,
                    time,
                    FIRST_TIME_KEY_SLOT + 1 + index,
                    THREAD_TIME_RIGHTS,
                );
            }
            index += 1;
        }
    }
    // Each core's Scheduler, and the dispatcher Thread that runs it.
    let entry = dispatcher
        .instance
        .driver
        .entry()
        .expect("a dispatcher has an entry");
    let mut cores = [CoreDispatch {
        scheduler: 0,
        time: 0,
        records: 0,
        slot_count: 0,
        first_index: 0,
    }; MAX_CORES];
    let mut threads = [None; MAX_CORES];
    for (core, root) in keys.core_roots.iter().enumerate() {
        let Some(root) = root else { continue };
        let scheduler = SchedulerKey::from_key(root.scheduler);
        let thread = if core == boot_core {
            dispatcher.first_thread()
        } else {
            let stacks = dispatcher.stacks.as_mut().expect("not started yet");
            let stack = loader.user_stack(stacks, STACK_PAGES, slots);
            let thread = loader
                .untyped
                .retype(
                    ObjectType::THREAD,
                    0,
                    0,
                    1,
                    loader.self_table,
                    slots.take(1),
                    Rights::all(),
                )
                .unwrap_or_else(|error| {
                    panic!("dispatcher Thread Retype failed: {:?}", error.code())
                });
            // Its own infinite Time, woven from the core's root Time: the
            // root Time's `WEAVE` key is never bound to a Thread.
            let time = TimeKey::from_key(root.time)
                .split(
                    loader.untyped,
                    loader.self_table,
                    slots.take(1),
                    INFINITE_BUDGET,
                    Rights(Rights::READ | Rights::WRITE),
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "core {core} dispatcher Time.Split failed: {:?}",
                        error.code()
                    )
                });
            scheduler
                .configure_thread(
                    thread,
                    dispatcher.component.address_space_key,
                    ThreadStart {
                        entry,
                        stack_pointer: stack.top,
                        argument: core as u64,
                    },
                    time,
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "core {core} dispatcher ConfigureThread failed: {:?}",
                        error.code()
                    )
                });
            thread
        };
        threads[core] = Some((root.scheduler, thread));
        let slot = dispatcher.next_slot;
        let time_slot = slot + 1;
        dispatcher.next_slot += 2;
        cores[core] = CoreDispatch {
            scheduler: copy_to(
                self_table,
                &dispatcher.component,
                root.scheduler,
                slot,
                Rights::all(),
            )
            .to_wire(),
            // The root schedulers own the weave of Time (SCHEDULING-46).
            time: copy_to(
                self_table,
                &dispatcher.component,
                root.time,
                time_slot,
                ROOT_TIME_RIGHTS,
            )
            .to_wire(),
            records: core_records_va(core),
            slot_count: u64::from(slot_count[core]),
            first_index: u64::from(first_index[core]),
        };
    }
    environment.update(dispatcher.init_page, |init: &mut DriverInit| {
        init.first_free_slot = u64::from(dispatcher.next_slot);
    });
    // The dispatch area: the record, the core table up to the highest online
    // core, then the zeroed state of each of those cores, packed.
    let core_count = keys
        .core_roots
        .iter()
        .rposition(Option::is_some)
        .map_or(0, |last| last + 1);
    let table_pages = u32::try_from((DispatchInit::table_bytes(core_count) as u64).div_ceil(PAGE))
        .expect("a page or two");
    let state_pages = u32::try_from((core_count as u64 * DISPATCH_CORE_BYTES).div_ceil(PAGE))
        .expect("a few pages");
    let area = loader.private_frames(
        dispatcher.component.address_space_key,
        dispatcher.component.l2,
        DISPATCH_VA,
        table_pages + state_pages,
        slots,
    );
    environment.write(
        area,
        0,
        DispatchInit {
            core_count: core_count as u64,
            core_state: DISPATCH_VA + u64::from(table_pages) * PAGE,
            stride: u64::from(RECORD_STRIDE),
            first_thread_key_slot: u64::from(FIRST_THREAD_KEY_SLOT),
            first_time_key_slot: u64::from(FIRST_TIME_KEY_SLOT),
            capacity: MAX_MANAGED_THREADS as u64,
            first_spare_slot: u64::from(FIRST_SPARE_SLOT),
            spare_slot_count: u64::from(SPARE_SLOT_COUNT),
            priorities,
            core_sets,
        },
    );
    for (core, entry) in cores[..core_count].iter().enumerate() {
        environment.write(area, DispatchInit::table_bytes(core) as u64, *entry);
    }
    for (core, bound) in threads.into_iter().enumerate() {
        let Some((scheduler, thread)) = bound else {
            continue;
        };
        SchedulerKey::from_key(scheduler)
            .bind_dispatcher(thread)
            .unwrap_or_else(|error| {
                panic!("core {core} BindDispatcher failed: {:?}", error.code())
            });
    }
    log!(
        environment,
        "Root dispatcher bound over {index} Threads, on {} cores",
        threads.iter().flatten().count()
    );
}

/// Pages of each target stack of the pool an exporting driver serves calls on.
const EXPORT_STACK_PAGES: u32 = 4;

/// Stacks of that pool: calls into the driver that can run at once.
const EXPORT_STACKS: u32 = 16;

/// Pages of the component loader's first Thread's stack: [`load`] keeps some
/// 90 KiB of tables on it, beside the caller's plan.
const LOADER_STACK_PAGES: u32 = 96;

/// What wiring an instance's imports and starting it need: one loaded but not
/// started, or one another loader started already ([`Prepared::running`]).
struct Prepared<'p> {
    instance: &'p Instance<'static>,
    component: Component,
    /// The driver's guarded stack span, which also holds the stack pool
    /// of the functions it exports; none for a running instance
    stacks: Option<StackRegion>,
    /// The stack pool of the driver's exports, made when the first client
    /// is linked
    export_pool: Option<StackPoolHandle>,
    /// The init pages
    init_page: Pages,
    /// Its Threads, the first one first, each with its own Time; none for a
    /// running instance
    threads: [Option<(RawKey, RawKey)>; 1 + MAX_FURTHER_THREADS],
    /// The loader's key to the driver's own `EventCount`
    event_count: RawKey,
    /// First slot of the driver's table nothing occupies; of a running
    /// instance's, the first one its later clients' keys take
    next_slot: u32,
    /// The loader's key to the driver's Notification, to derive further
    /// badged keys to it
    notification: RawKey,
    /// Bits of the Notification its interrupts signal: the lowest
    /// `interrupt_count`
    interrupt_count: usize,
}

impl<'p> Prepared<'p> {
    /// The instance `number`, `instance`, which Kickstart started and left
    /// `record` of (COMPONENTS-65).
    fn running(number: usize, instance: &'p Instance<'static>, record: &InstanceRecord) -> Self {
        let first_page = RawKey::from_wire(record.init_pages);
        let nothing = RawKey::from_wire(0);
        Self {
            instance,
            component: Component {
                address_space_key: RawKey::from_wire(record.address_space),
                table_key: RawKey::from_wire(record.table),
                guard: driver_guard(number),
                l2: nothing,
                asid: 0,
            },
            stacks: None,
            // A pool's generation is never zero, so neither is its handle.
            export_pool: StackPoolHandle::from_wire(record.export_pool)
                .filter(|_| record.export_pool != 0),
            init_page: Pages {
                first: bare_slot(first_page),
                incarnation: first_page.incarnation(),
                paddr: 0,
            },
            threads: [None; 1 + MAX_FURTHER_THREADS],
            event_count: RawKey::from_wire(record.event_count),
            next_slot: FIRST_LATE_SLOT,
            notification: nothing,
            interrupt_count: 0,
        }
    }

    /// The first Thread of an instance not started yet.
    fn first_thread(&self) -> RawKey {
        self.threads[0].expect("an instance to start").0
    }
}

/// The stack pool `exporting` serves calls on, made and noted in its init page
/// the first time.
///
/// # Panics
///
/// When it runs already and has none.
fn export_pool(
    environment: &impl Environment,
    loader: &Loader<'_>,
    exporting: &mut Prepared<'_>,
    slots: &mut SlotCursor,
) -> StackPoolHandle {
    if let Some(pool) = exporting.export_pool {
        return pool;
    }
    let stacks = exporting.stacks.as_mut().unwrap_or_else(|| {
        panic!(
            "{} was started without a stack pool for its exports",
            exporting.instance.driver.name()
        )
    });
    let pool = loader.stack_pool(stacks, EXPORT_STACK_PAGES, EXPORT_STACKS, slots);
    environment.update(exporting.init_page, |init: &mut DriverInit| {
        init.export_pool = pool.to_wire();
    });
    exporting.export_pool = Some(pool);
    pool
}

/// The guard of the table of the instance of index `number`.
fn driver_guard(number: usize) -> u32 {
    FIRST_DRIVER_GUARD + u32::try_from(number).unwrap_or(0)
}

/// Load the instances of `plan` (`Plan::add`) with `loader`, drawing on
/// `keys`, wire every instance's imports, then, instance by instance, call
/// `before_start` and start its Threads; the instance filling the
/// `root_dispatcher` role (COMPONENTS-62) is bound as every root Scheduler's
/// dispatcher instead. Slots of the loader's table come from `slots`.
/// Returns how many instances started.
///
/// An instance filling the `component_loader` role starts last, with what is
/// left of `keys` and a record of every instance (`handoff`): after that the
/// caller loads nothing more. That loader calls this with what it was
/// `handed`: the first instances of `plan` run already, and the others are
/// loaded beside them, their Threads adopted by the running root dispatcher.
pub fn load(
    environment: &impl Environment,
    loader: &Loader<'_>,
    keys: &Authority<'_>,
    plan: &Plan<'static>,
    handed: Option<&Handoff>,
    slots: &mut SlotCursor,
    mut before_start: impl FnMut(&Loaded<'_>),
) -> usize {
    let instances = plan.instances();
    let count = instances.len();
    // Bound to the root Scheduler rather than started (COMPONENTS-62).
    let root_dispatcher = plan.filling(archive::ROOT_DISPATCHER);
    // The instance to hand over to; the one that was handed over to is running.
    let component_loader = plan
        .filling(archive::COMPONENT_LOADER)
        .filter(|_| handed.is_none());
    let mut prepared: [Option<Prepared<'_>>; MAX_DRIVER_INSTANCES] =
        [const { None }; MAX_DRIVER_INSTANCES];
    // The instances before this index run already.
    let running = handed.map_or(0, |handed| handed.instances().len());
    for (number, (instance, record)) in instances
        .iter()
        .flatten()
        .zip(handed.iter().flat_map(|handed| handed.instances()))
        .enumerate()
    {
        prepared[number] = Some(Prepared::running(number, instance, record));
    }
    let self_table = loader.self_table;
    let mut memory = DeviceMemory::new(environment);
    let irq_control = IrqControlKey::from_key(keys.irq_control);
    let untyped = UntypedKey::from_key(keys.untyped);
    // Where each Thread starts: its pin, among the online cores (SMP-35).
    let online = online_mask(keys);
    let boot_core = environment.boot_core();

    // A page several instances touch becomes one device Frame they all copy.
    let instances_touching = |page: u64| {
        instances
            .iter()
            .flatten()
            .filter(|instance| instance.pages().contains(&page))
            .count()
    };
    // Whether the `VideoCore` memory went to a driver already.
    let mut video_given = false;
    #[expect(
        clippy::large_stack_arrays,
        reason = "24 KiB, once at boot, on the 512 KiB EL1 boot stack"
    )]
    let mut shared: [Option<(u64, RawKey)>; MAX_DRIVER_INSTANCES * MAX_DEVICE_PAGES] =
        [None; MAX_DRIVER_INSTANCES * MAX_DEVICE_PAGES];
    // The device tree copy, made for the first `device-tree #true` component.
    let mut tree_copy: Option<DeviceTreeCopy> = None;

    for (number, instance) in instances.iter().flatten().enumerate().skip(running) {
        let driver = instance.driver;
        let image = driver;
        let name = instance.name();
        let guard = driver_guard(number);
        let component = loader.component(image, guard, slots);
        let archive_guard = FIRST_ARCHIVE_GUARD + u32::try_from(number).unwrap_or(0);
        environment.load_component(loader, &component, image, archive_guard, slots);
        let mut stacks = loader.stack_region(&component, STACK_REGION, slots);
        let stack_pages = if component_loader == Some(number) {
            LOADER_STACK_PAGES
        } else {
            STACK_PAGES
        };
        let stack = loader.user_stack(&mut stacks, stack_pages, slots);
        assert!(
            driver.threads().count() <= MAX_FURTHER_THREADS,
            "driver {} declares too many Threads",
            image.name()
        );
        // Each Thread's stack, the first Thread's first, for the init record.
        let mut thread_stacks = [StackSpan::default(); 1 + MAX_FURTHER_THREADS];
        thread_stacks[0] = StackSpan {
            bottom: stack.bottom,
            top: stack.top,
        };
        for span in thread_stacks
            .iter_mut()
            .skip(1)
            .take(driver.threads().count())
        {
            let further = loader.user_stack(&mut stacks, STACK_PAGES, slots);
            *span = StackSpan {
                bottom: further.bottom,
                top: further.top,
            };
        }
        // A component with a fault handler export gets it at its table's
        // `FAULT_HANDLER` slot, on a stack of its own: a Thread that overflowed
        // its stack still has one to report on.
        if let Some(fault_entry) = image.export(FAULT_HANDLER_EXPORT) {
            let fault_pool = loader.fault_handler_pool(&mut stacks, FAULT_STACK_PAGES, 1, slots);
            AddressSpaceKey::from_key(component.address_space_key)
                .create_invocation(
                    fault_entry,
                    &component.table(),
                    KeySlot::FAULT_HANDLER,
                    fault_pool,
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "{}: fault handler CreateInvocation failed: {:?}",
                        image.name(),
                        error.code()
                    )
                });
        }
        let init_page = loader.private_frames(
            component.address_space_key,
            component.l2,
            INIT_VA,
            INIT_PAGES,
            slots,
        );
        Loader::map_table(
            loader.carve_tables(slots.take(1), 1),
            component.l2,
            DEVICE_WINDOW_VA,
        );
        let driver_table = component.table();
        let mut next_slot = FIRST_DRIVER_SLOT;
        let mut local_slot = || {
            let slot = next_slot;
            next_slot += 1;
            slot
        };
        let mut init = DriverInit::EMPTY;
        init.set_name(image.name());
        init.thread_stacks = thread_stacks;
        init.address_space = component
            .local_key(KeySlot::SELF_ADDRESS_SPACE.0, 1)
            .to_wire();
        init.table = component.local_key(KeySlot::SELF_KEYTABLE.0, 1).to_wire();
        init.return_key = ThreadReturnKey::provisioned(guard, TABLE_SIZE_BITS)
            .raw()
            .to_wire();
        // ── Registers ───────────────────────────────────────────────────
        let resource_count = image.mappings().count();
        assert!(
            resource_count <= MAX_RESOURCES,
            "component {} names too many resources",
            image.name()
        );
        init.resource_count = resource_count as u64;
        for (record, mapping) in init.resources.iter_mut().zip(image.mappings()) {
            *record = ResourceRecord {
                base: mapping.virt_addr,
                len: mapping.size,
            };
        }
        init.compatible_index = instance.compatible_index as u64;
        // ── Its node, and the device tree to read the node's properties ──
        if let Some(node) = instance.node.as_ref() {
            let mut path = [0; NODE_PATH_BYTES];
            let recorded = write_path(node, &mut path)
                .and_then(|len| core::str::from_utf8(&path[..len]).ok())
                .and_then(|path| init.set_node_path(path));
            if recorded.is_none() {
                log!(
                    environment,
                    "Driver {}: {name}'s path is longer than {NODE_PATH_BYTES} bytes",
                    image.name()
                );
            }
        }
        if driver.device_tree() {
            // One copy for every such component, each mapping its own key
            // copies read-only; the component unmaps them once it has read
            // the tree (`DriverInit::read_device_tree`).
            let copy =
                *tree_copy.get_or_insert_with(|| environment.device_tree_copy(loader, slots));
            Loader::map_table(
                loader.carve_tables(slots.take(1), 1),
                component.l2,
                DEVICE_TREE_VA,
            );
            for page in 0..copy.pages {
                let frame = self_table
                    .copy_derive(
                        loader.key(copy.first + page, copy.incarnation),
                        loader.self_table,
                        slots.take(1),
                        Rights(Rights::READ),
                    )
                    .unwrap_or_else(|error| {
                        panic!("device tree Frame copy failed: {:?}", error.code())
                    });
                FrameKey::from_key(frame)
                    .map(
                        component.address_space_key,
                        DEVICE_TREE_VA + u64::from(page) * PAGE,
                        Rights(Rights::READ),
                        libobject::FrameAttribute::Default,
                    )
                    .unwrap_or_else(|error| {
                        panic!("device tree Frame.Map failed: {:?}", error.code())
                    });
                // The moved key keeps the mapping, for the component to unmap.
                let local = move_to(self_table, &component, frame, local_slot());
                if page == 0 {
                    init.device_tree_key = local.to_wire();
                }
            }
            init.device_tree_len = copy.len;
        }
        init.region_count = instance.region_count as u64;
        init.regions = instance.regions;
        for (record, &page) in init.pages.iter_mut().zip(instance.pages()) {
            *record = if environment.kernel_owned(page) {
                // Only a `shares-kernel-page` driver gets here: no device
                // Untyped covers the page, so the environment mints the Frame.
                log!(
                    environment,
                    "Driver {}: {name} receives the kernel-owned page {page:#x}",
                    image.name()
                );
                DevicePage {
                    paddr: page,
                    key: environment
                        .kernel_page_frame(&component, page, local_slot())
                        .to_wire(),
                    kind: PAGE_FRAME,
                }
            } else if instances_touching(page) > 1 {
                let frame = match shared.iter().flatten().find(|(known, _)| *known == page) {
                    Some(&(_, frame)) => frame,
                    None => {
                        let page_untyped = memory.take_page(page, loader.self_table, slots);
                        let frame = UntypedKey::from_key(page_untyped)
                            .retype(
                                ObjectType::FRAME,
                                PAGE_BITS,
                                0,
                                1,
                                loader.self_table,
                                slots.take(1),
                                Rights::all(),
                            )
                            .unwrap_or_else(|error| {
                                panic!("shared device Frame failed: {:?}", error.code())
                            });
                        *shared
                            .iter_mut()
                            .find(|entry| entry.is_none())
                            .expect("shared slots") = Some((page, frame));
                        frame
                    }
                };
                let copy = self_table
                    .copy_derive(
                        frame,
                        &driver_table,
                        local_slot(),
                        Rights(Rights::READ | Rights::WRITE),
                    )
                    .unwrap_or_else(|error| panic!("device Frame copy failed: {:?}", error.code()));
                DevicePage {
                    paddr: page,
                    key: copy.to_wire(),
                    kind: PAGE_FRAME,
                }
            } else {
                let page_untyped = memory.take_page(page, loader.self_table, slots);
                DevicePage {
                    paddr: page,
                    key: move_to(self_table, &component, page_untyped, local_slot()).to_wire(),
                    kind: PAGE_UNTYPED,
                }
            };
        }
        init.page_count = instance.pages().len() as u64;

        // ── Memory, Time and Thread ─────────────────────────────────────
        let ram = untyped
            .retype(
                ObjectType::UNTYPED,
                driver.memory_bits(),
                0,
                1,
                loader.self_table,
                slots.take(1),
                Rights::all(),
            )
            .unwrap_or_else(|error| panic!("driver memory Retype failed: {:?}", error.code()));
        let (memory_paddr, _size) = UntypedKey::from_key(ram)
            .get_extent()
            .unwrap_or_else(|error| panic!("Untyped.GetExtent failed: {:?}", error.code()));
        init.memory_paddr = memory_paddr;
        init.memory_bus = instance
            .node
            .as_ref()
            .and_then(|node| dma_address(node, memory_paddr, 1 << driver.memory_bits()))
            .unwrap_or(NO_BUS_ADDRESS);
        init.memory = move_to(self_table, &component, ram, local_slot()).to_wire();
        init.memory_size = 1 << driver.memory_bits();
        if driver.extra() == Extra::VideoMemory {
            // The blocks move to the first instance that asks for them.
            for block in environment.video_untypeds().take_while(|_| !video_given) {
                let index = usize::try_from(init.video_count).unwrap_or(MAX_VIDEO_BLOCKS);
                assert!(index < MAX_VIDEO_BLOCKS, "too many video memory blocks");
                init.video[index] = DeviceBlock {
                    key: move_to(self_table, &component, block.key, local_slot()).to_wire(),
                    base: block.base,
                    size_bits: u64::from(block.size_bits),
                };
                init.video_count += 1;
            }
            video_given |= init.video_count != 0;
        }
        // ── A PCI host bridge: its windows and the memory behind them ──
        if let (Extra::PciHost, Some(node)) = (driver.extra(), instance.node.as_ref()) {
            init.pci = pci_host_record(environment.tree(), node, &instance.pci);
            let windows = init.pci.windows;
            for window in &windows[..init.pci.windows().len()] {
                let end = (window.cpu + window.size).next_multiple_of(PAGE);
                let mut pieces = [Piece {
                    key: RawKey::from_wire(0),
                    base: 0,
                    size_bits: 0,
                    used: 0,
                }; MAX_WINDOW_BLOCKS];
                let room = MAX_WINDOW_BLOCKS - init.pci.blocks().len();
                let taken = memory.take_within(window.cpu, end, &mut pieces[..room]);
                for piece in &pieces[..taken] {
                    let index = init.pci.blocks().len();
                    init.pci.blocks[index] = DeviceBlock {
                        key: move_to(self_table, &component, piece.key, local_slot()).to_wire(),
                        base: piece.base,
                        size_bits: u64::from(piece.size_bits),
                    };
                    init.pci.block_count += 1;
                }
            }
        }
        // An object, or for `ObjectType::TIME` a Time of core `core` woven
        // from that core's root Time with the driver's budget (SCHEDULING-46):
        // a Thread's Time is a plain one.
        let mut retype_on = |kind: ObjectType, core: usize| {
            let slot = slots.take(1);
            if kind == ObjectType::TIME {
                let root_time = keys.core_roots[core].map_or(keys.boot_time, |root| root.time);
                return TimeKey::from_key(root_time)
                    .split(
                        &untyped,
                        loader.self_table,
                        slot,
                        driver.budget_ns(),
                        THREAD_TIME_RIGHTS,
                    )
                    .unwrap_or_else(|error| {
                        panic!("driver Time.Split failed: {:?}", error.code())
                    });
            }
            untyped
                .retype(kind, 0, 0, 1, loader.self_table, slot, Rights::all())
                .unwrap_or_else(|error| panic!("driver {kind:?} Retype failed: {:?}", error.code()))
        };
        // A Thread on a Time of its own, starting at `entry` on `stack_top`,
        // on the root Scheduler of the core its `cores` (a `CoreSet` mask)
        // place it on (SMP-35); the root dispatcher's first Thread is the boot
        // core's. The Thread and the Time.
        let mut configure_thread = |entry: u64, stack_top: u64, cores: u64| {
            let core = if root_dispatcher == Some(number) {
                boot_core
            } else {
                log_dropped_cores(environment, driver.name(), cores, online);
                placement(cores, online, boot_core).0
            };
            let thread = retype_on(ObjectType::THREAD, core);
            let time = retype_on(ObjectType::TIME, core);
            let scheduler =
                keys.core_roots[core].map_or(keys.root_scheduler, |root| root.scheduler);
            SchedulerKey::from_key(scheduler)
                .configure_thread(
                    thread,
                    component.address_space_key,
                    ThreadStart {
                        entry,
                        stack_pointer: stack_top,
                        // The root dispatcher's first Thread runs the
                        // boot core's Scheduler, and learns which from x0.
                        argument: if root_dispatcher == Some(number) {
                            boot_core as u64
                        } else {
                            INIT_VA
                        },
                    },
                    time,
                )
                .unwrap_or_else(|error| {
                    panic!("driver ConfigureThread failed: {:?}", error.code())
                });
            (thread, time)
        };
        let (thread, time) = configure_thread(
            image.entry().expect("a driver has an entry"),
            stack.top,
            driver.cores(),
        );
        let mut threads = [None; 1 + MAX_FURTHER_THREADS];
        threads[0] = Some((thread, time));
        for ((record, declared), span) in threads[1..]
            .iter_mut()
            .zip(driver.threads())
            .zip(&thread_stacks[1..])
        {
            *record = Some(configure_thread(declared.entry, span.top, declared.cores));
        }
        let notification = retype_on(ObjectType::NOTIFICATION, boot_core);
        let event_count = retype_on(ObjectType::EVENT_COUNT, boot_core);
        init.time = copy_to(
            self_table,
            &component,
            time,
            local_slot(),
            THREAD_TIME_RIGHTS,
        )
        .to_wire();
        // The loader keeps its key, for the component loader to say that it
        // added clients (COMPONENTS-64).
        init.event_count = copy_to(
            self_table,
            &component,
            event_count,
            local_slot(),
            Rights::all(),
        )
        .to_wire();
        // The console the component's panic handler prints on.
        #[cfg(debug_kernel)]
        {
            init.debug_console = copy_to(
                self_table,
                &component,
                keys.debug_console,
                KeySlot::DEBUG_CONSOLE.0,
                Rights(Rights::WRITE),
            )
            .to_wire();
        }

        // ── Interrupts ──────────────────────────────────────────────────
        let tree = environment.tree();
        let mut interrupt_count = 0;
        // A PCI host bridge that serves its own MSIs raises them on the line
        // its `interrupt-names` calls `msi`.
        let own_msi = instance
            .node
            .as_ref()
            .filter(|_| driver.extra() == Extra::PciHost && init.pci.msi.kind == MSI_OWN)
            .and_then(|node| interrupt_named(tree, node, "msi"));
        // A line the node lists more than once (channels sharing it) is
        // issued once, at its first position.
        for interrupt in instance
            .node
            .iter()
            .flat_map(|node| distinct_interrupts(tree, node))
            .take(MAX_INTERRUPTS)
        {
            let Some(controller) = environment.interrupt_controller(interrupt.controller) else {
                log!(
                    environment,
                    "Driver {}: {name} has an interrupt on a controller the kernel does not drive",
                    image.name()
                );
                continue;
            };
            if interrupt.cells().len() > MAX_ISSUE_CELLS.min(MAX_INTERRUPT_CELLS) {
                continue;
            }
            let issued = match irq_control.issue(
                loader.self_table,
                slots.take(1),
                controller,
                interrupt.cells(),
            ) {
                Ok(issued) => issued,
                // Another node's driver holds the line already.
                Err(CapError::IrqLineActive { line }) => {
                    log!(
                        environment,
                        "Driver {}: {name}'s interrupt line {line} is taken, skipped",
                        image.name()
                    );
                    continue;
                }
                Err(error) => panic!("driver IRQControl.Issue failed: {:?}", error.code()),
            };
            let bits = 1_u64 << interrupt_count;
            let badged = self_table
                .copy_derive_badged(notification, self_table, slots.take(1), Rights::all(), bits)
                .unwrap_or_else(|error| {
                    panic!(
                        "interrupt Notification CopyDerive failed: {:?}",
                        error.code()
                    )
                });
            IrqHandlerKey::from_key(issued.handler)
                .set_notification(badged, thread)
                .unwrap_or_else(|error| {
                    panic!("driver SetNotification failed: {:?}", error.code())
                });
            KeyTableKey::from_key(self_table.raw())
                .delete(badged)
                .unwrap_or_else(|error| panic!("loader-table Delete failed: {:?}", error.code()));
            init.interrupts[interrupt_count] = Interrupt {
                handler: move_to(self_table, &component, issued.handler, local_slot()).to_wire(),
                bits,
                line: u64::from(issued.line),
            };
            if Some(interrupt) == own_msi && init.pci.msi.interrupt == NONE_INDEX {
                init.pci.msi.interrupt = interrupt_count as u64;
            }
            interrupt_count += 1;
        }
        init.interrupt_count = interrupt_count as u64;

        // ── A fixed clock's rate ─────────────────────────────────────────
        init.clock_hz = instance
            .node
            .as_ref()
            .and_then(|node| fixed_clock_rate(tree, node))
            .map_or(0, u64::from);
        // ── A PrimeCell's stated peripheral ID ──────────────────────────
        init.primecell_id = instance
            .node
            .as_ref()
            .and_then(primecell_periphid)
            .map_or(0, u64::from);
        // Kickstart keeps its own key, to derive the MSI key a PCI host
        // bridge driver receives for it (`record_pci_child`).
        init.notification = copy_to(
            self_table,
            &component,
            notification,
            local_slot(),
            Rights::all(),
        )
        .to_wire();
        environment.write(init_page, 0, init);
        prepared[number] = Some(Prepared {
            instance,
            component,
            stacks: Some(stacks),
            export_pool: None,
            init_page,
            threads,
            event_count,
            next_slot,
            notification,
            interrupt_count,
        });
    }
    let prepared = &mut prepared[..count];

    // ── Imports ─────────────────────────────────────────────────────────
    let tree = environment.tree();
    // For each pair, the area of the interface it last wired, by the
    // interface's type code: the functions of one interface are consecutive
    // imports and share it, and the next interface gets an area of its own
    // (COMPONENTS-55). Then the next free address of the window the areas
    // share, and which instances already have its page table installed.
    #[expect(
        clippy::large_stack_arrays,
        reason = "48 KiB, once at boot, on the 512 KiB EL1 boot stack"
    )]
    let mut call_areas = [[None::<(u64, PairArea)>; MAX_DRIVER_INSTANCES]; MAX_DRIVER_INSTANCES];
    // A slot of Kickstart's own table to make an import key in before it is
    // badged into the client's table.
    let scratch_slot = slots.take(1);
    // The placement window of each pair with a function lending a key: slots
    // of the exporter's table reserved for the keys the client lends it.
    let mut call_windows = [[None::<PlacementWindow>; MAX_DRIVER_INSTANCES]; MAX_DRIVER_INSTANCES];
    let mut data_cursor = handed.map_or(DATA_WINDOW_VA, |handed| handed.data_cursor);
    let mut window_installed = [false; MAX_DRIVER_INSTANCES];
    window_installed[..running].fill(true);
    // Which (child, host bridge driver) pairs are in the bridge's record.
    let mut pci_children = [[false; MAX_DRIVER_INSTANCES]; MAX_DRIVER_INSTANCES];
    for client in running..count {
        let Some(client_instance) = prepared[client].as_ref().map(|ready| ready.instance) else {
            continue;
        };
        let client_image = client_instance.driver;
        let client_name = client_instance.name();
        // Imports of one interface are consecutive: report a missing link once.
        let mut unlinked: Option<&str> = None;
        for import in client_image.imports() {
            // The exporters to link the function to: the one its providers
            // find, or with `via every` each loaded instance exporting the
            // interface, in load order.
            let mut exporters = [0_usize; MAX_EVERY_EXPORTERS];
            let mut providers = import.providers();
            let every = match (providers.next(), providers.next()) {
                (Some(Provider::Every(max)), None) => Some(max),
                _ => None,
            };
            let found = if let Some(max) = every {
                let (found, beyond) =
                    every_exporter(instances, client, &import, max, &mut exporters);
                if unlinked != Some(import.interface()) && (found == 0 || beyond > 0) {
                    unlinked = Some(import.interface());
                    log!(
                        environment,
                        "Driver {}: {client_name} links {found} of {} instances exporting {} through `{}`",
                        client_image.name(),
                        found + beyond,
                        import.interface(),
                        Provided(import)
                    );
                }
                found
            } else {
                exporters[0] = match single_exporter(tree, instances, client_instance, &import) {
                    Ok(Some(exporter)) => exporter,
                    Ok(None) => {
                        if unlinked == Some(import.interface()) {
                            continue;
                        }
                        unlinked = Some(import.interface());
                        log!(
                            environment,
                            "Driver {}: {client_name} links no instance exporting {} through `{}`",
                            client_image.name(),
                            import.interface(),
                            Provided(import)
                        );
                        continue;
                    }
                    Err(count) => {
                        // Not granted: the client's call reports it, and naming a
                        // different provider in the manifest is the fix.
                        log!(
                            environment,
                            "Driver {}: {client_name} imports {} through `{}`, which {count} loaded instances export",
                            client_image.name(),
                            import.interface(),
                            Provided(import)
                        );
                        continue;
                    }
                };
                1
            };
            for &exporter in &exporters[..found] {
                let export_pool = export_pool(
                    environment,
                    loader,
                    prepared[exporter].as_mut().expect("a loaded exporter"),
                    slots,
                );
                let area = if import.data_bytes() == 0 && !import.has_channel() {
                    None
                } else if let Some((_, area)) = call_areas[client][exporter]
                    .filter(|&(type_code, _)| type_code == import.type_code())
                {
                    Some(area)
                } else {
                    // The data area first, then the io-channel: its control pages
                    // (the queues) and data pages (COMPONENTS-55).
                    let channel_bytes =
                        (import.channel_control_pages() + import.channel_pages()) * PAGE;
                    let bytes = import.data_bytes() + channel_bytes;
                    let base = data_cursor;
                    // An area with no memory (a channel without queues and no data
                    // area, COMPONENTS-57) still takes a page of addresses, left
                    // unmapped, so its base stays unique as its key's badge.
                    data_cursor += bytes.max(PAGE);
                    assert!(
                        data_cursor <= DATA_WINDOW_VA + DATA_WINDOW_BYTES,
                        "the data window is full"
                    );
                    let channel_base = if import.has_channel() {
                        base + import.data_bytes()
                    } else {
                        0
                    };
                    // A channel gets an EventCount the exporter advances after
                    // completing packets and the client waits on: one key for
                    // each, narrowed to what it does.
                    let (exporter_event, client_event) = if import.has_channel() {
                        let event = loader
                            .untyped
                            .retype(
                                ObjectType::EVENT_COUNT,
                                0,
                                0,
                                1,
                                loader.self_table,
                                slots.take(1),
                                Rights::all(),
                            )
                            .unwrap_or_else(|error| {
                                panic!("channel EventCount Retype failed: {:?}", error.code())
                            });
                        let mut place = |index: usize, rights: u8| {
                            let ready = prepared[index].as_mut().expect("a loaded instance");
                            let slot = ready.next_slot;
                            ready.next_slot += 1;
                            copy_to(self_table, &ready.component, event, slot, Rights(rights))
                                .to_wire()
                        };
                        (place(exporter, Rights::SEND), place(client, Rights::RECV))
                    } else {
                        (0, 0)
                    };
                    let calling = prepared[client].as_ref().expect("a loaded client");
                    let exporting = prepared[exporter].as_ref().expect("a loaded exporter");
                    for (index, component) in [
                        (exporter, &exporting.component),
                        (client, &calling.component),
                    ] {
                        if !window_installed[index] {
                            Loader::map_table(
                                loader.carve_tables(slots.take(1), 1),
                                component.l2,
                                DATA_WINDOW_VA,
                            );
                            window_installed[index] = true;
                        }
                    }
                    if bytes > 0 {
                        share_data_area(
                            loader,
                            self_table,
                            slots,
                            base,
                            bytes,
                            [&exporting.component, &calling.component],
                        );
                    }
                    environment.update(exporting.init_page, |init: &mut DriverInit| {
                        let index = usize::try_from(init.area_count).unwrap_or(MAX_AREAS);
                        let record = init.areas.get_mut(index).unwrap_or_else(|| {
                            panic!(
                                "driver {} serves more than {MAX_AREAS} data areas",
                                exporting.instance.driver.name()
                            )
                        });
                        *record = ExportedArea {
                            base,
                            len: import.data_bytes(),
                            channel_base,
                            channel_event: exporter_event,
                            type_code: import.type_code(),
                        };
                        // A running exporter may read the count at any time:
                        // the record is complete before it (COMPONENTS-64).
                        // SAFETY: an aligned `u64` of the init record, which
                        // only this loader writes.
                        unsafe { AtomicU64::from_ptr(&raw mut init.area_count) }
                            .fetch_add(1, Ordering::Release);
                    });
                    if exporter < running {
                        EventCountKey::from_key(exporting.event_count)
                            .advance(1)
                            .unwrap_or_else(|error| {
                                panic!("EventCount.Advance failed: {:?}", error.code())
                            });
                    }
                    let pair = PairArea {
                        base,
                        data_bytes: import.data_bytes(),
                        channel_base,
                        channel_event: client_event,
                    };
                    call_areas[client][exporter] = Some((import.type_code(), pair));
                    Some(pair)
                };
                // A function that lends a key gets its pair's window: reserved once,
                // never reused, so a lent key never lands on another of the
                // exporter's keys. A function that lends nothing accepts no key.
                let window = import
                    .lends()
                    .then(|| match call_windows[client][exporter] {
                        Some(window) => window,
                        None => {
                            let slots = u32::try_from(import.placement_slots())
                                .ok()
                                .filter(|&slots| slots > 0)
                                .unwrap_or_else(|| {
                                    panic!(
                                        "`{}` lends a key without a placement window",
                                        import.export()
                                    )
                                });
                            let exporting = prepared[exporter].as_mut().expect("a loaded exporter");
                            let window = PlacementWindow::new(exporting.next_slot, slots);
                            exporting.next_slot += slots;
                            call_windows[client][exporter] = Some(window);
                            window
                        }
                    });
                let PairArea {
                    base: area_base,
                    data_bytes: area_len,
                    channel_base,
                    channel_event,
                } = area.unwrap_or_default();
                let exporting = prepared[exporter].as_ref().expect("a loaded exporter");
                let exporter_space =
                    AddressSpaceKey::from_key(exporting.component.address_space_key);
                let entry = exporting
                    .instance
                    .driver
                    .export(import.export())
                    .unwrap_or_else(|| {
                        panic!(
                            "{} exports no `{}`",
                            exporting.instance.driver.name(),
                            import.export()
                        )
                    });
                // The key the client holds carries the identity of its pair as its
                // badge (the base of the memory it shares with the exporter for
                // this interface, which is nonzero, COMPONENTS-55), so
                // the exporter knows its caller from the key and not from where the
                // call runs. An interface that says `badged by node;` (gpio_v1)
                // badges the key with the client's node instead (`NodeBadge`):
                // the exporter reads what the node names itself (COMPONENTS-44),
                // and a client without a node names nothing. A pair without
                // shared memory or a node badge gets an unbadged key. The badge
                // is set by deriving from a key Kickstart makes first in its own
                // table; the client gets `CALL` only, and a badged key cannot be
                // badged again whatever its rights.
                let badge = if import.node_badged() {
                    NodeBadge::badge(
                        client_instance
                            .node
                            .as_ref()
                            .and_then(|node| tree.offset(node)),
                    )
                } else if area_base != 0
                    && client_instance.driver.layout()
                    && import.interface() == SURFACE_INTERFACE
                {
                    // A client with `layout #true` may arrange the
                    // compositor's outputs: its compositor_v1 keys say so.
                    area_base | LAYOUT_BADGE
                } else {
                    area_base
                };
                let calling = prepared[client].as_mut().expect("a loaded client");
                let slot = calling.next_slot;
                calling.next_slot += 1;
                let client_table = calling.component.table();
                let created = exporter_space
                    .create_invocation_with_window(
                        entry,
                        if badge == 0 {
                            &client_table
                        } else {
                            self_table
                        },
                        KeySlot(if badge == 0 { slot } else { scratch_slot }),
                        export_pool,
                        window.unwrap_or(PlacementWindow::NONE),
                    )
                    .unwrap_or_else(|error| {
                        panic!(
                            "CreateInvocation `{}` failed: {:?}",
                            import.export(),
                            error.code()
                        )
                    });
                let invocation = if badge == 0 {
                    created
                } else {
                    let badged = self_table
                        .copy_derive_badged(
                            created,
                            &calling.component.table(),
                            slot,
                            Rights(Rights::CALL),
                            badge,
                        )
                        .unwrap_or_else(|error| {
                            panic!(
                                "badging the import `{}` failed: {:?}",
                                import.export(),
                                error.code()
                            )
                        });
                    KeyTableKey::from_key(self_table.raw())
                        .delete(created)
                        .unwrap_or_else(|error| {
                            panic!("deleting the unbadged import failed: {:?}", error.code())
                        });
                    badged
                };
                environment.update(calling.init_page, |init: &mut DriverInit| {
                    let index = usize::try_from(init.import_count).unwrap_or(MAX_IMPORTS);
                    let record = init.imports.get_mut(index).unwrap_or_else(|| {
                        panic!(
                            "driver {} imports more than {MAX_IMPORTS} functions",
                            client_image.name()
                        )
                    });
                    *record = ImportRecord {
                        type_code: import.type_code(),
                        function: import.function(),
                        invocation: invocation.to_wire(),
                        area_base,
                        area_len,
                        channel_base,
                        channel_event,
                    };
                    init.import_count += 1;
                });
                if import.interface() == PCI_INTERFACE && !pci_children[client][exporter] {
                    pci_children[client][exporter] = true;
                    record_pci_child(
                        environment,
                        self_table,
                        prepared,
                        client,
                        exporter,
                        area_base,
                    );
                }
            }
        }
    }

    // Any exporter may get clients from the component loader, once its stacks
    // and its second-level table are out of reach (COMPONENTS-64).
    if component_loader.is_some() {
        for (ready, installed) in prepared.iter_mut().flatten().zip(&mut window_installed) {
            if ready.instance.driver.interfaces().next().is_none() {
                continue;
            }
            export_pool(environment, loader, ready, slots);
            if !*installed {
                Loader::map_table(
                    loader.carve_tables(slots.take(1), 1),
                    ready.component.l2,
                    DATA_WINDOW_VA,
                );
                *installed = true;
            }
        }
    }

    // A component that imports `fb_v1` or `display_v1` maps the framebuffer's
    // Frames itself:
    // it gets its second-level page table and spare last-level tables for the
    // spans that end up holding 4 KiB Frames. A component that imports
    // `compositor_v1` maps surfaces made of 2 MiB Frames, which need the
    // second-level table only.
    for ready in prepared.iter_mut().skip(running).flatten() {
        let image = ready.instance.driver;
        let imports_interface =
            |name: &str| image.imports().any(|import| import.interface() == name);
        let maps_framebuffer = FB_INTERFACES.into_iter().any(imports_interface);
        if !maps_framebuffer && !imports_interface(SURFACE_INTERFACE) {
            continue;
        }
        let mut window = MapWindow {
            l2: 0,
            tables: [0; FB_WINDOW_SPANS],
        };
        if maps_framebuffer {
            let first = slots.take(FB_WINDOW_TABLES);
            let tables = loader.carve_tables(first, FB_WINDOW_TABLES);
            for (index, table) in window.tables.iter_mut().enumerate() {
                let key = loader.key(
                    first + u32::try_from(index).unwrap_or(0),
                    tables.incarnation(),
                );
                *table = move_to(self_table, &ready.component, key, ready.next_slot).to_wire();
                ready.next_slot += 1;
            }
        }
        // The loader no longer needs the component's second-level table.
        window.l2 = move_to(
            self_table,
            &ready.component,
            ready.component.l2,
            ready.next_slot,
        )
        .to_wire();
        ready.next_slot += 1;
        environment.update(ready.init_page, |init: &mut DriverInit| {
            init.map_window = window;
        });
    }

    // ── Start ───────────────────────────────────────────────────────────
    let mut started = 0;
    // The Threads the root dispatcher dispatches, and the dispatcher itself.
    let mut managed = [None; MAX_MANAGED_THREADS];
    let mut managed_count = 0;
    let mut dispatcher = None;
    // The root dispatcher that runs already, which adopts each Thread.
    let adopting = root_dispatcher
        .filter(|&number| number < running)
        .and_then(|number| prepared[number].as_ref())
        .map(|ready| ready.component);
    let adopted_before = handed.map_or(0, |handed| handed.managed_count);
    for (number, ready) in prepared.iter_mut().enumerate().skip(running) {
        let Some(ready) = ready else { continue };
        let instance = ready.instance;
        let name = instance.name();
        let first_free_slot = ready.next_slot;
        let init = environment.update(ready.init_page, |init: &mut DriverInit| {
            init.first_free_slot = u64::from(first_free_slot);
            *init
        });
        log!(
            environment,
            "Driver {} for {name}: {} register pages, {} interrupts, {} imports",
            instance.driver.name(),
            init.page_count,
            init.interrupt_count,
            init.import_count
        );
        if root_dispatcher == Some(number) {
            // Bound to the Scheduler once every other Thread is known. It
            // is infrastructure, not a driver: the caller's hook never sees it.
            dispatcher = Some(number);
            started += 1;
            continue;
        }
        before_start(&Loaded {
            driver: instance.driver,
            node: name,
            component: &ready.component,
            thread: ready.first_thread(),
            init: &init,
            first_free_slot,
            init_page: ready.init_page,
        });
        // Each Thread as it declares, or its manifest entry says: the first
        // with `entry_priority!` and `entry_cores!`, the further ones with
        // `driver_threads!`. It starts on the root Scheduler of the core it
        // was configured on.
        let declarations = core::iter::once((instance.driver.priority(), instance.driver.cores()))
            .chain(
                instance
                    .driver
                    .threads()
                    .map(|declared| (declared.priority, declared.cores)),
            );
        for ((thread, time), (priority, cores)) in
            ready.threads.into_iter().flatten().zip(declarations)
        {
            let (core, cores) = placement(cores, online, boot_core);
            assert!(
                managed_count < MAX_MANAGED_THREADS,
                "more than {MAX_MANAGED_THREADS} driver Threads for the root dispatcher"
            );
            if let Some(adopting) = &adopting {
                // The dispatcher has the Thread before it can run
                // (COMPONENTS-63).
                let index = u32::try_from(adopted_before).unwrap_or(u32::MAX)
                    + u32::try_from(managed_count).unwrap_or(u32::MAX);
                assert!(
                    (index as usize) < MAX_MANAGED_THREADS,
                    "more than {MAX_MANAGED_THREADS} Threads for the root dispatcher"
                );
                let thread_slot = FIRST_THREAD_KEY_SLOT + 1 + index;
                let time_slot = FIRST_TIME_KEY_SLOT + 1 + index;
                copy_to(self_table, adopting, thread, thread_slot, Rights::all());
                copy_to(self_table, adopting, time, time_slot, THREAD_TIME_RIGHTS);
                environment.adopt_thread(thread_slot, time_slot, Priority(priority), core, cores);
            }
            // The component loader starts once it was handed everything.
            if component_loader != Some(number) {
                start_thread(environment, keys, thread, core);
            }
            managed[managed_count] = Some(ManagedThread {
                thread,
                time: Some(time),
                priority: Priority(priority),
                core,
                cores,
            });
            managed_count += 1;
        }
        started += 1;
    }
    if let Some(number) = dispatcher {
        // The boot Thread is a Thread of the root Scheduler too: it is
        // dispatched like the others. (It usually parks for good; a test
        // kernel's boot Thread goes on running the test.)
        if managed_count < MAX_MANAGED_THREADS && environment.join_boot_thread() {
            // It runs with no Time, and a move needs one: it stays on the
            // boot core (SMP-37).
            managed[managed_count] = Some(ManagedThread {
                thread: keys.boot_thread,
                time: None,
                priority: Priority::NORMAL,
                core: boot_core,
                cores: CoreSet::of(&[u32::try_from(boot_core).expect("a few cores")]),
            });
            managed_count += 1;
        }
        let ready = prepared[number].as_mut().expect("a loaded dispatcher");
        bind_root_dispatcher(
            environment,
            loader,
            keys,
            slots,
            ready,
            &managed[..managed_count],
        );
    }
    if let Some(number) = component_loader {
        assert!(
            dispatcher.is_some(),
            "a component loader needs a root dispatcher, which adopts the Threads it starts"
        );
        hand_over(
            environment,
            loader,
            keys,
            slots,
            prepared,
            number,
            &Unused {
                memory,
                video_given,
                data_cursor,
                managed_count,
            },
        );
        for managed in managed.iter().flatten() {
            let ready = prepared[number].as_ref().expect("the component loader");
            if ready
                .threads
                .iter()
                .flatten()
                .any(|(thread, _)| *thread == managed.thread)
            {
                start_thread(environment, keys, managed.thread, managed.core);
            }
        }
    }
    started
}

/// Start the configured `thread` on the root Scheduler of `core`.
fn start_thread(environment: &impl Environment, keys: &Authority<'_>, thread: RawKey, core: usize) {
    let scheduler = keys.core_roots[core].map_or(keys.root_scheduler, |root| root.scheduler);
    SchedulerKey::from_key(scheduler)
        .start_thread(thread)
        .unwrap_or_else(|error| panic!("driver StartThread failed: {:?}", error.code()));
    // The address the nucleus names the Thread by on the board.
    if let Some(address) = environment.thread_address(thread) {
        log!(environment, "  thread {address:#x} on core {core}");
    }
}

/// What [`load`] left for the component loader.
struct Unused {
    memory: DeviceMemory,
    /// Whether the `VideoCore` memory went to a driver
    video_given: bool,
    /// The first free address of the data window
    data_cursor: u64,
    /// How many Threads the root dispatcher manages
    managed_count: usize,
}

/// Hand the component loader, the instance `number` of `prepared`, everything
/// left to load with (COMPONENTS-65): the records of this loader's own archive
/// and the `boot.archive` it has, mapped read-only, a record of every instance, what
/// is `unused`, and the keys of `keys`, the Untyped last, since nothing can be
/// made after it.
fn hand_over(
    environment: &impl Environment,
    loader: &Loader<'_>,
    keys: &Authority<'_>,
    slots: &mut SlotCursor,
    prepared: &[Option<Prepared<'_>>],
    number: usize,
    unused: &Unused,
) {
    let self_table = loader.self_table;
    let ready = prepared[number].as_ref().expect("the component loader");
    let component = &ready.component;
    let mut next_slot = ready.next_slot;
    let mut local_slot = || {
        let slot = next_slot;
        next_slot += 1;
        slot
    };
    let copy = |key: RawKey, slot: u32, rights: Rights| {
        copy_to(self_table, component, key, slot, rights).to_wire()
    };
    let give = |key: RawKey, slot: u32| move_to(self_table, component, key, slot).to_wire();

    let mut handoff = Handoff::EMPTY;
    environment.describe_kernel(&mut handoff);
    handoff.boot_core = environment.boot_core() as u64;
    handoff.data_cursor = unused.data_cursor;
    handoff.managed_count = unused.managed_count as u64;

    // ── The archives ────────────────────────────────────────────────────
    let mut window = |vaddr: u64, archive: &[u8], guard: u32| {
        loader.archive_window(
            &ArchiveWindow {
                address_space: component.address_space_key,
                l2: component.l2,
                vaddr,
                pages: u32::try_from((archive.len() as u64).div_ceil(PAGE))
                    .expect("an archive in RAM"),
                rights: Rights(Rights::READ),
                guard,
            },
            slots,
            |index, slot| environment.archive_page(archive, index, slot),
        )
    };
    // Only the records: the component loader maps pages of its own from this
    // archive, and an AddressSpace maps a page once.
    let own_archive =
        archive::Archive::open(environment.own_archive()).expect("the archive opened at boot");
    let records = own_archive.record_pages();
    assert!(
        records.len() as u64 <= EARLY_ARCHIVE_SPAN,
        "the image's archive has more records than the component loader's window holds"
    );
    window(EARLY_ARCHIVE_VA, records, EARLY_ARCHIVE_GUARD);
    handoff.early_archive_bytes = records.len() as u64;
    let boot_archive = environment.boot_archive();
    assert!(
        boot_archive.len() as u64 <= BOOT_ARCHIVE_SPAN,
        "boot.archive is larger than the component loader's window"
    );
    if !boot_archive.is_empty() {
        let table = window(BOOT_ARCHIVE_VA, boot_archive, BOOT_ARCHIVE_GUARD);
        handoff.boot_archive_bytes = boot_archive.len() as u64;
        handoff.boot_archive_table = copy(table.key, local_slot(), Rights::all());
    }

    // ── The instances ───────────────────────────────────────────────────
    for (record, other) in handoff.instances.iter_mut().zip(prepared.iter().flatten()) {
        let instance = other.instance;
        record.compatible_index = instance.compatible_index as u64;
        record.component = own_archive
            .components()
            .position(|component| component.name() == instance.driver.name())
            .expect("an instance of this loader's own archive") as u64;
        if let Some(node) = instance.node.as_ref() {
            write_path(node, &mut record.node_path).unwrap_or_else(|| {
                panic!(
                    "{}'s path is longer than {NODE_PATH_BYTES} bytes",
                    instance.name()
                )
            });
        }
        record.address_space = copy(
            other.component.address_space_key,
            local_slot(),
            Rights::all(),
        );
        record.table = copy(other.component.table_key, local_slot(), Rights::all());
        for page in 0..INIT_PAGES {
            let frame = loader.key(other.init_page.first + page, other.init_page.incarnation);
            let local = copy(frame, local_slot(), Rights(Rights::READ | Rights::WRITE));
            if page == 0 {
                record.init_pages = local;
            }
        }
        record.event_count = copy(other.event_count, local_slot(), Rights::all());
        record.export_pool = other.export_pool.map_or(0, StackPoolHandle::to_wire);
        handoff.instance_count += 1;
    }

    // ── The cores and the devices ───────────────────────────────────────
    for (record, root) in handoff.cores.iter_mut().zip(keys.core_roots) {
        if let Some(root) = root {
            *record = CoreRecord {
                time: copy(root.time, local_slot(), ROOT_TIME_RIGHTS),
                scheduler: copy(root.scheduler, local_slot(), Rights::all()),
            };
        }
    }
    let mut device = |piece: Piece| DeviceRecord {
        key: give(piece.key, local_slot()),
        base: piece.base,
        size_bits: u64::from(piece.size_bits),
        used: piece.used,
    };
    for (record, piece) in handoff
        .devices
        .iter_mut()
        .zip(unused.memory.pieces.iter().flatten())
    {
        *record = device(*piece);
        handoff.device_count += 1;
    }
    for (record, piece) in handoff.video.iter_mut().zip(
        environment
            .video_untypeds()
            .take_while(|_| !unused.video_given),
    ) {
        *record = device(piece);
        handoff.video_count += 1;
    }

    // ── What loading draws on ───────────────────────────────────────────
    let pages = u32::try_from((size_of::<Handoff>() as u64).div_ceil(PAGE)).expect("a few pages");
    let area = loader.private_frames(
        component.address_space_key,
        component.l2,
        HANDOFF_VA,
        pages,
        slots,
    );
    handoff.l2 = give(component.l2, local_slot());
    handoff.irq_control = give(keys.irq_control, local_slot());
    handoff.asid_pool = give(loader.asid_pool, local_slot());
    handoff.untyped = give(keys.untyped, local_slot());
    environment.write(area, 0, handoff);
    environment.update(ready.init_page, |init: &mut DriverInit| {
        init.first_free_slot = u64::from(next_slot);
    });
    log!(
        environment,
        "Handed over to {}: {} instances, {} device Untypeds",
        ready.instance.driver.name(),
        handoff.instance_count,
        handoff.device_count
    );
}
