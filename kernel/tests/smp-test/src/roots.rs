//! Per-core roots: Threads on a secondary core's root Scheduler.
//!
//! The boot Thread binds a dispatcher (an `EL1t` Thread of this image) to the
//! root Scheduler of the first secondary core, then drives it with system
//! calls from the boot core, so every step takes the kernel lock:
//!
//! - the secondary enters the dispatcher, its first Thread;
//! - a waiter on the secondary blocks on a Notification, and a Signal from the
//!   boot core wakes it there;
//! - a spinner on the secondary runs while the boot Thread runs on the boot
//!   core, until the secondary's timer stops it at the end of its finite
//!   budget; each run is charged the time it ran, measured on the secondary
//!   around the dispatch call;
//! - Transfer from the boot core's Time into a Time of the secondary is
//!   refused.
//!
//! The Threads and their Times are carved before the dispatcher is bound,
//! while nothing runs on the secondary; after the bind the boot Thread only
//! makes system calls and reads atomics.

use {
    crate::{check, wait_for},
    core::{
        cell::UnsafeCell,
        sync::atomic::{AtomicU64, Ordering},
    },
    kickstart::{bootstrap::CoreRoot, image::BootImage},
    libcomponent_loader::{
        builder::Builder,
        component::Component,
        keys::{BOOT_TABLE_GUARD, BOOT_TABLE_SIZE_BITS, boot_key},
    },
    libexception::arch::aarch64::SavedContext,
    libobject::{
        CapError, KeySlot, NotificationKey, ObjectType, RawKey, Rights, ThreadKey, TimeKey,
        address_space::AddressSpaceKey,
        page_table::PageTableKey,
        scheduler::{SchedulerKey, activation_mask, activation_reason},
        scheduler_record::ThreadRecord,
        thread::ThreadState,
        time::INFINITE_BUDGET,
    },
    nucleus::{
        api::key_entry::KeyEntry,
        core_record,
        objects::{
            ExecutionContext, KeyTable, Thread, Time,
            arch_objects::AddressSpaceObject,
            carved::{Carved, CarvedId},
        },
    },
};

/// How long the dispatcher lets a worker run before it decides again. Under
/// QEMU without `-icount` a run lasts longer: the emulated timer fires on a
/// host timer, which comes about a quarter of the interval late on a macOS
/// host (`CNTP_CTL_EL0.ISTATUS` reads clear past `CNTP_CVAL_EL0` until it
/// does), and the run is charged what it ran.
const SLICE_NS: u64 = 10_000_000;

/// The spinner's budget: two and a half slices, so it runs out within a
/// slice and the run ends by exhaustion, never at the same time as a slice.
const SPINNER_BUDGET_NS: u64 = 25_000_000;

/// Rights of a plain Time's key: everything a Time has but `WEAVE`, which only
/// the root Times carry.
const PLAIN_TIME: Rights = Rights(Rights::READ | Rights::WRITE);

const STACK_BYTES: usize = 8 * 1024;

#[repr(C, align(16))]
struct Stack(UnsafeCell<[u8; STACK_BYTES]>);

// SAFETY: each stack is one Thread's, used only through its SP.
unsafe impl Sync for Stack {}

/// The workers' stacks (waiter, spinner, victim, moved, timed), then the
/// dispatcher's.
static STACKS: [Stack; 6] = [const { Stack(UnsafeCell::new([0; STACK_BYTES])) }; 6];

/// The dispatcher's stack, after the workers'.
const DISPATCHER_STACK: usize = 5;

fn stack_top(index: usize) -> u64 {
    STACKS[index].0.get() as u64 + STACK_BYTES as u64
}

const WAITER: usize = 0;
const SPINNER: usize = 1;
/// Spins with no dispatch limit, so only a Stop IPI takes it off the CPU.
const VICTIM: usize = 2;
/// Moved here from the boot core's root Scheduler; it has a record.
const MOVED: usize = 3;
/// Waits with a timeout here, and is moved to the boot core while it waits.
const TIMED: usize = 4;

/// The secondary's root Scheduler, as a wire key.
static SCHEDULER: AtomicU64 = AtomicU64::new(0);
/// The workers' wire keys, set as each is started (zero before).
static WORKERS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Where the boot core's root Scheduler's record table is mapped, and the
/// timed waiter's slot in it.
const BOOT_RECORDS_VA: u64 = 0x3020_0000;
const TIMED_SLOT: u32 = 2;
/// How long the timed waiter waits.
const TIMED_WAIT_NS: u64 = 500_000_000;
/// The core the timed waiter began its wait on, plus one, and the
/// Notification it waits on, which nobody signals.
static TIMED_WAITING_ON: AtomicU64 = AtomicU64::new(0);
static TIMED_PARK: AtomicU64 = AtomicU64::new(0);
/// Where the secondary's root Scheduler's record table is mapped, and the
/// moved Thread's record slot in it.
const RECORDS_VA: u64 = 0x3000_0000;
const MOVED_SLOT: u32 = 1;
const RECORD_STRIDE: u64 = 128;
/// The core the moved Thread ran on, plus one.
static MOVED_RAN_ON: AtomicU64 = AtomicU64::new(0);
/// The Notification the moved Thread waits on for good, as a wire key.
static MOVED_PARK: AtomicU64 = AtomicU64::new(0);
/// The activation reasons the victim's dispatch returned.
static VICTIM_REASONS: AtomicU64 = AtomicU64::new(0);
/// The victim's progress.
static VICTIM_SPINS: AtomicU64 = AtomicU64::new(0);
/// How many times the waiter woke.
static WAKES: AtomicU64 = AtomicU64::new(0);
/// Every activation reason the dispatcher's calls returned. A call returns
/// a pending activation at once without running the Thread it names, so a
/// reason belongs to the round, not to the Thread of that call.
static REASONS: AtomicU64 = AtomicU64::new(0);
/// The waiter's Notification, as a wire key.
static NOTIFICATION: AtomicU64 = AtomicU64::new(0);
/// The core the dispatcher entered on, the waiter waited on and the waiter
/// woke on, plus one (zero: not yet; `u64::MAX`: the wait failed).
static ENTERED_ON: AtomicU64 = AtomicU64::new(0);
static WAITING_ON: AtomicU64 = AtomicU64::new(0);
static WOKEN_ON: AtomicU64 = AtomicU64::new(0);
/// The spinner's Time, as a wire key.
static SPINNER_TIME: AtomicU64 = AtomicU64::new(0);
/// The spinner's progress.
static SPINS: AtomicU64 = AtomicU64::new(0);
/// The spinner's runs checked, and the charge and call time of one that was
/// charged otherwise than it ran (zero: none).
static SPINNER_RUNS: AtomicU64 = AtomicU64::new(0);
static MISCHARGED_NS: AtomicU64 = AtomicU64::new(0);
static MISCHARGED_CALL_NS: AtomicU64 = AtomicU64::new(0);

/// What a dispatch call takes besides the spinner's run: the dispatcher's
/// kernel entry and exit and the two switches (about 0.2 ms under QEMU).
const SWITCH_MARGIN_NS: u64 = 1_000_000;

/// The bit the boot Thread signals the waiter with.
const WAKE_BIT: u64 = 1 << 3;

fn this_core_plus_one() -> u64 {
    u64::from(core_record::current().index) + 1
}

/// The secondary's dispatcher: tries each started worker for a slice and
/// records why its run ended; when none ran, waits with nothing dispatched
/// until an activation (a worker started or woken).
extern "C" fn dispatcher() -> ! {
    ENTERED_ON.store(this_core_plus_one(), Ordering::Release);
    let core = u64::from(core_record::current().index);
    let scheduler = SchedulerKey::from_key(RawKey::from_wire(SCHEDULER.load(Ordering::Acquire)));
    scheduler.configure_activation(activation_mask::ALL).ok();
    loop {
        let mut ran = false;
        for (index, worker) in WORKERS.iter().enumerate() {
            let key = worker.load(Ordering::Acquire);
            if key == 0 {
                continue;
            }
            let left_before = if index == SPINNER { spinner_left() } else { 0 };
            let limit = if index == VICTIM { u64::MAX } else { SLICE_NS };
            // A Thread without a record keeps generation 0; the moved one
            // has a record, which tells its generation.
            let generation = if index == MOVED {
                moved_generation()
            } else {
                0
            };
            let started = nucleus::timer::counter();
            let result =
                scheduler.dispatch_on(core, Some(RawKey::from_wire(key)), limit, generation);
            let took_ns = ticks_to_ns(nucleus::timer::counter() - started);
            if index == SPINNER && result.is_ok() {
                account_spinner_run(left_before, spinner_left(), took_ns);
            }
            if let Ok(activation) = result {
                REASONS.fetch_or(activation.reasons, Ordering::AcqRel);
                if index == VICTIM {
                    VICTIM_REASONS.fetch_or(activation.reasons, Ordering::AcqRel);
                }
                ran = true;
            }
        }
        if !ran {
            scheduler.dispatch_on(core, None, u64::MAX, 0).ok();
        }
    }
}

/// Waits on the Notification once, records where it woke, then parks.
extern "C" fn waiter() -> ! {
    let notification =
        NotificationKey::from_key(RawKey::from_wire(NOTIFICATION.load(Ordering::Acquire)));
    WAITING_ON.store(this_core_plus_one(), Ordering::Release);
    loop {
        let woken = notification.await_bits(NotificationKey::WAIT_INFINITE);
        if WAKES.fetch_add(1, Ordering::AcqRel) == 0 {
            WOKEN_ON.store(
                if woken.is_ok_and(|bits| bits & WAKE_BIT != 0) {
                    this_core_plus_one()
                } else {
                    u64::MAX
                },
                Ordering::Release,
            );
        }
    }
}

/// Counts until its budget runs out.
extern "C" fn spinner() -> ! {
    loop {
        SPINS.fetch_add(1, Ordering::Relaxed);
    }
}

/// The moved Thread's generation, from its record.
fn moved_generation() -> u64 {
    // SAFETY: the record table is mapped at `RECORDS_VA` in the boot
    // AddressSpace before the move, 64-byte aligned; records are read only
    // through atomics.
    unsafe { ThreadRecord::at((RECORDS_VA + u64::from(MOVED_SLOT) * RECORD_STRIDE) as *const u8) }
        .try_snapshot(100)
        .map_or(0, |snapshot| snapshot.generation)
}

/// Records the core it runs on, then waits for good.
extern "C" fn moved() -> ! {
    MOVED_RAN_ON.store(this_core_plus_one(), Ordering::Release);
    let park = NotificationKey::from_key(RawKey::from_wire(MOVED_PARK.load(Ordering::Acquire)));
    loop {
        park.await_bits(NotificationKey::WAIT_INFINITE).ok();
    }
}

/// Waits once with a timeout, then for good. It is moved to the boot core
/// while it waits, and nothing runs it there.
extern "C" fn timed_waiter() -> ! {
    let park = NotificationKey::from_key(RawKey::from_wire(TIMED_PARK.load(Ordering::Acquire)));
    TIMED_WAITING_ON.store(this_core_plus_one(), Ordering::Release);
    park.await_bits(TIMED_WAIT_NS).ok();
    loop {
        park.await_bits(NotificationKey::WAIT_INFINITE).ok();
    }
}

/// The state the record in `slot` of the table at `va` shows.
fn record_state(va: u64, slot: u32) -> Option<ThreadState> {
    // SAFETY: a record table mapped at `va` in the boot AddressSpace, 64-byte
    // aligned; records are read only through atomics.
    unsafe { ThreadRecord::at((va + u64::from(slot) * RECORD_STRIDE) as *const u8) }
        .try_snapshot(100)
        .and_then(|snapshot| snapshot.thread_state())
}

/// Counts until it is retired.
extern "C" fn victim() -> ! {
    loop {
        VICTIM_SPINS.fetch_add(1, Ordering::Relaxed);
    }
}

fn ticks_to_ns(ticks: u64) -> u64 {
    ticks.saturating_mul(1_000_000_000) / nucleus::timer::frequency()
}

/// The spinner's remaining budget, read on the dispatcher's core.
fn spinner_left() -> u64 {
    TimeKey::from_key(RawKey::from_wire(SPINNER_TIME.load(Ordering::Acquire)))
        .query()
        .map_or(u64::MAX, |query| query.budget_ns)
}

/// Check one dispatch of the spinner, which took `took_ns` from the call to
/// its return and took its budget from `left_before` to `left_after`: the
/// spinner ran only inside the call, so it is charged at most the call's
/// time, and at least that time less the dispatcher's own entry and exit. A
/// run that spent the budget ran at least what was left. A call that ran
/// nothing (a pending activation) charges nothing and is not counted.
fn account_spinner_run(left_before: u64, left_after: u64, took_ns: u64) {
    let charged = left_before.saturating_sub(left_after);
    if charged == 0 {
        return;
    }
    let exact = if left_after == 0 {
        took_ns + SWITCH_MARGIN_NS >= left_before
    } else {
        charged <= took_ns && took_ns - charged <= SWITCH_MARGIN_NS
    };
    SPINNER_RUNS.fetch_add(1, Ordering::AcqRel);
    if !exact {
        MISCHARGED_NS.store(charged, Ordering::Release);
        MISCHARGED_CALL_NS.store(took_ns, Ordering::Release);
    }
}

/// A key to `entry` in the next free boot-table slot.
fn grant(image: &mut BootImage<'_>, entry: KeyEntry) -> RawKey {
    let slot = image.slots.take(1);
    // SAFETY: the live boot table; nothing on another core uses it until the
    // dispatcher is bound, after the last grant.
    unsafe { &mut *KeyTable::at_carve(image.builder.boot_table_addr) }
        .insert(KeySlot(slot), entry, BOOT_TABLE_GUARD)
        .unwrap_or_else(|failure| panic!("smp-test grant failed: {:?}", failure.error.code()))
}

/// A Thread of the Scheduler `scheduler` in the boot `AddressSpace`,
/// configured to start with `saved`, bound to `time`; its key.
fn configured_thread(
    image: &mut BootImage<'_>,
    scheduler: CarvedId,
    saved: &SavedContext,
    time: Option<CarvedId>,
) -> RawKey {
    let boot_as = image.boot_as_id;
    configured_thread_in(image, boot_as, scheduler, saved, time)
}

/// [`configured_thread`] in the `AddressSpace` `address_space`.
fn configured_thread_in(
    image: &mut BootImage<'_>,
    address_space: CarvedId,
    scheduler: CarvedId,
    saved: &SavedContext,
    time: Option<CarvedId>,
) -> RawKey {
    let thread = image.builder.carve_object(Thread::new(
        address_space,
        ExecutionContext::Configured { saved: *saved },
    ));
    let object = image.nucleus.thread_mut(thread).expect("a carved Thread");
    object.scheduler = Some(scheduler);
    object.time = time;
    image.nucleus.join_scheduler(thread, scheduler);
    if let Some(time) = time {
        // SAFETY: the Time was carved for this Thread and nothing else names
        // it yet.
        unsafe {
            (*Carved::<Time>::validate(time).unwrap_or_else(|_| panic!("a carved Time")))
                .bind(thread);
        }
    }
    grant(image, KeyEntry::new_thread(thread, Rights::all(), 0))
}

/// Guard of the held `AddressSpace`'s `KeyTable`.
const HELD_TABLE_GUARD: u32 = 0x0E_5000;

/// Where the holders' Threads start: nothing is mapped in their
/// `AddressSpace`, so they fault at once.
const UNMAPPED_ENTRY: u64 = 0x40_0000;
const UNMAPPED_STACK: u64 = 0x80_0000;

/// The two secondaries after `first` with a root Scheduler: the cores that
/// come to hold the held `AddressSpace`.
fn holder_cores(
    image: &BootImage<'_>,
    boot_core: usize,
    first: usize,
) -> [Option<(usize, CoreRoot)>; 2] {
    let mut holders = [None; 2];
    let others = image
        .keys
        .core_roots
        .iter()
        .enumerate()
        .filter_map(|(core, root)| {
            root.filter(|_| core != boot_core && core != first)
                .map(|root| (core, root))
        });
    for (holder, found) in holders.iter_mut().zip(others) {
        *holder = Some(found);
    }
    holders
}

/// The bare boot-table slot index of `key`.
fn slot_index(key: RawKey) -> u32 {
    key.slot().0 & ((1 << BOOT_TABLE_SIZE_BITS) - 1)
}

/// Run the per-core root checks on the first secondary with a root
/// Scheduler; whether they all held.
pub fn check_roots(image: &mut BootImage<'_>) -> bool {
    let boot_core = core_record::current().index as usize;
    let Some((core, root)) = image
        .keys
        .core_roots
        .iter()
        .enumerate()
        .find_map(|(core, root)| root.filter(|_| core != boot_core).map(|root| (core, root)))
    else {
        return check(false, format_args!("a secondary core has a root Scheduler"));
    };
    let core_plus_one = core as u64 + 1;
    let scheduler_id = image
        .builder
        .entry(root.scheduler)
        .carved_id()
        .unwrap_or_else(|error| panic!("core {core} root Scheduler: {:?}", error.code()));
    let scheduler = SchedulerKey::from_key(root.scheduler);
    SCHEDULER.store(root.scheduler.to_wire(), Ordering::Release);
    let notification = image.notification();
    NOTIFICATION.store(notification.to_wire(), Ordering::Release);

    // ── Everything is carved before the secondary runs any of it ──
    let waiter_time = image
        .builder
        .carve_object(Time::root(core, INFINITE_BUDGET));
    let spinner_time = image
        .builder
        .carve_object(Time::root(core, SPINNER_BUDGET_NS));
    let spinner_time_key = grant(image, KeyEntry::new_carved(spinner_time, PLAIN_TIME, 0));
    SPINNER_TIME.store(spinner_time_key.to_wire(), Ordering::Release);
    let dispatcher_key = configured_thread(
        image,
        scheduler_id,
        &SavedContext::el1t(dispatcher as *const () as u64, stack_top(DISPATCHER_STACK)),
        None,
    );
    let waiter_key = configured_thread(
        image,
        scheduler_id,
        &SavedContext::el1t(waiter as *const () as u64, stack_top(WAITER)),
        Some(waiter_time),
    );
    let spinner_key = configured_thread(
        image,
        scheduler_id,
        &SavedContext::el1t_interruptible(spinner as *const () as u64, stack_top(SPINNER)),
        Some(spinner_time),
    );
    let victim_time = image
        .builder
        .carve_object(Time::root(core, INFINITE_BUDGET));
    let victim_key = configured_thread(
        image,
        scheduler_id,
        &SavedContext::el1t_interruptible(victim as *const () as u64, stack_top(VICTIM)),
        Some(victim_time),
    );
    // A Thread of the boot core's root Scheduler, on an empty Time of the
    // boot core, which never runs there: it moves to the secondary.
    let boot_root = image.keys.core_roots[boot_core].expect("the boot core's roots");
    let boot_scheduler_id = image
        .builder
        .entry(boot_root.scheduler)
        .carved_id()
        .unwrap_or_else(|error| panic!("boot root Scheduler: {:?}", error.code()));
    let moved_old_time = image.builder.carve_object(Time::empty(boot_core));
    let moved_key = configured_thread(
        image,
        boot_scheduler_id,
        &SavedContext::el1t_interruptible(moved as *const () as u64, stack_top(MOVED)),
        Some(moved_old_time),
    );
    let moved_time = image
        .builder
        .carve_object(Time::root(core, INFINITE_BUDGET));
    let moved_time_key = grant(image, KeyEntry::new_carved(moved_time, PLAIN_TIME, 0));
    let moved_park = image.notification();
    MOVED_PARK.store(moved_park.to_wire(), Ordering::Release);
    // The secondary's root Scheduler gets a record table, mapped here.
    Builder::map_table(
        image.builder.carve_tables(image.slots.take(1), 1),
        image.l2,
        RECORDS_VA,
    );
    let record_frame = image.slots.take(1);
    let record_incarnation = image.builder.retype_frames(record_frame, 1).incarnation();
    Builder::map_frames(
        record_frame,
        record_incarnation,
        1,
        image.address_space,
        RECORDS_VA,
        Rights(Rights::READ | Rights::WRITE),
    );
    scheduler
        .share_region(
            boot_key(record_frame, record_incarnation),
            0,
            u32::try_from(RECORD_STRIDE).unwrap_or(u32::MAX),
        )
        .unwrap_or_else(|error| panic!("core {core} ShareRegion failed: {:?}", error.code()));
    // A waiter on the secondary that moves to the boot core's root
    // Scheduler, whose record table is mapped here too.
    let timed_time = image
        .builder
        .carve_object(Time::root(core, INFINITE_BUDGET));
    let timed_key = configured_thread(
        image,
        scheduler_id,
        &SavedContext::el1t(timed_waiter as *const () as u64, stack_top(TIMED)),
        Some(timed_time),
    );
    let timed_destination_time = image
        .builder
        .carve_object(Time::root(boot_core, INFINITE_BUDGET));
    let timed_destination_time_key = grant(
        image,
        KeyEntry::new_carved(timed_destination_time, PLAIN_TIME, 0),
    );
    let timed_park = image.notification();
    TIMED_PARK.store(timed_park.to_wire(), Ordering::Release);
    Builder::map_table(
        image.builder.carve_tables(image.slots.take(1), 1),
        image.l2,
        BOOT_RECORDS_VA,
    );
    let boot_record_frame = image.slots.take(1);
    let boot_record_incarnation = image
        .builder
        .retype_frames(boot_record_frame, 1)
        .incarnation();
    Builder::map_frames(
        boot_record_frame,
        boot_record_incarnation,
        1,
        image.address_space,
        BOOT_RECORDS_VA,
        Rights(Rights::READ | Rights::WRITE),
    );
    SchedulerKey::from_key(boot_root.scheduler)
        .share_region(
            boot_key(boot_record_frame, boot_record_incarnation),
            0,
            u32::try_from(RECORD_STRIDE).unwrap_or(u32::MAX),
        )
        .unwrap_or_else(|error| panic!("boot ShareRegion failed: {:?}", error.code()));

    // An AddressSpace that two more cores come to hold: each one's
    // dispatcher is an EL0 Thread in it, which faults at once on its
    // unmapped entry, so the core idles holding it.
    let holders = holder_cores(image, boot_core, core);
    let held = image
        .builder
        .component_with_fp(HELD_TABLE_GUARD, false, &mut image.slots);
    let mut holder_dispatchers = [None; 2];
    for (holder, dispatcher) in holders.iter().zip(&mut holder_dispatchers) {
        let Some((holder_core, holder_root)) = *holder else {
            continue;
        };
        let holder_scheduler = image
            .builder
            .entry(holder_root.scheduler)
            .carved_id()
            .unwrap_or_else(|error| {
                panic!("core {holder_core} root Scheduler: {:?}", error.code())
            });
        let key = configured_thread_in(
            image,
            held.address_space,
            holder_scheduler,
            &SavedContext::el0(UNMAPPED_ENTRY, UNMAPPED_STACK, 0),
            None,
        );
        *dispatcher = Some((holder_core, holder_root.scheduler, key));
    }

    let mut passed = true;
    // ── The secondary enters its first Thread ──
    scheduler
        .bind_dispatcher(dispatcher_key)
        .unwrap_or_else(|error| panic!("core {core} BindDispatcher failed: {:?}", error.code()));
    passed &= check(
        wait_for(
            || ENTERED_ON.load(Ordering::Acquire) == core_plus_one,
            core::hint::spin_loop,
        ),
        format_args!("core {core} enters its dispatcher, its first Thread"),
    );

    // ── A Signal from the boot core wakes a waiter on the secondary ──
    WORKERS[WAITER].store(waiter_key.to_wire(), Ordering::Release);
    scheduler
        .start_thread(waiter_key)
        .unwrap_or_else(|error| panic!("waiter StartThread failed: {:?}", error.code()));
    let idle = &core_record::of(core)
        .expect("the secondary's record")
        .idling;
    // It waits once the secondary has nothing left to run.
    let blocked = wait_for(
        || WAITING_ON.load(Ordering::Acquire) == core_plus_one && idle.load(Ordering::Acquire),
        core::hint::spin_loop,
    );
    passed &= check(blocked, format_args!("the waiter blocks on core {core}"));
    NotificationKey::from_key(notification)
        .signal(WAKE_BIT)
        .unwrap_or_else(|error| panic!("Signal failed: {:?}", error.code()));
    let woken_on = || WOKEN_ON.load(Ordering::Acquire);
    passed &= check(
        wait_for(|| woken_on() != 0, core::hint::spin_loop) && woken_on() == core_plus_one,
        format_args!(
            "a Signal from core {boot_core} wakes it on core {core}: {}",
            woken_on()
        ),
    );

    // ── Two Threads on two cores at once ──
    WORKERS[SPINNER].store(spinner_key.to_wire(), Ordering::Release);
    scheduler
        .start_thread(spinner_key)
        .unwrap_or_else(|error| panic!("spinner StartThread failed: {:?}", error.code()));
    passed &= check(
        wait_for(|| SPINS.load(Ordering::Relaxed) != 0, core::hint::spin_loop),
        format_args!("the spinner starts on core {core}"),
    );
    // The boot Thread runs with interrupts masked and never yields: the
    // spinner advancing while it looks runs on another core at the same time.
    let before = SPINS.load(Ordering::Relaxed);
    let parallel = wait_for(
        || SPINS.load(Ordering::Relaxed) > before + 1000,
        core::hint::spin_loop,
    );
    passed &= check(
        parallel,
        format_args!("the spinner runs on core {core} while core {boot_core} runs"),
    );
    let exhausted = wait_for(
        || REASONS.load(Ordering::Acquire) & activation_reason::EXHAUSTED != 0,
        core::hint::spin_loop,
    );
    passed &= check(
        exhausted,
        format_args!("core {core}'s timer stops the spinner at the end of its budget"),
    );
    let left = TimeKey::from_key(spinner_time_key)
        .query()
        .map(|query| query.budget_ns);
    passed &= check(
        matches!(left, Ok(0)),
        format_args!("the spinner's Time is charged its whole budget"),
    );
    // Each run is charged what it ran, measured on core 1 around the call.
    // Usually the slices split the budget into three runs, but a host that
    // stalls the core past a slice's end lets one run spend it all, so the
    // count is not checked.
    let runs = SPINNER_RUNS.load(Ordering::Acquire);
    let (mischarged, call) = (
        MISCHARGED_NS.load(Ordering::Acquire),
        MISCHARGED_CALL_NS.load(Ordering::Acquire),
    );
    passed &= check(
        runs >= 1 && mischarged == 0,
        format_args!(
            "each of the spinner's {runs} runs on core {core} is charged the time it ran \
             (a mischarge: {mischarged} ns for a {call} ns call)"
        ),
    );

    // ── Retiring a Thread that runs on the secondary ──
    WORKERS[VICTIM].store(victim_key.to_wire(), Ordering::Release);
    scheduler
        .start_thread(victim_key)
        .unwrap_or_else(|error| panic!("victim StartThread failed: {:?}", error.code()));
    let before = VICTIM_SPINS.load(Ordering::Relaxed);
    passed &= check(
        wait_for(
            || VICTIM_SPINS.load(Ordering::Relaxed) > before + 1000,
            core::hint::spin_loop,
        ),
        format_args!("a Thread with no dispatch limit runs on core {core}"),
    );
    let retired = ThreadKey::from_key(victim_key).retire();
    passed &= check(
        retired.is_ok(),
        format_args!(
            "core {boot_core} retires it while it runs on core {core}: {:?}",
            retired.map_err(CapError::code)
        ),
    );
    // It ran nowhere after the call returned.
    let stopped_at = VICTIM_SPINS.load(Ordering::Relaxed);
    let still_ran = wait_for(
        || VICTIM_SPINS.load(Ordering::Relaxed) != stopped_at,
        core::hint::spin_loop,
    );
    passed &= check(
        !still_ran,
        format_args!("the retired Thread no longer runs on core {core}"),
    );
    passed &= check(
        VICTIM_REASONS.load(Ordering::Acquire) & activation_reason::EXITED != 0,
        format_args!("core {core}'s dispatcher sees its dispatch end as an exit"),
    );
    passed &= check(
        ThreadKey::from_key(victim_key).retire().is_err(),
        format_args!("the retired Thread's key no longer names it"),
    );
    // Core 1 schedules on: the waiter wakes again.
    NotificationKey::from_key(notification)
        .signal(WAKE_BIT)
        .unwrap_or_else(|error| panic!("Signal failed: {:?}", error.code()));
    passed &= check(
        wait_for(|| WAKES.load(Ordering::Acquire) >= 2, core::hint::spin_loop),
        format_args!("core {core} still wakes its waiter after the retirement"),
    );

    // ── A Thread moved from the boot core's root Scheduler ──
    WORKERS[MOVED].store(moved_key.to_wire(), Ordering::Release);
    let boot_root_scheduler = SchedulerKey::from_key(boot_root.scheduler);
    boot_root_scheduler
        .start_thread(moved_key)
        .unwrap_or_else(|error| panic!("moved StartThread failed: {:?}", error.code()));
    // The secondary's Time must be of the secondary; the Thread's own empty.
    let local = boot_root_scheduler.move_thread_to_core(
        moved_key,
        root.scheduler,
        MOVED_SLOT,
        image.keys.boot_time,
    );
    passed &= check(
        matches!(local, Err(CapError::InvalidOperation)),
        format_args!("a move to core {core} onto a Time of core {boot_core} is refused"),
    );
    let moved_to = boot_root_scheduler.move_thread_to_core(
        moved_key,
        root.scheduler,
        MOVED_SLOT,
        moved_time_key,
    );
    passed &= check(
        moved_to.is_ok(),
        format_args!(
            "a Thread moves from core {boot_core}'s root Scheduler to core {core}'s: {:?}",
            moved_to.map_err(CapError::code)
        ),
    );
    passed &= check(
        wait_for(
            || MOVED_RAN_ON.load(Ordering::Acquire) == core_plus_one,
            core::hint::spin_loop,
        ),
        format_args!(
            "it runs on core {core}: {}",
            MOVED_RAN_ON.load(Ordering::Acquire)
        ),
    );

    // ── A Thread moved while it waits takes its timeout along ──
    WORKERS[TIMED].store(timed_key.to_wire(), Ordering::Release);
    scheduler
        .start_thread(timed_key)
        .unwrap_or_else(|error| panic!("timed waiter StartThread failed: {:?}", error.code()));
    let blocked = wait_for(
        || {
            TIMED_WAITING_ON.load(Ordering::Acquire) == core_plus_one
                && idle.load(Ordering::Acquire)
        },
        core::hint::spin_loop,
    );
    let waiting_since = nucleus::timer::counter();
    passed &= check(
        blocked,
        format_args!("a Thread waits on core {core} with a {TIMED_WAIT_NS} ns timeout"),
    );
    let moved_away = scheduler.move_thread_to_core(
        timed_key,
        boot_root.scheduler,
        TIMED_SLOT,
        timed_destination_time_key,
    );
    passed &= check(
        moved_away.is_ok(),
        format_args!(
            "it moves to core {boot_core}'s root Scheduler while it waits: {:?}",
            moved_away.map_err(CapError::code)
        ),
    );
    // Past its deadline, with this core taking no interrupts: core 1 no
    // longer counts it, so it still waits.
    let deadline_passed = TIMED_WAIT_NS + 200_000_000;
    while ticks_to_ns(nucleus::timer::counter() - waiting_since) < deadline_passed {
        core::hint::spin_loop();
    }
    let still = record_state(BOOT_RECORDS_VA, TIMED_SLOT);
    passed &= check(
        still == Some(ThreadState::Blocked),
        format_args!("past its deadline it still waits, uncounted by core {core}: {still:?}"),
    );
    // This core's timer, once it takes interrupts, ends the wait.
    let fired = wait_for(
        || record_state(BOOT_RECORDS_VA, TIMED_SLOT) != Some(ThreadState::Blocked),
        crate::take_interrupts,
    );
    let after = record_state(BOOT_RECORDS_VA, TIMED_SLOT);
    passed &= check(
        fired,
        format_args!("core {boot_core}'s timer ends its wait: {after:?}"),
    );

    // ── Retiring an AddressSpace two idle cores still hold ──
    passed &= check_held_retirement(image, &held, &holder_dispatchers, core);

    // ── Transfer into another core's Time ──
    let refused = TimeKey::from_key(image.keys.boot_time)
        .transfer(&TimeKey::from_key(spinner_time_key), 1_000);
    passed &= check(
        matches!(refused, Err(CapError::InvalidOperation)),
        format_args!("Transfer from core {boot_core}'s Time to core {core}'s is refused"),
    );

    // ── Weaving a Time of another core ──
    passed &= check_weave(image, core, root.time);
    passed
}

/// From the boot core, core `core`'s root Time, whose key carries `WEAVE`,
/// splits off a Time of that core, tops it up and takes its budget back, while
/// the woven key and a Time Retype asked for every right never weave
/// (SCHEDULING-46).
fn check_weave(image: &mut BootImage<'_>, core: usize, root_time: RawKey) -> bool {
    let boot_core = core_record::current().index as usize;
    let root = TimeKey::from_key(root_time);
    let budget = |time: &TimeKey| time.query().map(|query| query.budget_ns).ok();
    let woven = root.split(
        image.untyped,
        image.self_table,
        image.slots.take(1),
        1_000,
        PLAIN_TIME,
    );
    let Ok(woven) = woven else {
        return check(
            false,
            format_args!(
                "core {core}'s root Time splits a Time from core {boot_core}: {:?}",
                woven.map_err(CapError::code)
            ),
        );
    };
    let woven = TimeKey::from_key(woven);
    let mut passed = check(
        budget(&woven) == Some(1_000),
        format_args!("core {core}'s root Time splits a 1000 ns Time from core {boot_core}"),
    );
    // A Time of that core: the root Time moves budget into it from here, as it
    // does on core `core`.
    passed &= check(
        root.transfer(&woven, 500).is_ok() && budget(&woven) == Some(1_500),
        format_args!("core {core}'s root Time tops the woven Time up from core {boot_core}"),
    );
    passed &= check(
        root.merge(&woven).is_ok() && budget(&woven) == Some(0),
        format_args!("core {core}'s root Time takes the woven budget back from core {boot_core}"),
    );
    // Only a root Time's key weaves.
    passed &= check(
        matches!(
            woven.split(
                image.untyped,
                image.self_table,
                image.slots.take(1),
                0,
                PLAIN_TIME
            ),
            Err(CapError::InsufficientRights)
        ),
        format_args!("the woven Time's key does not weave"),
    );
    let retyped = image
        .untyped
        .retype(
            ObjectType::TIME,
            0,
            0,
            1,
            image.self_table,
            image.slots.take(1),
            Rights::all(),
        )
        .map(|key| {
            TimeKey::from_key(key).split(
                image.untyped,
                image.self_table,
                image.slots.take(1),
                0,
                PLAIN_TIME,
            )
        });
    passed &= check(
        matches!(retyped, Ok(Err(CapError::InsufficientRights))),
        format_args!("a Time Retype asking for every right does not weave"),
    );
    passed
}

/// Bind each holder core's dispatcher, an EL0 Thread in the `held`
/// `AddressSpace`, and wait until both have entered it (its unmapped entry
/// faulted, twice) and idle holding it. Then empty its translation tables,
/// root last, and retire it: the root `Unmap` completes only once both cores
/// have let go of it, each at a Stop.
fn check_held_retirement(
    image: &BootImage<'_>,
    held: &Component,
    dispatchers: &[Option<(usize, RawKey, RawKey)>; 2],
    first: usize,
) -> bool {
    let [
        Some((one, one_scheduler, one_thread)),
        Some((two, two_scheduler, two_thread)),
    ] = *dispatchers
    else {
        return check(
            false,
            format_args!("two more secondaries than core {first} have a root Scheduler"),
        );
    };
    let mut passed = true;
    for (core, scheduler, thread) in [
        (one, one_scheduler, one_thread),
        (two, two_scheduler, two_thread),
    ] {
        SchedulerKey::from_key(scheduler)
            .bind_dispatcher(thread)
            .unwrap_or_else(|error| {
                panic!("core {core} BindDispatcher failed: {:?}", error.code())
            });
    }
    let record = |core: usize| core_record::of(core).expect("a secondary's record");
    // The fault count is read without the kernel lock: only its growth is
    // looked for, and the boot Thread changes nothing meanwhile.
    let faults = || {
        image
            .nucleus
            .address_space(held.address_space)
            .map_or(0, AddressSpaceObject::unhandled_faults)
    };
    let entered = wait_for(
        || {
            faults() >= 2
                && record(one).idling.load(Ordering::Acquire)
                && record(two).idling.load(Ordering::Acquire)
        },
        core::hint::spin_loop,
    );
    passed &= check(
        entered,
        format_args!("cores {one} and {two} enter an AddressSpace and idle still holding it"),
    );
    let taken = |core: usize| record(core).ipis_taken.load(Ordering::Acquire);
    let taken_before = (taken(one), taken(two));

    // Its tables are empty: the L2 and L1 go first, then the root.
    let index = slot_index(held.l2);
    let incarnation = held.l2.incarnation();
    for table in [held.l2, boot_key(index - 1, incarnation)] {
        PageTableKey::from_key(table)
            .unmap()
            .unwrap_or_else(|error| panic!("held table Unmap failed: {:?}", error.code()));
    }
    let unmapped = PageTableKey::from_key(boot_key(index - 2, incarnation)).unmap();
    passed &= check(
        unmapped.is_ok(),
        format_args!(
            "its root is withdrawn: {:?}",
            unmapped.map_err(CapError::code)
        ),
    );
    passed &= check(
        taken(one) > taken_before.0 && taken(two) > taken_before.1,
        format_args!("cores {one} and {two} each took a Stop and let go of it first"),
    );
    let retired = AddressSpaceKey::from_key(held.address_space_key).retire();
    passed &= check(
        retired.is_ok(),
        format_args!(
            "the AddressSpace is retired, its ASID released: {:?}",
            retired.map_err(CapError::code)
        ),
    );
    passed
}
