//! `boot.archive` as chainboot hands it over (COMPONENTS-60). Kickstart unpacks
//! it page-aligned after the received file (COMPONENTS-59), before anything
//! allocates there: its boot allocator starts after the unpacked archive.
//! Kickstart records the unpacked archive as used memory and hands it to the
//! image's component loader, or without one loads from it itself after its own
//! archive (COMPONENTS-61): the builder grants Frames over its pages as over
//! its own image's. The received file stays free memory, from which the
//! Untypeds are carved.

use {
    crate::boot_info::BOOT_INFO,
    core::{
        ops::Range,
        sync::atomic::{AtomicU64, Ordering},
    },
    libaddress::PhysAddr,
    libchainboot_protocol::handed_archive,
    libdevicetree::{DeviceTree, Region},
    libimage::archive::{self, Archive},
    liblocking::interface::Mutex,
    libmapping::AttributeFields,
};

const PAGE_BYTES: u64 = 4096;

/// The name of the unpacked archive's used region in the boot accounting.
pub const USED_REGION: &str = "boot.archive";

/// Where the unpacked archive lies, once [`unpack`] has opened it: start and
/// end, both zero without one. Stored with the MMU off, so never updated in
/// place.
static UNPACKED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The archive chainboot received, and where it unpacks to.
pub struct HandedArchive {
    stored: Range<u64>,
    unpacked: Range<u64>,
}

/// Why Kickstart cannot use the archive chainboot handed over.
#[derive(Debug)]
pub enum Refusal {
    /// Where it lies.
    Placement(&'static str),
    /// What it holds.
    Archive(archive::Error),
}

impl HandedArchive {
    /// Where it lies, unpacked too: the boot allocator starts after this.
    pub fn end(&self) -> u64 {
        self.unpacked.end
    }
}

/// The archive `loader_registers` (`x1` to `x4` at entry) hand over, if they
/// do, with where it unpacks to. Kickstart's image and stack end at
/// `free_start`. Reads the archive's prefix: the device tree, which says where
/// RAM is, is not read yet.
pub fn locate(
    loader_registers: [u64; 4],
    free_start: u64,
) -> Option<Result<HandedArchive, Refusal>> {
    let stored = handed_archive(loader_registers)?;
    Some(locate_range(stored, free_start))
}

fn locate_range(stored: Range<u64>, free_start: u64) -> Result<HandedArchive, Refusal> {
    if !stored.start.is_multiple_of(PAGE_BYTES) {
        return Err(Refusal::Placement("it does not start on a page"));
    }
    if stored.start < free_start {
        return Err(Refusal::Placement("it overlaps Kickstart"));
    }
    if stored.end - stored.start < archive::PREFIX_BYTES as u64 {
        return Err(Refusal::Placement("it is shorter than an archive's prefix"));
    }
    // SAFETY: chainboot received the archive there, page-aligned above
    // Kickstart, and nothing has written over it yet.
    let prefix =
        unsafe { core::slice::from_raw_parts(stored.start as *const u8, archive::PREFIX_BYTES) };
    let unpacked_bytes = archive::unpacked_bytes(prefix).map_err(Refusal::Archive)?;
    let unpacked_start = stored.end.div_ceil(PAGE_BYTES) * PAGE_BYTES;
    Ok(HandedArchive {
        unpacked: unpacked_start..unpacked_start + unpacked_bytes as u64,
        stored,
    })
}

/// Unpack `handed` and check what it holds, once `device_tree` says both ranges
/// are free RAM, record the unpacked archive as used memory, and say what it
/// holds.
///
/// # Errors
///
/// If a range is not free RAM, or the archive does not unpack or open.
pub fn unpack(handed: &HandedArchive, device_tree: &DeviceTree<'_, '_>) -> Result<(), Refusal> {
    device_tree
        .check_free_ram(Region {
            start: handed.stored.start,
            size: handed.unpacked.end - handed.stored.start,
        })
        .map_err(Refusal::Placement)?;
    let length = |range: &Range<u64>| {
        usize::try_from(range.end - range.start)
            .map_err(|_too_long| Refusal::Placement("it does not fit the address space"))
    };
    let (stored_bytes, unpacked_bytes) = (length(&handed.stored)?, length(&handed.unpacked)?);
    // SAFETY: free RAM, as the device tree says; nothing allocates below the
    // end of the unpacked archive, and the two ranges are apart.
    let (stored, unpacked) = unsafe {
        (
            core::slice::from_raw_parts(handed.stored.start as *const u8, stored_bytes),
            core::slice::from_raw_parts_mut(handed.unpacked.start as *mut u8, unpacked_bytes),
        )
    };
    archive::unpack(stored, unpacked).map_err(Refusal::Archive)?;
    let opened = Archive::open(unpacked).map_err(Refusal::Archive)?;
    let pages_end = handed.unpacked.end.div_ceil(PAGE_BYTES) * PAGE_BYTES;
    BOOT_INFO.lock(|boot_info| {
        boot_info
            .insert_used_region(
                PhysAddr::new(handed.unpacked.start),
                PhysAddr::new(pages_end),
                AttributeFields::default(),
                USED_REGION,
            )
            .expect("cannot reserve the unpacked boot.archive");
    });
    UNPACKED[0].store(handed.unpacked.start, Ordering::Relaxed);
    UNPACKED[1].store(pages_end, Ordering::Relaxed);
    crate::early_println!(
        "🥾 boot.archive: {} bytes unpacked to {} at {:#x}, {} components, primary {}",
        stored.len(),
        unpacked.len(),
        handed.unpacked.start,
        opened.components().count(),
        opened.primary().map_or("none", |primary| primary.name())
    );
    Ok(())
}

/// The pages of the unpacked archive, page-aligned; `None` without one.
pub fn unpacked_pages() -> Option<Range<u64>> {
    let [start, end] = [&UNPACKED[0], &UNPACKED[1]].map(|bound| bound.load(Ordering::Relaxed));
    (start != end).then_some(start..end)
}

/// The pages of the unpacked archive, read through the kernel's direct map;
/// `None` without one. For after the MMU is on.
pub fn handed_bytes() -> Option<&'static [u8]> {
    let pages = unpacked_pages()?;
    let start = PhysAddr::new(pages.start).user_to_kernel();
    let length = usize::try_from(pages.end - pages.start).expect("the archive fits a usize");
    // SAFETY: the unpacked archive, recorded as used memory so nothing
    // allocates over it, which nothing writes after `unpack`, in the direct
    // map of all RAM.
    Some(unsafe { core::slice::from_raw_parts(start.as_ptr::<u8>(), length) })
}

/// The unpacked archive ([`handed_bytes`]).
pub fn handed() -> Option<Archive<'static>> {
    handed_bytes()
        .map(|bytes| Archive::open(bytes).expect("the unpacked boot.archive opened once already"))
}
