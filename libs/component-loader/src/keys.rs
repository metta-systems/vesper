//! Key and slot composition for the tables a loader works with: its own and
//! those it carves for components.
//!
//! A packed key's table-relative address is the table's guard above a
//! `size_bits`-wide slot index. The loader's own table and every table it
//! carves for a component have [`TABLE_SIZE_BITS`].

use libobject::{KeySlot, RawKey};

/// The capacity exponent of the loader's own `KeyTable` and of every table
/// it carves for a component: 4096 entries. Kickstart's boot table holds the
/// well-known bootstrap slots, the boot test's Retype destinations and the
/// slots Kickstart takes while loading every driver and program (it never
/// reuses a deleted one). Each exporting driver's stack pool alone is 64
/// Frames: a Raspberry Pi 4 image with the platform set, the SPI panel and
/// Wood takes more than 2048.
pub const TABLE_SIZE_BITS: u8 = 12;

/// The first slot of a component's table that is the loader's to fill once the
/// component runs: the keys a client that loads later brings its exporter
/// (COMPONENTS-64). A component takes its own slots from
/// `DriverInit::first_free_slot` up and stays below.
pub const FIRST_LATE_SLOT: u32 = 3072;
const _: () = assert!(FIRST_LATE_SLOT < 1 << TABLE_SIZE_BITS);

/// The slot half of a key in a table with `guard` (the guard packed above
/// the bare `index`).
pub fn table_slot(guard: u32, index: u32) -> KeySlot {
    KeySlot((guard << u32::from(TABLE_SIZE_BITS)) | index)
}

/// A key into a table with `guard`, from a bare slot index and incarnation.
pub fn table_key(guard: u32, index: u32, incarnation: u32) -> RawKey {
    RawKey::from_parts(guard, TABLE_SIZE_BITS, index, incarnation)
}

/// The bare slot index of `key`, a key into such a table.
pub fn bare_slot(key: RawKey) -> u32 {
    key.slot().0 & ((1 << TABLE_SIZE_BITS) - 1)
}

/// The guard of the table `key` is a key into.
pub fn table_guard(key: RawKey) -> u32 {
    key.slot().0 >> TABLE_SIZE_BITS
}

/// Hands out consecutive bare slot indices of the loader's own table for
/// its Retype destinations and grants, so a caller does not hard-code every
/// slot. Callers pick a starting index clear of the well-known slots.
pub struct SlotCursor {
    next: u32,
    /// A run of slots `take` never hands out, as `(first, end)`
    reserved: (u32, u32),
}

impl SlotCursor {
    pub const fn starting_at(first: u32) -> Self {
        Self {
            next: first,
            reserved: (0, 0),
        }
    }

    /// Never hand out the `count` slots from `first` (slots already holding
    /// grants, such as Kickstart's device Untypeds).
    #[must_use]
    pub const fn avoiding(self, first: u32, count: u32) -> Self {
        Self {
            reserved: (first, first + count),
            ..self
        }
    }

    /// Reserve `count` consecutive slots and return the first index.
    pub fn take(&mut self, count: u32) -> u32 {
        let (reserved_start, reserved_end) = self.reserved;
        if self.next < reserved_end && reserved_start < self.next + count {
            self.next = reserved_end;
        }
        let first = self.next;
        self.next = first + count;
        assert!(self.next <= 1 << TABLE_SIZE_BITS, "table slots exhausted");
        first
    }
}
