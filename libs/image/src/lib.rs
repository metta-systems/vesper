#![no_std]

//! The boot image's components, shared by the boot loader and component
//! builders.
//!
//! Every component an image bundles is in its [`archive`] (`doc/split.md`,
//! decision 10), page-aligned inside the bundling image: the nucleus, the
//! position-independent EL1 interrupt controllers and EL2 start methods
//! Kickstart lays out with [`load_into`], and the userspace components, whose
//! read-only pages map in place as Frames.

pub use libcomponent_metadata::archive;

pub const PAGE_SIZE: u64 = 4096;
/// [`PAGE_SIZE`] as a byte count.
pub const PAGE_BYTES: usize = 4096;

/// The section holding the target a component was built for: `key=value`
/// lines `arch`, `features` (comma-separated, sorted), and `cpu` and
/// `target-feature` for display only. `alruna` hands it to the build in
/// `VESPER_TARGET`; [`target_record!`] puts it in the component.
pub const TARGET_SECTION: &str = ".vesper_target";

/// Put the build's target record (`VESPER_TARGET`, set by `alruna`) in
/// [`TARGET_SECTION`] of the crate that invokes it; a build that does not go
/// through `alruna` records an empty section. Invoke it in the crate that
/// becomes the component, or in one its entry always links: a static in an
/// unreferenced library object may be dropped.
#[macro_export]
macro_rules! target_record {
    () => {
        /// The target record `alruna` handed the build.
        const VESPER_TARGET_RECORD: &[u8] = match option_env!("VESPER_TARGET") {
            Some(record) => record.as_bytes(),
            None => b"",
        };

        /// The component's target record, for assembly and the loader to
        /// compare with the system's targets.
        #[cfg_attr(target_os = "vesper", unsafe(link_section = ".vesper_target"))]
        #[used]
        static VESPER_TARGET: [u8; VESPER_TARGET_RECORD.len()] =
            *VESPER_TARGET_RECORD.first_chunk().unwrap();
    };
}

/// Where the first resource of a component is mapped; further resources
/// follow page-aligned.
pub const RESOURCE_BASE: u64 = 0x3c00_0000;

/// The `length` bytes of `memory` at image offset `offset`, if inside it.
fn span(memory: &mut [u8], offset: u64, length: usize) -> Option<&mut [u8]> {
    let start = usize::try_from(offset).ok()?;
    memory.get_mut(start..start.checked_add(length)?)
}

/// Why [`load_into`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// The destination is smaller than the component
    TooSmall,
    /// A relocation targets a word outside the component
    BadRelocation,
}

/// The lowest link address of `component`'s segments, and the memory its
/// segments span from there, in whole pages.
pub fn extent(component: archive::Component<'_>) -> (u64, usize) {
    let base = component
        .segments()
        .map(|segment| segment.virt_addr)
        .min()
        .unwrap_or(0);
    let end = component
        .segments()
        .map(|segment| segment.virt_addr + segment.size)
        .max()
        .unwrap_or(base);
    let size = usize::try_from((end - base).next_multiple_of(PAGE_SIZE)).unwrap_or(usize::MAX);
    (base, size)
}

/// Lay `component` out in `memory`, which holds at least its [`extent`] and
/// runs at `load_base`: copy every segment to its offset from the lowest
/// link address, zero the rest of its pages, and apply its relocations.
/// Each byte is written once (Kickstart writes the nucleus with the MMU
/// off); pages no segment covers are left as they are, since no loader maps
/// them.
///
/// # Errors
///
/// If `memory` is too small or a relocation falls outside it.
pub fn load_into(
    component: archive::Component<'_>,
    memory: &mut [u8],
    load_base: u64,
) -> Result<(), LoadError> {
    let (base, size) = extent(component);
    if memory.len() < size {
        return Err(LoadError::TooSmall);
    }
    for segment in component.segments() {
        // The archive pads the file bytes to whole pages; the segment may end
        // inside the last one.
        let file_bytes = segment
            .data
            .len()
            .min(usize::try_from(segment.size).unwrap_or(usize::MAX));
        let pages = usize::try_from(segment.size.next_multiple_of(PAGE_SIZE))
            .map_err(|_overflow| LoadError::TooSmall)?;
        let target = span(memory, segment.virt_addr - base, pages).ok_or(LoadError::TooSmall)?;
        let (file, rest) = target.split_at_mut(file_bytes);
        file.copy_from_slice(&segment.data[..file_bytes]);
        rest.fill(0);
    }
    for relocation in component.relocations() {
        let offset = relocation
            .offset
            .checked_sub(base)
            .ok_or(LoadError::BadRelocation)?;
        span(memory, offset, size_of::<u64>())
            .ok_or(LoadError::BadRelocation)?
            .copy_from_slice(&(load_base + relocation.addend - base).to_le_bytes());
    }
    Ok(())
}

/// Whether `component` drives the device tree `compatible` string, and as
/// which kind: the string's position in its list.
pub fn kind_of(component: archive::Component<'_>, compatible: &str) -> Option<u32> {
    component
        .compatible()
        .position(|entry| entry == compatible)
        .and_then(|kind| u32::try_from(kind).ok())
}
