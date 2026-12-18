//! The cache line size padding assumes, so that state one core writes does not share a
//! cache line with state another core writes.

/// Bytes padding takes for one cache line, as `crossbeam_utils::CachePadded` assumes: 128
/// on aarch64 and x86-64 (cores with 128-byte lines, and prefetchers that fetch lines in
/// pairs), 64 elsewhere. A guess for speed, except where Kickstart relies on it with its
/// caches off: there it checks the core's cache writeback granule against it at boot.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub const CACHE_PADDING: usize = 128;

/// Bytes padding takes for one cache line (see the aarch64 and x86-64 value).
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
pub const CACHE_PADDING: usize = 64;
