#![no_std]
#![no_main]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(feature = "qemu", feature(format_args_nl))]

//! placement-test: the root dispatchers place Threads at run time (SMP-36).
//!
//! Kickstart starts four unpinned spinning Threads on the boot core, one per
//! program. Every other core has nothing to run, so its dispatcher claims the
//! head of the boot core's steal offer while the boot core has more than one
//! busy, once it and the Thread have been busy two slices; a core that took
//! one is busy and pulls no more. The last pull leaves the boot core with
//! two busy Threads, so the spinners end up one per core. This Thread, pinned
//! to the boot core, sleeps two seconds and then checks where each spinner
//! is, each on a Scheduler and a Time of the same core.

mod components {
    //! Bundled userspace components (generated from `image.compdl`).
    include!(concat!(env!("OUT_DIR"), "/components.rs"));
}

use {
    kickstart::{
        image::{BUILDER_ARCHIVE_GUARD, BootObjects},
        kickstart_init_el2,
    },
    // `libkicktest` supplies the panic handler.
    libkicktest as _,
    libobject::{CapError, NotificationKey},
    libqemu::semihosting as semi,
    nucleus::{
        api::key_entry::KeyEntry,
        core_record,
        objects::{Scheduler, Thread, Time, carved::Carved},
    },
};

libboot::entry!(boot_main);

/// How many spinners `image.compdl` bundles.
const SPINNERS: usize = 4;

/// How many spinners the boot core keeps: the one it runs, as no other core
/// pulls from a core with one busy Thread (SMP-36).
const KEPT: usize = 1;

/// How long the boot Thread leaves the dispatchers to place the spinners.
const SETTLE_NS: u64 = 2_000_000_000;

fn boot_main(dtb: u32) -> ! {
    kickstart_init_el2(dtb, run as *const u8 as u64)
}

/// The cores of the Scheduler and of the Time of the configured Thread
/// `entry` names.
fn placed_on(entry: KeyEntry) -> (usize, usize) {
    let id = entry
        .thread_id()
        .unwrap_or_else(|error| panic!("a Thread key: {:?}", error.code()));
    // SAFETY: carved identities name kernel-issued, never-freed records; the
    // kernel lock serializes this read with the dispatchers' moves.
    let thread = unsafe { &*Carved::<Thread>::validate(id).expect("a live Thread") };
    let scheduler = thread.scheduler.expect("a configured Thread's Scheduler");
    let time = thread.time.expect("a configured Thread's Time");
    // SAFETY: as above.
    let scheduler_core =
        unsafe { &*Carved::<Scheduler>::validate(scheduler).expect("a live Scheduler") }
            .core()
            .expect("a root Scheduler's core");
    // SAFETY: as above.
    let time_core = unsafe { &*Carved::<Time>::validate(time).expect("a live Time") }.core();
    (scheduler_core, time_core)
}

#[cfg_attr(
    not(feature = "qemu"),
    expect(
        unused_variables,
        reason = "the boot report prints over semihosting only"
    )
)]
pub fn run() -> ! {
    semi::println!("placement-test: enabled MMU and dropped to EL1");
    let mut boot = BootObjects::bootstrap();
    let mut image = boot.builder_address_space(BUILDER_ARCHIVE_GUARD);
    let boot_core = core_record::current().index as usize;
    let cores = image
        .keys
        .core_roots
        .iter()
        .filter(|root| root.is_some())
        .count();
    let nap = image.notification();

    let mut spinners = [None; SPINNERS];
    let mut count = 0;
    let started = image.start_drivers(components::archive().drivers(), |loaded, builder| {
        // Every spinner starts unpinned, on the boot core.
        let placed = placed_on(builder.entry(loaded.thread));
        assert_eq!(
            placed,
            (boot_core, boot_core),
            "an unpinned Thread starts on the boot core"
        );
        spinners[count] = Some((loaded.driver.name(), builder.entry(loaded.thread)));
        count += 1;
    });
    assert_eq!(count, SPINNERS, "four spinners");
    semi::println!("placement-test: {started} components started on core {boot_core}");

    // Leave the cores to the dispatchers for a while.
    let slept = NotificationKey::from_key(nap).await_bits(SETTLE_NS);
    assert!(
        matches!(slept, Err(CapError::TimedOut { .. })),
        "nobody signals the nap"
    );

    let mut moved = [0_usize; libcpu::smp::MAX_CPUS];
    for (name, entry) in spinners.into_iter().flatten() {
        let (scheduler_core, time_core) = placed_on(entry);
        assert_eq!(
            scheduler_core, time_core,
            "{name} runs on a Time of its Scheduler's core"
        );
        semi::println!("placement-test: {name} is on core {scheduler_core}");
        moved[scheduler_core] += 1;
    }
    // The boot core keeps one; each other core took at most one, and as
    // many moved as the boot core had beyond one, while there were idle cores
    // to take them.
    let pulled = (SPINNERS - KEPT).min(cores - 1);
    for (core, &on) in moved.iter().enumerate().take(cores) {
        if core == boot_core {
            assert_eq!(
                on,
                SPINNERS - pulled,
                "the boot core keeps {}",
                SPINNERS - pulled
            );
        } else {
            assert!(on <= 1, "core {core} took one spinner at most, has {on}");
        }
    }
    assert_eq!(
        moved.iter().sum::<usize>() - moved[boot_core],
        pulled,
        "{pulled} spinners moved"
    );
    semi::println!("placement-test: ✅ the idle cores pulled {pulled} spinners from the boot core");
    cfg_if::cfg_if! {
        if #[cfg(feature = "qemu")] {
            libqemu::semihosting::exit_success()
        } else {
            // Give the CPU back (`endless_sleep` would starve every other
            // Thread): wait for good.
            loop {
                let _woken = NotificationKey::from_key(nap)
                    .await_bits(NotificationKey::WAIT_INFINITE);
            }
        }
    }
}
