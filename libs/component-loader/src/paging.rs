//! Page and table geometry.

/// Bytes of one page.
pub const PAGE: u64 = 4096;
/// The span one L3 table covers.
pub const LEAF_SPAN: u64 = 2 * 1024 * 1024;
