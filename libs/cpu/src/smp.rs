//! Several cores: the system core limit, on every architecture, and the architecture's core
//! identity.

#[cfg(target_arch = "aarch64")]
pub use crate::arch::aarch64::smp::*;

/// The most cores the nucleus and Kickstart run (SMP-31, SMP-40): their per-core tables
/// are this long, and logical cores are numbered below it. It is the BSP config's
/// `max-cpus`, which `alruna` hands every build in `VESPER_MAX_CPUS`; a build that does
/// not go through `alruna` does not compile. No record a separately built component reads
/// depends on it.
pub const MAX_CPUS: usize = core_limit(env!(
    "VESPER_MAX_CPUS",
    "the BSP's core limit: build through alruna, which sets it from `max-cpus`"
));

/// The core limit `text` names: decimal, 1 to 64 (a core set is a `u64`, SMP-32).
/// Anything else fails the build.
const fn core_limit(text: &str) -> usize {
    let digits = text.as_bytes();
    assert!(!digits.is_empty(), "VESPER_MAX_CPUS is empty");
    let mut limit = 0_usize;
    let mut index = 0;
    while index < digits.len() {
        let digit = digits[index];
        assert!(digit.is_ascii_digit(), "VESPER_MAX_CPUS is not a number");
        limit = limit * 10 + (digit - b'0') as usize;
        assert!(limit <= u64::BITS as usize, "VESPER_MAX_CPUS is above 64");
        index += 1;
    }
    assert!(limit != 0, "VESPER_MAX_CPUS is zero");
    limit
}
