#![no_std]

//! A read-only FAT32 reader without an allocator
//! (`doc/agentic/components-design.md`, COMPONENTS-47).
//!
//! A [`Volume`] is opened where it lies on a disk, given its first sector and
//! length: how that place was found (a partition table, say) is the caller's
//! business. The disk is anything that reads whole sectors ([`Sectors`]).
//!
//! A file or directory is a [`Node`], named by its id: where its directory
//! entry lies on the volume ([`ROOT`] for the root directory, which has none).
//! [`Volume::node`] reads a node again from its id, so whoever serves files
//! needs no table of open ones (COMPONENTS-48). Names are long names where a
//! directory has them, its 8.3 names otherwise, and both match a path without
//! regard to ASCII case, as FAT's do.

use core::{fmt, ops::ControlFlow};

/// Bytes of a sector, the only sector size read.
pub const SECTOR_SIZE: usize = 512;

/// The id of the root directory.
pub const ROOT: u64 = 0;

/// The most bytes a name takes in UTF-8: 255 UTF-16 units of at most 3 bytes
/// each (a surrogate pair is 2 units and 4 bytes).
pub const MAX_NAME_BYTES: usize = 255 * 3;

/// Bytes of a directory entry.
const ENTRY_BYTES: usize = 32;

/// The fewest clusters a FAT32 volume has: the FAT type follows from the
/// count of clusters, whatever the boot sector says.
const MIN_FAT32_CLUSTERS: u32 = 65_525;

/// The bits of a FAT32 table entry that hold a cluster.
const CLUSTER_MASK: u32 = 0x0fff_ffff;

/// Table entries from this one on end a chain.
const END_OF_CHAIN: u32 = 0x0fff_fff8;

/// The table entry of a bad cluster.
const BAD_CLUSTER: u32 = 0x0fff_fff7;

const ATTRIBUTE_VOLUME_ID: u8 = 0x08;
const ATTRIBUTE_DIRECTORY: u8 = 0x10;
/// The attributes of a long-name part, in the low six bits.
const ATTRIBUTE_LONG_NAME: u8 = 0x0f;

/// The first byte of a deleted entry.
const DELETED: u8 = 0xe5;
/// The first byte of an entry whose name starts with 0xe5.
const KANJI_E5: u8 = 0x05;

/// The flag of a long name's last part, which comes first on the volume.
const LAST_LONG_PART: u8 = 0x40;
/// UTF-16 units in one long-name part.
const LONG_PART_UNITS: usize = 13;
/// The most parts a long name has.
const MAX_LONG_PARTS: usize = 20;

/// The case flags of an 8.3 name: its base, then its extension, in lower case.
const LOWER_BASE: u8 = 0x08;
const LOWER_EXTENSION: u8 = 0x10;

/// A disk: what a volume is read from.
pub trait Sectors {
    type Error;

    /// Read the disk's sectors from `first` on into `buffer`, which holds a
    /// whole number of them.
    ///
    /// # Errors
    ///
    /// The disk's own.
    fn read(&mut self, first: u64, buffer: &mut [u8]) -> Result<(), Self::Error>;
}

/// Why a volume cannot be read, or a request on it not answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error<E> {
    /// The disk failed
    Device(E),
    /// The volume is not one this reader reads: not FAT32, or not with
    /// 512-byte sectors
    NotFat32(&'static str),
    /// The volume's structures contradict themselves
    Corrupt(&'static str),
    /// No entry of the path's directory has the name
    NotFound,
    /// A directory was asked for, and the node is a file
    NotADirectory,
    /// A file was asked for, and the node is a directory
    IsADirectory,
    /// The id names no directory entry of the volume
    BadId,
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(_) => write!(formatter, "the disk failed"),
            Self::NotFat32(why) => write!(formatter, "not a FAT32 volume: {why}"),
            Self::Corrupt(why) => write!(formatter, "the volume is corrupt: {why}"),
            Self::NotFound => write!(formatter, "not found"),
            Self::NotADirectory => write!(formatter, "not a directory"),
            Self::IsADirectory => write!(formatter, "a directory"),
            Self::BadId => write!(formatter, "the id names no directory entry"),
        }
    }
}

impl<E: fmt::Debug> core::error::Error for Error<E> {}

/// A file or a directory of a volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    id: u64,
    directory: bool,
    size: u32,
    /// The first cluster of its data; 0 for an empty file
    first_cluster: u32,
}

impl Node {
    /// Where its directory entry lies, in bytes from the volume's start;
    /// [`ROOT`] for the root directory.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub const fn is_directory(&self) -> bool {
        self.directory
    }

    /// Bytes; 0 for a directory.
    #[must_use]
    pub const fn size(&self) -> u32 {
        self.size
    }
}

/// A directory's entry, as [`Volume::list`] hands it out.
pub struct Listed {
    node: Node,
    name: [u8; MAX_NAME_BYTES],
    length: usize,
}

impl Listed {
    #[must_use]
    pub const fn node(&self) -> &Node {
        &self.node
    }

    /// The entry's name, in UTF-8: its long name if it has one.
    #[must_use]
    pub fn name(&self) -> &[u8] {
        &self.name[..self.length]
    }
}

/// Where a volume keeps what, in sectors from its start.
#[derive(Debug, Clone, Copy)]
struct Layout {
    sectors: u64,
    sectors_per_cluster: u64,
    fat_start: u64,
    data_start: u64,
    /// Clusters of the data area, numbered from 2
    clusters: u32,
    root_cluster: u32,
}

/// A FAT32 volume being read.
pub struct Volume<D> {
    disk: D,
    /// The disk's sector the volume starts at
    first_sector: u64,
    layout: Layout,
    /// The table sector read last, and its contents (`u64::MAX`: none yet)
    fat_sector: u64,
    fat: [u8; SECTOR_SIZE],
    /// Where the last file read ended: the file's first cluster, the index of
    /// a cluster in its chain and that cluster, so reading on does not walk
    /// the chain from its start
    cursor: Option<(u32, u32, u32)>,
}

impl<D: Sectors> Volume<D> {
    /// The volume of `sectors` sectors at the disk's sector `first_sector`.
    ///
    /// # Errors
    ///
    /// The disk failing, a volume that is not FAT32 with 512-byte sectors, or
    /// a boot sector that contradicts itself or does not fit its place.
    pub fn open(mut disk: D, first_sector: u64, sectors: u64) -> Result<Self, Error<D::Error>> {
        let mut boot = [0; SECTOR_SIZE];
        disk.read(first_sector, &mut boot).map_err(Error::Device)?;
        if boot[510..] != [0x55, 0xaa] {
            return Err(Error::NotFat32("no boot sector signature"));
        }
        let half = |at: usize| u16::from_le_bytes([boot[at], boot[at + 1]]);
        let word =
            |at: usize| u32::from_le_bytes([boot[at], boot[at + 1], boot[at + 2], boot[at + 3]]);
        if usize::from(half(11)) != SECTOR_SIZE {
            return Err(Error::NotFat32("its sectors are not 512 bytes"));
        }
        // Root entries, a 16-bit sector count and a 16-bit table size are FAT12's and FAT16's.
        if half(17) != 0 || half(19) != 0 || half(22) != 0 {
            return Err(Error::NotFat32("a FAT12 or FAT16 boot sector"));
        }
        let sectors_per_cluster = boot[13];
        if !sectors_per_cluster.is_power_of_two() {
            return Err(Error::Corrupt("sectors per cluster"));
        }
        let reserved = u64::from(half(14));
        let tables = u64::from(boot[16]);
        if reserved == 0 || tables == 0 {
            return Err(Error::Corrupt("no reserved sectors or no table"));
        }
        let total = u64::from(word(32));
        if total > sectors {
            return Err(Error::Corrupt("the volume is larger than its place"));
        }
        let fat_sectors = u64::from(word(36));
        let data_start = reserved + tables * fat_sectors;
        if data_start >= total {
            return Err(Error::Corrupt("no data area"));
        }
        let clusters = u32::try_from((total - data_start) / u64::from(sectors_per_cluster))
            .map_err(|_too_many| Error::Corrupt("too many clusters"))?;
        if clusters < MIN_FAT32_CLUSTERS {
            return Err(Error::NotFat32("too few clusters for FAT32"));
        }
        // The table holds an entry for each cluster, and two before them.
        if fat_sectors * (SECTOR_SIZE as u64 / 4) < u64::from(clusters) + 2 {
            return Err(Error::Corrupt("the table is too small for the clusters"));
        }
        let layout = Layout {
            sectors: total,
            sectors_per_cluster: u64::from(sectors_per_cluster),
            fat_start: reserved,
            data_start,
            clusters,
            root_cluster: word(44),
        };
        let volume = Self {
            disk,
            first_sector,
            layout,
            fat_sector: u64::MAX,
            fat: [0; SECTOR_SIZE],
            cursor: None,
        };
        if !volume.valid(layout.root_cluster) {
            return Err(Error::Corrupt("the root directory's cluster"));
        }
        Ok(volume)
    }

    /// The root directory.
    #[must_use]
    pub fn root(&self) -> Node {
        Node {
            id: ROOT,
            directory: true,
            size: 0,
            first_cluster: self.layout.root_cluster,
        }
    }

    /// The node whose id is `id`, read again from its directory entry.
    ///
    /// # Errors
    ///
    /// The disk failing, or an id that is not where a directory entry lies.
    pub fn node(&mut self, id: u64) -> Result<Node, Error<D::Error>> {
        if id == ROOT {
            return Ok(self.root());
        }
        let sector = id / SECTOR_SIZE as u64;
        // Every directory, the root's too, is in the data area on FAT32.
        if !id.is_multiple_of(ENTRY_BYTES as u64)
            || sector < self.layout.data_start
            || sector >= self.layout.sectors
        {
            return Err(Error::BadId);
        }
        let mut contents = [0; SECTOR_SIZE];
        self.read_volume(sector, &mut contents)?;
        let at = usize::try_from(id % SECTOR_SIZE as u64).unwrap_or(0);
        let mut entry = [0; ENTRY_BYTES];
        entry.copy_from_slice(&contents[at..at + ENTRY_BYTES]);
        let attributes = entry[11];
        if entry[0] == 0
            || entry[0] == DELETED
            || attributes & 0x3f == ATTRIBUTE_LONG_NAME
            || attributes & ATTRIBUTE_VOLUME_ID != 0
        {
            return Err(Error::BadId);
        }
        Ok(self.node_of(id, &entry))
    }

    /// The node at `path`: names joined by `/`, from the root directory;
    /// empty names are skipped, so the empty path and `/` are the root.
    ///
    /// # Errors
    ///
    /// The disk failing, a name no entry has, a name after a file's, or a
    /// corrupt directory.
    pub fn find(&mut self, path: &[u8]) -> Result<Node, Error<D::Error>> {
        let mut node = self.root();
        for name in path
            .split(|byte| *byte == b'/')
            .filter(|name| !name.is_empty())
        {
            if !node.directory {
                return Err(Error::NotADirectory);
            }
            let mut found = None;
            let mut rendered = [0; MAX_NAME_BYTES];
            self.walk(node.first_cluster, |id, entry, long| {
                let long_matches = long.is_some_and(|units| {
                    let length = render_long(units, &mut rendered);
                    rendered[..length].eq_ignore_ascii_case(name)
                });
                let length = render_short(entry, &mut rendered);
                if long_matches || rendered[..length].eq_ignore_ascii_case(name) {
                    found = Some((id, *entry));
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            })?;
            let (id, entry) = found.ok_or(Error::NotFound)?;
            node = self.node_of(id, &entry);
        }
        Ok(node)
    }

    /// Hand the entries of `directory` to `visit`, from the one at `from` on,
    /// until `visit` breaks or the directory ends; the entries of a directory
    /// are counted from 0, without `.` and `..`. How many it handed out.
    ///
    /// # Errors
    ///
    /// The disk failing, a node that is a file, or a corrupt directory.
    pub fn list(
        &mut self,
        directory: &Node,
        from: u32,
        mut visit: impl FnMut(&Listed) -> ControlFlow<()>,
    ) -> Result<u32, Error<D::Error>> {
        if !directory.directory {
            return Err(Error::NotADirectory);
        }
        let mut index = 0;
        let mut handed = 0;
        let mut listed = Listed {
            node: self.root(),
            name: [0; MAX_NAME_BYTES],
            length: 0,
        };
        let layout = self.layout;
        self.walk(directory.first_cluster, |id, entry, long| {
            if entry[..11] == *b".          " || entry[..11] == *b"..         " {
                return ControlFlow::Continue(());
            }
            index += 1;
            if index <= from {
                return ControlFlow::Continue(());
            }
            listed.node = node_of(&layout, id, entry);
            listed.length = match long {
                Some(units) => render_long(units, &mut listed.name),
                None => render_short(entry, &mut listed.name),
            };
            handed += 1;
            visit(&listed)
        })?;
        Ok(handed)
    }

    /// Read `file` from byte `offset` into `out`: as much of it as `out`
    /// holds, and less at its end. How many bytes it read; none from its end
    /// on.
    ///
    /// # Errors
    ///
    /// The disk failing, a node that is a directory, or a cluster chain that
    /// is shorter than the file or leaves the volume.
    pub fn read(
        &mut self,
        file: &Node,
        offset: u64,
        out: &mut [u8],
    ) -> Result<usize, Error<D::Error>> {
        if file.directory {
            return Err(Error::IsADirectory);
        }
        let size = u64::from(file.size);
        if offset >= size {
            return Ok(0);
        }
        let length = out
            .len()
            .min(usize::try_from(size - offset).unwrap_or(usize::MAX));
        let cluster_bytes = self.layout.sectors_per_cluster * SECTOR_SIZE as u64;
        let mut done = 0;
        while done < length {
            let position = offset + done as u64;
            let index = u32::try_from(position / cluster_bytes)
                .map_err(|_too_large| Error::Corrupt("a file larger than its volume"))?;
            let cluster = self.nth_cluster(file.first_cluster, index)?;
            let within = position % cluster_bytes;
            let sector = self.cluster_sector(cluster) + within / SECTOR_SIZE as u64;
            let in_sector = usize::try_from(within % SECTOR_SIZE as u64).unwrap_or(0);
            let remaining = length - done;
            if in_sector == 0 && remaining >= SECTOR_SIZE {
                // Whole sectors go straight into `out`, as many as this cluster has.
                let left_in_cluster = (cluster_bytes - within) / SECTOR_SIZE as u64;
                let count = (remaining / SECTOR_SIZE)
                    .min(usize::try_from(left_in_cluster).unwrap_or(usize::MAX));
                self.read_volume(sector, &mut out[done..done + count * SECTOR_SIZE])?;
                done += count * SECTOR_SIZE;
            } else {
                let mut contents = [0; SECTOR_SIZE];
                self.read_volume(sector, &mut contents)?;
                let taken = (SECTOR_SIZE - in_sector).min(remaining);
                out[done..done + taken].copy_from_slice(&contents[in_sector..in_sector + taken]);
                done += taken;
            }
        }
        Ok(length)
    }

    /// Whether `cluster` is one of the data area's.
    fn valid(&self, cluster: u32) -> bool {
        (2..self.layout.clusters + 2).contains(&cluster)
    }

    /// The volume's sector where `cluster` starts.
    fn cluster_sector(&self, cluster: u32) -> u64 {
        self.layout.data_start + u64::from(cluster - 2) * self.layout.sectors_per_cluster
    }

    /// The node of the directory entry `entry` at `id`.
    fn node_of(&self, id: u64, entry: &[u8; ENTRY_BYTES]) -> Node {
        node_of(&self.layout, id, entry)
    }

    /// Read the volume's sectors from `first` on into `buffer`.
    fn read_volume(&mut self, first: u64, buffer: &mut [u8]) -> Result<(), Error<D::Error>> {
        let count = (buffer.len() / SECTOR_SIZE) as u64;
        if first + count > self.layout.sectors {
            return Err(Error::Corrupt("a sector past the volume's end"));
        }
        self.disk
            .read(self.first_sector + first, buffer)
            .map_err(Error::Device)
    }

    /// The cluster after `cluster` in its chain, if the chain goes on.
    fn next_cluster(&mut self, cluster: u32) -> Result<Option<u32>, Error<D::Error>> {
        let offset = u64::from(cluster) * 4;
        let sector = self.layout.fat_start + offset / SECTOR_SIZE as u64;
        if sector != self.fat_sector {
            let mut contents = [0; SECTOR_SIZE];
            self.read_volume(sector, &mut contents)?;
            self.fat = contents;
            self.fat_sector = sector;
        }
        let at = usize::try_from(offset % SECTOR_SIZE as u64).unwrap_or(0);
        let next = u32::from_le_bytes([
            self.fat[at],
            self.fat[at + 1],
            self.fat[at + 2],
            self.fat[at + 3],
        ]) & CLUSTER_MASK;
        match next {
            END_OF_CHAIN.. => Ok(None),
            BAD_CLUSTER => Err(Error::Corrupt("a bad cluster in a chain")),
            next if self.valid(next) => Ok(Some(next)),
            _ => Err(Error::Corrupt("a chain that leaves the data area")),
        }
    }

    /// The cluster at `index` of the chain that starts at `first`.
    fn nth_cluster(&mut self, first: u32, index: u32) -> Result<u32, Error<D::Error>> {
        if !self.valid(first) {
            return Err(Error::Corrupt("a file that starts outside the data area"));
        }
        let (mut at, mut cluster) = match self.cursor {
            Some((start, at, cluster)) if start == first && at <= index => (at, cluster),
            _ => (0, first),
        };
        while at < index {
            cluster = self
                .next_cluster(cluster)?
                .ok_or(Error::Corrupt("a chain shorter than its file"))?;
            at += 1;
        }
        self.cursor = Some((first, index, cluster));
        Ok(cluster)
    }

    /// Hand each entry of the directory whose chain starts at `first` to
    /// `visit`, with its id and its long name if it has one, until `visit`
    /// breaks or the directory ends. Deleted entries, long-name parts and the
    /// volume label are not handed out.
    fn walk(
        &mut self,
        first: u32,
        mut visit: impl FnMut(u64, &[u8; ENTRY_BYTES], Option<&[u16]>) -> ControlFlow<()>,
    ) -> Result<(), Error<D::Error>> {
        if !self.valid(first) {
            return Err(Error::Corrupt(
                "a directory that starts outside the data area",
            ));
        }
        let mut long = LongName::new();
        let mut cluster = first;
        let mut clusters = 0;
        loop {
            let start = self.cluster_sector(cluster);
            for sector in start..start + self.layout.sectors_per_cluster {
                let mut contents = [0; SECTOR_SIZE];
                self.read_volume(sector, &mut contents)?;
                for (slot, entry) in contents.as_chunks::<ENTRY_BYTES>().0.iter().enumerate() {
                    match entry[0] {
                        0 => return Ok(()),
                        DELETED => {
                            long.reset();
                            continue;
                        }
                        _ => {}
                    }
                    let attributes = entry[11];
                    if attributes & 0x3f == ATTRIBUTE_LONG_NAME {
                        long.add(entry);
                        continue;
                    }
                    if attributes & ATTRIBUTE_VOLUME_ID != 0 {
                        long.reset();
                        continue;
                    }
                    let id = sector * SECTOR_SIZE as u64 + (slot * ENTRY_BYTES) as u64;
                    if visit(id, entry, long.take(entry)).is_break() {
                        return Ok(());
                    }
                }
            }
            clusters += 1;
            if clusters > self.layout.clusters {
                return Err(Error::Corrupt("a directory's chain loops"));
            }
            match self.next_cluster(cluster)? {
                Some(next) => cluster = next,
                None => return Ok(()),
            }
        }
    }
}

/// The node of the directory entry `entry` at `id`, on a volume laid out as
/// `layout`.
fn node_of(layout: &Layout, id: u64, entry: &[u8; ENTRY_BYTES]) -> Node {
    let directory = entry[11] & ATTRIBUTE_DIRECTORY != 0;
    let first_cluster = u32::from(u16::from_le_bytes([entry[20], entry[21]])) << 16
        | u32::from(u16::from_le_bytes([entry[26], entry[27]]));
    Node {
        id,
        directory,
        size: if directory {
            0
        } else {
            u32::from_le_bytes([entry[28], entry[29], entry[30], entry[31]])
        },
        // A `..` entry names the root directory as cluster 0.
        first_cluster: if directory && first_cluster == 0 {
            layout.root_cluster
        } else {
            first_cluster
        },
    }
}

/// The long name being gathered from its parts, which come last part first,
/// just before the 8.3 entry they name.
struct LongName {
    units: [u16; MAX_LONG_PARTS * LONG_PART_UNITS],
    /// The parts of the name
    parts: usize,
    /// The part expected next; 0 once all have come
    next: usize,
    /// The checksum of the 8.3 name, which every part carries
    checksum: u8,
}

impl LongName {
    const fn new() -> Self {
        Self {
            units: [0; MAX_LONG_PARTS * LONG_PART_UNITS],
            parts: 0,
            next: 0,
            checksum: 0,
        }
    }

    const fn reset(&mut self) {
        self.parts = 0;
        self.next = 0;
    }

    /// Gather the long-name part `entry`; a part out of order drops the name.
    fn add(&mut self, entry: &[u8; ENTRY_BYTES]) {
        let part = usize::from(entry[0] & 0x1f);
        if entry[0] & LAST_LONG_PART != 0 {
            if part == 0 || part > MAX_LONG_PARTS {
                self.reset();
                return;
            }
            self.parts = part;
            self.checksum = entry[13];
        } else if self.parts == 0 || part != self.next || entry[13] != self.checksum {
            self.reset();
            return;
        }
        let units = (1..11)
            .step_by(2)
            .chain((14..26).step_by(2))
            .chain((28..32).step_by(2))
            .map(|at| u16::from_le_bytes([entry[at], entry[at + 1]]));
        let start = (part - 1) * LONG_PART_UNITS;
        for (slot, unit) in self.units[start..start + LONG_PART_UNITS]
            .iter_mut()
            .zip(units)
        {
            *slot = unit;
        }
        self.next = part - 1;
    }

    /// The long name of the 8.3 entry `entry`, if every part came and they
    /// carry its checksum; the gathering starts over either way.
    fn take(&mut self, entry: &[u8; ENTRY_BYTES]) -> Option<&[u16]> {
        let complete = self.parts > 0 && self.next == 0 && checksum(entry) == self.checksum;
        let parts = self.parts;
        self.reset();
        if !complete {
            return None;
        }
        let units = &self.units[..parts * LONG_PART_UNITS];
        // A name shorter than its parts ends in 0, then 0xffff padding.
        let length = units
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(units.len());
        Some(&units[..length])
    }
}

/// The checksum of the 8.3 name of `entry`, which its long-name parts carry.
fn checksum(entry: &[u8; ENTRY_BYTES]) -> u8 {
    entry[..11]
        .iter()
        .fold(0_u8, |sum, byte| sum.rotate_right(1).wrapping_add(*byte))
}

/// Write the long name `units` into `out` in UTF-8, an unpaired surrogate as
/// U+FFFD; how many bytes it took.
fn render_long(units: &[u16], out: &mut [u8; MAX_NAME_BYTES]) -> usize {
    let mut length = 0;
    for character in char::decode_utf16(units.iter().copied()) {
        let character = character.unwrap_or(char::REPLACEMENT_CHARACTER);
        let encoded = character.len_utf8();
        if length + encoded > out.len() {
            break;
        }
        character.encode_utf8(&mut out[length..]);
        length += encoded;
    }
    length
}

/// Write the 8.3 name of `entry` into `out` in UTF-8 (its bytes as Latin-1),
/// with a dot before a nonempty extension and in the case its flags say; how
/// many bytes it took.
fn render_short(entry: &[u8; ENTRY_BYTES], out: &mut [u8; MAX_NAME_BYTES]) -> usize {
    let mut length = 0;
    let mut push = |byte: u8, lower: bool| {
        let byte = if lower {
            byte.to_ascii_lowercase()
        } else {
            byte
        };
        length += char::from(byte).encode_utf8(&mut out[length..]).len();
    };
    let trimmed =
        |part: &[u8]| part.len() - part.iter().rev().take_while(|byte| **byte == b' ').count();
    let base = &entry[..8];
    for (index, byte) in base[..trimmed(base)].iter().enumerate() {
        let byte = if index == 0 && *byte == KANJI_E5 {
            DELETED
        } else {
            *byte
        };
        push(byte, entry[12] & LOWER_BASE != 0);
    }
    let extension = &entry[8..11];
    let extension = &extension[..trimmed(extension)];
    if !extension.is_empty() {
        push(b'.', false);
        for byte in extension {
            push(*byte, entry[12] & LOWER_EXTENSION != 0);
        }
    }
    length
}
