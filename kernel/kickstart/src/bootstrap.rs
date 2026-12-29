//! Boot-time construction of the initial kernel state.
//!
//! This is one-time boot code, owned by Kickstart, not by the inert nucleus.
//! It carves the initial [`Nucleus`] and its object pools from the boot
//! Untyped's unused watermark range — each pool one variable-size carve of
//! per-slot metadata and object storage, sized by the bootstrap capacity —
//! writes the `Nucleus` into carved memory, and returns its address. Kickstart
//! then records that address in the nucleus's `NUCLEUS_ANCHOR` (resolved by
//! symbol lookup) before the nucleus runs.
//!
//! Carving here is one-shot boot code: a failed carve aborts the boot, so a
//! partially advanced watermark is not recovered. Runtime Retype (which must be
//! transactional) is separate; see `nucleus::api::untyped`.

use {
    crate::{
        boot_info::{BOOT_INFO, BootInfoMemRegion, DeviceUntypedRange},
        embed::nucleus_export,
        print_my_sp, privileged,
    },
    core::cell::UnsafeCell,
    libaddress::PhysAddr,
    libcpu::smp::MAX_CPUS,
    libexception::arch::aarch64::SavedContext,
    libkickstart_loader::{
        carve::{carve_bytes, carve_object},
        keys::{self, BOOT_TABLE_GUARD, BOOT_TABLE_SIZE_BITS},
        retained::RetainedInitMemory,
    },
    liblocking::interface::Mutex,
    libmapping::MemAttributes,
    libobject::{
        CapError, FrameAttribute, KeySlot, ObjectType, RawKey, Rights,
        time::{Budget, INFINITE_BUDGET},
    },
    libqemu::semihosting as semi,
    nucleus::{
        api::key_entry::{KeyEntry, RegionPayload},
        objects::{
            Activations, ArchObjects, ArchObjectsImpl, ExecutionContext, InvocationStack, KeyTable,
            Nucleus, ObjectPool, PendingPool, Scheduler, Thread, Time,
            access::{ObjectId, PoolTag},
            arch::ArchPools,
            arch_objects::{AddressSpaceId, bound_address_space},
            carved::{Carved, CarvedId, CarvedObject},
            irq::{IrqLine, IrqTable},
            nucleus::NucleusPools,
            thread::ThreadId,
        },
    },
};

/// Size (as log2) of the boot Untyped region carved for the initial kernel
/// state: 256 MiB, sized for the nucleus, its pools, the boot `KeyTable`, and
/// the runtime Retype carves the boot continuation performs, among them the
/// memory of every driver and program (the compositor's back buffers and
/// surfaces take 64 MiB).
const BOOT_UNTYPED_SIZE_BITS: u8 = 28;

/// Budget of the boot Time at `keys::BOOT_TIME`: infinite, so the root
/// scheduler has an unlimited allowance to give out. Infinite budget never
/// decreases, so nothing needs to replenish it.
pub const BOOT_TIME_BUDGET_NS: Budget = INFINITE_BUDGET;

/// Boot-table slot of the boot Time of the core with logical index `i`
/// other than the boot core's (`keys::BOOT_TIME`): `SECONDARY_TIME_SLOT + i`,
/// at the top of the boot table, clear of the slots the builders take.
pub const SECONDARY_TIME_SLOT: u32 = (1 << BOOT_TABLE_SIZE_BITS) - 2 * CORE_SLOTS;

/// Boot-table slot of the root Scheduler of such a core:
/// `SECONDARY_SCHEDULER_SLOT + i`.
pub const SECONDARY_SCHEDULER_SLOT: u32 = SECONDARY_TIME_SLOT + CORE_SLOTS;

/// Slots each of the two runs above has: one per possible core.
#[expect(clippy::cast_possible_truncation, reason = "`MAX_CPUS` is a handful")]
const CORE_SLOTS: u32 = MAX_CPUS as u32;

pub use libcomponent_loader::wiring::{CoreRoot, ROOT_TIME_RIGHTS};

/// Carve a boot Time for logical core `core` from the boot Untyped, like any
/// Retype-created object, with that core's root budget. Retype only creates
/// empty Times, so every other budget of that core is transferred out of this
/// one.
fn carve_boot_time(boot_payload: &mut RegionPayload, core: usize) -> CarvedId {
    let paddr = carve_region(boot_payload, Carved::<Time>::SIZE)
        .unwrap_or_else(|error| panic!("boot Time carve failed: {:?}", error.code()));
    // SAFETY: carve_region reserved the record from the boot Untyped's unused
    // watermark range at page alignment, and the direct map makes it
    // kernel-writable.
    let id = unsafe {
        Carved::<Time>::initialize(paddr.user_to_kernel().as_mut_ptr::<u8>(), Time::empty(core))
    };
    // SAFETY: the record was initialized just above and nothing else names it.
    unsafe {
        *Carved::<Time>::validate(id).expect("boot Time just carved") =
            Time::root(core, BOOT_TIME_BUDGET_NS);
    }
    id
}

/// Alignment for every boot carve. Page alignment guarantees the 16-byte
/// watermark granularity and object alignment for all pool types.
const CARVE_ALIGN: u64 = 4096;

/// Carve `size` bytes from the boot Untyped's unused watermark range.
///
/// Advances the watermark only on success, so a failed carve leaves the
/// Untyped unchanged. Returns the physical address of the carved region.
fn carve_region(boot: &mut RegionPayload, size: usize) -> Result<PhysAddr, CapError> {
    let reservation = boot.reserve(CARVE_ALIGN, u64::try_from(size).unwrap())?;
    let paddr = PhysAddr::new(boot.paddr + u64::try_from(reservation.start).unwrap());
    boot.set_watermark_bytes(reservation.end);
    Ok(paddr)
}

/// Build the initial [`Nucleus`] in memory carved from the boot Untyped.
///
/// Carves the `Nucleus` struct region, the ASID-pool pool backing (one boot
/// ASID pool), and the boot Thread's `KeyTable` region from `boot`'s unused
/// watermark range, constructs the pools, initializes the boot `KeyTable`
/// kernel-privately, writes the `Nucleus` into the carved region, and returns
/// its address together with the boot `KeyTable`'s kernel address. The caller
/// (boot code) records the nucleus address as the anchor the inert nucleus
/// reads on entry.
pub fn build_initial_nucleus<A: ArchObjects>(
    boot: &mut RegionPayload,
) -> Result<(*mut Nucleus<A>, u64), CapError> {
    let nucleus_paddr = carve_region(boot, core::mem::size_of::<Nucleus<A>>())?;
    let nucleus_ptr = nucleus_paddr.user_to_kernel().as_mut_ptr::<Nucleus<A>>();

    let asid_pools = ObjectPool::<A::ASIDPool>::carve(boot, 1)?;

    // Carve the boot Thread's KeyTable region and initialize it kernel-privately
    // (the same unused-watermark allocation Retype performs at runtime). The
    // carve covers the variable-size layout: header plus 2^size_bits entries
    // and incarnation counters.
    let keytable_paddr = carve_region(boot, KeyTable::carve_size(BOOT_TABLE_SIZE_BITS))?;
    let keytable_ptr = keytable_paddr.user_to_kernel().as_mut_ptr::<u8>();
    // SAFETY: carve_region reserved the full carve size from the boot
    // Untyped's unused watermark range at the table's 32-byte alignment, and
    // the direct map makes the bytes kernel-dereferenceable.
    unsafe {
        KeyTable::initialize(keytable_ptr, BOOT_TABLE_SIZE_BITS);
    }

    let nucleus = Nucleus::<A> {
        this_core: nucleus::core_record::ThisCore::running(),
        pending: PendingPool::new(),
        activations: [const { Activations::new() }; MAX_CPUS],
        irq_table: IrqTable::empty(),
        ticks: 0,
        timers: nucleus::objects::timers::SchedulerTimers::new(),
        pools: NucleusPools::<A> {
            // SAFETY: the architecture pool backings were carved above from
            // the boot Untyped's unused watermark range and are exclusively
            // owned.
            arch: unsafe { ArchPools::new(asid_pools) },
        },
    };
    // SAFETY: nucleus_ptr points to the freshly carved, exclusively-owned region.
    unsafe {
        nucleus_ptr.write(nucleus);
    }
    Ok((nucleus_ptr, keytable_ptr as u64))
}

/// Discover retained init backing from linker bounds and verify boot accounting.
///
/// The Kickstart overlay already reserves the linked image; the execution
/// stack has its own occupied record. No allocator or Retype may allocate
/// these extents. The overlay's historical droppable hint is not a reclamation
/// protocol: this continuation retains its image under accepted-leak lifetime.
pub fn retained_init_memory() -> RetainedInitMemory {
    unsafe extern "C" {
        static __INIT_START: UnsafeCell<()>;
        static __INIT_END: UnsafeCell<()>;
        static __STACK_BOTTOM: UnsafeCell<()>;
        static __STACK_TOP: UnsafeCell<()>;
    }
    // SAFETY: only take the addresses of linker-defined bounds, without reading
    // their contents. The linked init image uses physical identity addresses.
    let (image, stack) = unsafe {
        (
            (__INIT_START.get() as u64, __INIT_END.get() as u64),
            (__STACK_BOTTOM.get() as u64, __STACK_TOP.get() as u64),
        )
    };
    for (start, end) in [image, stack] {
        assert!(start < end);
        assert_eq!((start | end) & 4095, 0); // PAGE_MASK
    }
    assert!(
        stack.1 <= image.0 || image.1 <= stack.0,
        "retained image and stack must not overlap"
    );
    // The unpacked boot.archive, whose components' pages are granted as the
    // image's are (COMPONENTS-61).
    let archive =
        crate::boot_archive::unpacked_pages().map_or((0, 0), |pages| (pages.start, pages.end));
    BOOT_INFO.lock(|bi| {
        let retained = [(image, "🥾 Kickstart"), (stack, "Init execution stack")]
            .into_iter()
            .chain((archive.0 != archive.1).then_some((archive, crate::boot_archive::USED_REGION)));
        for ((start, end), name) in retained {
            assert!(
                bi.used_regions().any(|region| {
                    region.name == name
                        && region.start_inclusive.as_u64() <= start
                        && end <= region.end_exclusive.as_u64()
                }),
                "retained {name} extent is not covered by occupied boot accounting"
            );
        }
        assert!(bi.free_regions().all(|region| {
            [image, stack, archive].iter().all(|&(start, end)| {
                region.end_exclusive.as_u64() <= start || end <= region.start_inclusive.as_u64()
            })
        }));
    });
    RetainedInitMemory::new(image, stack, archive)
}

/// The boot-time kernel state the post-boot continuation continues from.
///
/// Shared by the real kickstart kernel and the `kernel/tests` e2e kernels:
/// everything here is real boot state (no test fixtures).
pub struct BootState {
    /// The boot-carved, live initial [`Nucleus`]. Exclusively boot-owned; the
    /// inert nucleus reads it through the anchor recorded at bootstrap.
    pub nucleus: &'static mut Nucleus<ArchObjectsImpl>,
    /// Kernel-window address of the boot Thread's carved, variable-size
    /// `KeyTable`.
    pub keytable_addr: u64,
    /// The boot `AddressSpace`'s carved identity (the protection/mapping
    /// context the boot Thread executes in).
    pub boot_as_id: AddressSpaceId,
    /// Key of the boot Thread's self-table capability (slot `SELF_KEYTABLE`).
    pub self_table_key: RawKey,
    /// Key of the boot Untyped grant (slot `BOOT_UNTYPED`).
    pub boot_untyped_key: RawKey,
    /// Key of the boot Time grant (slot `BOOT_TIME`).
    pub boot_time_key: RawKey,
    /// Key of the root Scheduler grant (slot `ROOT_SCHEDULER`).
    pub root_scheduler_key: RawKey,
    /// Each online core's boot Time and root Scheduler, by logical index;
    /// the boot core's are the two keys above.
    pub core_roots: [Option<CoreRoot>; MAX_CPUS],
    /// Key of the `IRQControl` grant (slot `IRQ_CONTROL`).
    pub irq_control_key: RawKey,
    /// Key of the boot Thread (slot 50).
    pub boot_thread_key: RawKey,
    /// Key of the debug console grant (slot `DEBUG_CONSOLE`), `debug_kernel`
    /// only.
    #[cfg(debug_kernel)]
    pub debug_console_key: RawKey,
}

/// Carve the records of the interrupt-controller component's `line_count`
/// lines from the boot Untyped and give them to the nucleus.
#[expect(
    clippy::cast_ptr_alignment,
    reason = "`carve_bytes` aligns the carve to `IrqLine`"
)]
fn carve_irq_table(
    nucleus: &mut Nucleus<ArchObjectsImpl>,
    keytable_addr: u64,
    boot_untyped_key: RawKey,
    line_count: u32,
) {
    let size = core::mem::size_of::<IrqLine>() * line_count as usize;
    let lines = carve_bytes(
        keytable_addr,
        boot_untyped_key,
        size,
        core::mem::align_of::<IrqLine>(),
    );
    // SAFETY: the bytes were just carved, aligned and sized for `line_count`
    // records, and nothing else uses them.
    nucleus.irq_table = unsafe { IrqTable::initialize(lines.cast::<IrqLine>(), line_count) };
}

/// Bootstrap the initial kernel state and return the boot continuation's
/// starting point.
///
/// Carves the boot Untyped, builds the initial [`Nucleus`] and its ASID-pool
/// pool, carves the boot `AddressSpace` and boot Thread, installs the
/// bootstrap grants (self-table, boot Untyped, self-AddressSpace, boot Thread,
/// boot ASID pool, boot Time, and the debug console under `debug_kernel`), and
/// records the nucleus anchor the inert nucleus reads on syscall entry. Every
/// later object — page tables, component `AddressSpace`s, fixture Threads — is
/// carved from the boot Untyped by the continuation.
pub fn bootstrap_nucleus() -> BootState {
    // Allocate a power-of-2 boot region for the boot Untyped, in the first
    // gigabyte when it fits there: every component's memory comes from it,
    // and the firmware (the mailbox's buffers) and 32-bit DMA reach only
    // that (memory design: RAM Untypeds and reach). Elsewhere only if not.
    let boot_region = BOOT_INFO
        .lock(|bi| {
            bi.alloc_region_below(
                usize::from(BOOT_UNTYPED_SIZE_BITS),
                VIDEO_REACH,
                "Boot Untyped",
            )
            .or_else(|_| bi.alloc_region(usize::from(BOOT_UNTYPED_SIZE_BITS), "Boot Untyped"))
        })
        .expect("no free region for the boot Untyped");

    // Create the boot Untyped capability over that region.
    let mut boot_untyped = KeyEntry::new_untyped(
        boot_region.as_u64(),
        BOOT_UNTYPED_SIZE_BITS,
        false,
        Rights::all(),
    );

    // Carve the initial Nucleus + pools from the boot Untyped's watermark.
    let Ok(boot_payload) = boot_untyped.as_region_mut() else {
        panic!("boot Untyped is not a region")
    };
    let Ok((nucleus_ptr, keytable_addr)) = build_initial_nucleus::<ArchObjectsImpl>(boot_payload)
    else {
        panic!("failed to build the initial nucleus")
    };

    // The boot Time of every online core: the boot core's, then each
    // secondary's (SMP-7).
    let boot_core = nucleus::core_record::current().index as usize;
    let boot_time_id = carve_boot_time(boot_payload, boot_core);
    let mut secondary_times = [None; MAX_CPUS];
    for (core, time) in secondary_times.iter_mut().enumerate() {
        if crate::secondary::online_cores() & (1 << core) != 0 && core != boot_core {
            *time = Some(carve_boot_time(boot_payload, core));
        }
    }

    // SAFETY: nucleus_ptr points to the freshly carved, exclusively-owned region.
    let nucleus: &'static mut Nucleus<ArchObjectsImpl> = unsafe { &mut *nucleus_ptr };

    // Carve the boot AddressSpace (the protection/mapping context) and the
    // boot Thread that executes in it; the Thread's KeyTable was carved and
    // initialized kernel-privately by build_initial_nucleus.
    // Implementation status: the table belongs to the AddressSpace and is
    // bound at its provisioning, independently of creating the boot Thread.
    // SAFETY: build_initial_nucleus initialized the full private boot carve.
    // Boot allocations remain accounted below the Untyped watermark and are
    // never relocated, reclaimed, or reinitialized while a binding is live.
    let boot_table = unsafe { &mut *KeyTable::at_carve(keytable_addr) };
    // SAFETY: the initialized boot table has the retained backing described above.
    // Provisioning installs the Slot(1) Return sentinel before the binding
    // exists, so the boot AddressSpace has it before it can be activated.
    let boot_table_binding = unsafe { boot_table.bind_address_space() }
        .unwrap_or_else(|error| panic!("boot table provisioning failed: {:?}", error.code()));
    // Carve the boot AddressSpace from the boot Untyped, like every
    // AddressSpace.
    let boot_as_paddr = carve_region(
        boot_payload,
        Carved::<<ArchObjectsImpl as ArchObjects>::AddressSpace>::SIZE,
    )
    .unwrap_or_else(|error| panic!("boot AddressSpace carve failed: {:?}", error.code()));
    // SAFETY: carve_region reserved the record from the boot Untyped's unused
    // watermark range at page alignment, and the direct map makes it
    // kernel-writable.
    let boot_as_id = unsafe {
        Carved::initialize(
            boot_as_paddr.user_to_kernel().as_mut_ptr::<u8>(),
            bound_address_space::<ArchObjectsImpl>(boot_table_binding),
        )
    };
    // Carve the boot Thread from the boot Untyped, like every Thread.
    let boot_thread_paddr = carve_region(boot_payload, Carved::<Thread>::SIZE)
        .unwrap_or_else(|error| panic!("boot Thread carve failed: {:?}", error.code()));
    // SAFETY: carve_region reserved the record from the boot Untyped's unused
    // watermark range at page alignment, and the direct map makes it
    // kernel-writable.
    let boot_thread_id = unsafe {
        Carved::<Thread>::initialize(
            boot_thread_paddr.user_to_kernel().as_mut_ptr::<u8>(),
            Thread::new(boot_as_id, ExecutionContext::Running),
        )
    };
    // The boot Thread is the first allocation; make it current, on this core.
    nucleus.this_core.current_thread = Some(boot_thread_id);
    if let Some(boot_thread) = nucleus.thread_mut(boot_thread_id) {
        boot_thread.running_on = Some(boot_core);
    }

    // Install the boot Thread's self-table capability, its AddressSpace
    // (the bootstrap-era mapping context for `PageTable.Map`/`Frame.Map`),
    // the boot Thread itself, and the boot Untyped as the first grants.
    // keytable_addr names the freshly carved, live boot KeyTable.
    // Implementation status: boot_table was resolved above for AddressSpace
    // provisioning; installing these grants does not establish the binding.
    let self_table_key = boot_table
        .insert(
            KeySlot::SELF_KEYTABLE,
            KeyEntry::new_keytable(
                boot_table_binding.id(),
                BOOT_TABLE_GUARD,
                boot_table_binding.size_bits(),
                Rights::all(),
                0,
            ),
            BOOT_TABLE_GUARD,
        )
        .unwrap_or_else(|failure| {
            panic!("boot self-table install failed: {:?}", failure.error.code())
        });
    // Current-relative Thread.Return authority already sits at the well-known
    // Slot(1): `bind_address_space` installed it during provisioning above. It
    // names no Thread and grants no management rights.
    let boot_untyped_key = boot_table
        .insert(keys::BOOT_UNTYPED, boot_untyped, BOOT_TABLE_GUARD)
        .unwrap_or_else(|failure| {
            panic!("boot Untyped install failed: {:?}", failure.error.code())
        });
    let _boot_as_key = boot_table
        .insert(
            KeySlot::SELF_ADDRESS_SPACE,
            KeyEntry::new_carved(boot_as_id, Rights::all(), 0),
            BOOT_TABLE_GUARD,
        )
        .unwrap_or_else(|failure| {
            panic!(
                "boot AddressSpace install failed: {:?}",
                failure.error.code()
            )
        });
    let boot_thread_key = boot_table
        .insert(
            KeySlot(50),
            KeyEntry::new_thread(boot_thread_id, Rights::all(), 0),
            BOOT_TABLE_GUARD,
        )
        .unwrap_or_else(|failure| panic!("boot Thread install failed: {:?}", failure.error.code()));

    // Provision the boot ASID pool: ASIDs
    // are a hardware namespace, not memory-backed, so the pool is carved and
    // initialized kernel-privately here rather than Retype-created. Its
    // capability is the authoritative grant the bootstrap builder assigns
    // hardware translation contexts from.
    let boot_asid_pool_id = nucleus
        .pools
        .arch
        .asid_pools
        .allocate(ArchObjectsImpl::new_asid_pool())
        .expect("no boot ASID-pool slot")
        .0;
    let _boot_asid_pool_key = boot_table
        .insert(
            keys::BOOT_ASID_POOL,
            KeyEntry::new::<<ArchObjectsImpl as ArchObjects>::ASIDPool>(
                boot_asid_pool_id,
                Rights::all(),
                0,
            ),
            BOOT_TABLE_GUARD,
        )
        .unwrap_or_else(|failure| {
            panic!("boot ASID-pool install failed: {:?}", failure.error.code())
        });

    let boot_time_key = boot_table
        .insert(
            keys::BOOT_TIME,
            KeyEntry::new_carved(boot_time_id, ROOT_TIME_RIGHTS, 0),
            BOOT_TABLE_GUARD,
        )
        .unwrap_or_else(|failure| panic!("boot Time install failed: {:?}", failure.error.code()));

    // The root Scheduler, carved from the boot Untyped: the only authority
    // that configures and starts Threads created by `Untyped.Retype`. It runs
    // on the boot core, this one; every other online core has its own.
    let root_scheduler_id =
        carve_object(keytable_addr, boot_untyped_key, Scheduler::root(boot_core));
    let root_scheduler_key = boot_table
        .insert(
            keys::ROOT_SCHEDULER,
            KeyEntry::new_carved(root_scheduler_id, Rights::all(), 0),
            BOOT_TABLE_GUARD,
        )
        .unwrap_or_else(|failure| {
            panic!("root Scheduler install failed: {:?}", failure.error.code())
        });
    let mut core_roots = [None; MAX_CPUS];
    core_roots[boot_core] = Some(CoreRoot {
        time: boot_time_key,
        scheduler: root_scheduler_key,
    });
    for (core, time) in secondary_times.into_iter().enumerate() {
        let Some(time) = time else { continue };
        let index = u32::try_from(core).expect("a few cores");
        let time = boot_table
            .insert(
                KeySlot(SECONDARY_TIME_SLOT + index),
                KeyEntry::new_carved(time, ROOT_TIME_RIGHTS, 0),
                BOOT_TABLE_GUARD,
            )
            .unwrap_or_else(|failure| {
                panic!("core boot Time install failed: {:?}", failure.error.code())
            });
        let scheduler_id = carve_object(keytable_addr, boot_untyped_key, Scheduler::root(core));
        let scheduler = boot_table
            .insert(
                KeySlot(SECONDARY_SCHEDULER_SLOT + index),
                KeyEntry::new_carved(scheduler_id, Rights::all(), 0),
                BOOT_TABLE_GUARD,
            )
            .unwrap_or_else(|failure| {
                panic!(
                    "core root Scheduler install failed: {:?}",
                    failure.error.code()
                )
            });
        core_roots[core] = Some(CoreRoot { time, scheduler });
    }

    // IRQControl: the only authority that issues IRQHandlers; IRQ authority
    // never comes from memory.
    let irq_control_key = boot_table
        .insert(
            keys::IRQ_CONTROL,
            KeyEntry::new_irq_control(Rights::all()),
            BOOT_TABLE_GUARD,
        )
        .unwrap_or_else(|failure| panic!("IRQControl install failed: {:?}", failure.error.code()));

    install_device_untypeds(boot_table);

    // Install the debug console grant (debug_kernel), the boot Thread's
    // console authority.
    #[cfg(debug_kernel)]
    let debug_console_key = boot_table
        .insert(
            KeySlot::DEBUG_CONSOLE,
            KeyEntry::from_id(
                ObjectType::DEBUG_CONSOLE,
                ObjectId {
                    pool: PoolTag::Region,
                    index: 0,
                    generation: 0,
                },
                Rights::all(),
                0,
            )
            .unwrap_or_else(|error| panic!("debug console entry failed: {:?}", error.code())),
            BOOT_TABLE_GUARD,
        )
        .unwrap_or_else(|failure| {
            panic!("debug console install failed: {:?}", failure.error.code())
        });

    // Record the carved Nucleus address for the inert nucleus.
    // SAFETY: The paired nucleus image is loaded and mapped; the setter is a
    // boot-only one-shot write before any syscall.
    unsafe {
        let setter = core::mem::transmute::<u64, unsafe extern "C" fn(*mut Nucleus<ArchObjectsImpl>)>(
            nucleus_export("nucleus_set_anchor"),
        );
        setter(nucleus_ptr);
    }

    // Install the interrupt controller kickstart loaded, now that the kernel
    // half is live.
    if let Some(handoff) = privileged::handoff() {
        // SAFETY: the paired nucleus is mapped; the installer is a boot-only
        // one-shot call before any interrupt is unmasked, and `handoff`
        // describes the component and MMIO kickstart mapped.
        let timer_line = unsafe {
            let install = core::mem::transmute::<
                u64,
                unsafe extern "C" fn(*const libirqchip::PlatformHandoff) -> u32,
            >(nucleus_export("nucleus_set_platform"));
            install(handoff)
        };
        assert_ne!(
            timer_line,
            u32::MAX,
            "the nucleus refused the interrupt controller"
        );
        // SAFETY: the nucleus accepted the component, so its relocated
        // operation table is mapped at `ops`.
        let line_count = unsafe { (*(handoff.ops as *const libirqchip::IrqChipOps)).line_count };
        carve_irq_table(nucleus, keytable_addr, boot_untyped_key, line_count);
        crate::early_println!(
            "🥾 Interrupt controller installed: {line_count} lines, physical timer line {timer_line}"
        );
    }
    print_my_sp();

    BootState {
        nucleus,
        keytable_addr,
        boot_as_id,
        self_table_key,
        boot_untyped_key,
        boot_time_key,
        root_scheduler_key,
        core_roots,
        irq_control_key,
        boot_thread_key,
        #[cfg(debug_kernel)]
        debug_console_key,
    }
}

/// First boot-table slot of the device Untypeds (`BOOT_INFO` records the
/// range actually used).
pub const DEVICE_UNTYPED_FIRST_SLOT: u32 = 160;
/// Boot-table slots reserved for device Untypeds.
pub const DEVICE_UNTYPED_SLOTS: u32 = 40;

/// Device memory is handed out in whole pages.
const DEVICE_PAGE: u64 = 4096;
/// Most page runs the handout tracks while splitting.
const MAX_DEVICE_RUNS: usize = 64;

/// Fixed-capacity list of `[start, end)` page runs, kept sorted by start.
struct PageRuns {
    runs: [(u64, u64); MAX_DEVICE_RUNS],
    count: usize,
}

impl PageRuns {
    const fn new() -> Self {
        Self {
            runs: [(0, 0); MAX_DEVICE_RUNS],
            count: 0,
        }
    }

    fn as_slice(&self) -> &[(u64, u64)] {
        &self.runs[..self.count]
    }

    fn push(&mut self, run: (u64, u64)) {
        assert!(self.count < MAX_DEVICE_RUNS, "too many device page runs");
        self.runs[self.count] = run;
        self.count += 1;
    }
}

/// The whole pages covering `[start, start + size)`.
fn page_span(start: u64, size: u64) -> (u64, u64) {
    (
        start & !(DEVICE_PAGE - 1),
        (start + size).next_multiple_of(DEVICE_PAGE),
    )
}

/// The page runs of the enabled device-tree register ranges in `BOOT_INFO`,
/// with overlapping runs merged, minus every page that touches a range the
/// kernel drives itself (`kernel_owned`, as `(start, size)`).
fn device_page_runs(kernel_owned: &[(u64, u64)]) -> PageRuns {
    let mut spans = PageRuns::new();
    BOOT_INFO.lock(|boot_info| {
        for region in boot_info
            .used_regions()
            .filter(|region| region.attributes.mem_attributes == MemAttributes::Device)
        {
            let start = region.start_inclusive.as_u64();
            spans.push(page_span(start, region.end_exclusive.as_u64() - start));
        }
    });
    spans.runs[..spans.count].sort_unstable_by_key(|run| run.0);

    // Merge runs that share pages.
    let mut merged = PageRuns::new();
    for &(start, end) in spans.as_slice() {
        match merged.runs[..merged.count].last_mut() {
            Some(last) if start < last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }

    // Withhold every page touching a kernel-owned range.
    let mut handed = PageRuns::new();
    for &(start, end) in merged.as_slice() {
        let mut cursor = start;
        while cursor < end {
            // The earliest kernel-owned span starting inside the rest of the run.
            let cut = kernel_owned
                .iter()
                .map(|&(owned, size)| page_span(owned, size))
                .filter(|&(owned_start, owned_end)| owned_start < end && owned_end > cursor)
                .min_by_key(|&(owned_start, _)| owned_start);
            match cut {
                Some((owned_start, owned_end)) => {
                    if owned_start > cursor {
                        handed.push((cursor, owned_start));
                    }
                    cursor = owned_end;
                }
                None => {
                    handed.push((cursor, end));
                    cursor = end;
                }
            }
        }
    }
    handed
}

/// The first gigabyte of physical memory: the part `VideoCore` can reach,
/// where the firmware takes the mailbox's buffers from and 32-bit DMA works.
const VIDEO_REACH: u64 = 1 << 30;

/// The end of the video memory is rounded down to this, clear of any
/// peripheral window below the first listed device.
const VIDEO_END_ALIGNMENT: u64 = 1 << 20;

/// `[start, end)` of the memory the `VideoCore` firmware keeps for itself and
/// puts the framebuffer in, outside the RAM the device tree's `/memory` nodes
/// list: from the top of that RAM to the lowest device register, rounded
/// down, but not beyond the first gigabyte. `None` when RAM leaves no such
/// gap.
///
/// The top of RAM is the device tree's, not the highest region Kickstart
/// keeps: the Pi 3 and 4 firmware also names this memory in `/memreserve/`,
/// which Kickstart records as reserved so nothing allocates from it.
///
/// A framebuffer the firmware left and named in a `simple-framebuffer` node
/// (the Pi 5's does) is video memory too: the range grows to cover it, in
/// whole pages, unless that would reach RAM, a device or past the first
/// gigabyte.
fn video_memory_range() -> Option<(u64, u64)> {
    let tree = crate::device_tree::at_el1();
    let ram_top = tree
        .memory()
        .filter(|region| region.start < VIDEO_REACH)
        .map(|region| region.start + region.size)
        .max()?;
    BOOT_INFO.lock(|boot_info| {
        let is_device =
            |region: &&BootInfoMemRegion| region.attributes.mem_attributes == MemAttributes::Device;
        let lowest_device_start = boot_info
            .used_regions()
            .filter(is_device)
            .map(|region| region.start_inclusive.as_u64())
            .min()
            .unwrap_or(u64::MAX);
        let mut end = lowest_device_start.min(VIDEO_REACH) & !(VIDEO_END_ALIGNMENT - 1);
        let mut start = ram_top.next_multiple_of(DEVICE_PAGE);
        if start >= end {
            (start, end) = (u64::MAX, 0);
        }
        for framebuffer in tree.simple_framebuffers() {
            let framebuffer_start = framebuffer.start & !(DEVICE_PAGE - 1);
            let framebuffer_end = (framebuffer.start + framebuffer.size).next_multiple_of(DEVICE_PAGE);
            let grown = (start.min(framebuffer_start), end.max(framebuffer_end));
            let overlaps = |other_start: u64, other_end: u64| other_start < grown.1 && grown.0 < other_end;
            let blocked = grown.1 > VIDEO_REACH
                || tree
                    .memory()
                    .any(|region| overlaps(region.start, region.start + region.size))
                || boot_info.used_regions().filter(is_device).any(|region| {
                    overlaps(region.start_inclusive.as_u64(), region.end_exclusive.as_u64())
                });
            if blocked {
                crate::early_println!(
                    "🥾 The firmware framebuffer at {:#x}+{:#x} overlaps RAM or a device: it is no video memory",
                    framebuffer.start,
                    framebuffer.size
                );
            } else {
                (start, end) = grown;
            }
        }
        crate::early_println!(
            "🥾 Video memory {start:#x}..{end:#x}: RAM top {ram_top:#x}, lowest device at {lowest_device_start:#x}"
        );
        (start < end).then_some((start, end))
    })
}

/// Install `[start, end)` as device Untypeds in consecutive boot-table slots
/// from `DEVICE_UNTYPED_FIRST_SLOT + *count`, splitting it into the largest
/// aligned power-of-two blocks so the Untypeds never overlap. Frames carved
/// from them may be mapped with attributes up to `ceiling`.
fn install_blocks(
    boot_table: &mut KeyTable,
    start: u64,
    end: u64,
    ceiling: FrameAttribute,
    count: &mut u32,
) {
    let mut block = start;
    while block < end {
        let align_bits = block.trailing_zeros();
        let length_bits = 63 - (end - block).leading_zeros();
        let size_bits = align_bits.min(length_bits);
        assert!(
            *count < DEVICE_UNTYPED_SLOTS,
            "more device Untypeds than reserved slots"
        );
        boot_table
            .insert(
                KeySlot(DEVICE_UNTYPED_FIRST_SLOT + *count),
                KeyEntry::new_device_untyped(
                    block,
                    u8::try_from(size_bits).expect("block size fits u8"),
                    ceiling,
                    Rights::all(),
                ),
                BOOT_TABLE_GUARD,
            )
            .unwrap_or_else(|failure| {
                panic!("device Untyped install failed: {:?}", failure.error.code())
            });
        *count += 1;
        block += 1 << size_bits;
    }
}

/// Install the device Untypeds in consecutive boot-table slots from
/// [`DEVICE_UNTYPED_FIRST_SLOT`], and record the ranges in `BOOT_INFO`: first
/// the blocks of `VideoCore` memory, which lies below every register, then one
/// Untyped for every enabled device-tree register range that the kernel does
/// not drive itself. Each page run is split into the largest aligned
/// power-of-two blocks, so the Untypeds never overlap.
fn install_device_untypeds(boot_table: &mut KeyTable) {
    let mut count = 0_u32;
    if let Some((start, end)) = video_memory_range() {
        // Write-combining is what a framebuffer wants: the video memory's
        // Frames may be mapped up to it.
        install_blocks(
            boot_table,
            start,
            end,
            FrameAttribute::WriteCombining,
            &mut count,
        );
        semi::println!("🥾 Video memory {start:#x}..{end:#x} in {count} Untypeds");
    }
    let video_count = count;
    for &(start, end) in device_page_runs(privileged::kernel_owned_ranges()).as_slice() {
        // Register ranges keep the strictest attribute.
        install_blocks(
            boot_table,
            start,
            end,
            FrameAttribute::DeviceStrict,
            &mut count,
        );
    }
    BOOT_INFO.lock(|boot_info| {
        boot_info.device_untypeds = DeviceUntypedRange {
            first_slot: DEVICE_UNTYPED_FIRST_SLOT,
            count,
        };
        boot_info.video_untypeds = DeviceUntypedRange {
            first_slot: DEVICE_UNTYPED_FIRST_SLOT,
            count: video_count,
        };
    });
    semi::println!(
        "🥾 {count} device Untypeds in boot slots {DEVICE_UNTYPED_FIRST_SLOT}..{}",
        DEVICE_UNTYPED_FIRST_SLOT + count
    );
}

pub use crate::boot_info::{
    DeviceTreeBlob, DeviceUntypedRange as DeviceUntypeds, InterruptControllers,
};

/// Where Kickstart installed the `VideoCore` memory Untypeds, the first of the
/// device Untypeds (empty when RAM leaves no gap below the registers).
pub fn video_untypeds() -> DeviceUntypeds {
    BOOT_INFO.lock(|boot_info| boot_info.video_untypeds)
}

/// Where Kickstart installed the device Untypeds (empty before bootstrap).
pub fn device_untypeds() -> DeviceUntypeds {
    BOOT_INFO.lock(|boot_info| boot_info.device_untypeds)
}

/// The interrupt controllers `IRQControl.Issue` specifiers are relative to,
/// by phandle in controller-index order (empty without a component).
pub fn interrupt_controllers() -> InterruptControllers {
    BOOT_INFO.lock(|boot_info| boot_info.interrupt_controllers)
}

/// `(physical start, size)` of every MMIO range the kernel drives itself;
/// no device Untyped covers any of their pages.
pub fn kernel_owned_device_ranges() -> &'static [(u64, u64)] {
    privileged::kernel_owned_ranges()
}

/// Where the firmware's flattened device tree lies in physical memory. It
/// stays reserved for the whole boot; through the kernel's physical window
/// the boot phase can index it again.
pub fn device_tree_blob() -> DeviceTreeBlob {
    BOOT_INFO.lock(|boot_info| boot_info.device_tree)
}
