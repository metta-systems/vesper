#![no_std]
#![no_main]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(qemu, feature(format_args_nl))]

//! fs-test: the FAT32 filesystem server and a client, loaded by Kickstart.
//!
//! The image bundles the `sdhci` component, which holds QEMU's card on the
//! Arasan controller (`brcm,bcm2835-sdhci`) of raspi3b, the mailbox component
//! it may ask for the base clock, the `fat-fs` server and `fs-test-client`.
//! The server imports `block_v1` through the `sd_card` role and serves
//! `fs_v1`; the client imports `fs_v1` from it. The client finds, reads and
//! lists the files of the card `just _test-fs` builds with makesd, and checks
//! the requests the server must refuse.
//!
//! The boot Thread grants the client the report Notification key
//! (`grant_report`). The client signals it once the checks pass, and then the
//! boot Thread exits the run successfully. A failed check panics in the client
//! and fails the run instead.
//!
//! In-guest assertions and the QEMU semihosting exit status are the result
//! (`just _test-fs`).

mod components {
    //! Bundled userspace components (generated from `image.compdl`).
    include!(concat!(env!("OUT_DIR"), "/components.rs"));
}

use {
    fs::fs_v1::{CHANNEL_CONTROL_PAGES, CHANNEL_PAGES, TYPE_CODE as FS_V1},
    kickstart::{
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

pub fn run() -> ! {
    semi::println!("fs-test: enabled MMU and dropped to EL1");
    let mut boot = BootObjects::bootstrap();
    let mut image = boot.builder_address_space(BUILDER_ARCHIVE_GUARD);

    let report = image.notification();
    let report_id = image
        .builder
        .entry(report)
        .carved_id()
        .unwrap_or_else(|error| panic!("report identity: {:?}", error.code()));

    // ── Driver loading ────────────────────────────────────────────────────
    let mut server_channel = 0;
    let mut client_channel = 0;
    image.start_drivers(components::archive().drivers(), |loaded, _builder| {
        let init = loaded.init;
        let name = loaded.driver.name();
        if name == "fat_fs" {
            // The server: the client's channel.
            match init.areas() {
                [area] => {
                    assert_ne!(area.channel_base, 0, "fs_v1 has a channel");
                    assert_ne!(area.channel_event, 0, "the channel has an EventCount");
                    server_channel = area.channel_base;
                }
                areas => panic!("one client, found {}", areas.len()),
            }
        } else if name == "client" {
            // The client: `submitted`, sharing one channel with the server.
            let imports = init.imports();
            assert_eq!(imports.len(), 1, "submitted of fs_v1");
            assert_eq!(imports[0].type_code, FS_V1);
            assert!(
                imports[0]
                    .channel(CHANNEL_CONTROL_PAGES, CHANNEL_PAGES)
                    .is_some()
            );
            client_channel = imports[0].channel_base;
            // The report key, in the client's table only.
            loaded.grant_report(report_id, 1);
        }
        semi::println!(
            "fs-test: {name} on {}: {} pages, {} interrupts, {} imports",
            loaded.node,
            init.pages().len(),
            init.interrupts().len(),
            init.imports().len()
        );
    });
    assert_ne!(server_channel, 0, "the server serves the client");
    assert_eq!(
        client_channel, server_channel,
        "the channel the client was handed"
    );

    // ── The client reports once the files read and the rules hold ─────────
    let bits = NotificationKey::from_key(report)
        .await_bits(NotificationKey::WAIT_INFINITE)
        .unwrap_or_else(|error| panic!("report Wait failed: {:?}", error.code()));
    assert_eq!(bits, 1);

    semi::println!("fs-test: ✅ the card's files found, read and listed through fs_v1");
    cfg_if::cfg_if! {
        if #[cfg(qemu)] {
            libqemu::semihosting::exit_success()
        } else {
            libcpu::endless_sleep()
        }
    }
}
