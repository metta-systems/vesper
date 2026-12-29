//! Loading bundled EL0 components, their init records, and checking their
//! mappings.
//!
//! A component's file-backed segments and the resources it maps are
//! page-aligned in the image's archive, inside the bundling image (the
//! `.components` section). The read-only ones are mapped in place: each page
//! is granted as a Frame over the retained image and mapped at the
//! component's link address with its segment's permissions, shared by every
//! instance of the component. A writable segment is copied into fresh Frames
//! for each instance through the kernel's direct map. The rest is
//! `libcomponent-loader`'s.

pub use libcomponent_loader::loader::{StackRegion, UserStack};
use {
    crate::{
        builder::Builder,
        keys::{BOOT_TABLE_GUARD, SlotCursor},
        paging::{AP_MASK, AP_RO_USER, AP_RW_USER, PAGE, PXN, UXN, read_leaf},
        retained::RetainedInitMemory,
    },
    libaddress::{PhysAddr, VirtAddr},
    libcomponent_loader::{
        component::{Component, PageSource, bss, page_runs},
        loader::Loader,
    },
    libimage::{PAGE_BYTES, archive},
    libobject::{KeySlot, RawKey},
    nucleus::objects::KeyTable,
};

/// The descriptor bits (AP, PXN, UXN) a segment's pages must carry: code is
/// read-only and executable at EL0 only, never at EL1; data is never
/// executable at either level.
fn expected_descriptor_bits(writable: bool, executable: bool) -> u64 {
    match (writable, executable) {
        (false, true) => AP_RO_USER | PXN,
        (true, false) => AP_RW_USER | PXN | UXN,
        (false, false) => AP_RO_USER | PXN | UXN,
        (true, true) => panic!("a component segment may not be both writable and executable"),
    }
}

/// Check every page `image` occupies in the `AddressSpace` with translation
/// base `ttbr` carries its segment's EL0 permissions, and that none of them
/// is executable at EL1.
pub fn verify_component(ttbr: u64, image: archive::Component<'_>) {
    let bss = bss(image).map(|bss| (bss.virt_addr, bss.size.div_ceil(PAGE), true, false));
    let ranges = page_runs(image)
        .map(|run| {
            (
                run.virt_addr,
                run.pages.len() as u64 / PAGE,
                run.writable,
                run.executable,
            )
        })
        .chain(bss);
    for (start, pages, writable, executable) in ranges {
        let expected = expected_descriptor_bits(writable, executable);
        for vaddr in (0..pages).map(|index| start + index * PAGE) {
            let (level, leaf) = read_leaf(ttbr, vaddr);
            assert_eq!(
                level,
                3,
                "{} page {vaddr:#x} must be a page leaf",
                image.name()
            );
            assert_eq!(
                leaf & (AP_MASK | PXN | UXN),
                expected,
                "{} page {vaddr:#x} has the wrong EL0/EL1 permissions",
                image.name()
            );
        }
    }
}

/// The pages of components bundled in the retained image or in the unpacked
/// `boot.archive` (`RetainedInitMemory`'s third extent): Frames granted
/// over it for read-only segments, copies through the direct map for
/// writable ones.
struct RetainedPages<'a> {
    boot_table_addr: u64,
    retained: &'a RetainedInitMemory,
}

/// The physical address of `pages`: the bundling image is identity-mapped, and
/// the unpacked `boot.archive` is read through the kernel's direct map.
fn physical(pages: &[u8]) -> u64 {
    let address = VirtAddr::new(pages.as_ptr() as u64);
    if address.is_higher_half() {
        address.kernel_to_user().as_u64()
    } else {
        address.as_u64()
    }
}

impl PageSource for RetainedPages<'_> {
    fn read_only_page(&mut self, pages: &[u8], index: u64, scratch: u32) -> RawKey {
        let paddr = physical(pages) + index * PAGE;
        // SAFETY: the live boot table; no reference survives the capability
        // calls that follow.
        let table = unsafe { &mut *KeyTable::at_carve(self.boot_table_addr) };
        self.retained
            .grant_page(table, KeySlot(scratch), BOOT_TABLE_GUARD, paddr)
    }

    fn copy_page(&mut self, pages: &[u8], index: u64, frame: RawKey) {
        let source = physical(pages) + index * PAGE;
        let destination = Loader::frame_paddr(frame);
        // SAFETY: the source is a page of the retained image, the destination
        // a Frame just carved for this component; the direct map covers both,
        // they never overlap, and nothing else touches the new Frame before it
        // is mapped.
        unsafe {
            core::ptr::copy_nonoverlapping(
                PhysAddr::new(source).user_to_kernel().as_ptr::<u8>(),
                PhysAddr::new(destination)
                    .user_to_kernel()
                    .as_mut_ptr::<u8>(),
                PAGE_BYTES,
            );
        }
    }
}

impl Builder<'_> {
    /// Map `image`, bundled in the retained image, into `component`'s
    /// `AddressSpace` at its link addresses (see
    /// [`Loader::load_component`]).
    pub fn load_component(
        &self,
        component: &Component,
        image: archive::Component<'_>,
        archive_guard: u32,
        slots: &mut SlotCursor,
    ) {
        let mut source = RetainedPages {
            boot_table_addr: self.boot_table_addr,
            retained: self.retained,
        };
        self.loader
            .load_component(component, image, archive_guard, slots, &mut source);
    }

    /// A Frame over page `index` of `pages`, which lie in the retained image or
    /// in the unpacked `boot.archive`, in boot slot `slot`.
    pub fn retained_page(&self, pages: &[u8], index: u32, slot: u32) -> RawKey {
        RetainedPages {
            boot_table_addr: self.boot_table_addr,
            retained: self.retained,
        }
        .read_only_page(pages, u64::from(index), slot)
    }
}

/// Most bytes of an init record: a driver's takes two pages, what the EL0
/// component loader is handed three.
pub const MAX_INIT_BYTES: usize = 3 * 4096;

/// Write `value` at the start of the builder-owned pages at `paddr` (a
/// component's init pages), through the kernel direct map.
///
/// The pages must be freshly retyped, physically contiguous Frames the
/// builder owns, written before the component runs; `T` must fit in them.
pub fn write_init<T>(paddr: u64, value: T) {
    const { assert!(core::mem::size_of::<T>() <= MAX_INIT_BYTES) };
    // SAFETY: per the contract above, `paddr` names an accounted page nobody
    // else accesses yet, and the direct map covers it.
    unsafe {
        PhysAddr::new(paddr)
            .user_to_kernel()
            .as_mut_ptr::<T>()
            .write_volatile(value);
    }
}

/// Let `update` change the `T` [`write_init`] wrote at `paddr`, before the
/// component runs.
///
/// The page must hold a `T` written by [`write_init`], and nothing else may
/// access it while `update` runs.
pub fn update_init<T, Output>(paddr: u64, update: impl FnOnce(&mut T) -> Output) -> Output {
    const { assert!(core::mem::size_of::<T>() <= MAX_INIT_BYTES) };
    // SAFETY: per the contract above, `paddr` names a builder-owned page
    // holding an initialized `T`, the direct map covers it, and this borrow
    // is the only access for the duration of `update`.
    update(unsafe { &mut *PhysAddr::new(paddr).user_to_kernel().as_mut_ptr::<T>() })
}
