//! The image's archive (`doc/split.md`, decision 10), which the bundling
//! image links into its `.components` section (`linker/kickstart.ld`), and
//! the parts of it only Kickstart reads: the nucleus and the
//! position-independent components it lays out itself.

use libimage::archive::{Archive, Component, Kind};

unsafe extern "C" {
    static __COMPONENTS_START: u8;
    static __COMPONENTS_END: u8;
}

/// The bytes of the image's archive, page-aligned.
pub fn archive_bytes() -> &'static [u8] {
    // SAFETY: the linker script brackets the `.components` section, which the
    // bundling image fills with its archive and nothing writes.
    unsafe {
        let start = &raw const __COMPONENTS_START;
        let end = &raw const __COMPONENTS_END;
        core::slice::from_raw_parts(start, end.offset_from_unsigned(start))
    }
}

/// The image's archive, checked.
pub fn archive() -> Archive<'static> {
    Archive::open(archive_bytes())
        .unwrap_or_else(|error| panic!("the boot archive does not read: {error:?}"))
}

/// The archive's components of `kind`.
pub fn of_kind(kind: Kind) -> impl Iterator<Item = Component<'static>> + Clone {
    archive()
        .components()
        .filter(move |component| component.kind() == kind)
}

/// The nucleus the image bundles.
pub fn nucleus() -> Component<'static> {
    of_kind(Kind::Nucleus)
        .next()
        .expect("the image bundles no nucleus (include kernel/kickstart/boot.compdl)")
}

/// The address of the nucleus export `name` (one of image-build's
/// `NUCLEUS_EXPORTS`).
pub fn nucleus_export(name: &str) -> u64 {
    nucleus()
        .export(name)
        .unwrap_or_else(|| panic!("the nucleus does not export {name}"))
}
