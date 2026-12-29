#![no_std]
#![no_main]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(qemu, feature(format_args_nl))]

//! uart-test: the PL011 driver's front serving two console clients in
//! loopback.
//!
//! The image bundles the `uart-pl011` driver and two programs of
//! `uart-test-writer`, each bound to the driver's `console_v1` through the
//! `console` role. Kickstart loads one driver instance, for the PL011 `uart0`
//! of raspi3b and raspi4b, with both writers as its clients.
//!
//! Each writer turns the loopback on (`set_loopback`, COMPONENTS-58), sends
//! its tagged lines as whole output packets and reads the records back:
//! every line of both writers must reach both of them, each writer's in
//! order, with nothing dropped (LOGGING-17, LOGGING-18). Each then sets its
//! bit of the report key.
//!
//! In-guest assertions and the QEMU semihosting exit status are the result
//! (`just _test-uart`, `just _test-uart-rpi4`).

mod components {
    //! Bundled userspace components (generated from `image.compdl`).
    include!(concat!(env!("OUT_DIR"), "/components.rs"));
}

use {
    kickstart::{
        drivers::instance_count,
        image::{BUILDER_ARCHIVE_GUARD, BootObjects},
        kickstart_init_el2,
    },
    // `libkicktest` supplies the panic handler.
    libkicktest as _,
    libobject::NotificationKey,
    libqemu::semihosting as semi,
};

libboot::entry!(boot_main);

fn boot_main(dtb: u32) -> ! {
    kickstart_init_el2(dtb, run as *const u8 as u64)
}

/// The report bits of the two writers.
const WRITER_BITS: [(&str, u64); 2] = [("writer_a", 1), ("writer_b", 2)];

pub fn run() -> ! {
    semi::println!("uart-test: enabled MMU and dropped to EL1");
    let instances = instance_count(
        components::archive()
            .drivers()
            .filter(|driver| driver.name() == "uart"),
        components::archive().primary(),
        core::iter::empty(),
    );
    assert_eq!(instances, 1, "the board device tree has one enabled PL011");

    let mut boot = BootObjects::bootstrap();
    let mut image = boot.builder_address_space(BUILDER_ARCHIVE_GUARD);
    let report = image.notification();
    let report_id = image
        .builder
        .entry(report)
        .carved_id()
        .unwrap_or_else(|error| panic!("report identity: {:?}", error.code()));

    image.start_drivers(components::archive().drivers(), |loaded, _builder| {
        let name = loaded.driver.name();
        let init = loaded.init;
        if name == "uart" {
            // The driver: one interrupt, and the two writers as console
            // clients, each on an io-channel of its own.
            assert_eq!(init.interrupts().len(), 1, "{}: one interrupt", loaded.node);
            let [first, second] = init.areas() else {
                panic!("two console clients, found {}", init.areas().len());
            };
            assert_eq!(first.type_code, second.type_code, "both of console_v1");
            assert!(first.channel_base != 0 && second.channel_base != 0);
            assert_ne!(first.channel_base, second.channel_base);
        } else if let Some(&(_, bits)) = WRITER_BITS.iter().find(|(writer, _)| *writer == name) {
            // A writer: `flush` and `set_loopback` of console_v1, on its
            // io-channel.
            let imports = init.imports();
            assert_eq!(imports.len(), 2, "{name}: flush and set_loopback");
            assert!(imports.iter().all(|import| import.channel_event != 0));
            loaded.grant_report(report_id, bits);
        }
    });

    let all = WRITER_BITS.iter().fold(0, |all, (_, bits)| all | bits);
    let mut reported = 0;
    while reported != all {
        reported |= NotificationKey::from_key(report)
            .await_bits(NotificationKey::WAIT_INFINITE)
            .unwrap_or_else(|error| panic!("report Wait failed: {:?}", error.code()));
    }
    semi::println!("uart-test: ✅ PL011 front looped every line back to both console clients");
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
