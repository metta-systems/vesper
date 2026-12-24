#![no_std]

//! A master boot record: the first sector of a disk, with up to four primary
//! partitions (the classic MBR layout: entries at byte 446, the `0x55 0xaa`
//! signature at 510). [`partitions`] reads one, [`boot_sector`] writes one.
//!
//! An entry only says where a partition lies and what its type byte is; what
//! is inside is the business of whoever reads the partition
//! (`doc/agentic/components-design.md`, COMPONENTS-47).

use core::fmt;

/// Bytes of a sector.
pub const SECTOR_SIZE: usize = 512;

/// Entries of the partition table.
pub const ENTRIES: usize = 4;

/// Where the partition table starts in the boot sector.
const TABLE: usize = 446;

/// Where the disk identifier is in the boot sector.
const DISK_IDENTIFIER: usize = 440;

/// The status byte of a bootable partition; every other entry has 0.
const BOOTABLE: u8 = 0x80;

/// One partition table entry, in sectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub bootable: bool,
    /// The partition type byte
    pub kind: u8,
    pub first_sector: u32,
    pub sectors: u32,
}

impl Entry {
    /// Whether the type byte says FAT32 (`0x0b` with CHS, `0x0c` with LBA
    /// addressing).
    #[must_use]
    pub const fn is_fat32(&self) -> bool {
        matches!(self.kind, 0x0b | 0x0c)
    }
}

/// Cylinder, head and sector of `lba` in the usual 255-head, 63-sector
/// geometry, packed as an entry holds them; past cylinder 1023 the largest
/// value, which tells readers to use the LBA fields (firmware does anyway).
#[must_use]
pub const fn chs(lba: u32) -> [u8; 3] {
    const HEADS: u32 = 255;
    const SECTORS: u32 = 63;
    let cylinder = lba / (HEADS * SECTORS);
    if cylinder > 1023 {
        return [0xfe, 0xff, 0xff];
    }
    let head = (lba / SECTORS) % HEADS;
    let sector = lba % SECTORS + 1;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "each part is masked to its field"
    )]
    [
        head as u8,
        (sector as u8 & 0x3f) | (((cylinder >> 8) as u8 & 0x03) << 6),
        cylinder as u8,
    ]
}

/// Why a partition table cannot be written; partitions are counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteError {
    /// More than [`ENTRIES`] partitions
    TooMany(usize),
    /// A partition without sectors, or one starting at the boot sector
    Empty(usize),
    /// A partition overlapping an earlier one
    Overlap(usize),
    /// A partition ending past the last sector an entry can name
    BeyondLba(usize),
}

impl fmt::Display for WriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooMany(count) => {
                write!(
                    formatter,
                    "an MBR holds at most {ENTRIES} partitions, not {count}"
                )
            }
            Self::Empty(partition) => write!(
                formatter,
                "partition {partition} is empty or overlaps the boot sector"
            ),
            Self::Overlap(partition) => write!(formatter, "partition {partition} overlaps another"),
            Self::BeyondLba(partition) => write!(
                formatter,
                "partition {partition} extends beyond the MBR LBA range"
            ),
        }
    }
}

impl core::error::Error for WriteError {}

/// The end of `entry`, one past its last sector.
fn end(entry: &Entry) -> u64 {
    u64::from(entry.first_sector) + u64::from(entry.sectors)
}

/// The boot sector holding `entries` (no boot code), with the disk
/// identifier `signature` at byte 440.
///
/// # Errors
///
/// More than four entries, an empty one, two that overlap, or one past the
/// last sector an entry can name.
pub fn boot_sector(entries: &[Entry], signature: u32) -> Result<[u8; SECTOR_SIZE], WriteError> {
    if entries.len() > ENTRIES {
        return Err(WriteError::TooMany(entries.len()));
    }
    let mut sector = [0_u8; SECTOR_SIZE];
    sector[DISK_IDENTIFIER..DISK_IDENTIFIER + 4].copy_from_slice(&signature.to_le_bytes());
    for (index, (entry, record)) in entries
        .iter()
        .zip(sector[TABLE..510].as_chunks_mut::<16>().0)
        .enumerate()
    {
        let partition = index + 1;
        if entry.sectors == 0 || entry.first_sector == 0 {
            return Err(WriteError::Empty(partition));
        }
        if entries[..index].iter().any(|other| {
            u64::from(entry.first_sector) < end(other) && u64::from(other.first_sector) < end(entry)
        }) {
            return Err(WriteError::Overlap(partition));
        }
        let Some(last) = entry.first_sector.checked_add(entry.sectors - 1) else {
            return Err(WriteError::BeyondLba(partition));
        };
        // Status, first CHS, type, last CHS, first sector, sector count.
        let bytes = [if entry.bootable { BOOTABLE } else { 0 }]
            .into_iter()
            .chain(chs(entry.first_sector))
            .chain([entry.kind])
            .chain(chs(last))
            .chain(entry.first_sector.to_le_bytes())
            .chain(entry.sectors.to_le_bytes());
        for (slot, byte) in record.iter_mut().zip(bytes) {
            *slot = byte;
        }
    }
    sector[510] = 0x55;
    sector[511] = 0xaa;
    Ok(sector)
}

/// The boot sector does not end in `0x55 0xaa`, so it holds no partition
/// table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoSignature;

impl fmt::Display for NoSignature {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "the boot sector has no MBR signature")
    }
}

impl core::error::Error for NoSignature {}

/// A used entry that contradicts itself: its status byte is neither bootable
/// nor 0, it has no sectors, or it starts at the boot sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inconsistent;

impl fmt::Display for Inconsistent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "an inconsistent partition entry")
    }
}

impl core::error::Error for Inconsistent {}

/// What a slot of the partition table holds: `None` when it is unused (its
/// type byte is 0), the partition, or [`Inconsistent`].
pub type Slot = Result<Option<Entry>, Inconsistent>;

/// The slots of the partition table of the boot sector `sector`, in table
/// order. An inconsistent entry spoils only its own slot. Only the LBA fields
/// say where a partition lies.
///
/// # Errors
///
/// A sector without the MBR signature.
pub fn partitions(sector: &[u8; SECTOR_SIZE]) -> Result<[Slot; ENTRIES], NoSignature> {
    if sector[510..] != [0x55, 0xaa] {
        return Err(NoSignature);
    }
    let mut slots = [Ok(None); ENTRIES];
    for (record, slot) in sector[TABLE..510]
        .as_chunks::<16>()
        .0
        .iter()
        .zip(&mut slots)
    {
        *slot = read_entry(record);
    }
    Ok(slots)
}

/// The slot the table entry `record` makes.
fn read_entry(record: &[u8; 16]) -> Slot {
    let kind = record[4];
    if kind == 0 {
        return Ok(None);
    }
    let bootable = match record[0] {
        BOOTABLE => true,
        0 => false,
        _ => return Err(Inconsistent),
    };
    let word = |at: usize| {
        u32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]])
    };
    let entry = Entry {
        bootable,
        kind,
        first_sector: word(8),
        sectors: word(12),
    };
    if entry.first_sector == 0 || entry.sectors == 0 {
        return Err(Inconsistent);
    }
    Ok(Some(entry))
}
