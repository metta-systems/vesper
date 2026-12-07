// kickstart/src/loader.rs
// TODO: replace semi::prints with logger output

use {
    crate::{
        embed,
        memory::{Alloc, BootAllocator, KernelLayout},
    },
    libaddress::{PhysAddr, VirtAddr},
    libqemu::semihosting as semi,
};

/// Copy the image's nucleus (`embed::nucleus`) into fresh memory and zero its
/// `.bss`.
pub fn load_kernel(allocator: &mut BootAllocator) -> Result<KernelLayout, &'static str> {
    let nucleus = embed::nucleus();
    let (virt_base, total_size) = libimage::extent(nucleus);
    let total_pages = total_size.div_ceil(0x1000);

    // Allocate 2MB-aligned for potential huge page mapping -- FIXME: with this we can abandon the whole loaded image and do ASLR easy
    let phys_base = allocator
        .alloc_aligned(
            total_pages * 0x1000,
            2 * 1024 * 1024,
            ("", Alloc::Persistent),
        )
        .ok_or("Failed to allocate memory for kernel")?;

    semi::println!(
        "Nucleus is {total_pages} * 4K pages @ {:#016X}",
        phys_base.as_u64()
    );

    // SAFETY: `alloc_aligned` handed out these `total_size` bytes, which
    // nothing else uses; the MMU is off, so they are reached physically.
    let memory =
        unsafe { core::slice::from_raw_parts_mut(phys_base.as_mut_ptr::<u8>(), total_size) };
    libimage::load_into(nucleus, memory, phys_base.as_u64())
        .map_err(|_load_error| "The nucleus does not fit its own extent")?;

    memory_barrier();

    // `.bss` is the one segment without file bytes.
    let bss = nucleus
        .segments()
        .find(|segment| segment.data.is_empty())
        .ok_or("The nucleus has no .bss")?;
    let vectors_virt = VirtAddr::new(embed::nucleus_export("__exception_vectors_start"));
    assert!(
        vectors_virt.is_aligned(2048_u64),
        "Vector table virtual address 0x{:016X} is not 2KB aligned!",
        vectors_virt.as_u64()
    );

    Ok(KernelLayout {
        phys_base,
        virt_base: VirtAddr::new(virt_base),
        total_size,
        nucleus,
        bss_phys: PhysAddr::new(phys_base.as_u64() + (bss.virt_addr - virt_base)),
        bss_virt: VirtAddr::new(bss.virt_addr),
        bss_size: usize::try_from(bss.size).unwrap_or(usize::MAX),
        stack_virt_bottom: VirtAddr::new(embed::nucleus_export("__STACK_VIRT_BOTTOM")),
        vectors_virt,
    })
}

#[inline(always)]
pub fn memory_barrier() {
    // SAFETY: Unsafe
    unsafe {
        core::arch::asm!("dsb sy", "isb", options(nostack, preserves_flags));
    }
}
