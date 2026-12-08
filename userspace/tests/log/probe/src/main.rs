#![no_std]
#![no_main]

//! log-test's program: the last words of a component reach the UART through
//! the log server.
//!
//! - The first Thread logs that it is ready and waits for the second to fault.
//!   Then it sets the server's level to `warn` (`log_server_v1.set_level`)
//!   and logs one `info` line, which the server must not write, and one
//!   `warn` line, which it must. Last it panics on purpose: the runtime's
//!   panic handler has `liblog_client` log `PANICKED: log_probe: … at
//!   <file>:<line>`, an `error` line.
//! - The second Thread waits for the first's `ready` line, then recurses until it runs into the guard page below its
//!   stack: the kernel delivers the fault to the handler `liblog_client`
//!   exports, which logs `FAULT: log_probe thread 1: stack overflow (guard
//!   page) …` and stops the Thread.
//!
//! Under QEMU the panic ends the run (semihosting exit); `just _test-log`
//! checks the log server's lines.

use {
    core::sync::atomic::{AtomicBool, Ordering},
    libdevice_driver::{driver_init, driver_threads},
    liblog_client::{Level, line, log_println},
    libobject::{EventCountKey, RawKey},
    log_interface_client::log_server_v1::{Bindings, Client},
};

libuser::entry!(main);

// The imports this component records in its ELF (`interfaces/imports.if`).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

driver_threads!(overflow);

/// Bytes of each frame the overflowing Thread pushes: well below a guard
/// page, so the recursion meets the guard rather than jumping over it.
const FRAME_BYTES: usize = 512;

/// How long the first Thread gives the second to fault and report.
const FAULT_WAIT_NS: u64 = 500_000_000;

/// One level of an unbounded recursion with a frame of [`FRAME_BYTES`].
#[inline(never)]
fn descend(depth: u64) -> u64 {
    let mut frame = [0_u8; FRAME_BYTES];
    frame[0] = depth.to_le_bytes()[0];
    core::hint::black_box(&mut frame);
    if depth == u64::MAX {
        return 0;
    }
    descend(depth + 1).wrapping_add(u64::from(core::hint::black_box(frame[0])))
}

/// Set once the first Thread's `ready` line went out. The two Threads run on
/// different cores, and a line that finds the channel taken is dropped, so the second
/// logs only after this.
static READY: AtomicBool = AtomicBool::new(false);

/// How long the second Thread sleeps between looks at [`READY`].
const READY_POLL_NS: u64 = 1_000_000;

/// The second Thread: overflows its stack. The fault handler stops it.
fn overflow(init_va: u64) -> ! {
    // SAFETY: Kickstart passes the init page's address in x0.
    let init = unsafe { driver_init(init_va) };
    let pause = EventCountKey::from_key(RawKey::from_wire(init.event_count));
    while !READY.load(Ordering::Acquire) {
        let _slept = pause.sleep(READY_POLL_NS);
    }
    log_println!("log-probe: thread 1 overflows its stack");
    let depth = descend(0);
    panic!("log-probe: the recursion returned {depth}")
}

fn main(init_va: u64) -> ! {
    // SAFETY: Kickstart passes the init page's address in x0.
    let init = unsafe { driver_init(init_va) };
    log_println!("log-probe: ready");
    READY.store(true, Ordering::Release);
    // Nobody advances the component's own EventCount: the wait is a sleep.
    let _slept = EventCountKey::from_key(RawKey::from_wire(init.event_count)).sleep(FAULT_WAIT_NS);
    // Every line so far is written by now; the level applies to the next.
    Client::new(Bindings::from_imports(init.imports()))
        .set_level(Level::Warn)
        .unwrap_or_else(|error| panic!("log-probe: set_level failed: {error:?}"));
    line(
        Level::Info,
        format_args!("log-probe: an info line at level warn"),
    );
    line(
        Level::Warn,
        format_args!("log-probe: a warn line at level warn"),
    );
    panic!("made to panic on purpose")
}
