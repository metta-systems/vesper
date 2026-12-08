#![no_std]
// `semi::println!` expands to `format_args_nl!` only under `qemu`.
#![cfg_attr(qemu, feature(format_args_nl))]

//! Shared scaffolding for Vesper's end-to-end boot-test kernels.
//!
//! The test kernels under `kernel/tests` all run on the real Kickstart boot
//! path and then build their fixtures through ordinary capability invocations
//! from the boot Thread, with the provisioning steps of `libkickstart_loader`.
//! This crate holds what only the tests share:
//!
//! - [`devices`]: checks on the device Untypeds;
//! - [`bounce`] and [`translation`]: the Bounce fixture — a second trusted
//!   `EL1t` context in its own `AddressSpace` — and the two-root translation
//!   provisioning and observations it runs on;
//! - [`dispatcher`]: the root Scheduler's dispatcher for the test kernels;
//! - [`threads`]: fixture Threads, run by that dispatcher;
//! - [`registers`]: the register-preservation probe for ordinary invocations;
//! - the panic handler, reporting through QEMU semihosting.
//!
//! Everything here is trusted `EL1t` fixture code. It uses bootstrap-only
//! kernel-private steps (`AddressSpace` and Thread allocation, grants of kinds
//! outside the `CopyDerive` allowlist) where no public ABI exists yet, and says
//! so at each use.

// Bounce holds a `DebugConsole` grant, which exists only in a `debug_kernel` build.
#[cfg(debug_kernel)]
pub mod bounce;
pub mod devices;
pub mod dispatcher;
pub mod registers;
pub mod threads;
pub mod translation;

use {
    aarch64_cpu::registers::{CNTKCTL_EL1, CPACR_EL1, MDSCR_EL1, PMUSERENR_EL0, Read, TPIDRRO_EL0},
    core::panic::PanicInfo,
    libqemu::semihosting as semi,
};

/// Check the effective FP/SIMD policy before any component runs: Kickstart
/// must have left `CPACR_EL1` trapping FP/SIMD (and SVE) at both EL1 and EL0.
/// (`CPTR_EL2` is not readable from EL1; that FP/SIMD traps reach EL1 is shown
/// by `fp-trap-test`.)
pub fn assert_fp_simd_trapped() {
    assert!(
        CPACR_EL1.matches_all(CPACR_EL1::FPEN::TrapEl0El1 + CPACR_EL1::ZEN::TrapEl0El1),
        "FP/SIMD must trap at EL1 and EL0 (CPACR_EL1 = {:#x})",
        CPACR_EL1.get()
    );
}

/// Check the selected EL0-visible architectural state Kickstart established:
/// read-only TLS zero, EL0 limited to reading the virtual counter, EL0
/// performance-monitor and debug-channel access trapped, software debug off.
pub fn assert_el0_visible_state() {
    assert_eq!(TPIDRRO_EL0.get(), 0, "TPIDRRO_EL0 must be zero");
    assert!(
        CNTKCTL_EL1.matches_all(
            CNTKCTL_EL1::EL0PTEN::TrappedPhysical
                + CNTKCTL_EL1::EL0VTEN::TrappedVirtual
                + CNTKCTL_EL1::EVNTEN::Disable
                + CNTKCTL_EL1::EL0VCTEN::TrappedNone
                + CNTKCTL_EL1::EL0PCTEN::TrappedFreqPct
        ),
        "EL0 may only read the virtual counter (CNTKCTL_EL1 = {:#x})",
        CNTKCTL_EL1.get()
    );
    assert!(
        MDSCR_EL1.matches_all(
            MDSCR_EL1::TDCC::SET
                + MDSCR_EL1::MDE::CLEAR
                + MDSCR_EL1::KDE::CLEAR
                + MDSCR_EL1::SS::CLEAR
        ),
        "EL0 debug-channel access must trap, software debug off (MDSCR_EL1 = {:#x})",
        MDSCR_EL1.get()
    );
    assert!(
        PMUSERENR_EL0.matches_all(
            PMUSERENR_EL0::ER::TrappedUnlessEnabled
                + PMUSERENR_EL0::CR::TrappedUnlessEnabled
                + PMUSERENR_EL0::SW::TrappedUnlessEnabled
                + PMUSERENR_EL0::EN::TrappedUnlessEnabled
        ),
        "EL0 performance-monitor access must trap (PMUSERENR_EL0 = {:#x})",
        PMUSERENR_EL0.get()
    );
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    semi::println!("PANICKED: {info}");
    // And on the board's console, taken over from whoever has it.
    kickstart::early_console::panic_line(format_args!("PANICKED: {info}"));
    kickstart::early_console::panic_backtrace("");
    cfg_if::cfg_if! {
        if #[cfg(qemu)] {
            libqemu::semihosting::exit_failure()
        } else {
            libcpu::endless_sleep()
        }
    }
}
