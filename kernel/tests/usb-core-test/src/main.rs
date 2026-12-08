#![no_std]
#![no_main]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(qemu, feature(format_args_nl))]

//! usb-core-test: the DWC2 host controller component, the PL011 driver, the log
//! server and the USB core, loaded by Kickstart.
//!
//! The image bundles `usb-hcd-dwc2`, `uart-pl011`, `log-server` and `usb-core`.
//! Kickstart loads one controller instance per enabled `brcm,bcm2708-usb` node,
//! which is the Raspberry Pi 3's controller, and starts `usb-core` as a program
//! that imports `usb_hcd_v1` from it and logs through the log server. On raspi3b,
//! QEMU attaches a hub on the root port and a keyboard behind it
//! (`just _test-usb-core`): `usb-core` enumerates both.
//!
//! The boot Thread grants `usb-core` the report Notification key
//! (`grant_report`). `usb-core` signals it once every port of the hub has settled
//! with a device behind the hub, and then the boot Thread exits the run
//! successfully. A failed check panics in `usb-core` and fails the run instead.
//!
//! The same image on a Raspberry Pi 3 prints `usb-core`'s trace on the UART,
//! through the log server.
//!
//! In-guest assertions and the QEMU semihosting exit status are the result
//! (`just _test-usb-core`).

mod components {
    //! Bundled userspace components (generated from `image.compdl`).
    include!(concat!(env!("OUT_DIR"), "/components.rs"));
}

use {
    kickstart::{
        device_tree::enabled_nodes,
        image::{BUILDER_ARCHIVE_GUARD, BootObjects},
        kickstart_init_el2,
    },
    libdevice_driver::DATA_WINDOW_VA,
    // `libkicktest` supplies the panic handler.
    libkicktest as _,
    libobject::NotificationKey,
    libqemu::semihosting as semi,
    usb_hcd::usb_hcd_v1::TYPE_CODE as USB_HCD_V1,
};

libboot::entry!(boot_main);

fn boot_main(dtb: u32) -> ! {
    kickstart_init_el2(dtb, run as *const u8 as u64)
}

pub fn run() -> ! {
    semi::println!("usb-core-test: enabled MMU and dropped to EL1");
    let mut boot = BootObjects::bootstrap();
    let mut image = boot.builder_address_space(BUILDER_ARCHIVE_GUARD);

    // The test drives the DWC2 controller: the Raspberry Pi 3's one node
    // (QEMU's raspi3b).
    assert_eq!(
        enabled_nodes(components::component("usb")),
        1,
        "the board device tree has one enabled DWC2 node"
    );

    let report = image.notification();
    let report_id = image
        .builder
        .entry(report)
        .carved_id()
        .unwrap_or_else(|error| panic!("report identity: {:?}", error.code()));

    // ── Driver loading ────────────────────────────────────────────────────
    let mut controller_area = 0;
    let mut client_area = 0;
    image.start_drivers(components::archive().drivers(), |loaded, _builder| {
        let init = loaded.init;
        let name = loaded.driver.name();
        let imports = init.imports();
        if name == "usb" {
            // The controller: registers, two imports (the mailbox, to power
            // its domain, and `flush` of log_v1), and one client with a data
            // area and a stack of its own.
            assert!(!init.pages().is_empty());
            assert_eq!(imports.len(), 2, "set_power_state of mailbox_v1, flush");
            let [area] = init.areas() else {
                panic!("one client, one data area, found {}", init.areas().len());
            };
            assert_eq!(area.len, 4096);
            assert_eq!(
                area.channel_base,
                area.base + 4096,
                "the channel follows the data area"
            );
            assert_ne!(init.export_pool, 0, "the controller serves calls on a pool");
            assert!(area.base >= DATA_WINDOW_VA);
            controller_area = area.base;
        } else if name == "uart" {
            // The serial driver: its registers, and a client attached.
            assert!(!init.pages().is_empty());
            assert!(imports.is_empty());
        } else if name == "mailbox" {
            // The mailbox: its registers, `flush` of log_v1, and the
            // controller as a client.
            assert!(!init.pages().is_empty());
            assert_eq!(imports.len(), 1, "flush of log_v1");
        } else if name == "log_server" {
            // The log server: the serial channel, and the controller, the
            // mailbox and usb-core as its clients.
            assert_ne!(init.serial.transmit_submitted, 0, "a serial channel");
            assert_eq!(init.areas().len(), 3, "usb, mailbox and usb-core");
        } else {
            // usb-core: the six functions of `usb_hcd_v1` it uses, sharing one
            // data area with the controller, `flush` of log_v1, and no serial
            // channel. It has no registers.
            assert_eq!(init.serial.transmit_submitted, 0, "no serial channel");
            assert!(init.pages().is_empty());
            assert_eq!(imports.len(), 7, "the six functions of usb_hcd_v1, flush");
            let hcd = || {
                imports
                    .iter()
                    .filter(|record| record.type_code == USB_HCD_V1)
            };
            let first = hcd().next().expect("usb_hcd_v1");
            assert!(
                hcd().all(|record| record.area_len == 4096
                    && record.area_base == first.area_base
                    && record.channel_base == record.area_base + 4096),
                "the functions of one pair share one area"
            );
            assert!(hcd().map(|record| record.function).eq(0..6));
            client_area = first.area_base;
            // The report key, in usb-core's table only.
            loaded.grant_report(report_id, 1);
        }
        assert_ne!(
            init.return_key, 0,
            "{name}: exports answer with a Return key"
        );
        semi::println!(
            "usb-core-test: {name} on {}: {} pages, {} interrupts, {} imports",
            loaded.node,
            init.pages().len(),
            init.interrupts().len(),
            imports.len()
        );
    });
    assert_eq!(client_area, controller_area, "the area usb-core was handed");

    // ── usb-core reports once the hub and the devices behind it are enumerated ──
    let bits = NotificationKey::from_key(report)
        .await_bits(NotificationKey::WAIT_INFINITE)
        .unwrap_or_else(|error| panic!("report Wait failed: {:?}", error.code()));
    assert_eq!(bits, 1);

    semi::println!("usb-core-test: ✅ usb-core enumerated the hub and the devices behind it");
    cfg_if::cfg_if! {
        if #[cfg(qemu)] {
            libqemu::semihosting::exit_success()
        } else {
            // On the board the components keep running for whoever plugs
            // devices in: this Thread waits for good instead of stopping the CPU.
            loop {
                let _woken = NotificationKey::from_key(report)
                    .await_bits(NotificationKey::WAIT_INFINITE);
            }
        }
    }
}
