#![no_std]

//! What mailbox-test and its client agree on: the slots of the client's table
//! where mailbox-test installs keys to the table itself, and those the client
//! keeps the framebuffer's Frames in.

use {libdevice_driver::local_key, libobject::RawKey};

/// Slot of a client's table holding a key to the table itself with only
/// `INSTALL | LEND`, which mailbox-test installs for the client to lend to
/// the framebuffer component.
pub const LEND_TABLE_SLOT: u32 = 249;

/// Slot of a client's table holding a key to the table itself with only
/// `INSTALL`: a key that cannot be lent.
pub const PLAIN_TABLE_SLOT: u32 = 248;

/// Slot of the client's table where it keeps the table it carves to receive
/// the framebuffer's Frames, and the slot it copies one Frame at a time to
/// inspect it.
pub const FRAME_TABLE_SLOT: u32 = 150;
pub const COPY_SLOT: u32 = 151;

/// The received-Frames table: `2^FRAME_TABLE_BITS` slots, with this guard.
pub const FRAME_TABLE_BITS: u8 = 9;
pub const FRAME_TABLE_GUARD: u32 = 0x7_AB1E;

/// The lendable table key, in the table the client's own table key `table` names.
pub fn lend_table_key(table: u64) -> RawKey {
    local_key(table, LEND_TABLE_SLOT)
}

/// The table key without `LEND`.
pub fn plain_table_key(table: u64) -> RawKey {
    local_key(table, PLAIN_TABLE_SLOT)
}
