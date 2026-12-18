#![no_std]

//! What Kickstart and an EL0 device driver agree on.
//!
//! A driver declares the device tree `compatible` strings it serves with
//! [`driver_compatible!`], in a link section of its own binary. For each
//! enabled node that matches, Kickstart loads one instance of the driver in
//! its own `AddressSpace` and hands it everything through an init page: a
//! [`DriverInit`] record at [`INIT_VA`], whose address the driver's Thread
//! receives in `x0` on its first entry.
//!
//! The record names, as keys in the driver's own table:
//!
//! - the node's register pages: page-sized device Untypeds the driver carves
//!   its device Frames from, or, for a page several drivers share, a copy of
//!   one device Frame ([`map_device_pages`] does both);
//! - one `IRQHandler` per interrupt line of the node (a line listed twice is
//!   issued once, at its first position), every one bound to the driver's
//!   Notification, interrupt *i* signalling bit *i*; each handler is enabled
//!   by its first `Ack`;
//! - for a DMA controller node, the channels it leaves to the ARM
//!   (`brcm,dma-channel-mask`);
//! - the rate of the node's first clock, when the device tree gives it as a
//!   `fixed-clock`;
//! - the Notification, a RAM Untyped (with its physical base and the address
//!   the node's device reaches it at, for DMA buffers), the driver's Time, its
//!   `AddressSpace` and its own table;
//! - an `EventCount` only the driver's own Threads hold, for them to hand
//!   work to each other;
//! - its `Thread.Return` key, for the functions it exports, and one
//!   [`ImportRecord`] per function of another component its
//!   `interfaces/imports.if` uses: the function's Invocation, in the
//!   driver's table, into the instance the driver's node links to with the
//!   `uses ... via` property, with the data area it shares with that instance
//!   (one per instance it calls).
//!
//! A driver that needs more Threads than its interrupt Thread declares their
//! entries with [`driver_threads!`], each with a [`Priority`] for the root
//! dispatcher and the [`CoreSet`] it may run on; [`entry_priority!`] and
//! [`entry_cores!`] set the first Thread's, and a `cores` list in the
//! component's manifest entry overrides every Thread's set. Kickstart starts
//! each on its own stack and Time with the init page's address in `x0`,
//! alongside the first one, on the lowest online core of its set (the boot
//! core for an unpinned Thread); only the first Thread receives the
//! interrupts.
//!
//! The record also carries the component's manifest name and its Threads'
//! stacks, for reports. A component whose image exports
//! [`FAULT_HANDLER_EXPORT`] gets an Invocation of it at
//! `KeySlot::FAULT_HANDLER`, on a stack pool of its own.
mod masters;

pub use masters::{InstallError, Masters};

use {
    core::{
        marker::PhantomData,
        sync::atomic::{AtomicU64, Ordering},
    },
    libmeddle_runtime::ImportRecord,
    libobject::{
        CapError, EventCountKey, FrameKey, KeySlot, KeyTableKey, ObjectType, RawKey, Rights,
        UntypedKey, cache::CACHE_PADDING,
    },
};

/// Name of the section holding a driver's NUL-terminated `compatible`
/// strings.
pub const COMPATIBLE_SECTION: &str = ".driver_compatible";

/// Declare the device tree `compatible` strings a driver serves.
#[macro_export]
macro_rules! driver_compatible {
    ($($compatible:literal),+ $(,)?) => {
        const DRIVER_COMPATIBLE_LIST: &str = concat!($($compatible, "\0"),+);

        #[cfg_attr(target_os = "vesper", unsafe(link_section = ".driver_compatible"))]
        #[used]
        static DRIVER_COMPATIBLE: [u8; DRIVER_COMPATIBLE_LIST.len()] =
            *DRIVER_COMPATIBLE_LIST.as_bytes().first_chunk().unwrap();
    };
}

/// Name of the section that marks a driver as serving only nodes without
/// children (`driver_leaf_nodes_only!`).
pub const LEAF_NODES_ONLY_SECTION: &str = ".driver_leaf_nodes_only";

/// Declare that the driver serves only nodes with no child nodes: Kickstart
/// leaves a matching node with a device on it undriven. An SD host
/// controller's node may hold an SDIO device instead of a card slot (the
/// Raspberry Pi 5's `mmc@1100000` its Wi-Fi chip, `wifi@1`).
#[macro_export]
macro_rules! driver_leaf_nodes_only {
    () => {
        #[cfg_attr(target_os = "vesper", unsafe(link_section = ".driver_leaf_nodes_only"))]
        #[used]
        static DRIVER_LEAF_NODES_ONLY: u8 = 1;
    };
}

/// Name of the section holding the entries of a driver's further Threads.
pub const THREADS_SECTION: &str = ".driver_threads";

/// Most Threads of one driver besides the first.
pub const MAX_FURTHER_THREADS: usize = 4;

/// A Thread's scheduling priority, which the root dispatcher follows: it
/// always runs a runnable Thread of the highest level, and takes turns
/// between the Threads of one level. A level is one byte, so levels can be
/// added between and above these without changing any record that carries
/// one. The kernel knows nothing of it: Kickstart hands it to the root
/// dispatcher (`DispatchInit::priorities`).
///
/// The root dispatcher's starvation guard demotes a Thread above normal to
/// normal once it has run for a whole slice without blocking, until it
/// blocks again (`root_dispatcher::Rounds`). A raised Thread that blocks
/// often but is runnable most of the time still keeps the Threads below it
/// waiting: every Thread above normal must block most of the time and do
/// little work each time it wakes.
#[repr(transparent)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority(pub u8);

impl Priority {
    /// Every Thread's priority unless it declares another.
    pub const NORMAL: Self = Self(0);
    /// Runs ahead of every normal Thread, behind every high one: for cheap
    /// device-interrupt Threads that must not wait behind CPU-bound
    /// programs. The Threads on the path of a key from the USB controller to
    /// the focused window (the controller's interrupt and poller Threads, the
    /// HID component, the compositor's input Thread), and the UART driver's,
    /// whose transmit FIFO drains in tens of microseconds.
    pub const INPUT: Self = Self(1);
    /// Runs ahead of every other Thread: for a Thread with a deadline, such
    /// as an audio playback Thread.
    pub const HIGH: Self = Self(2);
}

/// Name of the one-byte section holding the [`Priority`] of a component's
/// first Thread, the one Kickstart starts at the component's entry.
pub const ENTRY_PRIORITY_SECTION: &str = ".entry_priority";

/// Declare the [`Priority`] of the component's first Thread (normal when
/// not declared): `entry_priority!(Priority::INPUT)`.
#[macro_export]
macro_rules! entry_priority {
    ($priority:expr) => {
        #[cfg_attr(target_os = "vesper", unsafe(link_section = ".entry_priority"))]
        #[used]
        static ENTRY_PRIORITY: $crate::Priority = $priority;
    };
}

/// The cores a Thread may run on (SMP-18, SMP-32): bit `n` for logical core
/// `n`. The encoding holds up to 64 cores, whatever the system has: a
/// component built once names the same cores on every system. The empty set
/// means unpinned: the Thread may run on any core. A set of one core pins
/// the Thread to it.
///
/// Kickstart drops the cores that are not online, those beyond the system's
/// cores among them, and starts a pinned Thread on the lowest core left; a
/// set left empty is unpinned (SMP-34, SMP-35).
#[repr(transparent)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CoreSet(u64);

impl CoreSet {
    /// No pin: any core.
    pub const ANY: Self = Self(0);

    /// The cores of `mask`.
    #[must_use]
    pub const fn from_mask(mask: u64) -> Self {
        Self(mask)
    }

    /// The cores listed in `cores`; one at 64 or above, which a set cannot
    /// name, is left out.
    #[must_use]
    pub const fn of(cores: &[u32]) -> Self {
        let mut mask = 0;
        let mut index = 0;
        while index < cores.len() {
            if cores[index] < u64::BITS {
                mask |= 1 << cores[index];
            }
            index += 1;
        }
        Self::from_mask(mask)
    }

    /// The set as a mask, bit `n` for logical core `n`.
    #[must_use]
    pub const fn mask(self) -> u64 {
        self.0
    }

    /// Whether the set leaves the Thread free to run on any core.
    #[must_use]
    pub const fn is_unpinned(self) -> bool {
        self.0 == 0
    }

    /// The cores of the set that are also in `online` (a mask of the online
    /// cores).
    #[must_use]
    pub const fn within(self, online: u64) -> Self {
        Self(self.0 & online)
    }

    /// The lowest core of the set; `None` for an unpinned set.
    #[must_use]
    pub const fn lowest(self) -> Option<usize> {
        if self.0 == 0 {
            None
        } else {
            Some(self.0.trailing_zeros() as usize)
        }
    }
}

/// Name of the 8-byte section holding the [`CoreSet`] of a component's first
/// Thread.
pub const ENTRY_CORES_SECTION: &str = ".entry_cores";

/// Declare the cores the component's first Thread may run on (any core when
/// not declared): `entry_cores!(CoreSet::of(&[1]))`.
#[macro_export]
macro_rules! entry_cores {
    ($cores:expr) => {
        #[cfg_attr(target_os = "vesper", unsafe(link_section = ".entry_cores"))]
        #[used]
        static ENTRY_CORES: $crate::CoreSet = $cores;
    };
}

/// One entry of the [`THREADS_SECTION`]: a further Thread's entry, its
/// priority in the byte after the entry, and its [`CoreSet`] at byte 16;
/// 24 bytes.
#[repr(C)]
pub struct ThreadDeclaration {
    pub entry: extern "C" fn(u64) -> !,
    pub priority: Priority,
    /// Zero
    pub reserved: [u8; 7],
    pub cores: CoreSet,
}

const _: () = assert!(size_of::<ThreadDeclaration>() == 24);
const _: () = assert!(core::mem::offset_of!(ThreadDeclaration, cores) == 16);

/// Declare the entries of the driver's further Threads, each a
/// `fn(u64) -> !` receiving the init page's address like the first Thread's
/// entry, optionally followed by `=>` and its [`Priority`] (normal when
/// left out) and by `; on` and its [`CoreSet`] (any core when left out):
/// `driver_threads!(playback => Priority::HIGH; on CoreSet::of(&[1]), worker)`.
#[macro_export]
macro_rules! driver_threads {
    (@priority) => {
        $crate::Priority::NORMAL
    };
    (@priority $priority:expr) => {
        $priority
    };
    (@cores) => {
        $crate::CoreSet::ANY
    };
    (@cores $cores:expr) => {
        $cores
    };
    ($($entry:path $(=> $priority:expr)? $(; on $cores:expr)?),+ $(,)?) => {
        #[cfg_attr(target_os = "vesper", unsafe(link_section = ".driver_threads"))]
        #[used]
        static DRIVER_THREADS: [$crate::ThreadDeclaration; [$(stringify!($entry)),+].len()] = [$({
            extern "C" fn thread_entry(init_va: u64) -> ! {
                $entry(init_va)
            }
            $crate::ThreadDeclaration {
                entry: thread_entry,
                priority: $crate::driver_threads!(@priority $($priority)?),
                reserved: [0; 7],
                cores: $crate::driver_threads!(@cores $($cores)?),
            }
        }),+];
        const _: () = assert!(DRIVER_THREADS.len() <= $crate::MAX_FURTHER_THREADS);
    };
}

/// The 2 MiB span where Kickstart maps the data areas shared between clients
/// and exporters (`DriverInit::areas`, `ImportRecord::area_base`): its L3 table
/// is installed in every participant. Each pair's area has one address, the
/// same in both.
pub const DATA_WINDOW_VA: u64 = 0x3a00_0000;

/// Most data areas an exporting driver serves: one per client instance.
pub const MAX_AREAS: usize = 16;

/// The badge bit of a client allowed to arrange the compositor's outputs
/// (`layout #true` on its manifest entry): Kickstart sets it on that client's
/// `compositor_v1` keys, above the base of the client's area. The base is
/// page-aligned, so the bit never collides with it, and
/// [`DriverInit::area_for_badge`] ignores it.
pub const LAYOUT_BADGE: u64 = 1;

/// The 2 MiB span where Kickstart maps a read-only copy of the device tree
/// into a component whose manifest entry says `device-tree #true`
/// (`DriverInit::read_device_tree`): the component reads its own node's
/// properties from it (`DriverInit::node_path`) at start, then unmaps it.
pub const DEVICE_TREE_VA: u64 = 0x3600_0000;

/// Most bytes of the device tree copy: the span at [`DEVICE_TREE_VA`].
pub const MAX_DEVICE_TREE_BYTES: u64 = 2 << 20;

/// Bytes of a node's full path in the init record.
pub const NODE_PATH_BYTES: usize = 96;

/// A client's device tree node, as the badge of its key to an interface that
/// says `badged by node;` (`gpio_v1`): Kickstart badges the key with the
/// node, and the exporter serves a client what that node names only.
///
/// The node is the offset of its `FDT_BEGIN_NODE` token in the device tree
/// blob, the same in Kickstart's tree and in every component's copy
/// (`libdevicetree::Tree::offset`). Bit 63 marks the badge, so a client
/// without a node still has a nonzero badge (zero is an unbadged key) and
/// names nothing.
pub struct NodeBadge;

impl NodeBadge {
    /// The badge bit that marks a node badge.
    const MARK: u64 = 1 << 63;

    /// The badge of a client with the node at `offset`, or without a node.
    #[must_use]
    pub const fn badge(offset: Option<u32>) -> u64 {
        match offset {
            Some(offset) => Self::MARK | offset as u64,
            None => Self::MARK,
        }
    }

    /// The node offset a key's `badge` carries; `None` for a client without
    /// a node and for a badge that is not a node badge (zero, an unbadged
    /// key, among them). Offset zero is the blob's header, never a node.
    #[must_use]
    pub fn offset(badge: u64) -> Option<u32> {
        if badge & Self::MARK == 0 || badge == Self::MARK {
            return None;
        }
        u32::try_from(badge & !Self::MARK).ok()
    }
}

/// Most resources a component maps.
pub const MAX_RESOURCES: usize = 4;

/// Where the init record's [`INIT_PAGES`] pages are mapped in every driver.
pub const INIT_VA: u64 = 0x2000_0000;
/// The 2 MiB span holding the driver's guarded stack.
pub const STACK_REGION: u64 = 0x3000_0000;
/// Bytes of [`STACK_REGION`]: every page of it that is not a stack is
/// unmapped, a guard.
pub const STACK_REGION_BYTES: u64 = 0x20_0000;

/// The export Kickstart installs as a component's fault handler
/// (`KeySlot::FAULT_HANDLER`) when the image has one (`liblog_client`'s,
/// which reports the fault on the log channel).
pub const FAULT_HANDLER_EXPORT: &str = "vesper_fault_entry";

/// Bytes of [`DriverInit::name`].
pub const NAME_BYTES: usize = 32;

/// One Thread's mapped stack, `[bottom, top)`, with an unmapped guard page
/// right below `bottom`; both zero for no Thread.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StackSpan {
    pub bottom: u64,
    pub top: u64,
}
/// The 2 MiB span where a driver maps its device pages: its L3 table is
/// installed, so only Frames need mapping there.
pub const DEVICE_WINDOW_VA: u64 = 0x3800_0000;

/// Where a component that imports `fb_v1` or `display_v1` maps the
/// framebuffer's Frames ([`MapWindow`]): `FB_WINDOW_SPANS` consecutive 2 MiB
/// spans.
pub const FB_WINDOW_VA: u64 = 0x3e00_0000;

/// Where surface memory is mapped, in a component that imports `compositor_v1`
/// (the client) and in the compositor: `SURFACE_SLOTS` windows of
/// `SURFACE_SPANS` 2 MiB spans each, window `n` at `SURFACE_WINDOW_VA` plus
/// `n * SURFACE_SLOT_BYTES`. A surface is made of whole 2 MiB Frames, so only
/// the second-level table of the component's `AddressSpace` is needed
/// ([`MapWindow::l2`]).
pub const SURFACE_WINDOW_VA: u64 = 0x2400_0000;

/// 2 MiB spans, and so Frames, of one surface window.
pub const SURFACE_SPANS: usize = 8;

/// Bytes of address space of one surface window.
pub const SURFACE_SLOT_BYTES: u64 = SURFACE_SPANS as u64 * (2 << 20);

/// Surface windows a component has.
pub const SURFACE_SLOTS: usize = 8;

/// Where the compositor maps its back buffers, one per output, one after
/// another in `BACK_BUFFER_SPANS` spans, from the surface windows' end.
pub const BACK_BUFFER_VA: u64 = SURFACE_WINDOW_VA + SURFACE_SLOTS as u64 * SURFACE_SLOT_BYTES;

/// 2 MiB spans, and so Frames, of the back buffers together: two outputs of
/// 2560x1440 (eight each), the largest the framebuffer window holds.
pub const BACK_BUFFER_SPANS: usize = 16;

/// Spans of 2 MiB in the framebuffer window, and so the spare page tables a
/// component receives: a 2560x1440 framebuffer (14,745,600 bytes) at any
/// alignment touches nine. The fb driver leaves out modes that do not fit.
pub const FB_WINDOW_SPANS: usize = 9;

/// Most register ranges of one node.
pub const MAX_REGIONS: usize = 4;
/// Most register pages of one node.
pub const MAX_DEVICE_PAGES: usize = 32;
/// [`DriverInit::memory_bus`] when the device cannot reach the driver's memory.
pub const NO_BUS_ADDRESS: u64 = u64::MAX;

/// Most `VideoCore` memory blocks one driver receives.
pub const MAX_VIDEO_BLOCKS: usize = 8;

/// Most functions of other components one driver imports (Wood, the most,
/// imports 17); 28 keeps the record within its page.
pub const MAX_IMPORTS: usize = 28;

/// Most interrupts of one node: one Notification bit each.
pub const MAX_INTERRUPTS: usize = 16;

/// One `reg` range of the node, as a CPU physical address range.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub size: u64,
}

/// [`DevicePage::kind`]: a page-sized device Untyped.
pub const PAGE_UNTYPED: u64 = 0;
/// [`DevicePage::kind`]: a copy of a device Frame other drivers also hold.
pub const PAGE_FRAME: u64 = 1;

/// One register page of the node.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DevicePage {
    /// The page's physical address
    pub paddr: u64,
    /// Wire key in the driver's table
    pub key: u64,
    /// [`PAGE_UNTYPED`] or [`PAGE_FRAME`]
    pub kind: u64,
}

/// One interrupt of the node.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Interrupt {
    /// Wire key of its `IRQHandler` in the driver's table
    pub handler: u64,
    /// The Notification bits it signals
    pub bits: u64,
    /// The interrupt line
    pub line: u64,
}

/// One aligned block of device memory outside every register range: a device
/// Untyped in the driver's table (`VideoCore` memory, a PCI window).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeviceBlock {
    /// Wire key of the device Untyped in the driver's table
    pub key: u64,
    /// Physical base of the block
    pub base: u64,
    /// Size of the block as a power of two
    pub size_bits: u64,
}

impl DeviceBlock {
    /// Physical address just past the block.
    pub const fn end(&self) -> u64 {
        self.base + (1 << self.size_bits)
    }
}

/// Most outbound or inbound windows of one PCI host bridge.
pub const MAX_PCI_WINDOWS: usize = 4;
/// Most device memory blocks a PCI host bridge's outbound windows split into.
pub const MAX_WINDOW_BLOCKS: usize = 8;
/// Most resets of one node a PCI host bridge driver receives.
pub const MAX_RESETS: usize = 4;
/// Most [`PciChild`] records.
pub const MAX_PCI_CHILDREN: usize = 4;
/// Bytes of [`Reset::name`].
pub const RESET_NAME_BYTES: usize = 8;
/// A [`PciHost`] index naming nothing.
pub const NONE_INDEX: u64 = u64::MAX;

/// [`PciWindow::space`]: the `phys.hi` space codes of the PCI bus binding.
pub const PCI_SPACE_IO: u64 = 1;
pub const PCI_SPACE_MEMORY32: u64 = 2;
pub const PCI_SPACE_MEMORY64: u64 = 3;

/// One window of a PCI host bridge, from its node's `ranges` (outbound) or
/// `dma-ranges` (inbound).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PciWindow {
    /// The address on the PCI side
    pub pci: u64,
    /// The CPU physical address
    pub cpu: u64,
    pub size: u64,
    /// The space code: [`PCI_SPACE_MEMORY32`], [`PCI_SPACE_MEMORY64`] or
    /// [`PCI_SPACE_IO`]
    pub space: u64,
    /// One for a prefetchable window
    pub prefetchable: u64,
}

/// [`MsiParent::kind`]: the node names no MSI controller.
pub const MSI_NONE: u64 = 0;
/// [`MsiParent::kind`]: the bridge serves its own MSIs (its `msi-parent` is
/// itself).
pub const MSI_OWN: u64 = 1;
/// [`MsiParent::kind`]: another node serves them, one interrupt line per
/// vector (`brcm,bcm2712-mip`).
pub const MSI_CONTROLLER: u64 = 2;

/// Where a PCI host bridge's MSIs go.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MsiParent {
    /// [`MSI_NONE`], [`MSI_OWN`] or [`MSI_CONTROLLER`]
    pub kind: u64,
    /// For [`MSI_CONTROLLER`]: the controller's registers, by index in
    /// [`DriverInit::regions`]
    pub region: u64,
    /// For [`MSI_CONTROLLER`]: the PCI address devices write their MSIs to
    /// (its second `reg` entry, untranslated)
    pub doorbell: u64,
    /// For [`MSI_OWN`]: the bridge's `msi` line, by index in
    /// [`DriverInit::interrupts`], or [`NONE_INDEX`]
    pub interrupt: u64,
}

/// One driver of a function behind the bridge, which imports `pci_v1`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PciChild {
    /// The badge of its `pci_v1` keys: the base of the data area it shares
    /// with the bridge's driver
    pub badge: u64,
    /// Its function's routing ID (`bus << 8 | device << 3 | function`), from
    /// its device-tree node
    pub function: u64,
    /// A key in the bridge driver's table that signals the child's
    /// Notification (`SEND`), zero for none
    pub msi_key: u64,
    /// The bits it signals: the child's MSI bit, after its interrupts' bits
    pub msi_bits: u64,
}

/// One reset of the node, from its `resets`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reset {
    /// The reset controller's registers, by index in [`DriverInit::regions`]
    pub region: u64,
    /// The reset's specifier cell (zero for a controller with one reset)
    pub id: u64,
    /// Its `reset-names` entry, NUL-padded
    pub name: [u8; RESET_NAME_BYTES],
}

impl Reset {
    /// Its `reset-names` entry ("" if it has none or it is not UTF-8).
    pub fn name(&self) -> &str {
        let len = self
            .name
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(RESET_NAME_BYTES);
        core::str::from_utf8(&self.name[..len]).unwrap_or("")
    }
}

/// What a PCI host bridge driver receives (manifest `pci-host #true`): its
/// node's windows, the device memory behind the outbound ones, its MSI
/// controller and its resets. The registers of the MSI controller and of the
/// reset controllers follow the node's own in [`DriverInit::regions`] and
/// [`DriverInit::pages`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciHost {
    pub window_count: u64,
    /// Outbound: CPU addresses that reach PCI (`ranges`)
    pub windows: [PciWindow; MAX_PCI_WINDOWS],
    pub inbound_count: u64,
    /// Inbound: PCI addresses that reach the CPU's side (`dma-ranges`)
    pub inbound: [PciWindow; MAX_PCI_WINDOWS],
    pub block_count: u64,
    /// Device Untypeds over the outbound windows' memory
    pub blocks: [DeviceBlock; MAX_WINDOW_BLOCKS],
    pub msi: MsiParent,
    pub reset_count: u64,
    pub resets: [Reset; MAX_RESETS],
    pub child_count: u64,
    /// The drivers of functions behind the bridge
    pub children: [PciChild; MAX_PCI_CHILDREN],
}

impl PciHost {
    /// A record with nothing in it.
    pub const EMPTY: Self = Self {
        window_count: 0,
        windows: [PciWindow {
            pci: 0,
            cpu: 0,
            size: 0,
            space: 0,
            prefetchable: 0,
        }; MAX_PCI_WINDOWS],
        inbound_count: 0,
        inbound: [PciWindow {
            pci: 0,
            cpu: 0,
            size: 0,
            space: 0,
            prefetchable: 0,
        }; MAX_PCI_WINDOWS],
        block_count: 0,
        blocks: [DeviceBlock {
            key: 0,
            base: 0,
            size_bits: 0,
        }; MAX_WINDOW_BLOCKS],
        msi: MsiParent {
            kind: MSI_NONE,
            region: NONE_INDEX,
            doorbell: 0,
            interrupt: NONE_INDEX,
        },
        reset_count: 0,
        resets: [Reset {
            region: NONE_INDEX,
            id: 0,
            name: [0; RESET_NAME_BYTES],
        }; MAX_RESETS],
        child_count: 0,
        children: [PciChild {
            badge: 0,
            function: 0,
            msi_key: 0,
            msi_bits: 0,
        }; MAX_PCI_CHILDREN],
    };

    /// The drivers of functions behind the bridge.
    pub fn children(&self) -> &[PciChild] {
        &self.children[..clamp(self.child_count, MAX_PCI_CHILDREN)]
    }

    /// The child whose `pci_v1` keys carry `badge`, with its index.
    pub fn child(&self, badge: u64) -> Option<(usize, &PciChild)> {
        self.children()
            .iter()
            .enumerate()
            .find(|(_, child)| child.badge == badge && badge != 0)
    }

    /// The outbound windows.
    pub fn windows(&self) -> &[PciWindow] {
        &self.windows[..clamp(self.window_count, MAX_PCI_WINDOWS)]
    }

    /// The inbound windows.
    pub fn inbound(&self) -> &[PciWindow] {
        &self.inbound[..clamp(self.inbound_count, MAX_PCI_WINDOWS)]
    }

    /// The device memory blocks over the outbound windows.
    pub fn blocks(&self) -> &[DeviceBlock] {
        &self.blocks[..clamp(self.block_count, MAX_WINDOW_BLOCKS)]
    }

    /// The node's resets, in `resets` order.
    pub fn resets(&self) -> &[Reset] {
        &self.resets[..clamp(self.reset_count, MAX_RESETS)]
    }

    /// The reset `reset-names` calls `name`.
    pub fn reset(&self, name: &str) -> Option<&Reset> {
        self.resets().iter().find(|reset| reset.name() == name)
    }
}

/// The data area an exporting driver shares with one client instance.
///
/// Kickstart badges the client's keys with the area's `base`, so the exporter tells
/// its callers apart by the badge of the
/// key a call came through ([`DriverInit::area_for_badge`]).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportedArea {
    /// Base of the data area, at the same address in the client
    pub base: u64,
    /// Bytes of the data area
    pub len: u64,
    /// Base of the io-channel's control page, at the same address in the client
    /// (zero: none); the channel's data area follows it
    pub channel_base: u64,
    /// Wire key, in the driver's table, of the `EventCount` the driver advances
    /// after completing packets of the channel (zero: none)
    pub channel_event: u64,
}

/// The init page's record.
/// The keys of a client attached to a serial driver's channel (see
/// `libserial-channel`), in the client's table: zero where the client is not
/// attached. The control page and data area are already mapped read/write at
/// `CONTROL_VA` and `DATA_AREA_VA` there.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SerialKeys {
    /// The transmit channel's submit `EventCount`, to advance after submitting
    /// packets (`SEND`)
    pub transmit_submitted: u64,
    /// The transmit channel's completion `EventCount` (`RECV`)
    pub transmit_completed: u64,
    /// The receive channel's completion `EventCount` (`RECV`)
    pub receive_completed: u64,
}

/// Most Threads the root dispatcher can be handed ([`DispatchInit`]).
pub const MAX_DISPATCHED_THREADS: usize = 80;

/// The 2 MiB span where Kickstart maps the root dispatcher's dispatch area,
/// read/write, in the dispatcher alone: a [`DispatchInit`], its core table of
/// `core_count` [`CoreDispatch`] entries right after it, and from
/// [`DispatchInit::core_state`] on each core's own state, zeroed. No other
/// component has one, so no other component's records depend on how many
/// cores the system has.
pub const DISPATCH_VA: u64 = 0x3c20_0000;

/// Bytes of the root dispatcher's own state for each core, at
/// `core_state + core * DISPATCH_CORE_BYTES`: exactly the dispatcher's
/// per-core state, which it checks, a multiple of [`CACHE_PADDING`] so that
/// one core's state shares no cache line with another's.
pub const DISPATCH_CORE_BYTES: u64 = 2176;
const _: () = assert!(DISPATCH_CORE_BYTES.is_multiple_of(CACHE_PADDING as u64));

/// Most cores a dispatch area describes: as many as a [`CoreSet`] names.
pub const MOST_DISPATCHED_CORES: usize = u64::BITS as usize;

/// One core's root Scheduler, as the root dispatcher's Thread on that core
/// sees it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreDispatch {
    /// The core's root Scheduler (`WRITE`); zero for a core that is not
    /// online
    pub scheduler: u64,
    /// The core's root Time (`READ`, `WRITE`, `WEAVE`), the authority to
    /// weave Times of that core from any core; zero for a core that is not
    /// online
    pub time: u64,
    /// Where the Scheduler's record table is mapped
    pub records: u64,
    /// Highest record slot in use
    pub slot_count: u64,
    /// The index, among all the managed Threads, of the Thread whose record
    /// is in this core's slot 1 ([`Dispatch::index`])
    pub first_index: u64,
}

/// What the root dispatcher needs to find the Threads it dispatches, at the
/// start of its dispatch area ([`DISPATCH_VA`], read as a [`Dispatch`]). The
/// dispatcher has one Thread per online core, each started with its core's
/// logical index in `x0` and dispatching that core's root Scheduler
/// (`cores[index]`, of the core table after this record). Each Scheduler's record table is
/// mapped read-only at its `records`. Every managed Thread has an index
/// among all of them: on core `c`, the record in slot `s` (1 up to that
/// core's `slot_count`) is the Thread of index `i = cores[c].first_index +
/// s - 1`, whose key (first incarnation) is at slot `first_thread_key_slot +
/// 1 + i` of the dispatcher's table, whose own Time's key is at
/// `first_time_key_slot + 1 + i`, whose [`Priority`] level is `priorities[i]`
/// and whose [`CoreSet`] is `core_sets[i]` (that is where Kickstart starts
/// them; the dispatchers move Threads between cores afterwards, SMP-36). Each
/// core's table holds `capacity` records, so any core can take in every
/// managed Thread, and the dispatcher's table slots
/// `first_spare_slot..first_spare_slot + spare_slot_count` are free for the
/// Times it weaves for moved Threads.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchInit {
    /// Entries of the core table right after this record: the highest online
    /// core's logical index plus one
    pub core_count: u64,
    /// Where the cores' own state starts, page-aligned and zeroed, each
    /// core's [`DISPATCH_CORE_BYTES`] after the previous one's, by logical
    /// index
    pub core_state: u64,
    /// Bytes between records
    pub stride: u64,
    pub first_thread_key_slot: u64,
    /// Where the managed Threads' own Times' keys start; zero for a Thread
    /// with no Time of its own (the boot Thread)
    pub first_time_key_slot: u64,
    /// Record slots each core's table holds, from slot 1 on
    pub capacity: u64,
    /// The first of the dispatcher's free table slots
    pub first_spare_slot: u64,
    /// How many free table slots follow `first_spare_slot`
    pub spare_slot_count: u64,
    /// Each managed Thread's priority level, by index
    pub priorities: [Priority; MAX_DISPATCHED_THREADS],
    /// Each managed Thread's cores, by index: what it declared or its
    /// manifest entry says, without the cores that are not online
    pub core_sets: [CoreSet; MAX_DISPATCHED_THREADS],
}

// The core table follows the record directly.
const _: () = assert!(size_of::<DispatchInit>().is_multiple_of(align_of::<CoreDispatch>()));

impl DispatchInit {
    /// Bytes of the record and a core table of `core_count` entries: where
    /// the dispatch area's pages before `core_state` are filled to.
    #[must_use]
    pub const fn table_bytes(core_count: usize) -> usize {
        size_of::<Self>() + core_count * size_of::<CoreDispatch>()
    }
}

/// The root dispatcher's dispatch area as it reads it: the record and its
/// core table.
#[derive(Debug, Clone, Copy)]
pub struct Dispatch<'a> {
    pub init: &'a DispatchInit,
    /// Each core's root Scheduler, by logical index
    pub cores: &'a [CoreDispatch],
}

impl Dispatch<'static> {
    /// The dispatch area Kickstart mapped at [`DISPATCH_VA`].
    ///
    /// # Safety
    ///
    /// Kickstart mapped and wrote the area before starting the dispatcher,
    /// and nothing writes its record or core table afterwards.
    ///
    /// # Panics
    ///
    /// If the record describes more than [`MOST_DISPATCHED_CORES`] cores.
    #[must_use]
    pub unsafe fn mapped() -> Self {
        // SAFETY: per the contract above.
        let init = unsafe { &*(DISPATCH_VA as *const DispatchInit) };
        let core_count = usize::try_from(init.core_count)
            .ok()
            .filter(|&count| count <= MOST_DISPATCHED_CORES)
            .unwrap_or_else(|| panic!("dispatch area: {} cores", init.core_count));
        let table = (DISPATCH_VA + size_of::<DispatchInit>() as u64) as *const CoreDispatch;
        // SAFETY: Kickstart wrote `core_count` entries right after the record.
        let cores = unsafe { core::slice::from_raw_parts(table, core_count) };
        Self { init, cores }
    }
}

impl Dispatch<'_> {
    /// The index of the Thread whose record is in `slot` of core `core`'s
    /// table; `None` for a slot outside that core's records.
    #[must_use]
    pub fn index(&self, core: usize, slot: usize) -> Option<usize> {
        let own = self.cores.get(core)?;
        let slot_count = usize::try_from(own.slot_count).ok()?;
        if slot == 0 || slot > slot_count {
            return None;
        }
        usize::try_from(own.first_index)
            .ok()?
            .checked_add(slot - 1)
            .filter(|&index| index < MAX_DISPATCHED_THREADS)
    }

    /// The priority of the Thread in `slot` of core `core` (normal for a slot
    /// outside that core's records).
    #[must_use]
    pub fn priority(&self, core: usize, slot: usize) -> Priority {
        self.index(core, slot)
            .map_or(Priority::NORMAL, |index| self.init.priorities[index])
    }

    /// The cores the Thread in `slot` of core `core` may run on (any for a
    /// slot outside that core's records).
    #[must_use]
    pub fn core_set(&self, core: usize, slot: usize) -> CoreSet {
        self.index(core, slot)
            .map_or(CoreSet::ANY, |index| self.init.core_sets[index])
    }

    /// The dispatcher-table slot of the key to the Thread in `slot` of core
    /// `core`; `None` for a slot outside that core's records.
    #[must_use]
    pub fn thread_key_slot(&self, core: usize, slot: usize) -> Option<u64> {
        let index = u64::try_from(self.index(core, slot)?).ok()?;
        self.init.first_thread_key_slot.checked_add(1 + index)
    }

    /// How many Threads Kickstart hands over: every core's, together.
    #[must_use]
    pub fn thread_count(&self) -> usize {
        self.cores
            .iter()
            .map(|core| usize::try_from(core.slot_count).unwrap_or(0))
            .sum()
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DriverInit {
    /// Which of the driver's `compatible` strings the node matched, by its
    /// position in [`driver_compatible!`]
    pub compatible_index: u64,
    /// The driver's own `AddressSpace` (`MAP`)
    pub address_space: u64,
    /// The driver's own table (`INSTALL`), for Retype destinations
    pub table: u64,
    /// First slot of the driver's table nothing occupies
    pub first_free_slot: u64,
    /// The driver's `Thread.Return` key, which every function it exports
    /// records (`libobject::export::init_return_key`) before answering
    pub return_key: u64,
    /// The Notification the node's interrupts signal (`RECV`)
    pub notification: u64,
    /// A RAM Untyped for the driver's own objects
    pub memory: u64,
    /// Physical base of `memory`
    pub memory_paddr: u64,
    /// Where the node's device reaches `memory` through its buses' `dma-ranges`
    /// (the address to give it for DMA), or [`NO_BUS_ADDRESS`]
    pub memory_bus: u64,
    /// Bytes `memory` covers
    pub memory_size: u64,
    /// The Time the driver's first Thread runs on
    pub time: u64,
    /// An `EventCount` only the driver's Threads hold (`SEND | RECV`)
    pub event_count: u64,
    /// A `DebugConsole` key (`WRITE`) for the panic handler; only in a
    /// `debug_kernel` build
    #[cfg(debug_kernel)]
    pub debug_console: u64,
    /// A Notification key (`SEND`) a test kernel grants, which the component
    /// signals ([`report`]) at the milestone the test waits for; zero when the
    /// test grants none. Only in a `test_image` build
    #[cfg(test_image)]
    pub report: u64,
    pub region_count: u64,
    pub page_count: u64,
    pub interrupt_count: u64,
    pub regions: [Region; MAX_REGIONS],
    pub pages: [DevicePage; MAX_DEVICE_PAGES],
    pub interrupts: [Interrupt; MAX_INTERRUPTS],
    /// The rate of the node's first clock in Hz, when the device tree gives it
    /// as a `fixed-clock`; zero for a clock another provider runs (the
    /// firmware, through the mailbox) and for a node without clocks
    pub clock_hz: u64,
    /// The AMBA peripheral ID the node states in place of its ID registers
    /// (`arm,primecell-periphid`); zero when it has none, and its registers
    /// are to be read
    pub primecell_id: u64,
    /// The `VideoCore` memory a driver that asked for it holds: the memory the
    /// firmware allocates framebuffers in, outside every other Untyped
    pub video_count: u64,
    pub video: [DeviceBlock; MAX_VIDEO_BLOCKS],
    pub import_count: u64,
    /// Data areas shared with the clients that call this driver's exports
    pub area_count: u64,
    /// The stack pool calls into this driver's exports run on, as its wire
    /// handle (zero: the driver exports nothing)
    pub export_pool: u64,
    pub areas: [ExportedArea; MAX_AREAS],
    /// The functions of other components the driver imports (its
    /// `interfaces/imports.if`), each linked through its device tree node
    pub imports: [ImportRecord; MAX_IMPORTS],
    /// The keys of the serial channel Kickstart attached the component to, if
    /// its manifest entry says `serial #true`
    pub serial: SerialKeys,
    /// What the component needs to map a framebuffer or surfaces, if it
    /// imports `fb_v1` or `compositor_v1`
    pub map_window: MapWindow,
    pub resource_count: u64,
    /// The bundled resources mapped read-only in the component, in the order
    /// its manifest entry names them (`resources "..." ...`)
    pub resources: [ResourceRecord; MAX_RESOURCES],
    /// The component's manifest name, NUL-padded (cut at [`NAME_BYTES`])
    pub name: [u8; NAME_BYTES],
    /// The stack of each Thread Kickstart starts: the first Thread's, then
    /// the further Threads' in declaration order
    pub thread_stacks: [StackSpan; 1 + MAX_FURTHER_THREADS],
    /// What a PCI host bridge driver receives; empty for every other
    /// component
    pub pci: PciHost,
    /// Bytes of the device tree copy mapped read-only at [`DEVICE_TREE_VA`],
    /// if the manifest entry says `device-tree #true` (zero: none)
    pub device_tree_len: u64,
    /// The key of the copy's first page Frame, which holds that page's
    /// mapping; the further pages' keys follow it in consecutive slots
    /// ([`DriverInit::read_device_tree`] unmaps them)
    pub device_tree_key: u64,
    /// The full path of the component's node (`/soc/spi@7e204000/panel@0`),
    /// NUL-padded; empty for a program, which has no node
    pub node_path: [u8; NODE_PATH_BYTES],
}

/// The page tables Kickstart provisions for mapping a framebuffer at
/// [`FB_WINDOW_VA`] and surfaces at [`SURFACE_WINDOW_VA`].
///
/// A 2 MiB Frame maps as a block in the second-level table, a 4 KiB Frame
/// needs a last-level table below it; which spans need which depends on where
/// the firmware puts the framebuffer, so the tables come uninstalled, to be
/// installed (`PageTable.Map` into `l2`) for the spans that hold 4 KiB Frames.
/// `l2` is zero when the component imports neither `fb_v1` nor
/// `compositor_v1`, and `tables` are zero when it imports no `fb_v1`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MapWindow {
    /// The second-level `PageTable` of the component's `AddressSpace`
    pub l2: u64,
    /// Uninstalled last-level `PageTable`s
    pub tables: [u64; FB_WINDOW_SPANS],
}

/// Where one bundled resource is mapped, read-only.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ResourceRecord {
    pub base: u64,
    /// Bytes of the file
    pub len: u64,
}

/// Pages of the init record Kickstart maps at [`INIT_VA`].
pub const INIT_PAGES: u32 = 2;
const _: () = assert!(size_of::<DriverInit>() <= INIT_PAGES as usize * 4096);

impl DriverInit {
    /// A record with nothing in it.
    pub const EMPTY: Self = Self {
        compatible_index: 0,
        address_space: 0,
        table: 0,
        first_free_slot: 0,
        return_key: 0,
        notification: 0,
        memory: 0,
        memory_paddr: 0,
        memory_bus: NO_BUS_ADDRESS,
        memory_size: 0,
        time: 0,
        event_count: 0,
        #[cfg(debug_kernel)]
        debug_console: 0,
        #[cfg(test_image)]
        report: 0,
        region_count: 0,
        page_count: 0,
        interrupt_count: 0,
        regions: [Region { start: 0, size: 0 }; MAX_REGIONS],
        pages: [DevicePage {
            paddr: 0,
            key: 0,
            kind: 0,
        }; MAX_DEVICE_PAGES],
        interrupts: [Interrupt {
            handler: 0,
            bits: 0,
            line: 0,
        }; MAX_INTERRUPTS],
        clock_hz: 0,
        primecell_id: 0,
        video_count: 0,
        video: [DeviceBlock {
            key: 0,
            base: 0,
            size_bits: 0,
        }; MAX_VIDEO_BLOCKS],
        import_count: 0,
        area_count: 0,
        export_pool: 0,
        areas: [ExportedArea {
            base: 0,
            len: 0,
            channel_base: 0,
            channel_event: 0,
        }; MAX_AREAS],
        imports: [ImportRecord {
            type_code: 0,
            function: 0,
            invocation: 0,
            area_base: 0,
            area_len: 0,
            channel_base: 0,
            channel_event: 0,
        }; MAX_IMPORTS],
        serial: SerialKeys {
            transmit_submitted: 0,
            transmit_completed: 0,
            receive_completed: 0,
        },
        map_window: MapWindow {
            l2: 0,
            tables: [0; FB_WINDOW_SPANS],
        },
        resource_count: 0,
        resources: [ResourceRecord { base: 0, len: 0 }; MAX_RESOURCES],
        name: [0; NAME_BYTES],
        thread_stacks: [StackSpan { bottom: 0, top: 0 }; 1 + MAX_FURTHER_THREADS],
        pci: PciHost::EMPTY,
        device_tree_len: 0,
        device_tree_key: 0,
        node_path: [0; NODE_PATH_BYTES],
    };

    /// Run `read` on the device tree, as bytes, if the component asked for it
    /// (`device-tree #true`), then unmap the copy: a component reads what it
    /// needs at start and keeps none of the tree. Kickstart maps one shared
    /// copy read-only at [`DEVICE_TREE_VA`] into every such component; call
    /// this once (the copy is gone afterwards). `None` without a copy.
    ///
    /// # Panics
    ///
    /// If a page of the copy does not unmap: Kickstart handed its keys wrong.
    pub fn read_device_tree<R>(&self, read: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let len = usize::try_from(self.device_tree_len)
            .ok()
            .filter(|&len| len != 0)?;
        // SAFETY: mapped read-only by Kickstart at `DEVICE_TREE_VA` for `len`
        // bytes until the unmap below; `read` cannot keep the borrow.
        let result = read(unsafe { core::slice::from_raw_parts(DEVICE_TREE_VA as *const u8, len) });
        let first = RawKey::from_wire(self.device_tree_key);
        for page in 0..self.device_tree_len.div_ceil(libmeddle_runtime::PAGE_BYTES) {
            let slot = KeySlot(first.slot().0 + u32::try_from(page).unwrap_or(u32::MAX));
            FrameKey::from_key(RawKey::new(slot, first.incarnation()))
                .unmap()
                .unwrap_or_else(|error| {
                    panic!(
                        "device tree page {page}: Frame.Unmap failed: {:?}",
                        error.code()
                    )
                });
        }
        Some(result)
    }

    /// The full path of the component's node, if it has one (and it is UTF-8).
    pub fn node_path(&self) -> Option<&str> {
        let len = self
            .node_path
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(NODE_PATH_BYTES);
        core::str::from_utf8(&self.node_path[..len])
            .ok()
            .filter(|path| !path.is_empty())
    }

    /// Record `path` as the node's path; `None` (nothing recorded) when it
    /// does not fit [`NODE_PATH_BYTES`].
    pub fn set_node_path(&mut self, path: &str) -> Option<()> {
        if path.len() > NODE_PATH_BYTES {
            return None;
        }
        self.node_path = [0; NODE_PATH_BYTES];
        self.node_path[..path.len()].copy_from_slice(path.as_bytes());
        Some(())
    }

    /// The component's manifest name ("?" if it is not UTF-8).
    pub fn name(&self) -> &str {
        let len = self
            .name
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(NAME_BYTES);
        core::str::from_utf8(&self.name[..len]).unwrap_or("?")
    }

    /// Record `name`, cut at [`NAME_BYTES`].
    pub fn set_name(&mut self, name: &str) {
        let len = name.len().min(NAME_BYTES);
        self.name = [0; NAME_BYTES];
        self.name[..len].copy_from_slice(&name.as_bytes()[..len]);
    }

    /// The stacks of the Threads Kickstart started, by Thread number (0 is
    /// the first Thread).
    pub fn thread_stacks(&self) -> impl Iterator<Item = (usize, StackSpan)> + '_ {
        self.thread_stacks
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, span)| span.top != 0)
    }

    /// The node's register ranges.
    pub fn regions(&self) -> &[Region] {
        &self.regions[..clamp(self.region_count, MAX_REGIONS)]
    }

    /// The node's register pages, by address.
    pub fn pages(&self) -> &[DevicePage] {
        &self.pages[..clamp(self.page_count, MAX_DEVICE_PAGES)]
    }

    /// The blocks of `VideoCore` memory the driver holds.
    pub fn video(&self) -> &[DeviceBlock] {
        &self.video[..clamp(self.video_count, MAX_VIDEO_BLOCKS)]
    }
    /// The data areas shared with the driver's clients.
    pub fn areas(&self) -> &[ExportedArea] {
        &self.areas[..clamp(self.area_count, MAX_AREAS)]
    }

    /// The client whose Invocation key carries `badge`, with the position of its
    /// area in [`areas`](Self::areas): Kickstart badges each client's keys with the
    /// base of the area it shares with the exporter, so a function that receives
    /// the badge of the key it was called through knows its caller. The
    /// [`LAYOUT_BADGE`] bit, which says what the caller may do, is ignored.
    pub fn area_for_badge(&self, badge: u64) -> Option<(usize, ExportedArea)> {
        let base = badge & !LAYOUT_BADGE;
        if base == 0 {
            return None;
        }
        self.areas()
            .iter()
            .position(|area| area.base == base)
            .map(|index| (index, self.areas[index]))
    }

    /// The functions of other components the driver imports.
    pub fn imports(&self) -> &[ImportRecord] {
        &self.imports[..clamp(self.import_count, MAX_IMPORTS)]
    }
    /// The component's bundled resource `index`, as bytes: Kickstart maps it
    /// read-only for the component's lifetime.
    pub fn resource(&self, index: usize) -> Option<&'static [u8]> {
        let record = self.resources[..clamp(self.resource_count, MAX_RESOURCES)].get(index)?;
        let len = usize::try_from(record.len).ok()?;
        // SAFETY: mapped read-only by Kickstart at `base` for `len` bytes.
        Some(unsafe { core::slice::from_raw_parts(record.base as *const u8, len) })
    }
    /// The node's interrupts, in device tree order, each line once: a line
    /// the node lists again later keeps only its first position.
    pub fn interrupts(&self) -> &[Interrupt] {
        &self.interrupts[..clamp(self.interrupt_count, MAX_INTERRUPTS)]
    }
}

fn clamp(count: u64, limit: usize) -> usize {
    usize::try_from(count).map_or(limit, |count| count.min(limit))
}

/// The driver's init record. In a `debug_kernel` build its `DebugConsole`
/// key, if it has one, becomes the panic console
/// (`libobject::debug_console::set_panic_console`).
///
/// # Safety
///
/// Only in a driver Kickstart loaded, with `address` the value its Thread
/// received in `x0`: Kickstart maps the record there before the Thread runs
/// and never changes it.
pub unsafe fn driver_init(address: u64) -> &'static DriverInit {
    // SAFETY: forwarded caller contract.
    let init = unsafe { &*(address as *const DriverInit) };
    #[cfg(debug_kernel)]
    if init.debug_console != 0 {
        libobject::debug_console::set_panic_console(RawKey::from_wire(init.debug_console));
    }
    init
}

/// Map every register page of `init` at consecutive pages from
/// [`DEVICE_WINDOW_VA`], read/write and never executable, carving a device
/// Frame from each page Untyped into the driver's table from
/// `init.first_free_slot`. Returns the first free slot afterwards.
///
/// # Errors
///
/// The first failing Retype or `Frame.Map`.
pub fn map_device_pages(init: &DriverInit) -> Result<u64, CapError> {
    let table = KeyTableKey::from_key(RawKey::from_wire(init.table));
    let address_space = RawKey::from_wire(init.address_space);
    let mut slot = init.first_free_slot;
    for (index, page) in init.pages().iter().enumerate() {
        let frame = if page.kind == PAGE_UNTYPED {
            let destination =
                u32::try_from(slot).map_err(|_overflow| CapError::InvalidOperation)?;
            slot += 1;
            UntypedKey::from_key(RawKey::from_wire(page.key)).retype(
                ObjectType::FRAME,
                12,
                0,
                1,
                &table,
                destination,
                Rights(Rights::READ | Rights::WRITE),
            )?
        } else {
            RawKey::from_wire(page.key)
        };
        FrameKey::from_key(frame).map(
            address_space,
            device_page_va(index),
            Rights(Rights::READ | Rights::WRITE),
            libobject::FrameAttribute::Default,
        )?;
    }
    Ok(slot)
}

/// Width of a driver table's slot index (its tables are 256 entries).
const SLOT_BITS: u32 = 8;

/// A key to `slot` of the driver's own table, whose key is `table`, as
/// installed into a fresh slot (first incarnation): how a driver names what
/// its loader or a client put at a slot both agreed on.
pub fn local_key(table: u64, slot: u32) -> RawKey {
    let guard_bits = RawKey::from_wire(table).slot().0 & !((1 << SLOT_BITS) - 1);
    RawKey::new(KeySlot(guard_bits | slot), 1)
}

/// Signal `bits` on the report Notification a test kernel granted
/// (`init.report`), if it granted one. Only in a `test_image` build.
#[cfg(test_image)]
pub fn report(init: &DriverInit, bits: u64) -> Result<(), libobject::CapError> {
    if init.report == 0 {
        return Ok(());
    }
    libobject::NotificationKey::from_key(RawKey::from_wire(init.report)).signal(bits)
}

/// The sizes (`size_bits`) of the aligned chunks that carve a Untyped's
/// watermark forward from `from` to `to`, both multiples of 16 bytes with
/// `from <= to` (offsets from the block's base).
///
/// Retype allocates at the watermark, aligned to the object, so skipping
/// memory means carving it into Untypeds, each aligned to its own size: the
/// largest power of two that fits both the gap and the watermark's alignment.
#[derive(Clone, Debug)]
pub struct SkipChunks {
    from: u64,
    to: u64,
}

/// The chunks that move a watermark from `from` to `to`.
pub const fn skip_chunks(from: u64, to: u64) -> SkipChunks {
    SkipChunks { from, to }
}

impl Iterator for SkipChunks {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        if self.from >= self.to {
            return None;
        }
        let gap_bits = 63 - (self.to - self.from).leading_zeros();
        let alignment_bits = if self.from == 0 {
            63
        } else {
            self.from.trailing_zeros()
        };
        let bits = gap_bits.min(alignment_bits);
        self.from += 1_u64 << bits;
        u8::try_from(bits).ok()
    }
}

/// Where [`map_device_pages`] maps the page at `index` of `init.pages()`.
pub const fn device_page_va(index: usize) -> u64 {
    DEVICE_WINDOW_VA + (index as u64) * 4096
}

/// The address [`map_device_pages`] makes physical address `paddr` of the
/// node's registers visible at.
pub fn device_address(init: &DriverInit, paddr: u64) -> Option<u64> {
    let page = paddr & !0xfff;
    init.pages()
        .iter()
        .position(|candidate| candidate.paddr == page)
        .map(|index| device_page_va(index) + (paddr & 0xfff))
}

/// Lets one caller at a time into the part of a component that uses the data
/// areas it shares with the components it calls: those areas serve one Thread
/// at a time.
///
/// A component creates a static `Turnstile`, calls [`open`](Self::open) with an
/// `EventCount` it carved once it is set up, and advances
/// `DriverInit::event_count` to say it is ready. Every export then calls
/// [`enter`](Self::enter): it waits for readiness, then for every earlier
/// caller to leave.
pub struct Turnstile {
    turns: AtomicU64,
    tickets: AtomicU64,
}

/// The turn a caller holds in a [`Turnstile`]; leaving ends it.
pub struct Turn<'turnstile> {
    turns: EventCountKey,
    _turnstile: PhantomData<&'turnstile Turnstile>,
}

impl Turnstile {
    pub const fn new() -> Self {
        Self {
            turns: AtomicU64::new(0),
            tickets: AtomicU64::new(0),
        }
    }

    /// Count the turns on `turns`, an `EventCount` of the component's.
    pub fn open(&self, turns: RawKey) {
        self.turns.store(turns.to_wire(), Ordering::Release);
    }

    /// Wait until the component is ready and every earlier caller has left.
    pub fn enter(&self, init: &DriverInit) -> Turn<'_> {
        EventCountKey::from_key(RawKey::from_wire(init.event_count))
            .await_ge(1, EventCountKey::WAIT_INFINITE)
            .unwrap_or_else(|error| panic!("turnstile: ready wait failed: {:?}", error.code()));
        let ticket = self.tickets.fetch_add(1, Ordering::AcqRel) + 1;
        let turns = EventCountKey::from_key(RawKey::from_wire(self.turns.load(Ordering::Acquire)));
        turns
            .await_ge(ticket - 1, EventCountKey::WAIT_INFINITE)
            .unwrap_or_else(|error| panic!("turnstile: turn wait failed: {:?}", error.code()));
        Turn {
            turns,
            _turnstile: PhantomData,
        }
    }
}

impl Default for Turnstile {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.turns
            .advance(1)
            .unwrap_or_else(|error| panic!("turnstile: turn release failed: {:?}", error.code()));
    }
}
