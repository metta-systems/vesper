#![no_std]

//! What a filesystem server and its client agree on (`fs_v1`): requests travel
//! as packets on an IO channel (`libio-channel`), a queue like `block_v1`'s.
//!
//! A request is one packet of two records: its [`Header`], [`HEADER_BYTES`] in
//! the data area, and one buffer.
//!
//! - [`Op::Find`]: the buffer holds a path, names joined by `/` from the root
//!   directory, matched without regard to ASCII case. The server answers with
//!   the node in `node`, the size in `amount` and `directory`.
//! - [`Op::Read`]: the server fills the buffer with the file `node`'s bytes
//!   from byte `position` on, and gives their count in `amount`: fewer at the
//!   file's end, none from it on.
//! - [`Op::List`]: the server fills the buffer with the entries of the
//!   directory `node` from entry `position` on (counted from 0, without `.`
//!   and `..`), as many as fit, and gives their count in `amount`; [`entries`]
//!   reads them back. No entry from the directory's end on.
//!
//! A node names a file or a directory for as long as the volume stays: nothing
//! is opened or closed. [`ROOT`] is the root directory.
//!
//! The client submits requests on `requests.submit` and calls
//! `fs_v1.submitted`. The server serves them in order and returns each packet
//! on `requests.complete`, its value and records unchanged, with the outcome in
//! the header. The buffers belong to the server from submission until the
//! packet comes back.
//!
//! The server checks every packet first ([`shape`]). A packet with a record
//! outside the data area, or whose first record is not a header, comes back
//! untouched, so its `status` stays what the client left there:
//! [`Status::Pending`] if the client zeroed it.

use {
    core::ptr,
    libio_channel::{Channel, DataArea, IoRec, Packet},
};

/// Slots of each FIFO.
pub const SLOTS: usize = 32;

/// The node of the root directory.
pub const ROOT: u64 = 0;

/// The channel in its control page.
#[repr(C)]
pub struct FsChannel {
    /// Requests from the client; the same packets back from the server.
    pub requests: Channel<SLOTS>,
}

const _: () = assert!(size_of::<FsChannel>() <= 4096);

impl FsChannel {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            requests: Channel::new(),
        }
    }

    /// The channel in the control page at `address`.
    ///
    /// # Safety
    ///
    /// `address` is the start of a page mapped read/write for as long as the
    /// channel is used, which holds a channel or zeroes.
    #[must_use]
    pub unsafe fn at<'page>(address: u64) -> &'page Self {
        // SAFETY: forwarded caller contract; every field is atomic, so the
        // peer's concurrent access is sound.
        unsafe { &*(address as *const Self) }
    }
}

impl Default for FsChannel {
    fn default() -> Self {
        Self::new()
    }
}

/// What a request asks for.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Find = 1,
    Read = 2,
    List = 3,
}

impl TryFrom<u32> for Op {
    type Error = Status;

    fn try_from(raw: u32) -> Result<Self, Status> {
        match raw {
            1 => Ok(Self::Find),
            2 => Ok(Self::Read),
            3 => Ok(Self::List),
            _ => Err(Status::Invalid),
        }
    }
}

/// The outcome the server writes in a request's header.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Not answered: what a zeroed header holds
    Pending = 0,
    /// Answered
    Done = 1,
    /// The packet is not a request: an unknown op, or a header or buffer of
    /// the wrong size
    Invalid = 2,
    /// No entry of the path's directory has the name
    NotFound = 3,
    /// A directory was asked for, and the node is a file
    NotADirectory = 4,
    /// A file was asked for, and the node is a directory
    IsADirectory = 5,
    /// The node names no file or directory of the volume
    BadNode = 6,
    /// The server has no volume: no card, no FAT32 partition on it, or one it
    /// cannot read
    NoVolume = 7,
    /// The card failed a read
    DeviceFailed = 8,
    /// The volume's structures contradict themselves
    Corrupt = 9,
}

impl Status {
    /// The status `raw` names, if any.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Option<Self> {
        Some(match raw {
            0 => Self::Pending,
            1 => Self::Done,
            2 => Self::Invalid,
            3 => Self::NotFound,
            4 => Self::NotADirectory,
            5 => Self::IsADirectory,
            6 => Self::BadNode,
            7 => Self::NoVolume,
            8 => Self::DeviceFailed,
            9 => Self::Corrupt,
            _ => return None,
        })
    }
}

/// A request's header, in the data area.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// [`Op`], as its number
    pub op: u32,
    /// [`Status`], as its number
    pub status: u32,
    /// Find: the node found; Read and List: the node to read
    pub node: u64,
    /// Read: the first byte to read; List: the first entry to list
    pub position: u64,
    /// Find: the node's size in bytes (0 for a directory); Read: the bytes
    /// read; List: the entries listed
    pub amount: u64,
    /// Find: 1 when the node is a directory, else 0
    pub directory: u32,
    pub reserved: u32,
}

/// Bytes of a [`Header`]; its record is exactly this long.
pub const HEADER_BYTES: u64 = size_of::<Header>() as u64;

impl Header {
    /// The header at `address`, read once.
    ///
    /// # Safety
    ///
    /// `address` is [`HEADER_BYTES`] of readable memory, aligned to 8.
    #[must_use]
    pub unsafe fn read(address: u64) -> Self {
        // SAFETY: forwarded caller contract. The client may change the
        // header meanwhile; the copy is what the server acts on.
        unsafe { ptr::read_volatile(address as *const Self) }
    }

    /// Write `self` into the header at `address`.
    ///
    /// # Safety
    ///
    /// `address` is [`HEADER_BYTES`] of writable memory, aligned to 8.
    pub unsafe fn write(&self, address: u64) {
        // SAFETY: forwarded caller contract.
        unsafe { ptr::write_volatile(address as *mut Self, *self) }
    }
}

/// A request with its header at `header` and its buffer `buffer`, tagged
/// `value`.
#[must_use]
pub fn request(value: u64, header: u64, buffer: IoRec) -> Option<Packet> {
    Packet::new(
        value,
        &[
            IoRec {
                base: header,
                len: HEADER_BYTES,
            },
            buffer,
        ],
    )
}

/// Why the server turns a packet down before acting on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The packet has nowhere to write a status: a record lies outside the
    /// data area, or the first record is not [`HEADER_BYTES`] aligned to 8.
    /// It comes back untouched.
    Untouched,
    /// The packet comes back with this status in its header.
    Status(Status),
}

/// The header's address and the buffer, if `packet` is shaped as a request in
/// `area`: every record inside it, a first record of [`HEADER_BYTES`] aligned
/// to 8, then exactly one buffer.
///
/// # Errors
///
/// [`Refusal::Untouched`] when a record lies outside `area` or the header
/// record is misshapen; `Refusal::Status(Status::Invalid)` for a packet without
/// a buffer or with more than one.
pub fn shape(packet: &Packet, area: &DataArea) -> Result<(u64, IoRec), Refusal> {
    if !area.holds(packet) {
        return Err(Refusal::Untouched);
    }
    let Some((header, buffers)) = packet.recs().split_first() else {
        return Err(Refusal::Untouched);
    };
    if header.len != HEADER_BYTES || !header.base.is_multiple_of(8) {
        return Err(Refusal::Untouched);
    }
    match buffers {
        [buffer] => Ok((header.base, *buffer)),
        _ => Err(Refusal::Status(Status::Invalid)),
    }
}

/// Bytes before an entry's name in a List buffer: its node (8), size (4),
/// directory flag (1), a zero byte, and the name's length (2), little-endian.
const ENTRY_HEAD_BYTES: usize = 16;

/// Entries in a List buffer start at multiples of this.
const ENTRY_ALIGN: usize = 8;

/// A directory's entry, as a List request hands it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'buffer> {
    pub node: u64,
    /// Bytes; 0 for a directory
    pub size: u32,
    pub directory: bool,
    /// The long name when it has one, else the 8.3 name, in UTF-8
    pub name: &'buffer [u8],
}

impl Entry<'_> {
    /// Put the entry in `buffer` at `at`; where the next one goes, `None` when
    /// it does not fit.
    #[must_use]
    pub fn put(&self, buffer: &mut [u8], at: usize) -> Option<usize> {
        let name_length = u16::try_from(self.name.len()).ok()?;
        let end = at
            .checked_add(ENTRY_HEAD_BYTES)?
            .checked_add(self.name.len())?;
        let (head, name) = buffer.get_mut(at..end)?.split_at_mut(ENTRY_HEAD_BYTES);
        let mut bytes = [0; ENTRY_HEAD_BYTES];
        bytes[..8].copy_from_slice(&self.node.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.size.to_le_bytes());
        bytes[12] = u8::from(self.directory);
        bytes[14..].copy_from_slice(&name_length.to_le_bytes());
        head.copy_from_slice(&bytes);
        name.copy_from_slice(self.name);
        Some(end.next_multiple_of(ENTRY_ALIGN))
    }
}

/// The `count` entries a List request put in `buffer`; reading stops early at
/// a malformed one.
pub fn entries(buffer: &[u8], count: u64) -> impl Iterator<Item = Entry<'_>> {
    let mut at: usize = 0;
    (0..count).map_while(move |_index| {
        let head = buffer.get(at..at.checked_add(ENTRY_HEAD_BYTES)?)?;
        let word = |range: core::ops::Range<usize>| {
            head[range]
                .iter()
                .rev()
                .fold(0_u64, |value, byte| (value << 8) | u64::from(*byte))
        };
        let name_length = usize::try_from(word(14..16)).ok()?;
        let name_start = at + ENTRY_HEAD_BYTES;
        let name = buffer.get(name_start..name_start + name_length)?;
        let entry = Entry {
            node: word(0..8),
            size: u32::try_from(word(8..12)).ok()?,
            directory: head[12] != 0,
            name,
        };
        at = (name_start + name_length).next_multiple_of(ENTRY_ALIGN);
        Some(entry)
    })
}
