//! `boot.archive` as chainboot hands it over (COMPONENTS-60). Kickstart unpacks
//! it page-aligned after the received file (COMPONENTS-59), before anything
//! allocates there: its boot allocator starts after the unpacked archive. Nothing
//! reads the unpacked archive after Kickstart yet, so Kickstart checks it, says
//! what it holds, and records neither range as used: both stay free memory, from
//! which the Untypeds are carved.

use {
    core::ops::Range,
    libchainboot_protocol::handed_archive,
    libdevicetree::{DeviceTree, Region},
    libimage::archive::{self, Archive},
};

const PAGE_BYTES: u64 = 4096;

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
/// are free RAM, and say what it holds.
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
    crate::early_println!(
        "🥾 boot.archive from chainboot: {} bytes unpacked to {} at {:#x}, {} components, primary {}",
        stored.len(),
        unpacked.len(),
        handed.unpacked.start,
        opened.components().count(),
        opened.primary().map_or("none", |primary| primary.name())
    );
    Ok(())
}
