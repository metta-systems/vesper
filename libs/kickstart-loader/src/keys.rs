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

/// The boot Untyped covering the initial carve region. The boot table's
/// grants follow the well-known slots (`libobject::KeySlot`, up to the debug
/// console at 5); they are Kickstart's own, not part of the ABI.
pub const BOOT_UNTYPED: KeySlot = KeySlot(6);
/// The boot ASID pool: the authoritative ASID namespace the bootstrap builder
/// assigns hardware translation contexts from.
pub const BOOT_ASID_POOL: KeySlot = KeySlot(7);
/// The boot Time: the boot core's root CPU budget, infinite or a large finite
/// amount. Every other online core has a boot Time of its own.
pub const BOOT_TIME: KeySlot = KeySlot(8);
/// The boot core's root Scheduler; every other online core has a root
/// Scheduler of its own. The root Schedulers are the only authority that
/// configures and starts Retype-created Threads.
pub const ROOT_SCHEDULER: KeySlot = KeySlot(9);
/// The `IRQControl`: the only authority that issues `IRQHandler`s for
/// interrupt lines.
pub const IRQ_CONTROL: KeySlot = KeySlot(10);

/// A boot-table key from a bare slot index and incarnation.
pub fn boot_key(index: u32, incarnation: u32) -> RawKey {
    table_key(BOOT_TABLE_GUARD, index, incarnation)
}

/// The boot-table slot half for a bare index.
pub fn boot_slot(index: u32) -> KeySlot {
    table_slot(BOOT_TABLE_GUARD, index)
}
