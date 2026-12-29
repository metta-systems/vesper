//! The boot archive (`doc/split.md`, decision 10): the components of an image,
//! decomposed by assembly into their loadable pages and fixed-layout records.
//!
//! Kickstart reads it in place, with no allocator: every record is a run of
//! little-endian integers at a fixed size, read field by field, and every
//! string is a range of one string area. [`Archive::open`] checks every
//! reference once, so the views it hands out read without failing.
//!
//! ```text
//! prefix | header | tables of records | strings | pages (each segment and
//!        ^ the payload                           resource page-aligned,
//!                                                padded to whole pages)
//! ```
//!
//! The prefix is the magic, the version, the payload's length with
//! [`COMPRESSED`] in its top bit, and the payload's seahash. A stored archive
//! (`boot.archive`) may hold its payload compressed, as one LZ4 block;
//! [`unpack`] writes it out as an archive [`Archive::open`] reads, whose
//! offsets, counted from the start of the prefix, are those of the
//! uncompressed archive.
//!
//! With the `alloc` feature, `write` builds an archive from owned
//! `ComponentEntry`s and `ResourceEntry`s, and `compressed` packs one.

#[cfg(feature = "alloc")]
pub use write::{
    ComponentEntry, ImportEntry, ResourceEntry, SegmentEntry, Settings, ThreadEntry, compressed,
    write,
};

/// The first bytes of an archive.
pub const MAGIC: [u8; 4] = *b"VARC";

/// The archive format version this crate writes and reads.
pub const VERSION: u16 = 1;

/// Bytes of a page: segment and resource data start on one.
pub const PAGE_BYTES: usize = 4096;

/// The tables of an archive, in header order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Table {
    Components,
    Segments,
    Imports,
    Providers,
    Links,
    Interfaces,
    Exports,
    Mappings,
    Threads,
    Names,
    Resources,
    Relocations,
    /// The compatible strings whose nodes are never handed out as device
    /// memory (`withhold`)
    Withheld,
    /// The roles of the image list's `tcb`, each with its components
    Tcb,
    Strings,
}

const TABLES: usize = 15;

/// Every table, in header order.
const ALL_TABLES: [Table; TABLES] = [
    Table::Components,
    Table::Segments,
    Table::Imports,
    Table::Providers,
    Table::Links,
    Table::Interfaces,
    Table::Exports,
    Table::Mappings,
    Table::Threads,
    Table::Names,
    Table::Resources,
    Table::Relocations,
    Table::Withheld,
    Table::Tcb,
    Table::Strings,
];

impl Table {
    /// Bytes of one record (one byte for the string area).
    const fn record_bytes(self) -> usize {
        match self {
            Self::Components => 128,
            Self::Segments => 40,
            Self::Imports => 72,
            Self::Providers
            | Self::Interfaces
            | Self::Exports
            | Self::Resources
            | Self::Relocations
            | Self::Tcb => 16,
            Self::Links => 12,
            Self::Mappings | Self::Threads => 24,
            Self::Names | Self::Withheld => 8,
            Self::Strings => 1,
        }
    }
}

/// Where the prefix holds the `u32` length of the payload, with [`COMPRESSED`]
/// in its top bit.
const PAYLOAD_FIELD: usize = 6;

/// Where the prefix holds the `u64` seahash of the uncompressed payload.
const CHECKSUM_FIELD: usize = 10;

/// Bytes of the prefix, which is never compressed: magic, version, the
/// payload field and the checksum. The payload starts after it.
pub const PREFIX_BYTES: usize = 18;

/// The payload field's bit of a payload stored as one LZ4 block, which fills
/// the rest of the stored archive.
pub const COMPRESSED: u32 = 1 << 31;

/// Where the header holds the `u16` index of the primary process
/// ([`NO_PRIMARY`] for none).
const PRIMARY_FIELD: usize = PREFIX_BYTES;

/// Where the header's `(offset, count)` pair of `u32` per table starts.
const TABLES_FIELD: usize = PRIMARY_FIELD + 2;

/// Bytes of the prefix and the header: the primary index, then the table
/// pairs.
const HEADER_BYTES: usize = TABLES_FIELD + TABLES * 8;

/// The primary index of an archive that names no primary process.
const NO_PRIMARY: u16 = u16::MAX;

/// The `tcb` role whose instance the loader binds as the root Scheduler's
/// dispatcher, rather than starting it.
pub const ROOT_DISPATCHER: &str = "root_dispatcher";

/// The `tcb` role whose instance Kickstart hands what it did not use itself,
/// to load the rest of the system (COMPONENTS-61).
pub const COMPONENT_LOADER: &str = "component_loader";

/// Why an archive cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// It does not start with [`MAGIC`]
    BadMagic,
    /// A format version this crate does not read
    UnknownVersion(u16),
    /// A table, string, range or page lies outside the archive or its table
    OutOfBounds,
    /// A string is not UTF-8
    NotUtf8,
    /// Page data that does not start on a page or is not whole pages
    Unaligned,
    /// A record holds a value no record of its kind may hold
    Malformed,
    /// Its payload is compressed: [`unpack`] it first
    Compressed,
    /// Its compressed payload does not decode to the length its prefix gives
    Undecodable,
    /// Its payload's seahash is not the one its prefix gives
    BadChecksum,
}

/// What kind of entry a component is in its image list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Loaded by the image's own code (test builders)
    Component,
    /// Loaded once per device tree node it serves
    Driver,
    /// Loaded once at boot, without a node
    Program,
    /// The kernel, copied by Kickstart into the kernel half
    Nucleus,
    /// A position-independent EL1 interrupt controller (`libirqchip`):
    /// `compatible` lists what it drives, export `IRQCHIP_OPS` is its
    /// operation table
    InterruptController,
    /// A position-independent EL2 start method (`libcpu-start`):
    /// `compatible` lists the `enable-method`s it implements, export
    /// `CPU_START_OPS` is its operation table
    StartMethod,
}

impl Kind {
    #[cfg(feature = "alloc")]
    const fn code(self) -> u8 {
        match self {
            Self::Component => 0,
            Self::Driver => 1,
            Self::Program => 2,
            Self::Nucleus => 3,
            Self::InterruptController => 4,
            Self::StartMethod => 5,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Component,
            1 => Self::Driver,
            2 => Self::Program,
            3 => Self::Nucleus,
            4 => Self::InterruptController,
            5 => Self::StartMethod,
            _ => return None,
        })
    }
}

/// What a driver or program instance receives beyond its node's registers
/// and interrupts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extra {
    Nothing,
    /// The `VideoCore` memory Untypeds (`video-memory #true`)
    VideoMemory,
    /// What a PCI host bridge driver needs (`pci-host #true`): its node's
    /// windows, the device memory behind them, its MSI controller and its
    /// resets (`libdevice_driver::PciHost`)
    PciHost,
}

// ─── Writing ─────────────────────────────────────────────────────────────

#[cfg(feature = "alloc")]
mod write {
    use {
        super::{
            ALL_TABLES, CHECKSUM_FIELD, COMPRESSED, Extra, HEADER_BYTES, Kind, MAGIC, NO_PRIMARY,
            PAGE_BYTES, PAYLOAD_FIELD, PREFIX_BYTES, TABLES, Table, VERSION, table_at, u32_at,
        },
        alloc::{string::String, vec::Vec},
    };

    /// A loadable segment: its pages and where they go.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SegmentEntry {
        pub name: String,
        pub virt_addr: u64,
        /// Bytes in memory; past `data` they are zero
        pub size: u64,
        pub alignment: u64,
        pub writable: bool,
        pub executable: bool,
        /// The file-backed bytes; empty for `.bss`
        pub data: Vec<u8>,
    }

    /// One imported function (as `libimage::Import`). Its providers hold no
    /// `Role`: assembly puts each role's bound providers in its place.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ImportEntry {
        pub interface: String,
        pub type_code: u64,
        pub function: u64,
        pub providers: Vec<crate::Provider>,
        pub data_bytes: u64,
        pub placement_slots: u64,
        pub has_channel: bool,
        pub channel_control_pages: u32,
        pub channel_pages: u64,
        pub node_badged: bool,
        pub lends: bool,
        pub export: String,
    }

    /// A further Thread a driver or program declares.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ThreadEntry {
        pub entry: u64,
        pub priority: u8,
        pub cores: u64,
    }

    /// The image list's settings of a driver or program.
    #[derive(Debug, Clone, PartialEq, Eq)]
    #[allow(
        clippy::struct_excessive_bools,
        reason = "each flag mirrors an independent image list key"
    )]
    pub struct Settings {
        pub nodes: Vec<String>,
        pub budget_ns: u64,
        pub memory_bits: u8,
        pub extra: Extra,
        pub layout: bool,
        pub device_tree: bool,
        /// The driver serves only nodes without children
        /// (`driver_leaf_nodes_only!` in its ELF)
        pub leaf_nodes_only: bool,
        /// The driver receives a device Frame for a kernel-owned page its
        /// node's registers share (`shares-kernel-page #true`)
        pub shares_kernel_page: bool,
        pub priority: u8,
        pub cores: u64,
        pub threads: Vec<ThreadEntry>,
    }

    /// A component, decomposed.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ComponentEntry {
        /// Its name in the image list
        pub name: String,
        pub kind: Kind,
        /// File-backed segments by address, then `.bss` if it has one
        pub segments: Vec<SegmentEntry>,
        pub entry: Option<u64>,
        pub fp_simd: bool,
        /// `(name, address)` of each export
        pub exports: Vec<(String, u64)>,
        /// `(name, type code)` of each exported interface
        pub interfaces: Vec<(String, u64)>,
        pub imports: Vec<ImportEntry>,
        /// `(resource name, virtual address)` of each resource it maps, in order
        pub mappings: Vec<(String, u64)>,
        /// The device tree strings it serves: a driver's `compatible`, what an
        /// interrupt controller drives, a start method's `enable-method`s
        pub compatible: Vec<String>,
        /// `(offset, addend)` of each `R_AARCH64_RELATIVE` relocation of a
        /// position-independent component
        pub relocations: Vec<(u64, u64)>,
        /// Its settings, for a driver or a program
        pub settings: Option<Settings>,
    }

    /// A data file components map read-only.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ResourceEntry {
        pub name: String,
        pub data: Vec<u8>,
    }

    /// Appends records and strings while the archive is built.
    #[derive(Default)]
    struct Writer {
        tables: [Vec<u8>; TABLES],
        pages: Vec<u8>,
    }

    impl Writer {
        fn table(&mut self, table: Table) -> &mut Vec<u8> {
            &mut self.tables[table as usize]
        }

        fn count(&self, table: Table) -> u32 {
            u32::try_from(self.tables[table as usize].len() / table.record_bytes())
                .unwrap_or(u32::MAX)
        }

        /// A string reference: offset and length in the string area.
        fn string(&mut self, text: &str) -> [u8; 8] {
            let offset = self.count(Table::Strings);
            self.table(Table::Strings)
                .extend_from_slice(text.as_bytes());
            pair(offset, length(text.len()))
        }

        /// Page data, padded to whole pages: its offset from the start of the
        /// page area (which begins on a page) and its padded length.
        fn pages(&mut self, data: &[u8]) -> [u8; 8] {
            let offset = length(self.pages.len());
            self.pages.extend_from_slice(data);
            self.pages
                .resize(self.pages.len().next_multiple_of(PAGE_BYTES), 0);
            pair(offset, length(data.len().next_multiple_of(PAGE_BYTES)))
        }

        fn push(&mut self, table: Table, record: &[u8]) {
            debug_assert_eq!(record.len(), table.record_bytes());
            self.table(table).extend_from_slice(record);
        }
    }

    fn length(value: usize) -> u32 {
        u32::try_from(value).unwrap_or_else(|_| panic!("the archive exceeds 4 GiB"))
    }

    fn pair(first: u32, second: u32) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&first.to_le_bytes());
        bytes[4..].copy_from_slice(&second.to_le_bytes());
        bytes
    }

    /// The archive holding `components`, `resources` and the `withheld`
    /// compatible strings, whose primary process is `components[primary]`
    /// and whose `tcb` holds each role of `tcb` with the components bound to
    /// it, in order.
    ///
    /// # Panics
    ///
    /// If it would exceed 4 GiB, a component maps a resource `resources` does
    /// not hold, or `primary` is not an index of `components`.
    pub fn write(
        components: &[ComponentEntry],
        resources: &[ResourceEntry],
        withheld: &[String],
        primary: Option<usize>,
        tcb: &[(String, Vec<String>)],
    ) -> Vec<u8> {
        let primary = primary.map_or(NO_PRIMARY, |index| {
            assert!(
                index < components.len(),
                "the primary process {index} is not one of the {} components",
                components.len()
            );
            u16::try_from(index)
                .ok()
                .filter(|index| *index != NO_PRIMARY)
                .expect("a primary process index fits 16 bits")
        });
        let mut writer = Writer::default();
        for compatible in withheld {
            let reference = writer.string(compatible);
            writer.push(Table::Withheld, &reference);
        }
        for (role, bound) in tcb {
            let first = writer.count(Table::Names);
            for component in bound {
                let reference = writer.string(component);
                writer.push(Table::Names, &reference);
            }
            let mut record = Vec::with_capacity(16);
            record.extend_from_slice(&writer.string(role));
            record.extend_from_slice(&pair(first, length(bound.len())));
            writer.push(Table::Tcb, &record);
        }
        for resource in resources {
            let name = writer.string(&resource.name);
            let pages = writer.pages(&resource.data);
            let mut record = Vec::with_capacity(16);
            record.extend_from_slice(&name);
            record.extend_from_slice(&pages);
            writer.push(Table::Resources, &record);
        }
        for component in components {
            write_component(&mut writer, component, resources);
        }

        // The prefix (its payload field and checksum filled in last), the header, tables,
        // strings, then the pages on a page boundary.
        let mut archive = Vec::new();
        archive.extend_from_slice(&MAGIC);
        archive.extend_from_slice(&VERSION.to_le_bytes());
        archive.resize(PREFIX_BYTES, 0);
        archive.extend_from_slice(&primary.to_le_bytes());
        let mut offset = HEADER_BYTES;
        for table in &writer.tables {
            offset += table.len();
        }
        let pages_start = offset.next_multiple_of(PAGE_BYTES);
        let mut offset = HEADER_BYTES;
        for table in ALL_TABLES {
            archive.extend_from_slice(&pair(length(offset), writer.count(table)));
            offset += writer.tables[table as usize].len();
        }
        for table in ALL_TABLES {
            archive.extend_from_slice(&writer.tables[table as usize]);
        }
        archive.resize(pages_start, 0);
        // Page offsets in records are relative to the page area; make them
        // relative to the archive.
        rebase_pages(&mut archive, pages_start);
        archive.extend_from_slice(&writer.pages);
        let payload = length(archive.len() - PREFIX_BYTES);
        assert!(
            payload & COMPRESSED == 0,
            "the archive's payload exceeds 2 GiB"
        );
        let checksum = seahash::hash(&archive[PREFIX_BYTES..]);
        archive[PAYLOAD_FIELD..CHECKSUM_FIELD].copy_from_slice(&payload.to_le_bytes());
        archive[CHECKSUM_FIELD..PREFIX_BYTES].copy_from_slice(&checksum.to_le_bytes());
        archive
    }

    /// The stored form of `archive` (one [`write`] made) whose payload is
    /// compressed into `block`, one LZ4 block: its prefix, marked
    /// [`COMPRESSED`], then the block. [`super::unpack`] makes `archive` of it.
    ///
    /// # Panics
    ///
    /// If `archive` is too short for a prefix or already compressed.
    pub fn compressed(archive: &[u8], block: &[u8]) -> Vec<u8> {
        let prefix = archive
            .get(..PREFIX_BYTES)
            .expect("an archive starts with its prefix");
        let payload = u32_at(prefix, PAYLOAD_FIELD);
        assert!(
            payload & COMPRESSED == 0,
            "the archive is compressed already"
        );
        let mut stored = prefix.to_vec();
        stored[PAYLOAD_FIELD..CHECKSUM_FIELD]
            .copy_from_slice(&(payload | COMPRESSED).to_le_bytes());
        stored.extend_from_slice(block);
        stored
    }

    /// Add `pages_start` to the page offsets of the segment and resource records.
    fn rebase_pages(archive: &mut [u8], pages_start: usize) {
        for (table, field) in [(Table::Segments, 24), (Table::Resources, 8)] {
            let (offset, count) = table_at(archive, table);
            for index in 0..count {
                let at = offset + index * table.record_bytes() + field;
                let length_at = at + 4;
                // Segments without file data (`.bss`) have no pages.
                if u32_at(archive, length_at) == 0 {
                    continue;
                }
                let rebased = u32_at(archive, at) + length(pages_start);
                archive[at..at + 4].copy_from_slice(&rebased.to_le_bytes());
            }
        }
    }

    fn write_component(
        writer: &mut Writer,
        component: &ComponentEntry,
        resources: &[ResourceEntry],
    ) {
        let name = writer.string(&component.name);

        let first_segment = writer.count(Table::Segments);
        for segment in &component.segments {
            let segment_name = writer.string(&segment.name);
            let pages = if segment.data.is_empty() {
                [0; 8]
            } else {
                writer.pages(&segment.data)
            };
            let mut record = Vec::with_capacity(40);
            record.extend_from_slice(&segment_name);
            record.extend_from_slice(&segment.virt_addr.to_le_bytes());
            record.extend_from_slice(&segment.size.to_le_bytes());
            record.extend_from_slice(&pages);
            record.extend_from_slice(
                &u32::try_from(segment.alignment)
                    .unwrap_or(u32::MAX)
                    .to_le_bytes(),
            );
            record.push(1 | u8::from(segment.writable) << 1 | u8::from(segment.executable) << 2);
            record.extend_from_slice(&[0; 3]);
            writer.push(Table::Segments, &record);
        }
        let segments = pair(first_segment, length(component.segments.len()));

        let first_import = writer.count(Table::Imports);
        for import in &component.imports {
            write_import(writer, import);
        }
        let imports = pair(first_import, length(component.imports.len()));

        let string_records = |writer: &mut Writer, table: Table, pairs: &[(String, u64)]| {
            let first = writer.count(table);
            for (text, value) in pairs {
                let mut record = Vec::with_capacity(16);
                record.extend_from_slice(&writer.string(text));
                record.extend_from_slice(&value.to_le_bytes());
                writer.push(table, &record);
            }
            pair(first, length(pairs.len()))
        };
        let interfaces = string_records(writer, Table::Interfaces, &component.interfaces);
        let exports = string_records(writer, Table::Exports, &component.exports);

        let first_mapping = writer.count(Table::Mappings);
        for (resource, virt_addr) in &component.mappings {
            let size = resources
                .iter()
                .find(|entry| entry.name == *resource)
                .unwrap_or_else(|| {
                    panic!("{} maps `{resource}`, which no resource is", component.name)
                })
                .data
                .len();
            let mut record = Vec::with_capacity(24);
            record.extend_from_slice(&writer.string(resource));
            record.extend_from_slice(&virt_addr.to_le_bytes());
            record.extend_from_slice(&(size as u64).to_le_bytes());
            writer.push(Table::Mappings, &record);
        }
        let mappings = pair(first_mapping, length(component.mappings.len()));

        let names = |writer: &mut Writer, list: &[String]| {
            let first = writer.count(Table::Names);
            for text in list {
                let reference = writer.string(text);
                writer.push(Table::Names, &reference);
            }
            pair(first, length(list.len()))
        };
        let compatible = names(writer, &component.compatible);

        let first_relocation = writer.count(Table::Relocations);
        for (offset, addend) in &component.relocations {
            let mut record = Vec::with_capacity(16);
            record.extend_from_slice(&offset.to_le_bytes());
            record.extend_from_slice(&addend.to_le_bytes());
            writer.push(Table::Relocations, &record);
        }
        let relocations = pair(first_relocation, length(component.relocations.len()));

        let (threads, nodes, settings) = match &component.settings {
            None => (
                pair(writer.count(Table::Threads), 0),
                pair(writer.count(Table::Names), 0),
                None,
            ),
            Some(settings) => {
                let first_thread = writer.count(Table::Threads);
                for thread in &settings.threads {
                    let mut record = Vec::with_capacity(24);
                    record.extend_from_slice(&thread.entry.to_le_bytes());
                    record.extend_from_slice(&u64::from(thread.priority).to_le_bytes());
                    record.extend_from_slice(&thread.cores.to_le_bytes());
                    writer.push(Table::Threads, &record);
                }
                let threads = pair(first_thread, length(settings.threads.len()));
                let nodes = names(writer, &settings.nodes);
                (threads, nodes, Some(settings))
            }
        };

        let mut flags = u32::from(component.entry.is_some()) | u32::from(component.fp_simd) << 1;
        let mut record = Vec::with_capacity(128);
        for range in [
            name, segments, imports, interfaces, exports, mappings, threads, compatible, nodes,
        ] {
            record.extend_from_slice(&range);
        }
        record.extend_from_slice(&component.entry.unwrap_or(0).to_le_bytes());
        let (budget_ns, cores, kind_extra) = settings.map_or((0, 0, [0; 4]), |settings| {
            flags |= u32::from(settings.layout) << 2
                | u32::from(settings.device_tree) << 3
                | u32::from(settings.leaf_nodes_only) << 5
                | u32::from(settings.shares_kernel_page) << 6;
            let extra = match settings.extra {
                Extra::Nothing => 0,
                Extra::VideoMemory => 1,
                Extra::PciHost => 2,
            };
            (
                settings.budget_ns,
                settings.cores,
                [0, extra, settings.priority, settings.memory_bits],
            )
        });
        record.extend_from_slice(&budget_ns.to_le_bytes());
        record.extend_from_slice(&cores.to_le_bytes());
        record.extend_from_slice(&flags.to_le_bytes());
        record.extend_from_slice(&[
            component.kind.code(),
            kind_extra[1],
            kind_extra[2],
            kind_extra[3],
        ]);
        record.extend_from_slice(&relocations);
        record.resize(128, 0);
        writer.push(Table::Components, &record);
    }

    fn write_import(writer: &mut Writer, import: &ImportEntry) {
        let interface = writer.string(&import.interface);
        let export = writer.string(&import.export);
        let first_provider = writer.count(Table::Providers);
        for provider in &import.providers {
            let mut record = Vec::with_capacity(16);
            match provider {
                crate::Provider::Device(links) => {
                    let first_link = writer.count(Table::Links);
                    for link in links {
                        let (kind, name) = match link {
                            crate::Link::Property(name) => (0_u32, name.as_str()),
                            crate::Link::Compatible(name) => (1, name.as_str()),
                            crate::Link::Parent => (2, ""),
                        };
                        let mut link_record = Vec::with_capacity(12);
                        link_record.extend_from_slice(&kind.to_le_bytes());
                        link_record.extend_from_slice(&writer.string(name));
                        writer.push(Table::Links, &link_record);
                    }
                    record.extend_from_slice(&0_u32.to_le_bytes());
                    record.extend_from_slice(&[0; 4]);
                    record.extend_from_slice(&pair(first_link, length(links.len())));
                }
                crate::Provider::Component(name) => {
                    record.extend_from_slice(&1_u32.to_le_bytes());
                    record.extend_from_slice(&[0; 4]);
                    record.extend_from_slice(&writer.string(name));
                }
                crate::Provider::Every(max) => {
                    record.extend_from_slice(&2_u32.to_le_bytes());
                    record.extend_from_slice(&[0; 4]);
                    record.extend_from_slice(&max.to_le_bytes());
                }
                crate::Provider::Role(name) => {
                    panic!("role `{name}` reached the archive: assembly binds roles before writing")
                }
                crate::Provider::Binding => {
                    panic!("`via binding` reached the archive: assembly binds it before writing")
                }
            }
            writer.push(Table::Providers, &record);
        }
        let mut record = Vec::with_capacity(72);
        record.extend_from_slice(&interface);
        record.extend_from_slice(&import.type_code.to_le_bytes());
        record.extend_from_slice(&import.function.to_le_bytes());
        record.extend_from_slice(&pair(first_provider, length(import.providers.len())));
        record.extend_from_slice(&import.data_bytes.to_le_bytes());
        record.extend_from_slice(&import.placement_slots.to_le_bytes());
        record.extend_from_slice(&import.channel_pages.to_le_bytes());
        record.extend_from_slice(&export);
        let flags = u32::from(import.node_badged)
            | u32::from(import.lends) << 1
            | u32::from(import.has_channel) << 2;
        record.extend_from_slice(&flags.to_le_bytes());
        record.extend_from_slice(&import.channel_control_pages.to_le_bytes());
        writer.push(Table::Imports, &record);
    }
}

// ─── Reading ─────────────────────────────────────────────────────────────

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .and_then(|field| field.try_into().ok())
        .map_or(0, u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    bytes
        .get(at..at + 8)
        .and_then(|field| field.try_into().ok())
        .map_or(0, u64::from_le_bytes)
}

/// `(byte offset, record count)` of `table` in the header of `archive`.
fn table_at(archive: &[u8], table: Table) -> (usize, usize) {
    let at = TABLES_FIELD + table as usize * 8;
    (
        u32_at(archive, at) as usize,
        u32_at(archive, at + 4) as usize,
    )
}

/// The payload field of the stored archive `stored`, after checking its magic
/// and version.
fn payload(stored: &[u8]) -> Result<u32, Error> {
    if stored.get(..4) != Some(&MAGIC[..]) {
        return Err(Error::BadMagic);
    }
    if stored.len() < PREFIX_BYTES {
        return Err(Error::OutOfBounds);
    }
    let version = stored
        .get(4..6)
        .and_then(|field| field.try_into().ok())
        .map_or(0, u16::from_le_bytes);
    if version != VERSION {
        return Err(Error::UnknownVersion(version));
    }
    Ok(u32_at(stored, PAYLOAD_FIELD))
}

/// The bytes [`unpack`] writes for the stored archive `stored`: its prefix
/// and its uncompressed payload.
///
/// # Errors
///
/// A prefix that does not read.
pub fn unpacked_bytes(stored: &[u8]) -> Result<usize, Error> {
    Ok(PREFIX_BYTES + (payload(stored)? & !COMPRESSED) as usize)
}

/// Write the stored archive `stored` into `into`, [`unpacked_bytes`] long,
/// as an archive [`Archive::open`] reads: its prefix without [`COMPRESSED`],
/// then its payload, decompressed if it is compressed, copied if not. Checks
/// the payload's seahash.
///
/// # Errors
///
/// A prefix that does not read, an `into` of another length
/// ([`Error::OutOfBounds`]), a compressed payload that does not decode to its
/// length, or a payload whose seahash is not its prefix's.
pub fn unpack(stored: &[u8], into: &mut [u8]) -> Result<(), Error> {
    let payload = payload(stored)?;
    if into.len() != unpacked_bytes(stored)? {
        return Err(Error::OutOfBounds);
    }
    let (prefix, unpacked) = into.split_at_mut(PREFIX_BYTES);
    prefix.copy_from_slice(&stored[..PREFIX_BYTES]);
    prefix[PAYLOAD_FIELD..CHECKSUM_FIELD].copy_from_slice(&(payload & !COMPRESSED).to_le_bytes());
    let source = &stored[PREFIX_BYTES..];
    if payload & COMPRESSED == 0 {
        unpacked.copy_from_slice(source.get(..unpacked.len()).ok_or(Error::OutOfBounds)?);
    } else if liblz4dec::decompress(source, unpacked) != Ok(unpacked.len()) {
        return Err(Error::Undecodable);
    }
    if seahash::hash(unpacked) != u64_at(stored, CHECKSUM_FIELD) {
        return Err(Error::BadChecksum);
    }
    Ok(())
}

/// A checked archive, read in place.
#[derive(Debug, Clone, Copy)]
pub struct Archive<'a> {
    bytes: &'a [u8],
}

impl<'a> Archive<'a> {
    /// Check `bytes` as an uncompressed archive: its prefix and header, that
    /// every table lies in it, and that every reference of every record is in
    /// bounds, every string UTF-8, all page data whole pages starting on a
    /// page, and every resource a component maps in the archive. It is read
    /// as long as its prefix says; `bytes` may go on past it (a linker's
    /// padding). The checksum is [`unpack`]'s to check.
    ///
    /// # Errors
    ///
    /// The first problem found.
    pub fn open(bytes: &'a [u8]) -> Result<Self, Error> {
        let payload = payload(bytes)?;
        if payload & COMPRESSED != 0 {
            return Err(Error::Compressed);
        }
        let bytes = bytes
            .get(..PREFIX_BYTES + payload as usize)
            .ok_or(Error::OutOfBounds)?;
        let archive = Self { bytes };
        archive.check_records()?;
        archive.check_page_data()?;
        Ok(archive)
    }

    /// The archive without its page data: the pages before the first
    /// segment's, for [`Self::open_records`].
    pub fn record_pages(&self) -> &'a [u8] {
        let end = ALL_TABLES
            .into_iter()
            .map(|table| {
                let (offset, count) = table_at(self.bytes, table);
                offset + count * table.record_bytes()
            })
            .max()
            .unwrap_or(HEADER_BYTES)
            .next_multiple_of(PAGE_BYTES);
        &self.bytes[..end.min(self.bytes.len())]
    }

    /// Check `bytes`, the [`Self::record_pages`] of an archive, as [`Self::open`]
    /// does. The segments and resources of what it gives are empty.
    ///
    /// # Errors
    ///
    /// The first problem found.
    pub fn open_records(bytes: &'a [u8]) -> Result<Self, Error> {
        if payload(bytes)? & COMPRESSED != 0 {
            return Err(Error::Compressed);
        }
        let archive = Self { bytes };
        archive.check_records()?;
        Ok(archive)
    }

    /// The record `index` of `table`.
    fn record(&self, table: Table, index: usize) -> &'a [u8] {
        let (offset, _) = table_at(self.bytes, table);
        let start = offset + index * table.record_bytes();
        self.bytes
            .get(start..start + table.record_bytes())
            .unwrap_or_default()
    }

    fn count(&self, table: Table) -> usize {
        table_at(self.bytes, table).1
    }

    /// The string a reference at `at` of `record` names.
    fn string(&self, record: &[u8], at: usize) -> &'a str {
        let (strings, _) = table_at(self.bytes, Table::Strings);
        let start = strings + u32_at(record, at) as usize;
        let end = start + u32_at(record, at + 4) as usize;
        self.bytes
            .get(start..end)
            .and_then(|text| core::str::from_utf8(text).ok())
            .unwrap_or_default()
    }

    /// The `(first, count)` range at `at` of `record`.
    fn range(record: &[u8], at: usize) -> (usize, usize) {
        (u32_at(record, at) as usize, u32_at(record, at + 4) as usize)
    }

    /// The page data `(offset, length)` at `at` of `record` names.
    fn pages(&self, record: &[u8], at: usize) -> &'a [u8] {
        let (offset, length) = Self::range(record, at);
        self.bytes.get(offset..offset + length).unwrap_or_default()
    }

    fn check_string(&self, record: &[u8], at: usize) -> Result<(), Error> {
        let (strings, size) = table_at(self.bytes, Table::Strings);
        let (offset, length) = Self::range(record, at);
        if offset.checked_add(length).is_none_or(|end| end > size) {
            return Err(Error::OutOfBounds);
        }
        core::str::from_utf8(&self.bytes[strings + offset..strings + offset + length])
            .map(|_| ())
            .map_err(|_utf8| Error::NotUtf8)
    }

    fn check_range(&self, record: &[u8], at: usize, table: Table) -> Result<(), Error> {
        let (first, count) = Self::range(record, at);
        if first
            .checked_add(count)
            .is_none_or(|end| end > self.count(table))
        {
            return Err(Error::OutOfBounds);
        }
        Ok(())
    }

    fn check_pages(&self, record: &[u8], at: usize) -> Result<(), Error> {
        let (offset, length) = Self::range(record, at);
        if length == 0 {
            return Ok(());
        }
        if offset
            .checked_add(length)
            .is_none_or(|end| end > self.bytes.len())
        {
            return Err(Error::OutOfBounds);
        }
        if !offset.is_multiple_of(PAGE_BYTES) || !length.is_multiple_of(PAGE_BYTES) {
            return Err(Error::Unaligned);
        }
        Ok(())
    }

    /// Check every record's references.
    /// Check the page data the records name, and that every resource a
    /// component maps is in the archive.
    fn check_page_data(&self) -> Result<(), Error> {
        for index in 0..self.count(Table::Segments) {
            self.check_pages(self.record(Table::Segments, index), 24)?;
        }
        for index in 0..self.count(Table::Resources) {
            self.check_pages(self.record(Table::Resources, index), 8)?;
        }
        for index in 0..self.count(Table::Mappings) {
            let record = self.record(Table::Mappings, index);
            let name = self.string(record, 0);
            let pages = self.resource(name).ok_or(Error::Malformed)?;
            if u64_at(record, 16) > pages.len() as u64 {
                return Err(Error::Malformed);
            }
        }
        Ok(())
    }

    /// Check the header, the tables and every reference between them.
    fn check_records(&self) -> Result<(), Error> {
        if self.bytes.len() < HEADER_BYTES {
            return Err(Error::OutOfBounds);
        }
        for table in ALL_TABLES {
            let (offset, count) = table_at(self.bytes, table);
            let end = count
                .checked_mul(table.record_bytes())
                .and_then(|size| size.checked_add(offset))
                .ok_or(Error::OutOfBounds)?;
            if end > self.bytes.len() {
                return Err(Error::OutOfBounds);
            }
        }
        let primary = self.primary_index();
        if primary != NO_PRIMARY && usize::from(primary) >= self.count(Table::Components) {
            return Err(Error::Malformed);
        }
        for index in 0..self.count(Table::Components) {
            let record = self.record(Table::Components, index);
            self.check_string(record, 0)?;
            for (at, table) in [
                (8, Table::Segments),
                (16, Table::Imports),
                (24, Table::Interfaces),
                (32, Table::Exports),
                (40, Table::Mappings),
                (48, Table::Threads),
                (56, Table::Names),
                (64, Table::Names),
                (104, Table::Relocations),
            ] {
                self.check_range(record, at, table)?;
            }
            let Some(&[kind, extra]) = record.get(100..102) else {
                return Err(Error::OutOfBounds);
            };
            if Kind::from_code(kind).is_none() || extra > 2 {
                return Err(Error::Malformed);
            }
        }
        for index in 0..self.count(Table::Segments) {
            let record = self.record(Table::Segments, index);
            self.check_string(record, 0)?;
        }
        for index in 0..self.count(Table::Imports) {
            let record = self.record(Table::Imports, index);
            self.check_string(record, 0)?;
            self.check_range(record, 24, Table::Providers)?;
            self.check_string(record, 56)?;
        }
        for index in 0..self.count(Table::Providers) {
            let record = self.record(Table::Providers, index);
            match u32_at(record, 0) {
                0 => self.check_range(record, 8, Table::Links)?,
                1 => self.check_string(record, 8)?,
                2 => {}
                _ => return Err(Error::Malformed),
            }
        }
        for index in 0..self.count(Table::Links) {
            let record = self.record(Table::Links, index);
            if u32_at(record, 0) > 2 {
                return Err(Error::Malformed);
            }
            self.check_string(record, 4)?;
        }
        for table in [
            Table::Interfaces,
            Table::Exports,
            Table::Mappings,
            Table::Names,
            Table::Withheld,
        ] {
            for index in 0..self.count(table) {
                self.check_string(self.record(table, index), 0)?;
            }
        }
        for index in 0..self.count(Table::Resources) {
            let record = self.record(Table::Resources, index);
            self.check_string(record, 0)?;
        }
        for index in 0..self.count(Table::Tcb) {
            let record = self.record(Table::Tcb, index);
            self.check_string(record, 0)?;
            self.check_range(record, 8, Table::Names)?;
        }
        Ok(())
    }

    /// Every component, in image list order.
    pub fn components(&self) -> impl Iterator<Item = Component<'a>> + Clone + use<'a> {
        let archive = *self;
        (0..self.count(Table::Components)).map(move |index| Component {
            archive,
            record: archive.record(Table::Components, index),
        })
    }

    /// What Kickstart loads at boot, in image list order: the drivers, then
    /// the programs (which load without a device tree node).
    pub fn drivers(&self) -> impl Iterator<Item = Component<'a>> + Clone + use<'a> {
        let drivers = self
            .components()
            .filter(|component| component.kind() == Kind::Driver);
        let programs = self
            .components()
            .filter(|component| component.kind() == Kind::Program);
        drivers.chain(programs)
    }

    /// The component the image list names `name`.
    pub fn component(&self, name: &str) -> Option<Component<'a>> {
        self.components().find(|component| component.name() == name)
    }

    /// The process the image list names `primary`, started first.
    pub fn primary(&self) -> Option<Component<'a>> {
        let index = self.primary_index();
        (index != NO_PRIMARY).then(|| Component {
            archive: *self,
            record: self.record(Table::Components, usize::from(index)),
        })
    }

    /// The header's primary index, [`NO_PRIMARY`] for none.
    fn primary_index(&self) -> u16 {
        self.bytes
            .get(PRIMARY_FIELD..PRIMARY_FIELD + 2)
            .and_then(|field| field.try_into().ok())
            .map_or(NO_PRIMARY, u16::from_le_bytes)
    }

    /// The compatible strings whose nodes are never handed out as device
    /// memory, even when no component drives them.
    pub fn withheld(&self) -> impl Iterator<Item = &'a str> + Clone + use<'a> {
        let archive = *self;
        (0..self.count(Table::Withheld))
            .map(move |index| archive.string(archive.record(Table::Withheld, index), 0))
    }

    /// The roles of the image list's `tcb`, which some loaded instance must
    /// fill.
    pub fn tcb(&self) -> impl Iterator<Item = TcbRole<'a>> + Clone + use<'a> {
        let archive = *self;
        (0..self.count(Table::Tcb)).map(move |index| TcbRole {
            archive,
            record: archive.record(Table::Tcb, index),
        })
    }

    /// The pages of the resource `name`, padded to whole pages.
    pub fn resource(&self, name: &str) -> Option<&'a [u8]> {
        (0..self.count(Table::Resources))
            .map(|index| self.record(Table::Resources, index))
            .find(|record| self.string(record, 0) == name)
            .map(|record| self.pages(record, 8))
    }

    /// The records of `table` in the range at `at` of `record`.
    fn records(
        &self,
        record: &[u8],
        at: usize,
        table: Table,
    ) -> impl Iterator<Item = &'a [u8]> + Clone + use<'a> {
        let archive = *self;
        let (first, count) = Self::range(record, at);
        (first..first + count).map(move |index| archive.record(table, index))
    }
}

/// A role of an archive's `tcb`.
#[derive(Debug, Clone, Copy)]
pub struct TcbRole<'a> {
    archive: Archive<'a>,
    record: &'a [u8],
}

impl<'a> TcbRole<'a> {
    pub fn name(&self) -> &'a str {
        self.archive.string(self.record, 0)
    }

    /// The components the image list binds it to, in order.
    pub fn components(&self) -> impl Iterator<Item = &'a str> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 8, Table::Names)
            .map(move |record| archive.string(record, 0))
    }
}

/// A component of an archive.
#[derive(Debug, Clone, Copy)]
pub struct Component<'a> {
    archive: Archive<'a>,
    record: &'a [u8],
}

/// A loadable segment of a component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment<'a> {
    pub name: &'a str,
    pub virt_addr: u64,
    /// Bytes in memory; past `data` they are zero
    pub size: u64,
    pub alignment: u64,
    pub writable: bool,
    pub executable: bool,
    /// The file-backed bytes, page-aligned in the archive and padded to whole
    /// pages; empty for `.bss`
    pub data: &'a [u8],
}

/// A resource a component maps read-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping<'a> {
    /// The resource's name
    pub name: &'a str,
    pub virt_addr: u64,
    /// The resource's bytes; `data` is padded to whole pages past them
    pub size: u64,
    /// The resource's pages, page-aligned in the archive
    pub data: &'a [u8],
}

/// One `R_AARCH64_RELATIVE` relocation of a position-independent component,
/// relative to its link address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relocation {
    pub offset: u64,
    pub addend: u64,
}

/// A further Thread a driver or program declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thread {
    pub entry: u64,
    pub priority: u8,
    /// The cores it may run on, as a `CoreSet` mask
    pub cores: u64,
}

/// One step of the chain leading from a client's node to the instance it
/// calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link<'a> {
    /// The node the current node's property of this name holds the phandle of
    Property(&'a str),
    /// The one enabled node with this `compatible` string; only a chain's
    /// first step
    Compatible(&'a str),
    /// The current node's parent: the bus a device on a non-memory-mapped
    /// bus (SPI, I2C) sits on
    Parent,
}

/// How an import finds the instance it calls.
#[derive(Debug, Clone, Copy)]
pub enum Provider<'a> {
    /// The device tree chain from the client's node to the exporting node
    Device(Links<'a>),
    /// The image list component of this name; the one loaded instance of it
    /// that exports the interface is the exporter
    Component(&'a str),
    /// Every loaded instance that exports the interface, in load order, at
    /// most this many: the function is linked once to each (`via every`), and
    /// this is the import's only provider
    Every(u64),
}

/// The steps of a device tree chain.
#[derive(Debug, Clone, Copy)]
pub struct Links<'a> {
    archive: Archive<'a>,
    first: usize,
    count: usize,
}

impl<'a> Links<'a> {
    pub fn iter(&self) -> impl Iterator<Item = Link<'a>> + Clone + use<'a> {
        let archive = self.archive;
        (self.first..self.first + self.count).map(move |index| {
            let record = archive.record(Table::Links, index);
            match u32_at(record, 0) {
                0 => Link::Property(archive.string(record, 4)),
                1 => Link::Compatible(archive.string(record, 4)),
                _ => Link::Parent,
            }
        })
    }

    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// One function of another component's interface that a component calls,
/// declared in its `interfaces/imports.if`.
#[derive(Debug, Clone, Copy)]
pub struct Import<'a> {
    archive: Archive<'a>,
    record: &'a [u8],
}

impl<'a> Import<'a> {
    pub fn interface(&self) -> &'a str {
        self.archive.string(self.record, 0)
    }
    pub fn type_code(&self) -> u64 {
        u64_at(self.record, 8)
    }
    /// The function's declaration index in the interface.
    pub fn function(&self) -> u64 {
        u64_at(self.record, 16)
    }
    /// How the exporting instance is found, in the order tried: the first
    /// that finds a loaded instance exporting the interface names it.
    pub fn providers(&self) -> impl Iterator<Item = Provider<'a>> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 24, Table::Providers)
            .map(move |record| match u32_at(record, 0) {
                0 => {
                    let (first, count) = Archive::range(record, 8);
                    Provider::Device(Links {
                        archive,
                        first,
                        count,
                    })
                }
                1 => Provider::Component(archive.string(record, 8)),
                _ => Provider::Every(u64_at(record, 8)),
            })
    }
    /// Bytes of the data area the interface shares between a client and its
    /// exporter (zero: none).
    pub fn data_bytes(&self) -> u64 {
        u64_at(self.record, 32)
    }
    /// Slots of the exporter's table reserved for each client's lent keys
    /// (zero: none).
    pub fn placement_slots(&self) -> u64 {
        u64_at(self.record, 40)
    }
    /// Data pages of the io-channel the interface shares between a client
    /// and its exporter, after its control pages (zero: none).
    pub fn channel_pages(&self) -> u64 {
        u64_at(self.record, 48)
    }
    /// Pages of the io-channel's queues, before its data pages (zero: none).
    pub fn channel_control_pages(&self) -> u64 {
        u64::from(u32_at(self.record, 68))
    }
    /// The interface declares an io-channel, which may have no pages
    /// (COMPONENTS-57): it still has its completion `EventCount`.
    pub fn has_channel(&self) -> bool {
        u32_at(self.record, 64) & 4 != 0
    }
    /// The exporter's export name for the function.
    pub fn export(&self) -> &'a str {
        self.archive.string(self.record, 56)
    }
    /// The interface says `badged by node;`: the client's key is badged with
    /// its device tree node (`libdevice_driver::NodeBadge`).
    pub fn node_badged(&self) -> bool {
        u32_at(self.record, 64) & 1 != 0
    }
    /// The function lends a key through `Invocation.CallWithKey`: its
    /// Invocation is created with the client's placement window.
    pub fn lends(&self) -> bool {
        u32_at(self.record, 64) & 2 != 0
    }
}

impl<'a> Component<'a> {
    pub fn name(&self) -> &'a str {
        self.archive.string(self.record, 0)
    }

    pub fn kind(&self) -> Kind {
        Kind::from_code(self.record[100]).unwrap_or(Kind::Component)
    }

    /// The `R_AARCH64_RELATIVE` relocations of a position-independent
    /// component: at load, the word at `offset` becomes the load address
    /// plus `addend`.
    pub fn relocations(&self) -> impl Iterator<Item = Relocation> + Clone + use<'a> {
        self.archive
            .records(self.record, 104, Table::Relocations)
            .map(|record| Relocation {
                offset: u64_at(record, 0),
                addend: u64_at(record, 8),
            })
    }

    fn flag(&self, bit: u32) -> bool {
        u32_at(self.record, 96) & (1 << bit) != 0
    }

    /// Its segments: the file-backed ones by address, then `.bss`.
    pub fn segments(&self) -> impl Iterator<Item = Segment<'a>> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 8, Table::Segments)
            .map(move |record| {
                let permissions = record[36];
                Segment {
                    name: archive.string(record, 0),
                    virt_addr: u64_at(record, 8),
                    size: u64_at(record, 16),
                    alignment: u64::from(u32_at(record, 32)),
                    writable: permissions & 2 != 0,
                    executable: permissions & 4 != 0,
                    data: archive.pages(record, 24),
                }
            })
    }

    pub fn imports(&self) -> impl Iterator<Item = Import<'a>> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 16, Table::Imports)
            .map(move |record| Import { archive, record })
    }

    /// `(name, type code)` of each interface it exports.
    pub fn interfaces(&self) -> impl Iterator<Item = (&'a str, u64)> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 24, Table::Interfaces)
            .map(move |record| (archive.string(record, 0), u64_at(record, 8)))
    }

    /// `(name, address)` of each export.
    pub fn exports(&self) -> impl Iterator<Item = (&'a str, u64)> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 32, Table::Exports)
            .map(move |record| (archive.string(record, 0), u64_at(record, 8)))
    }

    /// The address of the export called `name`.
    pub fn export(&self, name: &str) -> Option<u64> {
        self.exports()
            .find(|(export, _)| *export == name)
            .map(|(_, address)| address)
    }

    /// Whether it exports `interface` at version `type_code`.
    pub fn exports_interface(&self, interface: &str, type_code: u64) -> bool {
        self.interfaces()
            .any(|(name, code)| name == interface && code == type_code)
    }

    /// Whether it serves the device tree `compatible` string.
    pub fn serves(&self, compatible: &str) -> bool {
        self.compatible().any(|entry| entry == compatible)
    }

    /// The resources it maps, in image list order (its `DriverInit` order).
    pub fn mappings(&self) -> impl Iterator<Item = Mapping<'a>> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 40, Table::Mappings)
            .map(move |record| {
                let name = archive.string(record, 0);
                Mapping {
                    name,
                    virt_addr: u64_at(record, 8),
                    size: u64_at(record, 16),
                    data: archive.resource(name).unwrap_or_default(),
                }
            })
    }

    /// The further Threads it declares.
    pub fn threads(&self) -> impl Iterator<Item = Thread> + Clone + use<'a> {
        self.archive
            .records(self.record, 48, Table::Threads)
            .map(|record| Thread {
                entry: u64_at(record, 0),
                priority: u8::try_from(u64_at(record, 8)).unwrap_or(u8::MAX),
                cores: u64_at(record, 16),
            })
    }

    /// The device tree `compatible` strings it serves.
    pub fn compatible(&self) -> impl Iterator<Item = &'a str> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 56, Table::Names)
            .map(move |record| archive.string(record, 0))
    }

    /// The device tree node paths it serves besides.
    pub fn nodes(&self) -> impl Iterator<Item = &'a str> + Clone + use<'a> {
        let archive = self.archive;
        archive
            .records(self.record, 64, Table::Names)
            .map(move |record| archive.string(record, 0))
    }

    /// The address of its entry symbol, if it has one; a passive component
    /// only exports procedures.
    pub fn entry(&self) -> Option<u64> {
        self.flag(0).then(|| u64_at(self.record, 72))
    }
    /// Whether it uses FP/SIMD: image-build found FP/SIMD instructions in it
    /// and it is built for the hard-float target. Its `AddressSpace` is
    /// created with the FP/SIMD flag.
    pub fn fp_simd(&self) -> bool {
        self.flag(1)
    }
    /// The budget each instance's Time receives.
    pub fn budget_ns(&self) -> u64 {
        u64_at(self.record, 80)
    }
    /// The cores the Thread at its entry may run on, as a
    /// `libdevice_driver::CoreSet` mask (0: any).
    pub fn cores(&self) -> u64 {
        u64_at(self.record, 88)
    }
    /// Whether the instance may arrange the compositor's outputs
    /// (`layout #true`): its `compositor_v1` keys carry
    /// `libdevice_driver::LAYOUT_BADGE`.
    pub fn layout(&self) -> bool {
        self.flag(2)
    }
    /// Whether the instance gets a read-only copy of the device tree at
    /// `libdevice_driver::DEVICE_TREE_VA` and the path of its node
    /// (`device-tree #true`).
    pub fn device_tree(&self) -> bool {
        self.flag(3)
    }
    /// Whether the driver serves only nodes without children
    /// (`driver_leaf_nodes_only!`): Kickstart leaves a matching node with a
    /// device on it undriven.
    pub fn leaf_nodes_only(&self) -> bool {
        self.flag(5)
    }
    /// Whether the driver receives a device Frame for a kernel-owned page
    /// its node's registers share (`shares-kernel-page #true`).
    pub fn shares_kernel_page(&self) -> bool {
        self.flag(6)
    }
    pub fn extra(&self) -> Extra {
        match self.record[101] {
            1 => Extra::VideoMemory,
            2 => Extra::PciHost,
            _ => Extra::Nothing,
        }
    }
    /// The priority level the root dispatcher gives the Thread at its entry
    /// (`libdevice_driver::Priority`).
    pub fn priority(&self) -> u8 {
        self.record[102]
    }
    /// The size exponent of each instance's RAM Untyped.
    pub fn memory_bits(&self) -> u8 {
        self.record[103]
    }
}

#[cfg(test)]
#[cfg(feature = "alloc")]
mod tests {
    use {
        super::{
            Archive, ComponentEntry, Error, Extra, ImportEntry, Kind, Link, Mapping, PAGE_BYTES,
            PREFIX_BYTES, PRIMARY_FIELD, Provider, ROOT_DISPATCHER, Relocation, ResourceEntry,
            SegmentEntry, Settings, TABLES_FIELD, Table, Thread, ThreadEntry, compressed, u32_at,
            unpack, unpacked_bytes, write,
        },
        alloc::{borrow::ToOwned, vec::Vec},
    };

    fn sample() -> (Vec<ComponentEntry>, Vec<ResourceEntry>) {
        let text = SegmentEntry {
            name: ".text".to_owned(),
            virt_addr: 0x40_0000,
            size: 5000,
            alignment: 4096,
            writable: false,
            executable: true,
            data: alloc::vec![0xd5; 5000],
        };
        let bss = SegmentEntry {
            name: ".bss".to_owned(),
            virt_addr: 0x40_3000,
            size: 64,
            alignment: 4096,
            writable: true,
            executable: false,
            data: Vec::new(),
        };
        let driver = ComponentEntry {
            name: "sd".to_owned(),
            kind: Kind::Driver,
            segments: alloc::vec![text, bss],
            entry: Some(0x40_0010),
            fp_simd: true,
            exports: alloc::vec![("block_v1_blocks".to_owned(), 0x40_0100)],
            interfaces: alloc::vec![("block_v1".to_owned(), 7)],
            imports: alloc::vec![ImportEntry {
                interface: "mailbox_v1".to_owned(),
                type_code: 9,
                function: 2,
                providers: alloc::vec![
                    crate::Provider::Device(alloc::vec![
                        crate::Link::Compatible("raspberrypi,bcm2835-firmware".to_owned()),
                        crate::Link::Property("mboxes".to_owned()),
                        crate::Link::Parent,
                    ]),
                    crate::Provider::Component("mailbox".to_owned()),
                    crate::Provider::Every(3),
                ],
                data_bytes: 4096,
                placement_slots: 2,
                has_channel: true,
                channel_control_pages: 2,
                channel_pages: 1,
                node_badged: false,
                lends: true,
                export: "mailbox_v1_property".to_owned(),
            }],
            mappings: alloc::vec![("font".to_owned(), 0x3c00_0000)],
            compatible: alloc::vec!["brcm,bcm2835-sdhci".to_owned()],
            relocations: Vec::new(),
            settings: Some(Settings {
                nodes: alloc::vec!["/soc/sd".to_owned()],
                budget_ns: 1_000_000,
                memory_bits: 17,
                extra: Extra::PciHost,
                layout: false,
                device_tree: true,
                leaf_nodes_only: true,
                shares_kernel_page: false,
                priority: 2,
                cores: 0b10,
                threads: alloc::vec![ThreadEntry {
                    entry: 0x40_0200,
                    priority: 1,
                    cores: 0b100,
                }],
            }),
        };
        let passive = ComponentEntry {
            name: "worker".to_owned(),
            kind: Kind::Component,
            segments: Vec::new(),
            entry: None,
            fp_simd: false,
            exports: Vec::new(),
            interfaces: Vec::new(),
            imports: Vec::new(),
            mappings: Vec::new(),
            compatible: Vec::new(),
            relocations: Vec::new(),
            settings: None,
        };
        let controller = ComponentEntry {
            name: "gicv2".to_owned(),
            kind: Kind::InterruptController,
            segments: Vec::new(),
            entry: None,
            fp_simd: false,
            exports: alloc::vec![("IRQCHIP_OPS".to_owned(), 0x1040)],
            interfaces: Vec::new(),
            imports: Vec::new(),
            mappings: Vec::new(),
            compatible: alloc::vec!["arm,gic-400".to_owned(), "arm,cortex-a15-gic".to_owned()],
            relocations: alloc::vec![(0x2000, 0x10), (0x2008, 0x1040)],
            settings: None,
        };
        let font = ResourceEntry {
            name: "font".to_owned(),
            data: alloc::vec![7; 100],
        };
        (alloc::vec![driver, passive, controller], alloc::vec![font])
    }

    /// Everything written reads back, page data on pages.
    #[test]
    fn an_archive_reads_back_as_written() {
        let (components, resources) = sample();
        let bytes = write(
            &components,
            &resources,
            &["brcm,bcm2836-l1-intc".to_owned()],
            Some(1),
            &[(
                ROOT_DISPATCHER.to_owned(),
                alloc::vec!["worker".to_owned(), "spare".to_owned()],
            )],
        );
        let archive = Archive::open(&bytes).unwrap();
        assert!(archive.withheld().eq(["brcm,bcm2836-l1-intc"]));
        let [role] = archive.tcb().collect::<Vec<_>>()[..] else {
            panic!("one tcb role");
        };
        assert_eq!(role.name(), ROOT_DISPATCHER);
        assert!(role.components().eq(["worker", "spare"]));
        assert_eq!(
            archive.primary().map(|primary| primary.name()),
            Some("worker")
        );
        let names: Vec<_> = archive
            .components()
            .map(|component| component.name())
            .collect();
        assert_eq!(names, ["sd", "worker", "gicv2"]);
        let loaded: Vec<_> = archive.drivers().map(|driver| driver.name()).collect();
        assert_eq!(loaded, ["sd"], "Kickstart's own components are not drivers");

        let sd = archive.component("sd").unwrap();
        assert_eq!(sd.kind(), Kind::Driver);
        assert_eq!(sd.entry(), Some(0x40_0010));
        assert!(sd.fp_simd() && sd.device_tree() && sd.leaf_nodes_only());
        assert!(!sd.layout() && !sd.shares_kernel_page());
        assert_eq!(sd.extra(), Extra::PciHost);
        assert_eq!((sd.priority(), sd.memory_bits()), (2, 17));
        assert_eq!((sd.budget_ns(), sd.cores()), (1_000_000, 0b10));
        let segments: Vec<_> = sd.segments().collect();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].name, ".text");
        // Padded to whole pages with zeroes.
        assert_eq!(segments[0].data.len(), 2 * PAGE_BYTES);
        assert_eq!(segments[0].data[..5000], [0xd5; 5000][..]);
        assert!(segments[0].data[5000..].iter().all(|byte| *byte == 0));
        assert!(segments[0].executable && !segments[0].writable);
        let base = bytes.as_ptr() as usize;
        assert_eq!((segments[0].data.as_ptr() as usize - base) % PAGE_BYTES, 0);
        assert!(segments[1].data.is_empty() && segments[1].writable);
        assert_eq!(
            sd.exports().collect::<Vec<_>>(),
            [("block_v1_blocks", 0x40_0100)]
        );
        assert_eq!(sd.interfaces().collect::<Vec<_>>(), [("block_v1", 7)]);
        let font = archive.resource("font").unwrap();
        assert_eq!(
            sd.mappings().collect::<Vec<_>>(),
            [Mapping {
                name: "font",
                virt_addr: 0x3c00_0000,
                size: 100,
                data: font,
            }]
        );
        assert_eq!(
            sd.threads().collect::<Vec<_>>(),
            [Thread {
                entry: 0x40_0200,
                priority: 1,
                cores: 0b100,
            }]
        );
        assert_eq!(sd.compatible().collect::<Vec<_>>(), ["brcm,bcm2835-sdhci"]);
        assert_eq!(sd.nodes().collect::<Vec<_>>(), ["/soc/sd"]);

        let [import] = sd.imports().collect::<Vec<_>>()[..] else {
            panic!("one import");
        };
        assert_eq!(
            (import.interface(), import.type_code(), import.function()),
            ("mailbox_v1", 9, 2)
        );
        assert_eq!(import.export(), "mailbox_v1_property");
        assert_eq!(
            (
                import.data_bytes(),
                import.placement_slots(),
                import.channel_control_pages(),
                import.channel_pages()
            ),
            (4096, 2, 2, 1)
        );
        assert!(import.lends() && import.has_channel() && !import.node_badged());
        let providers: Vec<_> = import.providers().collect();
        let Provider::Device(links) = providers[0] else {
            panic!("a device chain first");
        };
        assert_eq!(
            links.iter().collect::<Vec<_>>(),
            [
                Link::Compatible("raspberrypi,bcm2835-firmware"),
                Link::Property("mboxes"),
                Link::Parent
            ]
        );
        assert!(matches!(providers[1], Provider::Component("mailbox")));
        assert!(matches!(providers[2], Provider::Every(3)));

        let worker = archive.component("worker").unwrap();
        assert_eq!(worker.kind(), Kind::Component);
        assert_eq!(worker.entry(), None);
        assert_eq!(worker.segments().count(), 0);
        assert_eq!(worker.relocations().count(), 0);

        let controller = archive.component("gicv2").unwrap();
        assert_eq!(controller.kind(), Kind::InterruptController);
        assert_eq!(
            controller.compatible().collect::<Vec<_>>(),
            ["arm,gic-400", "arm,cortex-a15-gic"]
        );
        assert_eq!(controller.export("IRQCHIP_OPS"), Some(0x1040));
        assert_eq!(
            controller.relocations().collect::<Vec<_>>(),
            [
                Relocation {
                    offset: 0x2000,
                    addend: 0x10
                },
                Relocation {
                    offset: 0x2008,
                    addend: 0x1040
                }
            ]
        );
        assert_eq!(font.len(), PAGE_BYTES);
        assert_eq!(font[..100], [7; 100][..]);
        assert_eq!((font.as_ptr() as usize - base) % PAGE_BYTES, 0);
        assert!(archive.component("none").is_none());
    }

    /// The records open without the page data, which starts right after them.
    #[test]
    fn records_open_without_their_pages() {
        let (components, resources) = sample();
        let bytes = write(&components, &resources, &[], Some(1), &[]);
        let archive = Archive::open(&bytes).unwrap();
        let pages = archive.record_pages();
        let first = archive.resource("font").unwrap();
        assert_eq!(pages.as_ptr_range().end, first.as_ptr());

        assert_eq!(Archive::open(pages).unwrap_err(), Error::OutOfBounds);
        let records = Archive::open_records(pages).unwrap();
        assert_eq!(records.primary().unwrap().name(), "worker");
        let sd = records.component("sd").unwrap();
        assert_eq!(sd.interfaces().collect::<Vec<_>>(), [("block_v1", 7)]);
        assert!(sd.segments().all(|segment| segment.data.is_empty()));
        assert_eq!(
            Archive::open_records(&pages[..100]).unwrap_err(),
            Error::OutOfBounds
        );
    }

    /// Damaged archives are refused at open, never read past their end.
    #[test]
    fn damaged_archives_are_refused() {
        let (components, resources) = sample();
        let bytes = write(&components, &resources, &[], None, &[]);
        assert!(Archive::open(&bytes).unwrap().primary().is_none());
        assert_eq!(Archive::open(&bytes).unwrap().tcb().count(), 0);
        // A primary process past the components.
        let mut beyond = bytes.clone();
        beyond[PRIMARY_FIELD..PRIMARY_FIELD + 2].copy_from_slice(&3_u16.to_le_bytes());
        assert_eq!(Archive::open(&beyond).unwrap_err(), Error::Malformed);
        let mut unmarked = bytes.clone();
        unmarked[0] = b'X';
        assert_eq!(Archive::open(&unmarked).unwrap_err(), Error::BadMagic);
        let mut newer = bytes.clone();
        newer[4] = 2;
        assert_eq!(Archive::open(&newer).unwrap_err(), Error::UnknownVersion(2));
        assert_eq!(
            Archive::open(&bytes[..bytes.len() - 1]).unwrap_err(),
            Error::OutOfBounds
        );
        // A mapping larger than its resource.
        let mut overreaching = bytes.clone();
        let mappings = u32_at(&overreaching, pair(Table::Mappings)) as usize;
        overreaching[mappings + 16..mappings + 24]
            .copy_from_slice(&(2 * PAGE_BYTES as u64).to_le_bytes());
        assert_eq!(Archive::open(&overreaching).unwrap_err(), Error::Malformed);
        // A component count larger than its table.
        let mut swollen = bytes.clone();
        let count = pair(Table::Components) + 4;
        swollen[count..count + 4].copy_from_slice(&1000_u32.to_le_bytes());
        assert_eq!(Archive::open(&swollen).unwrap_err(), Error::OutOfBounds);
        // A kind no component has.
        let mut unknown = bytes.clone();
        let components = u32_at(&unknown, pair(Table::Components)) as usize;
        unknown[components + 100] = 6;
        assert_eq!(Archive::open(&unknown).unwrap_err(), Error::Malformed);
        // A segment whose pages do not start on a page.
        let mut shifted = bytes;
        let segments = u32_at(&shifted, pair(Table::Segments)) as usize;
        let at = segments + 24;
        let offset = u32::from_le_bytes(shifted[at..at + 4].try_into().unwrap()) - 8;
        shifted[at..at + 4].copy_from_slice(&offset.to_le_bytes());
        assert_eq!(Archive::open(&shifted).unwrap_err(), Error::Unaligned);
    }

    /// Where the header's `(offset, count)` pair of `table` is.
    fn pair(table: Table) -> usize {
        TABLES_FIELD + table as usize * 8
    }

    /// `data` as one LZ4 block of literals only, as an encoder writes data it
    /// finds no match in.
    fn literal_block(data: &[u8]) -> Vec<u8> {
        let mut block = Vec::new();
        if data.len() < 15 {
            block.push(u8::try_from(data.len()).unwrap() << 4);
        } else {
            block.push(0xf0);
            let mut rest = data.len() - 15;
            while rest >= 255 {
                block.push(255);
                rest -= 255;
            }
            block.push(u8::try_from(rest).unwrap());
        }
        block.extend_from_slice(data);
        block
    }

    /// A stored archive unpacks to the archive it was made of, compressed or
    /// not; damaged ones are refused.
    #[test]
    fn a_stored_archive_unpacks_to_its_archive() {
        let (components, resources) = sample();
        let archive = write(&components, &resources, &[], Some(1), &[]);
        let stored = compressed(&archive, &literal_block(&archive[PREFIX_BYTES..]));
        assert_eq!(Archive::open(&stored).unwrap_err(), Error::Compressed);
        assert_eq!(unpacked_bytes(&stored), Ok(archive.len()));
        let mut unpacked = alloc::vec![0; archive.len()];
        assert_eq!(unpack(&stored, &mut unpacked), Ok(()));
        assert_eq!(unpacked, archive);
        // An uncompressed archive is copied, and checked the same.
        let mut copied = alloc::vec![0; archive.len()];
        assert_eq!(unpack(&archive, &mut copied), Ok(()));
        assert_eq!(copied, archive);
        // A linker's padding after an archive is not read.
        let mut padded = archive.clone();
        padded.resize(archive.len() + PAGE_BYTES, 0xaa);
        assert_eq!(
            Archive::open(&padded).unwrap().primary().unwrap().name(),
            "worker"
        );

        assert_eq!(
            unpack(&stored, &mut alloc::vec![0; archive.len() - 1]),
            Err(Error::OutOfBounds)
        );
        assert_eq!(
            unpack(&stored[..stored.len() - 1], &mut unpacked),
            Err(Error::Undecodable)
        );
        let mut flipped = stored.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert_eq!(unpack(&flipped, &mut unpacked), Err(Error::BadChecksum));
        let mut flipped_copy = archive;
        let last = flipped_copy.len() - 1;
        flipped_copy[last] ^= 1;
        assert_eq!(unpack(&flipped_copy, &mut copied), Err(Error::BadChecksum));
    }
}
