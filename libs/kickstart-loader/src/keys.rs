//! The boot table's layout: `libcomponent-loader`'s key composition with the
//! boot table's guard.

pub use libcomponent_loader::keys::{
    SlotCursor, TABLE_SIZE_BITS as BOOT_TABLE_SIZE_BITS, table_key, table_slot,
};
use libobject::{KeySlot, RawKey};

/// The boot table's guard:
/// Kickstart picks a nonzero value so every hand-constructed boot key
/// exercises the guard machinery. It fits the 20 guard bits left in a
/// 4096-entry table's table-relative address.
pub const BOOT_TABLE_GUARD: u32 = 0x08_FFEE;

/// A boot-table key from a bare slot index and incarnation.
pub fn boot_key(index: u32, incarnation: u32) -> RawKey {
    table_key(BOOT_TABLE_GUARD, index, incarnation)
}

/// The boot-table slot half for a bare index.
pub fn boot_slot(index: u32) -> KeySlot {
    table_slot(BOOT_TABLE_GUARD, index)
}
