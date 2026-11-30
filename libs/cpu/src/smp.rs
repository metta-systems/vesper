//! Several cores: the system core limit, on every architecture, and the architecture's core
//! identity.

#[cfg(target_arch = "aarch64")]
pub use crate::arch::aarch64::smp::*;

/// The most cores Vesper runs (SMP-31): every per-core table is this long, and logical
/// cores are numbered below it.
pub const MAX_CPUS: usize = 4;

/// A bit per core [`MAX_CPUS`] allows, bit `n` for logical core `n`: a core mask is
/// always within it.
pub const MAX_CPUS_MASK: u64 = (1 << MAX_CPUS) - 1;
