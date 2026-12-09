#![no_std]
#![no_main]

//! wood-test's driver: makes Wood's window the one the keys go to.
//!
//! The compositor gives the keyboard focus to the newest window, and the lava
//! lamp's (draw-demo's) and Wood's windows are made in no fixed order. So the
//! driver waits until both exist, looking them up by their titles (`lamp`,
//! `wood`) through `window_activation_v1.window_by_title`, then activates Wood's:
//! raises it and gives it the focus. `just _test-wood` waits for its
//! `wood-test-driver: wood activated` line before pressing keys.

use {
    compositor_client::window_activation_v1::{Bindings, Client},
    libdevice_driver::driver_init,
    liblog_client::log_println,
    libobject::{EventCountKey, NotificationKey, RawKey},
};

libuser::entry!(main);

// The imports this component records in its ELF (`interfaces/imports.if`).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

/// How long the driver sleeps between looks for the windows.
const RETRY_NS: u64 = 50_000_000;

/// The window titled `title`, if there is one now.
fn window(activation: &Client, title: &str) -> Option<u32> {
    let area = activation.data_area()?;
    if !area.write_bytes(0, title.as_bytes()) {
        return None;
    }
    let stage = area.reference(0, title.len() as u64)?;
    activation.window_by_title(stage).ok()
}

fn main(init_va: u64) -> ! {
    // SAFETY: Kickstart passes the init page's address in x0.
    let init = unsafe { driver_init(init_va) };
    let activation = Client::new(Bindings::from_imports(init.imports()));
    // Nobody advances the component's own EventCount: a wait is a sleep.
    let pause = EventCountKey::from_key(RawKey::from_wire(init.event_count));
    let (lamp, wood) = loop {
        if let (Some(lamp), Some(wood)) = (window(&activation, "lamp"), window(&activation, "wood"))
        {
            break (lamp, wood);
        }
        let _slept = pause.sleep(RETRY_NS);
    };
    match activation.activate(wood) {
        Ok(()) => log_println!("wood-test-driver: wood activated (window {wood}, lamp {lamp})"),
        Err(error) => log_println!("wood-test-driver: activating window {wood} failed: {error:?}"),
    }
    let park = NotificationKey::from_key(RawKey::from_wire(init.notification));
    loop {
        let _bits = park.await_bits(NotificationKey::WAIT_INFINITE);
    }
}
