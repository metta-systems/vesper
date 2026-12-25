#![no_std]
#![no_main]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(qemu, feature(format_args_nl))]

//! every-test: an import `via every`.
//!
//! Kickstart loads three programs exporting `echo_v1` (`echo_a`, `echo_b` and
//! `echo_c`, one binary) and a client that imports it `via every max 2`. Each
//! function of the import is linked to every exporter in load order, at most
//! two: the client gets two records of `count`, one for `echo_a` and one for
//! `echo_b`, each with a data area of its own, and `echo_c` serves no one.
//! This Thread checks the records; the client calls both instances and
//! signals the report key this Thread installs in its table.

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
    libobject::NotificationKey,
    libqemu::semihosting as semi,
    nucleus::{
        api::key_entry::KeyEntry,
        core_record,
        objects::{Scheduler, Thread, Time, carved::Carved},
    },
};

libboot::entry!(boot_main);

/// The cores of the Scheduler and of the Time of the configured Thread
/// `entry` names.
fn placed_on(entry: KeyEntry) -> (usize, usize) {
    let id = entry
        .thread_id()
        .unwrap_or_else(|error| panic!("a Thread key: {:?}", error.code()));
    // SAFETY: carved identities name kernel-issued, never-freed records, and
    // nothing else touches them while Kickstart loads.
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

fn boot_main(dtb: u32) -> ! {
    kickstart_init_el2(dtb, run as *const u8 as u64)
}

#[cfg_attr(
    not(qemu),
    expect(
        unused_variables,
        reason = "the boot report prints over semihosting only"
    )
)]
pub fn run() -> ! {
    semi::println!("every-test: enabled MMU and dropped to EL1");
    let mut boot = BootObjects::bootstrap();
    let mut image = boot.builder_address_space(BUILDER_ARCHIVE_GUARD);

    let report = image.notification();
    let report_id = image
        .builder
        .entry(report)
        .carved_id()
        .unwrap_or_else(|error| panic!("report identity: {:?}", error.code()));

    let started = image.start_drivers(components::archive().drivers(), |loaded, builder| {
        let name = loaded.driver.name();
        let init = loaded.init;
        // Where the component's first Thread was placed (SMP-35): the
        // Scheduler that configured it and the Time it runs on, both of the
        // core its pin names, or of the boot core.
        let core = core_record::current().index as usize;
        let expected = if name == "echo_b" {
            1
        } else if name == "echo_c" {
            2
        } else if name == "client" {
            3
        } else {
            core
        };
        let placed = placed_on(builder.entry(loaded.thread));
        assert_eq!(
            placed,
            (expected, expected),
            "{name}'s Scheduler and Time are core {expected}'s"
        );
        semi::println!("every-test: {name} starts on core {expected}");
        if name == "client" {
            // One record of `count` per linked exporter, each pair with an
            // area of its own, then echo_a's `tally_v1.area`, with an area
            // apart from echo_a's echo_v1 area (COMPONENTS-55).
            let [first, second, tally] = init.imports() else {
                panic!(
                    "two records of count (echo_a and echo_b) and one of area, found {}",
                    init.imports().len()
                );
            };
            assert_eq!(first.type_code, second.type_code, "one interface");
            assert_eq!((first.function, second.function), (0, 0), "count, twice");
            assert_ne!(first.invocation, second.invocation, "two exporters");
            assert_ne!(first.area_base, second.area_base, "an area for each pair");
            assert_eq!((first.area_len, second.area_len), (4096, 4096));
            assert_ne!(tally.type_code, first.type_code, "a second interface");
            assert_ne!(
                tally.area_base, first.area_base,
                "an area for each interface of a pair"
            );
            assert_eq!(tally.area_len, 4096);
            loaded.grant_report(report_id, 1);
        } else if name == "echo_a" {
            assert_eq!(
                init.areas().len(),
                2,
                "echo_a serves the client's echo_v1 and tally_v1"
            );
        } else if name == "echo_b" {
            assert_eq!(init.areas().len(), 1, "{name} serves the client");
        } else if name == "echo_c" {
            assert!(init.areas().is_empty(), "echo_c is past the client's max");
        }
        semi::println!(
            "every-test: {name}: {} imports, {} areas",
            init.imports().len(),
            init.areas().len()
        );
    });
    semi::println!("every-test: {started} components started");

    let bits = NotificationKey::from_key(report)
        .await_bits(NotificationKey::WAIT_INFINITE)
        .unwrap_or_else(|error| panic!("report Wait failed: {:?}", error.code()));
    assert_eq!(bits, 1);
    semi::println!("every-test: ✅ the client imports echo_v1 from two of three exporters");
    cfg_if::cfg_if! {
        if #[cfg(qemu)] {
            libqemu::semihosting::exit_success()
        } else {
            // Give the CPU back (`endless_sleep` would starve every other
            // Thread): wait for good.
            loop {
                let _woken = NotificationKey::from_key(report)
                    .await_bits(NotificationKey::WAIT_INFINITE);
            }
        }
    }
}
