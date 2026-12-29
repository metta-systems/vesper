//! Vesper boot library, shared by the boot-kernel images:
//!
//! - **kickstart** — the real startup kernel that initializes the machine and
//!   will eventually bring up the whole system;
//! - the **e2e test kernels** under `kernel/tests` (capability, memory, sync,
//!   ppc, endpoint, fp-trap and fault tests), which reuse this boot path and
//!   run their suites against the real SVC path.
//!
//! Everything here is real boot machinery: early EL2 init, device-tree
//! parsing, nucleus image loading and mapping, the EL1 transition, and (in
//! [`bootstrap`]) construction of the initial kernel state. Test fixtures and
//! the e2e suites live in `libkicktest` and the test-kernel crates, never
//! here.

#![no_std]
#![allow(unused)]
#![feature(format_args_nl)]

mod boot_archive;
mod boot_info;
pub mod bootstrap;
mod cores;
mod cpu_start;
pub mod device_tree;
pub mod drivers;
pub mod early_console;
mod el_switch;
mod embed;
pub mod image;
mod loader;
mod memory;
mod paging;
mod privileged;
mod qsort;
mod secondary;

/// The secondary cores as Kickstart started them, read at EL1 (`smp-test`).
pub mod smp {
    #[cfg(feature = "smp_test")]
    pub use crate::secondary::{COHERENCY_ROUNDS, coherency_check};
    pub use crate::secondary::{online_cores, released_cores, reported_affinity};
}

use {
    crate::{
        boot_info::{BOOT_INFO, DeviceTreeBlob},
        memory::{Alloc, BootAllocator},
    },
    aarch64_cpu::registers::{Read, SPSR_EL2, Write},
    core::{
        cell::UnsafeCell,
        slice,
        sync::atomic::{AtomicU64, Ordering},
    },
    libaddress::{PhysAddr, VirtAddr},
    libdevicetree::{
        is_enabled,
        pci::{PciSpace, is_host_bridge, pci_ranges},
    },
    libimage::archive::Kind,
    liblocking::interface::Mutex,
    libmapping::{AccessPermissions, AttributeFields, MemAttributes},
    libqemu::semihosting as semi,
};

unsafe extern "C" {
    static __INIT_START: UnsafeCell<()>;
    static __INIT_END: UnsafeCell<()>;
    static __FREE_MEMORY_START: UnsafeCell<()>;
}

fn dump_memory_map() {
    // Output the memory map as we could derive from FDT and information about our loaded image
    // Use it to imagine how the memmap would look like in the end.
    BOOT_INFO.lock(|bi| {
        bi.compact();
        bi.sort();
        bi.dump();
    });
}

/// Kernel early init code.
/// `arch` crate is responsible for calling it.
///
/// `run_entry` is the virtual address of the post-boot continuation that runs
/// after the MMU is enabled and execution has dropped to EL1 (the boot image's
/// own run function, e.g. kickstart's `kickstart_run` or a test kernel's
/// `run`).
/// Implementation status: this trusted linked continuation runs at `EL1t` on the
/// existing low boot stack (`SP_EL0`); exceptions use the allocated high per-core
/// kernel stack (`SP_EL1`). Protected EL0 component entry remains separate work.
///
/// Safety
///
/// - Only a single core must be active and running this function.
/// - The init calls in this function must appear in the correct order:
///     - MMU + Data caching must be activated at the earliest. Without it, any atomic operations,
///       e.g. the yet-to-be-introduced spinlocks in the device drivers (which currently employ
///       `IRQSafeNullLocks` instead of spinlocks), will fail to work (properly) on the `RPi` `SoCs`.
///
pub fn kickstart_init_el2(dtb: u32, run_entry: u64) -> ! {
    unsafe extern "Rust" {
        static __STACK_BOTTOM: UnsafeCell<()>;
        static __STACK_TOP: UnsafeCell<()>;
    }

    let dtb_ptr = dtb as *const u8;

    SPSR_EL2.write(
        SPSR_EL2::D::Masked
            + SPSR_EL2::A::Masked
            + SPSR_EL2::I::Masked
            + SPSR_EL2::F::Masked
            + SPSR_EL2::M::EL1t, // Use SP_EL0 for trusted execution
    );

    #[cfg(feature = "jtag")]
    libmachine::debug::jtag::wait_debugger();

    // ─────────────────────────────────────────────────────────────────────
    // Start bump allocator
    // ─────────────────────────────────────────────────────────────────────

    // SAFETY: Unsafe
    let init_start = unsafe { __INIT_START.get() as u64 };
    // SAFETY: Unsafe
    let init_end = unsafe { __INIT_END.get() as u64 };
    // SAFETY: Unsafe
    let free_start = unsafe { __FREE_MEMORY_START.get() as u64 };

    // boot.archive, when chainboot handed it over, unpacks after itself: the
    // boot allocator starts after that, at the alignment `free_start` has.
    let loader_registers = libboot::arch::aarch64::boot::loader_registers();
    let handed_archive = boot_archive::locate(loader_registers, free_start);
    let allocator_start = match &handed_archive {
        Some(Ok(handed)) => handed.end().div_ceil(2 << 20) * (2 << 20),
        _ => free_start,
    };

    let memory_size = 256 * 1024 * 1024;
    let mut allocator = BootAllocator::new(PhysAddr::new(allocator_start), memory_size);
    let memory_end = allocator.end();
    semi::println!(
        "🥾 Created BootAllocator {memory_size} @ {:#016x}",
        allocator_start
    );

    // ─────────────────────────────────────────────────────────────────────
    // Parse Device Tree
    // ─────────────────────────────────────────────────────────────────────

    semi::println!("🥾 Parsing device tree...");

    // Safety: we got the address from the bootloader, if it lied - well, we're screwed!
    let device_tree = unsafe { device_tree::index(dtb_ptr, &mut allocator) };

    // ─────────────────────────────────────────────────────────────────────
    // Initialize early UART for debug output
    // ─────────────────────────────────────────────────────────────────────

    // The PL011 the device tree names (or, when the tree cannot be read, the
    // one of the board the core's type points to), at its physical address,
    // the MMU off: kept as chainboot left it, or set up and its rate negotiated
    // with the host (`early_console`). It is handed over before the MMU goes on.
    let hardware = device_tree
        .as_ref()
        .ok()
        .and_then(libdevicetree::DeviceTree::boot_hardware);
    let guessed = libboot_uart::guess_boot_hardware().filter(|_| hardware.is_none());
    let console = early_console::start(
        loader_registers,
        hardware.or(guessed.map(|(_, hardware)| hardware)),
    );
    crate::early_println!("🥾 started");
    crate::early_println!("🥾 Early console at {console}");
    if let Some((soc, _)) = guessed {
        crate::early_println!("🥾 The console is a guess: the {soc:?} the core's type points to");
    }
    crate::early_println!("🥾 DTB at physical {:#016x}", dtb_ptr as u64);
    let device_tree = device_tree.unwrap_or_else(|why| {
        crate::early_println!("🥾 Cannot boot without the device tree: {why}");
        early_console::hand_over();
        panic!("🥾 no device tree: {why}")
    });

    let board = device_tree.board();
    crate::early_println!(
        "🥾 Running on {} ({}, SoC {:?})",
        board.model.unwrap_or("an unnamed board"),
        board.compatible.unwrap_or("no compatible"),
        board.soc
    );

    // libdevicetree::dump(&device_tree, &mut writer).expect("oof");

    // To init memory allocation we need to parse memory regions from dtb and add the regions to
    // available memory regions list. Then initial BootRegionAllocator will get memory from these
    // regions and record their usage into some OTHER structures, removing these allocations from
    // the free regions list.
    // memory allocation is described by reg attribute of /memory block.
    // /#address-cells and /#size-cells specify the sizes of address and size attributes in reg.
    // To get memory size from DTB:
    // 1. Find nodes with unit-names `/memory`
    // 2. From those read reg entries, using `/#address-cells` and `/#size-cells` as units
    // 3. Union of all these reg entries will be the available memory. Enter it as mem-regions.

    // reg == region, usually defines LOC+SIZE unless #size-cells is set to 0
    // can also be reg = <0x7e100000 0x00000114 0x7e00a000 0x00000024 >; to define two locations
    for region in device_tree.memory() {
        crate::early_println!(
            "🌴 Memory {} KiB at offset {}",
            region.size / 1024,
            region.start
        );
        BOOT_INFO.lock(|bi| {
            bi.insert_free_region(
                PhysAddr::new(region.start),
                PhysAddr::new(region.start + region.size),
                AttributeFields::default(),
                "RAM",
            )
            .expect("🌴 Cannot insert usable memory in boot_info");
        });
    }

    // 4. List unusable memory, and remove it from the memory regions for the allocator:
    // the `/memreserve/` entries and the `no-map` nodes of `/reserved-memory` (the
    // Pi 5's resident TF-A), which may name the same pages.
    for region in device_tree
        .reserved_memory()
        .chain(device_tree.no_map_reserved_memory())
    {
        semi::println!(
            "🌴 Reserved memory {:?} bytes at {:?}",
            region.size,
            region.start
        );
        BOOT_INFO.lock(|bi| {
            bi.insert_reserved_region(
                PhysAddr::new(region.start),
                PhysAddr::new(region.start + region.size),
                AttributeFields::default(),
                "Reserved",
            )
            .expect("🌴 Cannot insert unusable memory in boot_info");
        });
    }

    // Retained EL1t execution still uses the low boot stack after this EL2
    // call chain is abandoned. Reserve it before any allocator can hand it out.
    // SAFETY: take only the addresses of linker-defined stack bounds; no
    // memory at either symbol is read or dereferenced.
    let (execution_stack_bottom, execution_stack_top) =
        unsafe { (__STACK_BOTTOM.get() as u64, __STACK_TOP.get() as u64) };
    BOOT_INFO.lock(|bi| {
        bi.insert_used_region(
            PhysAddr::new(execution_stack_bottom),
            PhysAddr::new(execution_stack_top),
            AttributeFields::default(),
            "Init execution stack",
        )
        .expect("cannot reserve the retained init execution stack");
    });

    // Before anything allocates outside the boot allocator: the archive and
    // where it unpacks to stay free memory.
    if let Some(handed) = handed_archive
        && let Err(why) = handed.and_then(|handed| boot_archive::unpack(&handed, &device_tree))
    {
        crate::early_println!("🥾 Cannot use the boot.archive chainboot handed over: {why:?}");
        early_console::hand_over();
        panic!("🥾 bad boot.archive from chainboot: {why:?}")
    }

    // 5. Also list memreserve entries, and remove then from allocator regions?
    // From FDT dump:
    //   memreserve = <0x3b400000 0x04c00000 >;

    // Iterate compatible nodes (example):
    for entry in device_tree.index().compatible_nodes("arm,pl011") {
        semi::println!(
            "🌴 PL011 device {:?}",
            entry.name() /*, entry.address*/
        );
    }

    // 6. Also, remove the DTB memory region + index
    semi::println!(
        "🌴 DTB region {} bytes at {:#016x}",
        device_tree.total_size(),
        dtb_ptr as usize
    ); // also include the raw_slice allocated bit
    BOOT_INFO.lock(|bi| {
        bi.insert_used_region(
            PhysAddr::new(dtb_ptr as u64),
            PhysAddr::new(dtb_ptr as u64 + device_tree.total_size() as u64),
            AttributeFields {
                droppable: true,
                ..Default::default()
            },
            "DTB",
        )
        .expect("🌴 Cannot reserve DTB area in boot_info");
        bi.device_tree = DeviceTreeBlob {
            phys: dtb_ptr as u64,
            size: device_tree.total_size() as u64,
        };
    });

    // Next step: parse DTB!
    // iterate nodes, look for reg, status, compat props

    #[expect(clippy::items_after_statements)]
    #[derive(Default, Copy, Clone)]
    struct Node {
        name: &'static str,
        compat: &'static str,
        phandle: u32,
        disabled: bool,
        start: u64,
        size: u64,
    }

    // Device regions kickstart can sort and record: the Raspberry Pi 4 tree
    // alone has over a hundred.
    const MAX_DEVICE_REGIONS: usize = 256;

    let mut nodes: [Node; MAX_DEVICE_REGIONS] = [Node::default(); MAX_DEVICE_REGIONS];
    let mut num_nodes = 0;

    // See https://mjmwired.net/kernel/Documentation/devicetree/bindings/display/brcm,bcm-vc4.txt
    // All these DT thingies are Broadcom= and Linux-specific, so need to read both to decode anything useful.
    // https://mjmwired.net/kernel/Documentation/devicetree/usage-model.rst <- entry point

    // The trick is that the kernel starts at the root of the tree and looks
    // for nodes that have a 'compatible' property.  First, it is generally
    // assumed that any node with a 'compatible' property represents a device
    // of some kind, and second, it can be assumed that any node at the root of
    // the tree is either directly attached to the processor bus, or is a
    // miscellaneous system device that cannot be described any other way.
    // For each of these nodes, Linux allocates and registers a
    // platform_device, which in turn may get bound to a platform_driver.

    // Gather and print the following info: reg (start + size) x times, phandle if any, name, compat
    // Sort them by start address to get ordered device map.
    //
    // e.g.:
    // mmcnr@7e300000 @ 0x7e300000 +0x100 ("brcm,bcm2835-mmc", "brcm,bcm2835-sdhci")
    // [0x2f] mmc@7e300000 @ 0x7e300000 +0x100 ("brcm,bcm2835-mmc", "brcm,bcm2835-sdhci")
    //
    // To add later: clocks and interrupts, if any
    // Print "-" prefix is status = disabled;

    for device in device_tree.devices() {
        let Some(slot) = nodes.get_mut(num_nodes) else {
            panic!("🌴 More than {MAX_DEVICE_REGIONS} device regions in the device tree");
        };
        *slot = Node {
            start: device.region.start,
            size: device.region.size,
            name: device.name,
            compat: device.compatible,
            disabled: !device.enabled,
            phandle: device.phandle.unwrap_or_default(),
        };
        num_nodes += 1;
    }

    let mut nodes = &mut nodes[..num_nodes];

    // Sort items in-place
    if !nodes.is_sorted_by_key(|item| item.start) {
        nodes.sort_unstable_by_key(|item| item.start);
    }

    for node in nodes {
        semi::println!(
            "{}[{:02x}] {:<22} @ {} +{} ({})",
            if node.disabled { "-" } else { " " },
            node.phandle,
            node.name,
            PhysAddr::new(node.start),
            node.size,
            node.compat
        );

        // Nodes the kernel keeps for itself even when no loaded component
        // drives them: the image list's `withhold` entries.
        if !node.disabled
            && embed::archive()
                .withheld()
                .any(|compat| compat == node.compat)
        {
            privileged::withhold(node.start, node.size);
        }

        if !node.disabled && node.name != "memory" && node.name != "gpio" && node.name != "smi" {
            // Device tree nodes may share registers (e.g. on the RPi4 an
            // interrupt controller inside the HDMI block): the first node
            // records the region, later overlapping ones are only reported.
            BOOT_INFO.lock(|bi| {
                if let Err(error) = bi.insert_used_region(
                    PhysAddr::new(node.start),
                    PhysAddr::new(node.start + node.size),
                    AttributeFields {
                        mem_attributes: MemAttributes::Device,
                        ..AttributeFields::default()
                    },
                    node.name,
                ) {
                    semi::println!("🌴 Not recording {} region: {error:?}", node.name);
                }
            });
        }
    }

    // The memory windows of the enabled PCI host bridges: device memory no
    // `reg` covers, which becomes device Untypeds like the registers and
    // goes to the bridge's driver (`libdevice_driver::PciHost`).
    for bridge in device_tree
        .index()
        .nodes()
        .filter(|node| is_enabled(node) && is_host_bridge(node))
    {
        for window in pci_ranges(&bridge)
            .filter(|window| matches!(window.space, PciSpace::Memory32 | PciSpace::Memory64))
        {
            semi::println!(
                "🌴 PCI window {:#x}+{:#x} -> PCI {:#x}",
                window.cpu,
                window.size,
                window.pci
            );
            BOOT_INFO.lock(|bi| {
                if let Err(error) = bi.insert_used_region(
                    PhysAddr::new(window.cpu),
                    PhysAddr::new(window.cpu + window.size),
                    AttributeFields {
                        mem_attributes: MemAttributes::Device,
                        ..AttributeFields::default()
                    },
                    "pci window",
                ) {
                    semi::println!("🌴 Not recording a PCI window: {error:?}");
                }
            });
        }
    }

    semi::println!();
    semi::println!();

    for entry in device_tree.index().nodes() {
        if entry.name() == Ok("chosen") {
            semi::println!("🌴 Found /chosen node");
        }
    }

    // Pick the interrupt controller component while the device tree index is
    // live; it is loaded once the kernel half is laid out.
    let irqchip_plan = privileged::plan(&device_tree, embed::of_kind(Kind::InterruptController))
        .inspect_err(|reason| {
            semi::println!("🥾 No interrupt controller: {reason}");
        })
        .ok();

    // The cores `/cpus` lists, each to get a record and a trap stack.
    let core_plan = cores::plan(&device_tree);

    // Pick the start-method component the same way; without one the system runs on
    // the boot core alone.
    let cpu_start_plan = cpu_start::plan(&device_tree, embed::of_kind(Kind::StartMethod))
        .inspect_err(|reason| {
            semi::println!("🥾 No secondary cores: {reason}");
        })
        .ok();

    // unsafe {
    //     BOOT_INFO.dtb_size = dtb.total_size();

    //     // Extract memory regions
    //     for region in dtb.memory_regions() {
    //         if BOOT_INFO.memory_region_count < 16 {
    //             BOOT_INFO.memory_regions[BOOT_INFO.memory_region_count] = region;
    //             BOOT_INFO.memory_region_count += 1;
    //         }
    //     }

    //     // Extract reserved regions
    //     for reserved in dtb.reserved_regions() {
    //         if BOOT_INFO.reserved_region_count < 32 {
    //             BOOT_INFO.reserved_regions[BOOT_INFO.reserved_region_count] = reserved;
    //             BOOT_INFO.reserved_region_count += 1;
    //         }
    //     }

    //     // Extract boot modules (loaded by bootloader)
    //     for module in dtb.modules() {
    //         if BOOT_INFO.module_count < 8 {
    //             BOOT_INFO.modules[BOOT_INFO.module_count] = module;
    //             BOOT_INFO.module_count += 1;
    //             semi::println!(
    //                 "  Module '{}': {:#x}, {} bytes",
    //                 core::str::from_utf8(&module.name).unwrap_or("???"),
    //                 module.phys_start.as_u64(),
    //                 module.size
    //             );
    //         }
    //     }
    // }

    // ═══════════════════════════════════════════════════════════════
    // PHASE 1: Load kernel
    // ═══════════════════════════════════════════════════════════════

    crate::early_println!("🥾 Load nucleus");

    let kernel_layout = loader::load_kernel(&mut allocator).expect("🥾 Failed to load nucleus");
    crate::early_println!("🥾 Loaded nucleus image");

    // ═══════════════════════════════════════════════════════════════
    // PHASE 2: Set up page tables
    // ═══════════════════════════════════════════════════════════════

    // A trap stack and a record per core.
    let cores = cores::allocate(core_plan, &mut allocator)
        .expect("🥾 Failed to allocate the per-core trap stacks and records");

    // Mark kernel memory used.
    //
    // Sections are recorded page-granularly (start rounded down, end rounded
    // up): the loaded image's sections are page-aligned and contiguous, so
    // the rounded records tile the image's pages exactly and the enclosing
    // `Kickstart` overlay cannot claim the intra-page tails between them.
    //
    // The EL1 stack is not inserted here: `alloc_pages` already records every
    // named allocation into BOOT_INFO, and a second insert would be rejected
    // as an overlapping used region.
    BOOT_INFO.lock(|bi| {
        for sec in kernel_layout.iter_sections() {
            bi.insert_used_region_aligned(
                sec.phys_start,
                sec.phys_start + sec.size,
                4096,
                AttributeFields {
                    acc_perms: if sec.permissions.writable {
                        AccessPermissions::ReadWrite
                    } else {
                        AccessPermissions::ReadOnly
                    },
                    executable: sec.permissions.executable,
                    ..Default::default()
                },
                sec.name,
            );
        }
        bi.insert_used_region_aligned(
            kernel_layout.bss_phys,
            kernel_layout.bss_phys + kernel_layout.bss_size,
            4096,
            AttributeFields::defaulted(),
            "🧠 Nucleus BSS",
        );
    });

    let mut mmu_setup =
        paging::MmuSetup::new(&mut allocator).expect("🥾 Failed to create MMU setup");
    semi::println!("🥾 Created MmuSetup");

    // Identity map kickstart
    paging::create_identity_mapping(&mut mmu_setup, PhysAddr::new(init_start), memory_end)
        .expect("🥾 Failed to create identity mapping");
    semi::println!("🥾 Identity mapped the Kickstart");

    // Create kernel mapping with per-section permissions
    paging::create_kernel_mapping(
        &mut mmu_setup,
        &kernel_layout,
        device_tree
            .memory()
            .map(|region| (region.start, region.size)),
        cores.stacks(),
        cores::TRAP_STACK_BYTES,
    )
    .expect("🥾 Failed to create kernel mapping");
    crate::early_println!("🥾 Higher-half mapped the nucleus");
    let trap_stack_top =
        |index| paging::trap_stack_top(&kernel_layout, index, cores::TRAP_STACK_BYTES);
    cores.write_records(trap_stack_top);
    let el1_stack_top = trap_stack_top(cores.boot_index());
    let boot_core_record = cores.record_virt(cores.boot_index());

    // The console UART's register page in the kernel half too: a panic at EL1
    // or in the nucleus takes the UART over through it.
    if let Some(base) = early_console::uart_physical() {
        paging::create_device_mapping(
            &mut mmu_setup,
            PhysAddr::new(base & !0xfff),
            VirtAddr::new(early_console::CONSOLE_VIRT),
            0x1000,
        )
        .expect("🥾 Failed to map the console UART for panics");
    }

    if let Some(plan) = &irqchip_plan {
        let handoff = privileged::load(plan, &mut mmu_setup)
            .expect("🥾 Failed to load the interrupt controller component");
        privileged::record(&handoff);
    }

    // The start-method component, loaded and initialised at EL2; it releases the
    // secondary cores before Kickstart drops to EL1.
    let start_method = cpu_start_plan.as_ref().and_then(|plan| {
        cpu_start::load(plan, mmu_setup.allocator())
            .inspect_err(|reason| {
                semi::println!("🥾 No secondary cores: {reason}");
            })
            .ok()
    });

    // ═══════════════════════════════════════════════════════════════
    // Interlude: Print the BOOT_INFO region map
    // ═══════════════════════════════════════════════════════════════

    BOOT_INFO.lock(|bi| {
        bi.insert_overlay_region(
            PhysAddr::new(init_start),
            mmu_setup.memory_top(), // Up to allocated watermark
            AttributeFields {
                droppable: true,
                ..Default::default()
            },
            "🥾 Kickstart",
        );
    });

    semi::println!("🥾 BOOT_INFO map after kernel load and mapping");
    dump_memory_map();

    // ═══════════════════════════════════════════════════════════════
    // PHASE 3: Prepare for EL1
    // ═══════════════════════════════════════════════════════════════

    let ttbr0 = mmu_setup.ttbr0();
    let ttbr1 = mmu_setup.ttbr1();
    semi::println!("🥾 TTBR0_EL1 at {ttbr0:#016x}, TTBR1_EL1 at {ttbr1:#016x}");

    // Get vector table virtual address for VBAR_EL1
    // VBAR is only used after MMU is enabled, so we set the virtual address directly
    let vbar = kernel_layout.vbar_el1_virt();

    semi::println!("🥾 EL1 stack at {el1_stack_top:#016x}, vbar {vbar:#016x}");

    // ═══════════════════════════════════════════════════════════════
    // PHASE 4: Enable MMU and drop to EL1
    // ═══════════════════════════════════════════════════════════════

    semi::println!("📕 Init thread image covers phys ?:? identity mapped");
    semi::println!("📕 Init thread mapping tables filled in as ? entries");
    semi::println!("📕 Kernel image covers phys ?:? mapped to KERNEL_HIGH_BASE:?");
    semi::println!("📕 Kernel mapping tables filled in as ? for kernel, as ? for phys memory");

    print_my_sp();

    // The data caches may hold lines from before: the firmware's, out of reset UNKNOWN.
    // Kickstart wrote the tables and loaded the nucleus with caches off, so a stale line
    // would hide them once caches are on. Clean as well as invalidate: the firmware
    // resident at EL3 (the Raspberry Pi 4 and 5's Arm Trusted Firmware) ran with caches
    // on, and its dirty lines must reach memory. The walk covers the levels the cores
    // share, so it runs before any other core turns its caches on.
    libcpu::cache::clean_invalidate_data_caches();

    // The secondary cores go to EL1 on the same tables and vectors; `el1_entry` waits
    // for them.
    if let Some(start_method) = &start_method {
        secondary::release(
            &cores,
            start_method,
            secondary::SharedBoot { ttbr0, ttbr1, vbar },
            trap_stack_top,
        );
    }

    // The early console pauses here: it goes on at EL1 through the UART's
    // kernel-half mapping (`el1_entry`).
    crate::early_println!("🥾 MMU on, dropping to EL1");
    early_console::hand_over();

    // EL1 starts in `el1_entry`, which goes on to `run_entry`.
    RUN_ENTRY.store(run_entry, Ordering::Relaxed);
    // SAFETY: Only the boot core is active at EL2 using SP_EL2. The boot image
    // and its execution stack (right after it) are identity-mapped; vectors and
    // the distinct persistent trap stack are high-mapped. Both stack tops are
    // page-aligned. This terminal transition abandons the EL2 call chain before
    // the execution stack is reused.
    unsafe {
        el_switch::enable_mmu_and_drop_to_el1(
            ttbr0,
            ttbr1,
            vbar,
            el1_entry as *const u8 as u64,
            // The linked fixture runs EL1t on the init execution stack; the
            // trap stack is SP_EL1.
            Some(execution_stack_top),
            el1_stack_top,
            boot_core_record,
        );
    }
}

/// The boot image's own continuation (`run_entry` of [`kickstart_init_el2`]),
/// which [`el1_entry`] runs. Only loaded and stored.
static RUN_ENTRY: AtomicU64 = AtomicU64::new(0);

/// The first code at EL1: point the panic paths at the console UART's
/// kernel-half mapping, Kickstart's and the nucleus's, then run the image's
/// continuation.
fn el1_entry() -> ! {
    // SAFETY: the MMU is on, and `kickstart_init_el2` mapped the UART's page
    // at `CONSOLE_VIRT` whenever the early console found a UART.
    unsafe {
        early_console::move_to_kernel_half();
    }
    crate::early_println!("🥾 At EL1 with the MMU on");
    // This core's record, named by `TPIDR_EL1`: the identity the nucleus uses.
    let record = nucleus::core_record::current();
    assert_eq!(
        record.affinity,
        libcpu::smp::CoreAffinity::current().bits(),
        "the boot core's record names another core"
    );
    crate::early_println!(
        "🥾 Core {} (affinity {:#x}), trap stack top {:#x}",
        record.index,
        record.affinity,
        record.trap_stack_top
    );
    secondary::wait_online();
    if let Some(base) = early_console::uart_kernel_half() {
        // SAFETY: the paired nucleus is mapped; the setter is a boot-only
        // store, and `base` is the PL011 mapped as device memory for good.
        unsafe {
            let set = core::mem::transmute::<u64, unsafe extern "C" fn(usize)>(
                embed::nucleus_export("nucleus_set_board_console"),
            );
            set(base);
        }
    }
    // SAFETY: `run_entry` is the image's `fn() -> !` continuation.
    let run = unsafe { core::mem::transmute::<u64, fn() -> !>(RUN_ENTRY.load(Ordering::Relaxed)) };
    run()
}

/// Print the current stack pointer through semihosting.
pub fn print_my_sp() {
    use aarch64_cpu::registers::Read;
    let sp = aarch64_cpu::registers::SP.get();
    semi::println!("🥾 Current SP: {sp:016x}");
}
