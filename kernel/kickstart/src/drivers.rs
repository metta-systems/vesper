//! Driver matching: one instance of a bundled driver per enabled device tree
//! node that names one of its `compatible` strings, or whose full path its
//! manifest entry names (`nodes`, for a node without `compatible`, such as the
//! Raspberry Pi 4's VL805 behind its PCIe root port).
//!
//! For each instance Kickstart builds a component `AddressSpace`, loads the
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
//! Once every instance is loaded, Kickstart wires their imports: for each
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
//! without a device tree node: one instance of it loads, with no register
//! pages, interrupts or DMA view, and the import chains of its
//! `interfaces/imports.if` start from a `compatible` step. Its further Threads
//! (`driver_threads!`) are declared and started like a driver's.
//!
//! A node whose registers touch a page the kernel keeps is skipped, unless its
//! driver's image list entry says `shares-kernel-page #true`: that driver
//! receives a device Frame minted for the page. A node with a child node is
//! skipped too when its driver serves only leaf nodes
//! (`driver_leaf_nodes_only!`, an SD host controller whose node may hold an
//! SDIO device). Kickstart never calls into a driver.
//!
//! Untypeds, Notifications, Times and `IRQHandler`s are outside the
//! `CopyDerive`/`Move` allowlist, so Kickstart grants them bootstrap-only: it
//! writes the boot-table entry into the driver's table and deletes its own.

use {
    crate::{
        bootstrap::{
            BootState, CoreRoot, device_tree_blob, device_untypeds, interrupt_controllers,
            kernel_owned_device_ranges, video_untypeds,
        },
        device_tree,
        serial::SerialChannelParts,
    },
    libaddress::PhysAddr,
    libcpu::smp::MAX_CPUS,
    libdevice_driver::{
        CoreDispatch, CoreSet, DATA_WINDOW_VA, DEVICE_TREE_VA, DEVICE_WINDOW_VA,
        DISPATCH_CORE_BYTES, DISPATCH_VA, DeviceBlock, DevicePage, DispatchInit, DriverInit,
        ExportedArea, FAULT_HANDLER_EXPORT, FB_WINDOW_SPANS, INIT_PAGES, INIT_VA, Interrupt,
        LAYOUT_BADGE, MAX_AREAS, MAX_DEVICE_PAGES, MAX_DEVICE_TREE_BYTES, MAX_DISPATCHED_THREADS,
        MAX_FURTHER_THREADS, MAX_IMPORTS, MAX_INTERRUPTS, MAX_PCI_CHILDREN, MAX_REGIONS,
        MAX_RESETS, MAX_RESOURCES, MAX_VIDEO_BLOCKS, MAX_WINDOW_BLOCKS, MSI_CONTROLLER, MSI_OWN,
        MapWindow, NO_BUS_ADDRESS, NODE_PATH_BYTES, NONE_INDEX, NodeBadge, PAGE_FRAME,
        PAGE_UNTYPED, PCI_SPACE_IO, PCI_SPACE_MEMORY32, PCI_SPACE_MEMORY64, PciChild, PciHost,
        PciWindow, Priority, RESET_NAME_BYTES, Region, Reset, ResourceRecord, STACK_REGION,
        StackSpan,
    },
    libdevicetree::{
        DevTreeIndex, Node, Tree, dma_address, find_compatible, fixed_clock_rate, has_path,
        interrupts::{MAX_INTERRUPT_CELLS, distinct_interrupts, interrupt_named},
        is_compatible, is_enabled, linked_phandle, node_by_phandle,
        pci::{
            PciRange, PciSpace, host_bridge_of, msi_parent, msi_range, pci_dma_ranges,
            pci_function, pci_ranges, resets,
        },
        phandle, primecell_periphid, reg, regions, write_path,
    },
    libimage::archive::{self, Extra, Import, Kind, Link, Provider},
    libkickstart_loader::{
        builder::Builder,
        component::Component,
        keys::{BOOT_TABLE_GUARD, BOOT_TABLE_SIZE_BITS, SlotCursor, boot_key},
        loader::{StackRegion, update_init, write_init},
    },
    libmeddle_runtime::ImportRecord,
    libobject::{
        CapError, FrameKey, IrqControlKey, IrqHandlerKey, KeySlot, KeyTableKey, ObjectType,
        PlacementWindow, RawKey, Rights, StackPoolHandle, TimeKey, UntypedKey,
        address_space::AddressSpaceKey,
        irq::MAX_ISSUE_CELLS,
        scheduler::{SchedulerKey, ThreadStart},
        thread::ThreadReturnKey,
        time::INFINITE_BUDGET,
    },
    libqemu::semihosting as semi,
    nucleus::{
        api::key_entry::KeyEntry,
        objects::{ArchObjectsImpl, KeyTable, Nucleus, carved::CarvedId},
    },
};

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

/// The `compatible` string of the serial driver a program with `serial #true`
/// is attached to.
const SERIAL_COMPATIBLE: &str = "arm,pl011";

/// Most driver instances one boot loads: the platform's drivers and programs
/// (kernel/kickstart/platform.compdl) and an image's own, with room to grow.
pub const MAX_DRIVER_INSTANCES: usize = 32;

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

/// The boot keys driver loading draws on.
#[derive(Clone, Copy)]
pub struct BootKeys {
    pub self_table: RawKey,
    pub untyped: RawKey,
    pub boot_time: RawKey,
    pub root_scheduler: RawKey,
    /// Each online core's boot Time and root Scheduler, by logical index
    pub core_roots: [Option<CoreRoot>; MAX_CPUS],
    pub irq_control: RawKey,
    pub boot_thread: RawKey,
    /// The debug console grant, which every component gets a `WRITE` copy of
    #[cfg(debug_kernel)]
    pub debug_console: RawKey,
}

impl BootKeys {
    pub fn of(boot: &BootState) -> Self {
        Self {
            self_table: boot.self_table_key,
            untyped: boot.boot_untyped_key,
            boot_time: boot.boot_time_key,
            root_scheduler: boot.root_scheduler_key,
            core_roots: boot.core_roots,
            irq_control: boot.irq_control_key,
            boot_thread: boot.boot_thread_key,
            #[cfg(debug_kernel)]
            debug_console: boot.debug_console_key,
        }
    }
}

/// A loaded driver instance, before its Threads start.
pub struct LoadedDriver<'a> {
    /// The driver or program, from the image's archive
    pub driver: archive::Component<'static>,
    /// The node it drives
    pub node: &'a str,
    pub component: &'a Component,
    /// The driver's first Thread, the one its interrupts wake, in the boot
    /// table
    pub thread: RawKey,
    /// What the driver's init page holds
    pub init: &'a DriverInit,
    /// First slot of the driver's table nothing occupies
    pub first_free_slot: u32,
    /// Physical address of the driver's init page
    #[cfg(test_image)]
    pub init_page: u64,
}

#[cfg(test_image)]
impl LoadedDriver<'_> {
    /// Grant the driver a `SEND` key to the test's report Notification
    /// `notification`, badged `badge`, at the first free slot of its table, and
    /// record it in its init page (`DriverInit::report`), which the driver
    /// signals (`libdevice_driver::report`).
    pub fn grant_report(&self, notification: CarvedId, badge: u64) {
        update_init(self.init_page, |init: &mut DriverInit| {
            let slot = u32::try_from(init.first_free_slot).expect("a slot fits in u32");
            // SAFETY: the driver's retained table; its Threads have not started.
            unsafe { &mut *KeyTable::at_carve(self.component.table_addr) }
                .insert(
                    KeySlot(slot),
                    KeyEntry::new_carved(notification, Rights(Rights::SEND), badge),
                    self.component.guard,
                )
                .unwrap_or_else(|failure| {
                    panic!("report grant failed: {:?}", failure.error.code())
                });
            init.report = libdevice_driver::local_key(init.table, slot).to_wire();
            init.first_free_slot += 1;
        });
    }
}

/// One planned instance: a driver and the node it serves.
#[derive(Clone)]
struct Instance {
    driver: archive::Component<'static>,
    /// Position of the matched string in the driver's `compatible` list
    compatible_index: usize,
    /// The node it serves; none for a program, which has no device
    node: Option<Node<'static, 'static, 'static>>,
    regions: [Region; MAX_REGIONS],
    region_count: usize,
    pages: [u64; MAX_DEVICE_PAGES],
    page_count: usize,
    /// For a PCI host bridge driver: the regions of its MSI controller and
    /// reset controllers, which follow the node's own
    pci: PciLinks,
}

/// Where the registers of a PCI host bridge's linked nodes are among its
/// instance's regions.
#[derive(Clone, Copy)]
struct PciLinks {
    /// The MSI controller's, when it is another node
    msi_region: Option<usize>,
    resets: [Reset; MAX_RESETS],
    reset_count: usize,
}

impl PciLinks {
    const NONE: Self = Self {
        msi_region: None,
        resets: [Reset {
            region: NONE_INDEX,
            id: 0,
            name: [0; RESET_NAME_BYTES],
        }; MAX_RESETS],
        reset_count: 0,
    };
}

impl Instance {
    /// An instance of a program: a driver without a device tree node.
    const fn program(driver: archive::Component<'static>) -> Self {
        Self {
            driver,
            compatible_index: 0,
            node: None,
            regions: [Region { start: 0, size: 0 }; MAX_REGIONS],
            region_count: 0,
            pages: [0; MAX_DEVICE_PAGES],
            page_count: 0,
            pci: PciLinks::NONE,
        }
    }

    /// Add `region` and its pages; its index among the regions (an earlier
    /// one starting at the same address is reused), `None` if it does not fit
    /// the init record.
    fn add_region(&mut self, region: Region) -> Option<usize> {
        if let Some(index) = self.regions[..self.region_count]
            .iter()
            .position(|known| known.start == region.start)
        {
            return Some(index);
        }
        let index = self.region_count;
        *self.regions.get_mut(index)? = region;
        self.region_count += 1;
        let mut page = region.start & !(PAGE - 1);
        while page < region.start + region.size {
            if !self.pages().contains(&page) {
                *self.pages.get_mut(self.page_count)? = page;
                self.page_count += 1;
            }
            page += PAGE;
        }
        Some(index)
    }

    /// The name of the node it serves, for messages.
    fn name(&self) -> &str {
        self.node
            .as_ref()
            .and_then(|node| node.name().ok())
            .unwrap_or("-")
    }

    fn pages(&self) -> &[u64] {
        &self.pages[..self.page_count]
    }
}

/// The physical pages `node`'s registers span, sorted and deduplicated, with
/// its register ranges; `None` if they do not fit the init record. A PCI host
/// bridge driver's instance also spans the first register range of its MSI
/// controller, when that is another node, and of each of its reset
/// controllers.
fn plan_instance(
    tree: &'static DevTreeIndex<'static, 'static>,
    driver: archive::Component<'static>,
    compatible_index: usize,
    node: &Node<'static, 'static, 'static>,
) -> Option<Instance> {
    let mut instance = Instance {
        driver,
        compatible_index,
        node: Some(node.clone()),
        regions: [Region::default(); MAX_REGIONS],
        region_count: 0,
        pages: [0; MAX_DEVICE_PAGES],
        page_count: 0,
        pci: PciLinks::NONE,
    };
    let first_region = |linked: &Node<'_, '_, '_>| {
        regions(linked)
            .find(|region| region.size != 0)
            .map(|region| Region {
                start: region.start,
                size: region.size,
            })
    };
    for region in regions(node) {
        if region.size == 0 {
            continue;
        }
        instance.add_region(Region {
            start: region.start,
            size: region.size,
        })?;
    }
    if driver.extra() == Extra::PciHost {
        if let Some(controller) = msi_parent(tree, node).filter(|parent| !same_node(parent, node)) {
            instance.pci.msi_region = Some(instance.add_region(first_region(&controller)?)?);
        }
        for reset in resets(tree, node).take(MAX_RESETS) {
            let controller = node_by_phandle(tree, reset.controller)?;
            let region = instance.add_region(first_region(&controller)?)?;
            let mut name = [0; RESET_NAME_BYTES];
            let length = reset.name.len().min(RESET_NAME_BYTES);
            name[..length].copy_from_slice(&reset.name.as_bytes()[..length]);
            instance.pci.resets[instance.pci.reset_count] = Reset {
                region: region as u64,
                id: u64::from(reset.id),
                name,
            };
            instance.pci.reset_count += 1;
        }
    }
    instance.pages[..instance.page_count].sort_unstable();
    Some(instance)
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

/// Whether every ancestor of `node` is enabled.
fn ancestors_enabled(node: &Node<'_, '_, '_>) -> bool {
    let mut current = node.parent();
    while let Some(ancestor) = current {
        if !is_enabled(&ancestor) {
            return false;
        }
        current = ancestor.parent();
    }
    true
}

/// Whether `page` touches a range the kernel drives itself.
fn kernel_owned(page: u64) -> bool {
    kernel_owned_device_ranges()
        .iter()
        .any(|&(start, size)| page < start + size && start < page + PAGE)
}

/// Every enabled node some driver of `drivers` serves, the first matching
/// driver taking it; a node with a device on it is not served by a driver
/// that serves only leaf nodes (`driver_leaf_nodes_only!`).
fn plan(
    drivers: impl Iterator<Item = archive::Component<'static>> + Clone,
) -> ([Option<Instance>; MAX_DRIVER_INSTANCES], usize) {
    let tree = device_tree::at_el1().index();
    let mut instances = [const { None }; MAX_DRIVER_INSTANCES];
    let mut count = 0;
    for node in tree.nodes() {
        // A node is driven only when it and every bus above it are enabled: a
        // disabled bus disables what sits on it (QEMU disables a PCI bridge
        // and leaves its children's status alone; the stock Raspberry Pi 4
        // tree disables SPI0 and keeps its `spidev@0` child enabled).
        if !is_enabled(&node) || !ancestors_enabled(&node) {
            continue;
        }
        // A node the manifest names by path takes compatible index 0.
        let Some((driver, compatible_index)) = drivers.clone().find_map(|driver| {
            driver
                .compatible()
                .position(|entry| is_compatible(&node, entry))
                .or_else(|| {
                    driver
                        .nodes()
                        .any(|path| has_path(&node, path))
                        .then_some(0)
                })
                .map(|index| (driver, index))
        }) else {
            continue;
        };
        let name = node.name().unwrap_or("?");
        if driver.leaf_nodes_only()
            && let Some(device) = node.children().next()
        {
            crate::early_println!(
                "🥾 Driver {}: {name} has {} on it, skipped",
                driver.name(),
                device.name().unwrap_or("a device")
            );
            continue;
        }
        let Some(instance) = plan_instance(tree, driver, compatible_index, &node) else {
            crate::early_println!(
                "🥾 Driver {}: {name} has too many registers, skipped",
                driver.name()
            );
            continue;
        };
        if !driver.shares_kernel_page() && instance.pages().iter().any(|&page| kernel_owned(page)) {
            crate::early_println!(
                "🥾 Driver {}: {name} shares a page with the kernel, skipped",
                driver.name()
            );
            continue;
        }
        assert!(
            count < MAX_DRIVER_INSTANCES,
            "🥾 Driver {}: {name} is past {MAX_DRIVER_INSTANCES} driver instances",
            driver.name()
        );
        instances[count] = Some(instance);
        count += 1;
    }
    // Programs have no node: one instance each.
    for driver in drivers.filter(|driver| driver.kind() == Kind::Program) {
        assert!(
            count < MAX_DRIVER_INSTANCES,
            "🥾 Program {}: more than {MAX_DRIVER_INSTANCES} driver instances",
            driver.name()
        );
        instances[count] = Some(Instance::program(driver));
        count += 1;
    }
    (instances, count)
}

/// How many instances [`load_drivers`] loads for `drivers`: one per enabled
/// node they serve, skipping the nodes it cannot load. For sizing the boot
/// pools before the nucleus exists.
pub fn instance_count(drivers: impl Iterator<Item = archive::Component<'static>> + Clone) -> usize {
    plan(drivers).1
}

/// One piece of device memory Kickstart holds: an Untyped in the boot table
/// and how much of it is carved.
#[derive(Clone, Copy)]
struct Piece {
    key: RawKey,
    base: u64,
    size_bits: u8,
    used: u64,
}

impl Piece {
    fn end(&self) -> u64 {
        self.base + (1 << self.size_bits)
    }
}

/// Most device-memory pieces tracked while splitting.
const MAX_PIECES: usize = 64;

/// The device Untypeds handed out at boot, split into page-sized device
/// Untypeds on demand.
struct DeviceMemory {
    pieces: [Option<Piece>; MAX_PIECES],
}

impl DeviceMemory {
    fn new(builder: &Builder<'_>) -> Self {
        let mut memory = Self {
            pieces: [None; MAX_PIECES],
        };
        let range = device_untypeds();
        for slot in range.first_slot..range.first_slot + range.count {
            let key = boot_key(slot, 1);
            let region = *builder
                .entry(key)
                .as_untyped()
                .unwrap_or_else(|error| panic!("🥾 device Untyped {slot}: {:?}", error.code()));
            memory.add(Piece {
                key,
                base: region.paddr,
                size_bits: region.size_bits,
                used: u64::try_from(region.watermark_bytes()).unwrap_or(u64::MAX),
            });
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
            .expect("🥾 too many device memory pieces");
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
                || panic!("🥾 no device Untyped holds page {page:#x}"),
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
                .unwrap_or_else(|error| {
                    panic!("🥾 device Untyped split failed: {:?}", error.code())
                });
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

/// Install `entry` in `component`'s table at `slot`; the component-local key.
pub(crate) fn grant(component: &Component, entry: KeyEntry, slot: u32) -> RawKey {
    // SAFETY: the component's retained table, borrowed for this bootstrap
    // grant only; no capability invocation overlaps it.
    unsafe { &mut *KeyTable::at_carve(component.table_addr) }
        .insert(KeySlot(slot), entry, component.guard)
        .unwrap_or_else(|failure| panic!("🥾 driver grant failed: {:?}", failure.error.code()))
}

/// The one read-only copy of the device tree that every `device-tree #true`
/// component maps: fresh Frames in the boot table from slot `first`.
#[derive(Clone, Copy)]
struct DeviceTreeCopy {
    first: u32,
    incarnation: u32,
    pages: u32,
    len: u64,
}

/// Copy the firmware's device tree into fresh Frames.
fn device_tree_copy(builder: &Builder<'_>, slots: &mut SlotCursor) -> DeviceTreeCopy {
    let blob = device_tree_blob();
    assert!(
        blob.size <= MAX_DEVICE_TREE_BYTES,
        "🥾 the device tree is larger than {MAX_DEVICE_TREE_BYTES} bytes"
    );
    let pages = u32::try_from(blob.size.div_ceil(PAGE)).unwrap_or(u32::MAX);
    let first = slots.take(pages);
    let incarnation = builder.retype_frames(first, pages).incarnation();
    let base = builder.contiguous_frames(first, incarnation, pages);
    // SAFETY: both through the kernel's physical window: the blob is reserved
    // for the whole boot, and the Frames were carved just above for this copy
    // alone; the regions do not overlap.
    unsafe {
        core::ptr::copy_nonoverlapping(
            PhysAddr::new(blob.phys).user_to_kernel().as_ptr::<u8>(),
            PhysAddr::new(base).user_to_kernel().as_mut_ptr::<u8>(),
            usize::try_from(blob.size).unwrap_or(0),
        );
    }
    DeviceTreeCopy {
        first,
        incarnation,
        pages,
        len: blob.size,
    }
}

/// Move the boot-table capability `key` into `component`'s table at `slot`:
/// a bootstrap-only grant of the entry, then Delete of Kickstart's own.
fn move_to(
    builder: &Builder<'_>,
    self_table: &mut KeyTableKey,
    component: &Component,
    key: RawKey,
    slot: u32,
) -> RawKey {
    let local = grant(component, builder.entry(key), slot);
    self_table
        .delete(key)
        .unwrap_or_else(|error| panic!("🥾 boot-table Delete failed: {:?}", error.code()));
    local
}

/// Install `entry` in the boot table at `slot`.
fn install_boot(builder: &Builder<'_>, entry: KeyEntry, slot: u32) -> RawKey {
    // SAFETY: the live boot table, borrowed for this bootstrap grant only.
    unsafe { &mut *KeyTable::at_carve(builder.boot_table_addr) }
        .insert(KeySlot(slot), entry, BOOT_TABLE_GUARD)
        .unwrap_or_else(|failure| panic!("🥾 boot install failed: {:?}", failure.error.code()))
}

/// The node `links` lead to from `node` (none for a program, which has no
/// node, so its chain starts with `compatible`): a property step reads the
/// first cell of the current node's property as the phandle of the next node,
/// a `parent` step goes up to the bus the current node sits on (a panel's SPI
/// controller), and a `compatible` first step starts from the first enabled
/// node with that string (a disabled node has no instance; the Raspberry Pi
/// trees describe the Arasan controller twice, once disabled, at one address).
fn follow_links<'a, 'i, 'dt>(
    tree: &'a DevTreeIndex<'i, 'dt>,
    node: Option<&Node<'a, 'i, 'dt>>,
    links: archive::Links<'_>,
) -> Option<Node<'a, 'i, 'dt>> {
    let mut current = node.cloned();
    for (index, link) in links.iter().enumerate() {
        current = Some(match link {
            Link::Property(property) => {
                node_by_phandle(tree, linked_phandle(current.as_ref()?, property)?)?
            }
            Link::Compatible(compatible) if index == 0 => tree
                .nodes()
                .find(|candidate| is_enabled(candidate) && is_compatible(candidate, compatible))?,
            Link::Compatible(_) => return None,
            Link::Parent => current.as_ref()?.parent()?,
        });
    }
    current
}

/// Whether two views of the device tree name the same node.
fn same_node(first: &Node<'_, '_, '_>, second: &Node<'_, '_, '_>) -> bool {
    first.name().ok() == second.name().ok() && phandle(first) == phandle(second)
}

/// An import's providers for messages, as `imports.if` spells them: each a
/// device tree chain, its steps separated by commas, or a component name,
/// separated by `or`.
struct Provided<'a>(Import<'a>);

impl core::fmt::Display for Provided<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for (place, provider) in self.0.providers().enumerate() {
            if place > 0 {
                formatter.write_str(" or ")?;
            }
            match provider {
                Provider::Device(links) => {
                    formatter.write_str("device ")?;
                    for (index, link) in links.iter().enumerate() {
                        if index > 0 {
                            formatter.write_str(", ")?;
                        }
                        match link {
                            Link::Property(property) => formatter.write_str(property)?,
                            Link::Compatible(compatible) => {
                                write!(formatter, "compatible \"{compatible}\"")?;
                            }
                            Link::Parent => formatter.write_str("parent")?,
                        }
                    }
                }
                Provider::Component(name) => write!(formatter, "component {name}")?,
                Provider::Every(max) => write!(formatter, "every max {max}")?,
            }
        }
        Ok(())
    }
}

/// Most instances one import `via every` is linked to: Meddle allows up to
/// `MAX_EVERY_INSTANCES` (4) of them.
const MAX_EVERY_EXPORTERS: usize = 4;

/// The instance the providers of `import` (by device tree chain or component
/// name) find for the client `instance`: the first provider that finds a
/// loaded exporter names it, and one that finds several stops the search
/// (`Err` with their count).
fn single_exporter<'a, 'i, 'dt>(
    tree: &'a DevTreeIndex<'i, 'dt>,
    prepared: &[Option<Prepared<'_>>],
    instance: &'a Instance,
    import: &Import<'_>,
) -> Result<Option<usize>, usize> {
    let mut exporter = Ok(None);
    for provider in import.providers() {
        exporter = match provider {
            Provider::Device(links) => {
                let target = follow_links(tree, instance.node.as_ref(), links);
                Ok(prepared.iter().position(|candidate| {
                    candidate.as_ref().is_some_and(|candidate| {
                        target.as_ref().is_some_and(|target| {
                            candidate
                                .instance
                                .node
                                .as_ref()
                                .is_some_and(|node| same_node(node, target))
                        }) && candidate
                            .instance
                            .driver
                            .exports_interface(import.interface(), import.type_code())
                    })
                }))
            }
            Provider::Component(name) => {
                component_exporter(prepared, name, import.interface(), import.type_code())
            }
            // Meddle allows `every` only as the one provider of an import,
            // which [`every_exporter`] links instead.
            Provider::Every(_) => Ok(None),
        };
        if !matches!(exporter, Ok(None)) {
            break;
        }
    }
    exporter
}

/// The instances an import `via every max max` links for the client at
/// `client`: every loaded instance but the client that exports the
/// interface, in load order, at most `max` (and [`MAX_EVERY_EXPORTERS`]) of
/// them, written to `exporters`. Returns how many were written and how many
/// more export it.
fn every_exporter(
    prepared: &[Option<Prepared<'_>>],
    client: usize,
    import: &Import<'_>,
    max: u64,
    exporters: &mut [usize; MAX_EVERY_EXPORTERS],
) -> (usize, usize) {
    let max = usize::try_from(max)
        .unwrap_or(usize::MAX)
        .min(MAX_EVERY_EXPORTERS);
    let (mut found, mut beyond) = (0, 0);
    for (index, candidate) in prepared.iter().enumerate() {
        let exports = index != client
            && candidate.as_ref().is_some_and(|candidate| {
                candidate
                    .instance
                    .driver
                    .exports_interface(import.interface(), import.type_code())
            });
        if !exports {
            continue;
        }
        if found < max {
            exporters[found] = index;
            found += 1;
        } else {
            beyond += 1;
        }
    }
    (found, beyond)
}

/// The one loaded instance of the manifest component `name` that exports
/// `interface` at `type_code`: `Ok(None)` when no loaded instance does, and
/// `Err` with their count when more than one does.
fn component_exporter(
    prepared: &[Option<Prepared<'_>>],
    name: &str,
    interface: &str,
    type_code: u64,
) -> Result<Option<usize>, usize> {
    let mut exporters = prepared
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            candidate.as_ref().is_some_and(|candidate| {
                let component = candidate.instance.driver;
                component.name() == name && component.exports_interface(interface, type_code)
            })
        })
        .map(|(index, _)| index);
    let first = exporters.next();
    let count = usize::from(first.is_some()) + exporters.count();
    match (first, count) {
        (None, _) => Ok(None),
        (Some(_), 1) => Ok(first),
        (Some(_), count) => Err(count),
    }
}

/// List `client`, which imports `pci_v1` from the PCI host bridge driver
/// `exporter` through keys badged `badge`, in the bridge driver's record: the
/// function its node stands for, and a key, minted into the bridge driver's
/// table, that signals the client's Notification with the bit after its
/// interrupts' bits, for the MSIs the bridge driver hands on. A client whose
/// node lies below another bridge, or names no function, is reported and left
/// out, so its calls find no function.
fn record_pci_child(
    prepared: &mut [Option<Prepared<'_>>],
    client: usize,
    exporter: usize,
    badge: u64,
) {
    let calling = prepared[client].as_ref().expect("a loaded client");
    let exporting = prepared[exporter].as_ref().expect("a loaded exporter");
    let name = calling.instance.name();
    let image = calling.instance.driver.name();
    let below = calling.instance.node.as_ref().and_then(host_bridge_of);
    let is_child = exporting.instance.driver.extra() == Extra::PciHost
        && below
            .zip(exporting.instance.node.as_ref())
            .is_some_and(|(bridge, own)| same_node(&bridge, own));
    let function = calling.instance.node.as_ref().and_then(pci_function);
    let (Some(function), true, true) = (function, is_child, badge != 0) else {
        crate::early_println!(
            "🥾 Driver {image}: {name} is no function behind its pci_v1 exporter"
        );
        return;
    };
    let Some(msi_bits) = 1_u64.checked_shl(u32::try_from(calling.interrupt_count).unwrap_or(64))
    else {
        crate::early_println!("🥾 Driver {image}: {name} has no Notification bit left for its MSI");
        return;
    };
    let notification = calling.notification;
    let exporting = prepared[exporter].as_mut().expect("a loaded exporter");
    let slot = exporting.next_slot;
    exporting.next_slot += 1;
    let msi_key = grant(
        &exporting.component,
        KeyEntry::new_carved(notification, Rights(Rights::SEND), msi_bits),
        slot,
    );
    update_init(exporting.init_page, |init: &mut DriverInit| {
        let index = usize::try_from(init.pci.child_count).unwrap_or(MAX_PCI_CHILDREN);
        let record = init
            .pci
            .children
            .get_mut(index)
            .unwrap_or_else(|| panic!("🥾 more than {MAX_PCI_CHILDREN} PCI children"));
        *record = PciChild {
            badge,
            function: u64::from(function),
            msi_key: msi_key.to_wire(),
            msi_bits,
        };
        init.pci.child_count += 1;
    });
}

/// What one (client, exporter) pair shares: a data area, and the io-channel
/// that follows it, at one address in both.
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
/// from Frames carved from the boot Untyped. The first participant maps the
/// Frames themselves, the second a copy of each (a Frame capability tracks one
/// mapping); Kickstart keeps the capabilities, so neither participant can
/// unmap the area.
fn share_data_area(
    builder: &Builder<'_>,
    self_table: &KeyTableKey,
    slots: &mut SlotCursor,
    base: u64,
    bytes: u64,
    participants: [&Component; 2],
) {
    let pages = u32::try_from(bytes / PAGE).expect("a data area of a few pages");
    let first = slots.take(pages);
    let frames = builder.retype_frames(first, pages);
    let rights = Rights(Rights::READ | Rights::WRITE);
    let [first_participant, second_participant] = participants;
    Builder::map_frames(
        first,
        frames.incarnation(),
        pages,
        first_participant.address_space_key,
        base,
        rights,
    );
    for page in 0..pages {
        let original = boot_key(first + page, frames.incarnation());
        let copy = self_table
            .copy_derive(original, builder.self_table, slots.take(1), rights)
            .unwrap_or_else(|error| panic!("🥾 data area Frame copy failed: {:?}", error.code()));
        FrameKey::from_key(copy)
            .map(
                second_participant.address_space_key,
                base + u64::from(page) * PAGE,
                rights,
                libobject::FrameAttribute::Default,
            )
            .unwrap_or_else(|error| panic!("🥾 data area Frame.Map failed: {:?}", error.code()));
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
const _: () = assert!(MAX_CPUS as u64 * CORE_RECORD_SPAN <= 1 << 21);
const _: () = assert!(RECORD_VA + (1 << 21) <= DISPATCH_VA);

/// The start of the root dispatcher's dispatch area as Kickstart writes it:
/// the record and a core table as long as the core limit, of which the
/// dispatcher reads the record's `core_count` entries.
#[repr(C)]
struct DispatchTable {
    init: DispatchInit,
    cores: [CoreDispatch; MAX_CPUS],
}
const _: () = assert!(core::mem::offset_of!(DispatchTable, cores) == size_of::<DispatchInit>());

/// Pages of the dispatch area before each core's own state.
#[expect(clippy::cast_possible_truncation, reason = "a page or two")]
const DISPATCH_TABLE_PAGES: u32 = size_of::<DispatchTable>().div_ceil(PAGE as usize) as u32;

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
fn online_mask(keys: &BootKeys) -> u64 {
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
fn log_dropped_cores(name: &str, cores: u64, online: u64) {
    let dropped = cores & !CoreSet::from_mask(cores).within(online).mask();
    if dropped != 0 {
        crate::early_println!(
            "🥾 {name}: cores {dropped:#x} are not online, left out of its set {cores:#x}"
        );
    }
}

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
const _: () = assert!(FIRST_SPARE_SLOT + SPARE_SLOT_COUNT <= 1 << BOOT_TABLE_SIZE_BITS);

/// Share `frames` Frames of `scheduler`'s record table with the dispatcher,
/// mapped read-only at `va` in its `AddressSpace`.
fn share_records(
    builder: &Builder<'_>,
    scheduler: &SchedulerKey,
    slots: &mut SlotCursor,
    component: &Component,
    va: u64,
    frames: u32,
) {
    let first = slots.take(frames);
    let incarnation = builder.retype_frames(first, frames).incarnation();
    Builder::map_frames(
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
                boot_key(first + frame, incarnation),
                frame * RECORDS_PER_FRAME,
                RECORD_STRIDE,
            )
            .unwrap_or_else(|error| panic!("🥾 ShareRegion failed: {:?}", error.code()));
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
    builder: &Builder<'_>,
    keys: &BootKeys,
    slots: &mut SlotCursor,
    dispatcher: &mut Prepared<'_>,
    managed: &[Option<ManagedThread>],
) {
    let boot_core = nucleus::core_record::current().index as usize;
    let component = &dispatcher.component;
    Builder::map_table(
        builder.carve_tables(slots.take(1), 1),
        component.l2,
        RECORD_VA,
    );
    let mut priorities = [Priority::NORMAL; MAX_DISPATCHED_THREADS];
    let mut core_sets = [CoreSet::ANY; MAX_DISPATCHED_THREADS];
    let mut first_index = [0_u32; MAX_CPUS];
    let mut slot_count = [0_u32; MAX_CPUS];
    let mut index = 0_u32;
    // Every core's table holds a record for every managed Thread, so the
    // dispatchers can move any of them to any core (SMP-36).
    let capacity = u32::try_from(managed.iter().flatten().count()).expect("a few managed Threads");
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
        // Slot 0 is the dispatcher Thread's own record.
        share_records(
            builder,
            &scheduler,
            slots,
            component,
            core_records_va(core),
            (capacity + 1).div_ceil(RECORDS_PER_FRAME),
        );
        first_index[core] = index;
        slot_count[core] = count;
        for (slot, thread) in (1..).zip(own()) {
            let at = index as usize;
            priorities[at] = thread.priority;
            core_sets[at] = thread.cores;
            scheduler
                .assign_record(thread.thread, slot)
                .unwrap_or_else(|error| panic!("🥾 AssignRecord failed: {:?}", error.code()));
            let local = grant(
                component,
                builder.entry(thread.thread),
                FIRST_THREAD_KEY_SLOT + 1 + index,
            );
            assert_eq!(
                local.incarnation(),
                1,
                "🥾 a fresh slot's first incarnation"
            );
            // Its own Time, whose budget a move carries to the new core
            // (SMP-38).
            if let Some(time) = thread.time {
                grant(
                    component,
                    builder.entry(time),
                    FIRST_TIME_KEY_SLOT + 1 + index,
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
    }; MAX_CPUS];
    let mut threads = [None; MAX_CPUS];
    for (core, root) in keys.core_roots.iter().enumerate() {
        let Some(root) = root else { continue };
        let scheduler = SchedulerKey::from_key(root.scheduler);
        let thread = if core == boot_core {
            dispatcher.thread
        } else {
            let stack = builder.user_stack(&mut dispatcher.stacks, STACK_PAGES, slots);
            let thread = builder
                .untyped
                .retype(
                    ObjectType::THREAD,
                    0,
                    0,
                    1,
                    builder.self_table,
                    slots.take(1),
                    Rights::all(),
                )
                .unwrap_or_else(|error| {
                    panic!("🥾 dispatcher Thread Retype failed: {:?}", error.code())
                });
            // Its own infinite Time, woven from the core's root Time: the
            // root Time's `WEAVE` key is never bound to a Thread.
            let time = TimeKey::from_key(root.time)
                .split(
                    builder.untyped,
                    builder.self_table,
                    slots.take(1),
                    INFINITE_BUDGET,
                    Rights(Rights::READ | Rights::WRITE),
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "🥾 core {core} dispatcher Time.Split failed: {:?}",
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
                        "🥾 core {core} dispatcher ConfigureThread failed: {:?}",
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
            scheduler: grant(&dispatcher.component, builder.entry(root.scheduler), slot).to_wire(),
            // The root schedulers own the weave of Time (SCHEDULING-46).
            time: grant(&dispatcher.component, builder.entry(root.time), time_slot).to_wire(),
            records: core_records_va(core),
            slot_count: u64::from(slot_count[core]),
            first_index: u64::from(first_index[core]),
        };
    }
    update_init(dispatcher.init_page, |init: &mut DriverInit| {
        init.first_free_slot = u64::from(dispatcher.next_slot);
    });
    // The dispatch area: the record, the core table up to the highest online
    // core, then the zeroed state of each of those cores, packed.
    let core_count = keys
        .core_roots
        .iter()
        .rposition(Option::is_some)
        .map_or(0, |last| last + 1);
    let state_pages = u32::try_from((core_count as u64 * DISPATCH_CORE_BYTES).div_ceil(PAGE))
        .expect("a few pages");
    let area = builder.private_pages(
        dispatcher.component.address_space_key,
        dispatcher.component.l2,
        DISPATCH_VA,
        DISPATCH_TABLE_PAGES + state_pages,
        slots,
    );
    write_init(
        area,
        DispatchTable {
            init: DispatchInit {
                core_count: core_count as u64,
                core_state: DISPATCH_VA + u64::from(DISPATCH_TABLE_PAGES) * PAGE,
                stride: u64::from(RECORD_STRIDE),
                first_thread_key_slot: u64::from(FIRST_THREAD_KEY_SLOT),
                first_time_key_slot: u64::from(FIRST_TIME_KEY_SLOT),
                capacity: u64::from(capacity),
                first_spare_slot: u64::from(FIRST_SPARE_SLOT),
                spare_slot_count: u64::from(SPARE_SLOT_COUNT),
                priorities,
                core_sets,
            },
            cores,
        },
    );
    for (core, bound) in threads.into_iter().enumerate() {
        let Some((scheduler, thread)) = bound else {
            continue;
        };
        SchedulerKey::from_key(scheduler)
            .bind_dispatcher(thread)
            .unwrap_or_else(|error| {
                panic!("🥾 core {core} BindDispatcher failed: {:?}", error.code())
            });
    }
    crate::early_println!(
        "🥾 Root dispatcher bound over {index} Threads, on {} cores",
        threads.iter().flatten().count()
    );
}

/// Pages of each target stack of the pool an exporting driver serves calls on.
const EXPORT_STACK_PAGES: u32 = 4;

/// Stacks of that pool: calls into the driver that can run at once.
const EXPORT_STACKS: u32 = 16;

/// An instance loaded but not started: what wiring its imports and starting
/// it need.
struct Prepared<'p> {
    instance: &'p Instance,
    component: Component,
    /// The driver's guarded stack span, which also holds the stack pool
    /// of the functions it exports
    stacks: StackRegion,
    /// The stack pool of the driver's exports, made when the first client
    /// is linked
    export_pool: Option<StackPoolHandle>,
    /// Physical address of the init page
    init_page: u64,
    thread: RawKey,
    /// The first Thread's own Time
    time: RawKey,
    /// The further Threads, each with its own Time
    further_threads: [Option<(RawKey, RawKey)>; MAX_FURTHER_THREADS],
    /// First slot of the driver's table nothing occupies
    next_slot: u32,
    /// The driver's Notification, to mint further badged keys to it
    notification: CarvedId,
    /// Bits of the Notification its interrupts signal: the lowest
    /// `interrupt_count`
    interrupt_count: usize,
}

/// Load one instance of the bundled `drivers` per enabled device tree node
/// they serve, wire every instance's imports, then, instance by instance,
/// call `before_start` and start its Threads. Boot-table slots come from
/// `slots`. Returns how many instances started.
pub fn load_drivers(
    nucleus: &mut Nucleus<ArchObjectsImpl>,
    builder: &Builder<'_>,
    keys: BootKeys,
    drivers: impl Iterator<Item = archive::Component<'static>> + Clone,
    slots: &mut SlotCursor,
    mut before_start: impl FnMut(&LoadedDriver<'_>),
) -> usize {
    let (instances, count) = plan(drivers);
    let instances = &instances[..count];
    let mut prepared: [Option<Prepared<'_>>; MAX_DRIVER_INSTANCES] =
        [const { None }; MAX_DRIVER_INSTANCES];
    let mut self_table = KeyTableKey::from_key(keys.self_table);
    let mut memory = DeviceMemory::new(builder);
    let controllers = interrupt_controllers();
    let irq_control = IrqControlKey::from_key(keys.irq_control);
    let untyped = UntypedKey::from_key(keys.untyped);
    // Where each Thread starts: its pin, among the online cores (SMP-35).
    let online = online_mask(&keys);
    let boot_core = nucleus::core_record::current().index as usize;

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

    for (number, instance) in instances.iter().flatten().enumerate() {
        let driver = instance.driver;
        let image = driver;
        let name = instance.name();
        let guard = FIRST_DRIVER_GUARD + u32::try_from(number).unwrap_or(0);
        let component = builder.component(image, guard, slots);
        let archive_guard = FIRST_ARCHIVE_GUARD + u32::try_from(number).unwrap_or(0);
        builder.load_component(&component, image, archive_guard, slots);
        let mut stacks = builder.stack_region(&component, STACK_REGION, slots);
        let stack = builder.user_stack(&mut stacks, STACK_PAGES, slots);
        assert!(
            driver.threads().count() <= MAX_FURTHER_THREADS,
            "🥾 driver {} declares too many Threads",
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
            let further = builder.user_stack(&mut stacks, STACK_PAGES, slots);
            *span = StackSpan {
                bottom: further.bottom,
                top: further.top,
            };
        }
        // A component with a fault handler export gets it at its table's
        // `FAULT_HANDLER` slot, on a stack of its own: a Thread that overflowed
        // its stack still has one to report on.
        if let Some(fault_entry) = image.export(FAULT_HANDLER_EXPORT) {
            let fault_pool = builder.fault_handler_pool(&mut stacks, FAULT_STACK_PAGES, 1, slots);
            AddressSpaceKey::from_key(component.address_space_key)
                .create_invocation(
                    fault_entry,
                    &component.table(),
                    KeySlot::FAULT_HANDLER,
                    fault_pool,
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "🥾 {}: fault handler CreateInvocation failed: {:?}",
                        image.name(),
                        error.code()
                    )
                });
        }
        let init_page = builder.private_pages(
            component.address_space_key,
            component.l2,
            INIT_VA,
            INIT_PAGES,
            slots,
        );
        Builder::map_table(
            builder.carve_tables(slots.take(1), 1),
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
        init.return_key = ThreadReturnKey::provisioned(guard, BOOT_TABLE_SIZE_BITS)
            .raw()
            .to_wire();
        // ── Registers ───────────────────────────────────────────────────
        let resource_count = image.mappings().count();
        assert!(
            resource_count <= MAX_RESOURCES,
            "🥾 component {} names too many resources",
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
                crate::early_println!(
                    "🥾 Driver {}: {name}'s path is longer than {NODE_PATH_BYTES} bytes",
                    image.name()
                );
            }
        }
        if driver.device_tree() {
            // One copy for every such component, each mapping its own key
            // copies read-only; the component unmaps them once it has read
            // the tree (`DriverInit::read_device_tree`).
            let copy = *tree_copy.get_or_insert_with(|| device_tree_copy(builder, slots));
            Builder::map_table(
                builder.carve_tables(slots.take(1), 1),
                component.l2,
                DEVICE_TREE_VA,
            );
            for page in 0..copy.pages {
                let frame = self_table
                    .copy_derive(
                        boot_key(copy.first + page, copy.incarnation),
                        builder.self_table,
                        slots.take(1),
                        Rights(Rights::READ),
                    )
                    .unwrap_or_else(|error| {
                        panic!("🥾 device tree Frame copy failed: {:?}", error.code())
                    });
                FrameKey::from_key(frame)
                    .map(
                        component.address_space_key,
                        DEVICE_TREE_VA + u64::from(page) * PAGE,
                        Rights(Rights::READ),
                        libobject::FrameAttribute::Default,
                    )
                    .unwrap_or_else(|error| {
                        panic!("🥾 device tree Frame.Map failed: {:?}", error.code())
                    });
                // The moved key keeps the mapping, for the component to unmap.
                let local = move_to(builder, &mut self_table, &component, frame, local_slot());
                if page == 0 {
                    init.device_tree_key = local.to_wire();
                }
            }
            init.device_tree_len = copy.len;
        }
        init.region_count = instance.region_count as u64;
        init.regions = instance.regions;
        for (record, &page) in init.pages.iter_mut().zip(instance.pages()) {
            *record = if kernel_owned(page) {
                // Only a `shares-kernel-page` driver gets here: no device
                // Untyped covers the page, so the Frame is minted directly.
                crate::early_println!(
                    "🥾 Driver {}: {name} receives the kernel-owned page {page:#x}",
                    image.name()
                );
                DevicePage {
                    paddr: page,
                    key: grant(
                        &component,
                        KeyEntry::new_frame(
                            page,
                            PAGE_BITS,
                            true,
                            Rights(Rights::READ | Rights::WRITE),
                        ),
                        local_slot(),
                    )
                    .to_wire(),
                    kind: PAGE_FRAME,
                }
            } else if instances_touching(page) > 1 {
                let frame = match shared.iter().flatten().find(|(known, _)| *known == page) {
                    Some(&(_, frame)) => frame,
                    None => {
                        let page_untyped = memory.take_page(page, builder.self_table, slots);
                        let frame = UntypedKey::from_key(page_untyped)
                            .retype(
                                ObjectType::FRAME,
                                PAGE_BITS,
                                0,
                                1,
                                builder.self_table,
                                slots.take(1),
                                Rights::all(),
                            )
                            .unwrap_or_else(|error| {
                                panic!("🥾 shared device Frame failed: {:?}", error.code())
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
                    .unwrap_or_else(|error| {
                        panic!("🥾 device Frame copy failed: {:?}", error.code())
                    });
                DevicePage {
                    paddr: page,
                    key: copy.to_wire(),
                    kind: PAGE_FRAME,
                }
            } else {
                let page_untyped = memory.take_page(page, builder.self_table, slots);
                DevicePage {
                    paddr: page,
                    key: move_to(
                        builder,
                        &mut self_table,
                        &component,
                        page_untyped,
                        local_slot(),
                    )
                    .to_wire(),
                    kind: PAGE_UNTYPED,
                }
            };
        }
        init.page_count = instance.page_count as u64;

        // ── Memory, Time and Thread ─────────────────────────────────────
        let ram = untyped
            .retype(
                ObjectType::UNTYPED,
                driver.memory_bits(),
                0,
                1,
                builder.self_table,
                slots.take(1),
                Rights::all(),
            )
            .unwrap_or_else(|error| panic!("🥾 driver memory Retype failed: {:?}", error.code()));
        let memory_paddr = builder
            .entry(ram)
            .as_untyped()
            .unwrap_or_else(|error| panic!("🥾 driver memory region: {:?}", error.code()))
            .paddr;
        init.memory_paddr = memory_paddr;
        init.memory_bus = instance
            .node
            .as_ref()
            .and_then(|node| dma_address(node, memory_paddr, 1 << driver.memory_bits()))
            .unwrap_or(NO_BUS_ADDRESS);
        init.memory = move_to(builder, &mut self_table, &component, ram, local_slot()).to_wire();
        init.memory_size = 1 << driver.memory_bits();
        if driver.extra() == Extra::VideoMemory {
            // The blocks move to the first instance that asks for them.
            let video = video_untypeds();
            let blocks = if video_given { 0 } else { video.count };
            for slot in video.first_slot..video.first_slot + blocks {
                let key = boot_key(slot, 1);
                let region = *builder
                    .entry(key)
                    .as_untyped()
                    .unwrap_or_else(|error| panic!("🥾 video Untyped {slot}: {:?}", error.code()));
                let index = usize::try_from(init.video_count).unwrap_or(MAX_VIDEO_BLOCKS);
                assert!(index < MAX_VIDEO_BLOCKS, "🥾 too many video memory blocks");
                init.video[index] = DeviceBlock {
                    key: move_to(builder, &mut self_table, &component, key, local_slot()).to_wire(),
                    base: region.paddr,
                    size_bits: u64::from(region.size_bits),
                };
                init.video_count += 1;
            }
            video_given |= blocks != 0;
        }
        // ── A PCI host bridge: its windows and the memory behind them ──
        if let (Extra::PciHost, Some(node)) = (driver.extra(), instance.node.as_ref()) {
            let tree = device_tree::at_el1().index();
            init.pci = pci_host_record(tree, node, &instance.pci);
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
                        key: move_to(
                            builder,
                            &mut self_table,
                            &component,
                            piece.key,
                            local_slot(),
                        )
                        .to_wire(),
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
                        builder.self_table,
                        slot,
                        driver.budget_ns(),
                        Rights(Rights::READ | Rights::WRITE),
                    )
                    .unwrap_or_else(|error| {
                        panic!("🥾 driver Time.Split failed: {:?}", error.code())
                    });
            }
            untyped
                .retype(kind, 0, 0, 1, builder.self_table, slot, Rights::all())
                .unwrap_or_else(|error| {
                    panic!("🥾 driver {kind:?} Retype failed: {:?}", error.code())
                })
        };
        // A Thread on a Time of its own, starting at `entry` on `stack_top`,
        // on the root Scheduler of the core its `cores` (a `CoreSet` mask)
        // place it on (SMP-35); the root dispatcher's first Thread is the boot
        // core's. The Thread and the Time.
        let mut configure_thread = |entry: u64, stack_top: u64, cores: u64| {
            let core = if driver.dispatcher() {
                boot_core
            } else {
                log_dropped_cores(driver.name(), cores, online);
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
                        argument: if driver.dispatcher() {
                            nucleus::core_record::current().index.into()
                        } else {
                            INIT_VA
                        },
                    },
                    time,
                )
                .unwrap_or_else(|error| {
                    panic!("🥾 driver ConfigureThread failed: {:?}", error.code())
                });
            (thread, time)
        };
        let (thread, time) = configure_thread(
            image.entry().expect("a driver has an entry"),
            stack.top,
            driver.cores(),
        );
        let mut further_threads = [None; MAX_FURTHER_THREADS];
        for ((record, declared), span) in further_threads
            .iter_mut()
            .zip(driver.threads())
            .zip(&thread_stacks[1..])
        {
            *record = Some(configure_thread(declared.entry, span.top, declared.cores));
        }
        let notification = retype_on(ObjectType::NOTIFICATION, boot_core);
        let event_count = retype_on(ObjectType::EVENT_COUNT, boot_core);
        init.time = grant(&component, builder.entry(time), local_slot()).to_wire();
        init.event_count = move_to(
            builder,
            &mut self_table,
            &component,
            event_count,
            local_slot(),
        )
        .to_wire();
        // The console the component's panic handler prints on.
        #[cfg(debug_kernel)]
        {
            init.debug_console = grant(
                &component,
                builder
                    .entry(keys.debug_console)
                    .derive(Rights(Rights::WRITE)),
                KeySlot::DEBUG_CONSOLE.0,
            )
            .to_wire();
        }

        // ── Interrupts ──────────────────────────────────────────────────
        let tree = device_tree::at_el1().index();
        let notification_id = builder
            .entry(notification)
            .carved_id()
            .unwrap_or_else(|error| panic!("🥾 Notification identity: {:?}", error.code()));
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
            let Some(controller) = controllers.index_of(interrupt.controller) else {
                crate::early_println!(
                    "🥾 Driver {}: {name} has an interrupt on a controller the kernel does not drive",
                    image.name()
                );
                continue;
            };
            if interrupt.cells().len() > MAX_ISSUE_CELLS.min(MAX_INTERRUPT_CELLS) {
                continue;
            }
            let issued = match irq_control.issue(
                builder.self_table,
                slots.take(1),
                controller,
                interrupt.cells(),
            ) {
                Ok(issued) => issued,
                // Another node's driver holds the line already.
                Err(CapError::IrqLineActive { line }) => {
                    crate::early_println!(
                        "🥾 Driver {}: {name}'s interrupt line {line} is taken, skipped",
                        image.name()
                    );
                    continue;
                }
                Err(error) => panic!("🥾 driver IRQControl.Issue failed: {:?}", error.code()),
            };
            let bits = 1_u64 << interrupt_count;
            let badged = install_boot(
                builder,
                KeyEntry::new_carved(notification_id, Rights::all(), bits),
                slots.take(1),
            );
            IrqHandlerKey::from_key(issued.handler)
                .set_notification(badged, thread)
                .unwrap_or_else(|error| {
                    panic!("🥾 driver SetNotification failed: {:?}", error.code())
                });
            self_table
                .delete(badged)
                .unwrap_or_else(|error| panic!("🥾 boot-table Delete failed: {:?}", error.code()));
            init.interrupts[interrupt_count] = Interrupt {
                handler: move_to(
                    builder,
                    &mut self_table,
                    &component,
                    issued.handler,
                    local_slot(),
                )
                .to_wire(),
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
        init.notification = move_to(
            builder,
            &mut self_table,
            &component,
            notification,
            local_slot(),
        )
        .to_wire();
        write_init(init_page, init);
        prepared[number] = Some(Prepared {
            instance,
            component,
            stacks,
            export_pool: None,
            init_page,
            thread,
            time,
            further_threads,
            next_slot,
            notification: notification_id,
            interrupt_count,
        });
    }
    let prepared = &mut prepared[..count];

    // ── Imports ─────────────────────────────────────────────────────────
    let tree = device_tree::at_el1().index();
    // The data area of each pair whose interface has one, as `(base, len)`,
    // the next free address of the window they share, and which instances
    // already have its page table installed.
    #[expect(
        clippy::large_stack_arrays,
        reason = "40 KiB, once at boot, on the 512 KiB EL1 boot stack"
    )]
    let mut call_areas = [[None::<PairArea>; MAX_DRIVER_INSTANCES]; MAX_DRIVER_INSTANCES];
    // A slot of Kickstart's own table to make an import key in before it is
    // badged into the client's table.
    let scratch_slot = slots.take(1);
    // The placement window of each pair with a function lending a key: slots
    // of the exporter's table reserved for the keys the client lends it.
    let mut call_windows = [[None::<PlacementWindow>; MAX_DRIVER_INSTANCES]; MAX_DRIVER_INSTANCES];
    let mut data_cursor = DATA_WINDOW_VA;
    let mut window_installed = [false; MAX_DRIVER_INSTANCES];
    // Which (child, host bridge driver) pairs are in the bridge's record.
    let mut pci_children = [[false; MAX_DRIVER_INSTANCES]; MAX_DRIVER_INSTANCES];
    for client in 0..count {
        let Some(client_instance) = prepared[client].as_ref().map(|loaded| loaded.instance) else {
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
                    every_exporter(prepared, client, &import, max, &mut exporters);
                if unlinked != Some(import.interface()) && (found == 0 || beyond > 0) {
                    unlinked = Some(import.interface());
                    crate::early_println!(
                        "🥾 Driver {}: {client_name} links {found} of {} instances exporting {} through `{}`",
                        client_image.name(),
                        found + beyond,
                        import.interface(),
                        Provided(import)
                    );
                }
                found
            } else {
                exporters[0] = match single_exporter(tree, prepared, client_instance, &import) {
                    Ok(Some(exporter)) => exporter,
                    Ok(None) => {
                        if unlinked == Some(import.interface()) {
                            continue;
                        }
                        unlinked = Some(import.interface());
                        crate::early_println!(
                            "🥾 Driver {}: {client_name} links no instance exporting {} through `{}`",
                            client_image.name(),
                            import.interface(),
                            Provided(import)
                        );
                        continue;
                    }
                    Err(count) => {
                        // Not granted: the client's call reports it, and naming a
                        // different provider in the manifest is the fix.
                        crate::early_println!(
                            "🥾 Driver {}: {client_name} imports {} through `{}`, which {count} loaded instances export",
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
                let export_pool = {
                    let exporting = prepared[exporter].as_mut().expect("a loaded exporter");
                    match exporting.export_pool {
                        Some(pool) => pool,
                        None => {
                            let pool = builder.stack_pool(
                                &mut exporting.stacks,
                                EXPORT_STACK_PAGES,
                                EXPORT_STACKS,
                                slots,
                            );
                            update_init(exporting.init_page, |init: &mut DriverInit| {
                                init.export_pool = pool.to_wire();
                            });
                            exporting.export_pool = Some(pool);
                            pool
                        }
                    }
                };
                let area = if import.data_bytes() == 0 && import.channel_pages() == 0 {
                    None
                } else if let Some(area) = call_areas[client][exporter] {
                    Some(area)
                } else {
                    // The data area first, then the io-channel: its control page and
                    // data pages.
                    let channel_bytes = if import.channel_pages() == 0 {
                        0
                    } else {
                        (1 + import.channel_pages()) * PAGE
                    };
                    let bytes = import.data_bytes() + channel_bytes;
                    let base = data_cursor;
                    data_cursor += bytes;
                    assert!(
                        data_cursor <= DATA_WINDOW_VA + DATA_WINDOW_BYTES,
                        "🥾 the data window is full"
                    );
                    // A channel gets an EventCount the exporter advances after
                    // completing packets and the client waits on: one key for
                    // each, narrowed to what it does.
                    let (exporter_event, client_event) = if import.channel_pages() == 0 {
                        (0, 0)
                    } else {
                        let event = builder
                            .untyped
                            .retype(
                                ObjectType::EVENT_COUNT,
                                0,
                                0,
                                1,
                                builder.self_table,
                                slots.take(1),
                                Rights::all(),
                            )
                            .unwrap_or_else(|error| {
                                panic!("🥾 channel EventCount Retype failed: {:?}", error.code())
                            });
                        let mut place = |index: usize, rights: u8| {
                            let loaded = prepared[index].as_mut().expect("a loaded instance");
                            let slot = loaded.next_slot;
                            loaded.next_slot += 1;
                            grant(
                                &loaded.component,
                                builder.entry(event).derive(Rights(rights)),
                                slot,
                            )
                            .to_wire()
                        };
                        (place(exporter, Rights::SEND), place(client, Rights::RECV))
                    };
                    let calling = prepared[client].as_ref().expect("a loaded client");
                    let exporting = prepared[exporter].as_ref().expect("a loaded exporter");
                    for (index, component) in [
                        (exporter, &exporting.component),
                        (client, &calling.component),
                    ] {
                        if !window_installed[index] {
                            Builder::map_table(
                                builder.carve_tables(slots.take(1), 1),
                                component.l2,
                                DATA_WINDOW_VA,
                            );
                            window_installed[index] = true;
                        }
                    }
                    share_data_area(
                        builder,
                        &self_table,
                        slots,
                        base,
                        bytes,
                        [&exporting.component, &calling.component],
                    );
                    update_init(exporting.init_page, |init: &mut DriverInit| {
                        let index = usize::try_from(init.area_count).unwrap_or(MAX_AREAS);
                        let record = init.areas.get_mut(index).unwrap_or_else(|| {
                            panic!(
                                "🥾 driver {} serves more than {MAX_AREAS} data areas",
                                exporting.instance.driver.name()
                            )
                        });
                        *record = ExportedArea {
                            base,
                            len: import.data_bytes(),
                            channel_base: if import.channel_pages() == 0 {
                                0
                            } else {
                                base + import.data_bytes()
                            },
                            channel_event: exporter_event,
                        };
                        init.area_count += 1;
                    });
                    let pair = PairArea {
                        base,
                        data_bytes: import.data_bytes(),
                        channel_base: if import.channel_pages() == 0 {
                            0
                        } else {
                            base + import.data_bytes()
                        },
                        channel_event: client_event,
                    };
                    call_areas[client][exporter] = Some(pair);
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
                                        "🥾 `{}` lends a key without a placement window",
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
                            "🥾 {} exports no `{}`",
                            exporting.instance.driver.name(),
                            import.export()
                        )
                    });
                // The key the client holds carries the identity of its pair as its
                // badge (the base of the pair's shared memory, which is nonzero), so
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
                            &self_table
                        },
                        KeySlot(if badge == 0 { slot } else { scratch_slot }),
                        export_pool,
                        window.unwrap_or(PlacementWindow::NONE),
                    )
                    .unwrap_or_else(|error| {
                        panic!(
                            "🥾 CreateInvocation `{}` failed: {:?}",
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
                                "🥾 badging the import `{}` failed: {:?}",
                                import.export(),
                                error.code()
                            )
                        });
                    self_table.delete(created).unwrap_or_else(|error| {
                        panic!("🥾 deleting the unbadged import failed: {:?}", error.code())
                    });
                    badged
                };
                update_init(calling.init_page, |init: &mut DriverInit| {
                    let index = usize::try_from(init.import_count).unwrap_or(MAX_IMPORTS);
                    let record = init.imports.get_mut(index).unwrap_or_else(|| {
                        panic!(
                            "🥾 driver {} imports more than {MAX_IMPORTS} functions",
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
                    record_pci_child(prepared, client, exporter, area_base);
                }
            }
        }
    }

    // ── Serial channel ──────────────────────────────────────────────────
    // The program that asks for it (`serial #true`) is attached to the PL011
    // driver's channel, before the driver's Threads start. There is no general
    // way to connect a client to a serial driver yet: the first such program
    // gets the first PL011 instance.
    let client = prepared.iter().position(|loaded| {
        loaded
            .as_ref()
            .is_some_and(|loaded| loaded.instance.driver.serial())
    });
    if let Some(client) = client {
        let uart = prepared.iter().position(|loaded| {
            loaded
                .as_ref()
                .is_some_and(|loaded| loaded.instance.driver.serves(SERIAL_COMPATIBLE))
        });
        match uart {
            Some(uart) => {
                let parts = SerialChannelParts::create(builder, slots);
                let driver = prepared[uart].as_ref().expect("a loaded PL011 driver");
                parts.attach_driver(builder, &driver.component);
                let program = prepared[client].as_mut().expect("a loaded client");
                let keys = parts.attach_client(builder, &program.component, &mut program.next_slot);
                update_init(program.init_page, |init: &mut DriverInit| {
                    init.serial = keys;
                });
            }
            None => {
                crate::early_println!(
                    "🥾 Program {} asks for a serial channel and no PL011 driver is loaded",
                    prepared[client]
                        .as_ref()
                        .map_or("?", |loaded| loaded.instance.driver.name())
                );
            }
        }
    }

    // A component that imports `fb_v1` or `display_v1` maps the framebuffer's
    // Frames itself:
    // it gets its second-level page table and spare last-level tables for the
    // spans that end up holding 4 KiB Frames. A component that imports
    // `compositor_v1` maps surfaces made of 2 MiB Frames, which need the
    // second-level table only.
    for loaded in prepared.iter_mut().flatten() {
        let image = loaded.instance.driver;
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
            let tables = builder.carve_tables(first, FB_WINDOW_TABLES);
            for (index, table) in window.tables.iter_mut().enumerate() {
                let key = boot_key(
                    first + u32::try_from(index).unwrap_or(0),
                    tables.incarnation(),
                );
                *table = move_to(
                    builder,
                    &mut self_table,
                    &loaded.component,
                    key,
                    loaded.next_slot,
                )
                .to_wire();
                loaded.next_slot += 1;
            }
        }
        // The loader no longer needs the component's second-level table.
        window.l2 = move_to(
            builder,
            &mut self_table,
            &loaded.component,
            loaded.component.l2,
            loaded.next_slot,
        )
        .to_wire();
        loaded.next_slot += 1;
        update_init(loaded.init_page, |init: &mut DriverInit| {
            init.map_window = window;
        });
    }

    // ── Start ───────────────────────────────────────────────────────────
    let mut started = 0;
    // The Threads the root dispatcher dispatches, and the dispatcher itself.
    let mut managed = [None; MAX_MANAGED_THREADS];
    let mut managed_count = 0;
    let mut dispatcher = None;
    for (number, loaded) in prepared.iter_mut().enumerate() {
        let Some(loaded) = loaded else { continue };
        let instance = loaded.instance;
        let name = instance.name();
        let first_free_slot = loaded.next_slot;
        let init = update_init(loaded.init_page, |init: &mut DriverInit| {
            init.first_free_slot = u64::from(first_free_slot);
            *init
        });
        crate::early_println!(
            "🥾 Driver {} for {name}: {} register pages, {} interrupts, {} imports",
            instance.driver.name(),
            init.page_count,
            init.interrupt_count,
            init.import_count
        );
        if instance.driver.dispatcher() {
            // Bound to the Scheduler once every other Thread is known. It
            // is infrastructure, not a driver: the caller's hook never sees it.
            dispatcher = Some(number);
            started += 1;
            continue;
        }
        before_start(&LoadedDriver {
            driver: instance.driver,
            node: name,
            component: &loaded.component,
            thread: loaded.thread,
            init: &init,
            first_free_slot,
            #[cfg(test_image)]
            init_page: loaded.init_page,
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
        for ((thread, time), (priority, cores)) in core::iter::once((loaded.thread, loaded.time))
            .chain(loaded.further_threads.into_iter().flatten())
            .zip(declarations)
        {
            let (core, cores) = placement(cores, online, boot_core);
            let scheduler =
                keys.core_roots[core].map_or(keys.root_scheduler, |root| root.scheduler);
            SchedulerKey::from_key(scheduler)
                .start_thread(thread)
                .unwrap_or_else(|error| panic!("🥾 driver StartThread failed: {:?}", error.code()));
            // The address the nucleus names the Thread by on the board.
            let address = builder.entry(thread).thread_id().map_or(0, |id| id.address);
            crate::early_println!("🥾   thread {address:#x} on core {core}");
            assert!(
                managed_count < MAX_MANAGED_THREADS,
                "🥾 more than {MAX_MANAGED_THREADS} driver Threads for the root dispatcher"
            );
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
        if let Some(root) = builder.entry(keys.root_scheduler).carved_id().ok()
            && let Some(boot) = nucleus.this_core.current_thread
            && managed_count < MAX_MANAGED_THREADS
        {
            nucleus
                .thread_mut(boot)
                .expect("the boot Thread exists")
                .scheduler = Some(root);
            nucleus.join_scheduler(boot, root);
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
        let loaded = prepared[number].as_mut().expect("a loaded dispatcher");
        bind_root_dispatcher(builder, &keys, slots, loaded, &managed[..managed_count]);
    }
    started
}
