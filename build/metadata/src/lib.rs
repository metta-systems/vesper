#![no_std]

//! The description a component carries in its ELF (`doc/split.md`,
//! decision 9): the interfaces it exports and the functions it imports.
//!
//! The [`DESCRIPTION_SECTION`] holds a run of records, each a header (the
//! [`MAGIC`], the format [`VERSION`] and the payload's length, little-endian)
//! and a [`Description`] in postcard. A reader refuses a version it does not
//! know: postcard itself carries no schema, so a changed layout would be
//! misread. Each exported interface is a record of its own, written by the
//! Meddle-generated `<interface>_export!` macro; the imports are one record,
//! written by the component's build script from its `imports.if`.
//!
//! [`archive`] is the boot archive an image's components are packed in; its
//! reader needs no allocator. Everything else needs the `alloc` feature.

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod archive;

#[cfg(feature = "alloc")]
use {
    alloc::{string::String, vec::Vec},
    serde::{Deserialize, Serialize},
};

/// The ELF section holding a component's description records.
pub const DESCRIPTION_SECTION: &str = ".vesper_description";

/// The first bytes of every record.
pub const MAGIC: [u8; 4] = *b"VDSC";

/// The format version this crate writes and reads.
pub const VERSION: u16 = 1;

/// Bytes of a record's header: the magic, the version (`u16`) and the
/// payload's length (`u32`).
pub const HEADER_BYTES: usize = 10;

/// One record of a component's description.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Description {
    /// An interface the component exports
    Export(ExportedInterface),
    /// The functions of other components' interfaces the component calls
    Imports(Vec<Import>),
}

/// An interface a component exports.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedInterface {
    pub name: String,
    /// The interface version's fingerprint
    pub type_code: u64,
}

/// An interface a component imports functions of, as its `imports.if`
/// declares it.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Import {
    /// The interface, as its exporter names it
    pub interface: String,
    pub type_code: u64,
    /// How the exporting instance is found, in the order tried (at least one)
    pub providers: Vec<Provider>,
    /// Bytes of the data area shared between a client and its exporter
    /// (zero: none)
    pub data_bytes: u64,
    /// Slots of the exporter's table reserved for each client's lent keys
    /// (zero: none)
    pub placement_slots: u64,
    /// The interface declares an io-channel, which may have no pages
    pub has_channel: bool,
    /// Pages of the shared io-channel's queues, before its data pages (zero:
    /// none)
    pub channel_control_pages: u64,
    /// Data pages of the shared io-channel after its control pages (zero:
    /// none)
    pub channel_pages: u64,
    /// The interface says `badged by node;`
    pub node_badged: bool,
    /// The functions called, in `imports.if` order
    pub functions: Vec<ImportedFunction>,
}

/// One imported function.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedFunction {
    /// The function's declaration index in the interface
    pub index: u64,
    /// It lends a key through `Invocation.CallWithKey`
    pub lends: bool,
    /// The exporter's export name for it
    pub export: String,
}

/// How the exporting instance of an import is found.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    /// The device tree chain from the client's node to the exporting node
    Device(Vec<Link>),
    /// The component of this name
    Component(String),
    /// Every loaded instance exporting the interface, at most this many
    Every(u64),
    /// The role of this name: the image list binds it to providers, which
    /// assembly puts in its place
    Role(String),
    /// The providers whoever starts the instance binds: for a program the
    /// image list starts, its entry's `binding`, which assembly puts in its
    /// place
    Binding,
}

/// One step of a device tree chain.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Link {
    /// The node the current node's property of this name holds the phandle of
    Property(String),
    /// The one enabled node with this `compatible` string
    Compatible(String),
    /// The current node's parent
    Parent,
}

/// Why a description section cannot be read.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A record ends past the section
    Truncated,
    /// A record does not start with [`MAGIC`]
    BadMagic,
    /// A record of a format version this crate does not read
    UnknownVersion(u16),
    /// A payload postcard cannot decode as a [`Description`]
    Malformed,
}

/// `description` as one record: the header, then the payload.
///
/// # Panics
///
/// If the payload exceeds `u32::MAX` bytes.
#[cfg(feature = "alloc")]
pub fn encode(description: &Description) -> Vec<u8> {
    let payload =
        postcard::to_allocvec(description).unwrap_or_else(|_| panic!("unencodable description"));
    let length = u32::try_from(payload.len()).unwrap_or_else(|_| panic!("description too large"));
    let mut record = Vec::with_capacity(HEADER_BYTES + payload.len());
    record.extend_from_slice(&MAGIC);
    record.extend_from_slice(&VERSION.to_le_bytes());
    record.extend_from_slice(&length.to_le_bytes());
    record.extend_from_slice(&payload);
    record
}

/// Every record of a description `section`, in order.
///
/// # Errors
///
/// The first record that is truncated, lacks the magic, has another version
/// or does not decode.
#[cfg(feature = "alloc")]
pub fn decode(mut section: &[u8]) -> Result<Vec<Description>, Error> {
    let mut descriptions = Vec::new();
    while !section.is_empty() {
        let (header, rest) = section
            .split_first_chunk::<HEADER_BYTES>()
            .ok_or(Error::Truncated)?;
        let [m0, m1, m2, m3, v0, v1, l0, l1, l2, l3] = *header;
        if [m0, m1, m2, m3] != MAGIC {
            return Err(Error::BadMagic);
        }
        let version = u16::from_le_bytes([v0, v1]);
        if version != VERSION {
            return Err(Error::UnknownVersion(version));
        }
        let length = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3]))
            .map_err(|_too_large| Error::Truncated)?;
        let (payload, next) = rest.split_at_checked(length).ok_or(Error::Truncated)?;
        descriptions.push(postcard::from_bytes(payload).map_err(|_postcard| Error::Malformed)?);
        section = next;
    }
    Ok(descriptions)
}

#[cfg(test)]
#[cfg(feature = "alloc")]
mod tests {
    use {
        super::{
            Description, Error, ExportedInterface, HEADER_BYTES, Import, ImportedFunction, Link,
            Provider, decode, encode,
        },
        alloc::{borrow::ToOwned, vec::Vec},
    };

    fn export() -> Description {
        Description::Export(ExportedInterface {
            name: "block_v1".to_owned(),
            type_code: 0x1234_5678_9abc_def0,
        })
    }

    fn imports() -> Description {
        Description::Imports(alloc::vec![Import {
            interface: "mailbox_v1".to_owned(),
            type_code: 7,
            providers: alloc::vec![
                Provider::Device(alloc::vec![
                    Link::Compatible("raspberrypi,bcm2835-firmware".to_owned()),
                    Link::Property("mboxes".to_owned()),
                    Link::Parent,
                ]),
                Provider::Component("mailbox".to_owned()),
                Provider::Every(4),
                Provider::Role("firmware".to_owned()),
            ],
            data_bytes: 4096,
            placement_slots: 2,
            has_channel: false,
            channel_control_pages: 0,
            channel_pages: 0,
            node_badged: true,
            functions: alloc::vec![ImportedFunction {
                index: 3,
                lends: true,
                export: "mailbox_v1_property".to_owned(),
            }],
        }])
    }

    /// Records concatenated by the linker read back in order.
    #[test]
    fn records_read_back_as_written() {
        let section: Vec<u8> = [encode(&export()), encode(&imports())].concat();
        assert_eq!(decode(&section), Ok(alloc::vec![export(), imports()]));
        assert_eq!(decode(&[]), Ok(alloc::vec![]));
    }

    /// A record of another version, without the magic, cut short or with a
    /// payload that is not a description is refused.
    #[test]
    fn foreign_records_are_refused() {
        let record = encode(&export());
        let mut newer = record.clone();
        newer[4] = 2;
        assert_eq!(decode(&newer), Err(Error::UnknownVersion(2)));
        let mut unmarked = record.clone();
        unmarked[0] = b'X';
        assert_eq!(decode(&unmarked), Err(Error::BadMagic));
        assert_eq!(decode(&record[..record.len() - 1]), Err(Error::Truncated));
        assert_eq!(decode(&record[..HEADER_BYTES - 1]), Err(Error::Truncated));
        let mut garbled = record;
        garbled[HEADER_BYTES] = 0xff;
        assert_eq!(decode(&garbled), Err(Error::Malformed));
    }
}
