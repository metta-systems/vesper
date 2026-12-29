//! What Kickstart hands the EL0 component loader (COMPONENTS-61,
//! COMPONENTS-65): everything it did not use itself, and a record of each
//! instance it loaded, in pages of the loader's own at [`HANDOFF_VA`].
//!
//! Every key is a wire key of the loader's own table. `wiring::load` writes
//! the record when the image's `component_loader` role is filled, and the
//! loader gives it back to `wiring::load` to load over those instances.

use {
    crate::plan::MAX_INSTANCES,
    libdevice_driver::{MAX_VIDEO_BLOCKS, NODE_PATH_BYTES},
};

/// Where Kickstart maps the [`Handoff`] in the component loader, read/write.
pub const HANDOFF_VA: u64 = 0x3e00_0000;

/// Where Kickstart maps the records of its own archive in the component loader
/// (`Archive::record_pages`), read-only, for the components it loaded.
pub const EARLY_ARCHIVE_VA: u64 = 0x1000_0000;

/// Bytes of address space for it.
pub const EARLY_ARCHIVE_SPAN: u64 = 0x0800_0000;

/// Where the component loader has the unpacked `boot.archive`: Kickstart maps
/// the one chainboot sent there, and the loader the one it reads itself.
pub const BOOT_ARCHIVE_VA: u64 = 0x2400_0000;

/// Bytes of address space for the unpacked `boot.archive`.
pub const BOOT_ARCHIVE_SPAN: u64 = 0x0c00_0000;

/// Guard of the table that keeps the Frames of the unpacked `boot.archive`
/// (`loader::ArchiveTable`).
pub const BOOT_ARCHIVE_GUARD: u32 = 0x2A00;

/// Guard of the table that keeps the Frames of Kickstart's records.
pub const EARLY_ARCHIVE_GUARD: u32 = 0x2B00;

/// Most cores the record names: a `CoreSet` is a `u64`.
pub const MAX_CORES: usize = u64::BITS as usize;

/// Most device Untypeds the record names.
pub const MAX_PIECES: usize = 64;

/// Most interrupt controllers the record names.
pub const MAX_CONTROLLERS: usize = 4;

/// Most ranges of pages the kernel keeps.
pub const MAX_KERNEL_RANGES: usize = 20;

/// An instance Kickstart loaded.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InstanceRecord {
    /// Its component's index in Kickstart's archive
    pub component: u64,
    /// The matched string's index in its `compatible` list
    pub compatible_index: u64,
    /// Its node's path, zero-padded; empty for a program
    pub node_path: [u8; NODE_PATH_BYTES],
    pub address_space: u64,
    pub table: u64,
    /// The first of its `INIT_PAGES` init pages' Frames, in consecutive slots
    pub init_pages: u64,
    /// Its own `EventCount`, which the loader advances when it added clients
    pub event_count: u64,
    /// The stack pool of its exports; zero for one that exports nothing
    pub export_pool: u64,
}

/// A device Untyped nothing took: `used` of its bytes are carved.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DeviceRecord {
    pub key: u64,
    pub base: u64,
    pub size_bits: u64,
    pub used: u64,
}

/// A core's root Time and root Scheduler; zero for one that is not online.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CoreRecord {
    pub time: u64,
    pub scheduler: u64,
}

/// What Kickstart hands over.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Handoff {
    /// The rest of the RAM Untyped
    pub untyped: u64,
    pub irq_control: u64,
    pub asid_pool: u64,
    /// The loader's own second-level page table
    pub l2: u64,
    pub boot_core: u64,
    pub cores: [CoreRecord; MAX_CORES],
    pub device_count: u64,
    pub devices: [DeviceRecord; MAX_PIECES],
    /// The device Untypeds over the framebuffer memory, unless a driver has
    /// them already
    pub video_count: u64,
    pub video: [DeviceRecord; MAX_VIDEO_BLOCKS],
    /// The phandles of the interrupt controllers the kernel drives, by index
    pub controller_count: u64,
    pub controllers: [u64; MAX_CONTROLLERS],
    /// The device ranges the kernel keeps: base and size
    pub kernel_range_count: u64,
    pub kernel_ranges: [[u64; 2]; MAX_KERNEL_RANGES],
    /// The first free address of the window data areas are mapped in
    pub data_cursor: u64,
    /// How many Threads the root dispatcher manages
    pub managed_count: u64,
    /// Bytes of the records of Kickstart's archive, at [`EARLY_ARCHIVE_VA`]
    pub early_archive_bytes: u64,
    /// Bytes of the unpacked `boot.archive` chainboot sent, at
    /// [`BOOT_ARCHIVE_VA`]; zero without one
    pub boot_archive_bytes: u64,
    /// The table with the Frames of its pages
    pub boot_archive_table: u64,
    pub instance_count: u64,
    pub instances: [InstanceRecord; MAX_INSTANCES],
}

impl Handoff {
    pub const EMPTY: Self = Self {
        untyped: 0,
        irq_control: 0,
        asid_pool: 0,
        l2: 0,
        boot_core: 0,
        cores: [CoreRecord {
            time: 0,
            scheduler: 0,
        }; MAX_CORES],
        device_count: 0,
        devices: [DeviceRecord::EMPTY; MAX_PIECES],
        video_count: 0,
        video: [DeviceRecord::EMPTY; MAX_VIDEO_BLOCKS],
        controller_count: 0,
        controllers: [0; MAX_CONTROLLERS],
        kernel_range_count: 0,
        kernel_ranges: [[0; 2]; MAX_KERNEL_RANGES],
        data_cursor: 0,
        managed_count: 0,
        early_archive_bytes: 0,
        boot_archive_bytes: 0,
        boot_archive_table: 0,
        instance_count: 0,
        instances: [InstanceRecord::EMPTY; MAX_INSTANCES],
    };

    /// The instances Kickstart loaded, in the order it loaded them.
    pub fn instances(&self) -> &[InstanceRecord] {
        prefix(&self.instances, self.instance_count)
    }

    pub fn devices(&self) -> &[DeviceRecord] {
        prefix(&self.devices, self.device_count)
    }

    pub fn video(&self) -> &[DeviceRecord] {
        prefix(&self.video, self.video_count)
    }

    /// The index of the interrupt controller with `phandle`.
    pub fn interrupt_controller(&self, phandle: u32) -> Option<u8> {
        prefix(&self.controllers, self.controller_count)
            .iter()
            .position(|&known| known == u64::from(phandle))
            .and_then(|index| u8::try_from(index).ok())
    }

    /// Whether the `size` bytes at `page` touch a range the kernel keeps.
    pub fn kernel_owned(&self, page: u64, size: u64) -> bool {
        prefix(&self.kernel_ranges, self.kernel_range_count)
            .iter()
            .any(|&[start, length]| page < start + length && start < page + size)
    }
}

/// The first `count` of `records`.
fn prefix<T>(records: &[T], count: u64) -> &[T] {
    &records[..usize::try_from(count)
        .unwrap_or(usize::MAX)
        .min(records.len())]
}

impl DeviceRecord {
    const EMPTY: Self = Self {
        key: 0,
        base: 0,
        size_bits: 0,
        used: 0,
    };
}

impl InstanceRecord {
    const EMPTY: Self = Self {
        component: 0,
        compatible_index: 0,
        node_path: [0; NODE_PATH_BYTES],
        address_space: 0,
        table: 0,
        init_pages: 0,
        event_count: 0,
        export_pool: 0,
    };

    /// The path of its node; none for a program.
    pub fn node_path(&self) -> Option<&str> {
        let end = self
            .node_path
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(NODE_PATH_BYTES);
        core::str::from_utf8(&self.node_path[..end])
            .ok()
            .filter(|path| !path.is_empty())
    }
}
