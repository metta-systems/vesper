//! An indexed device tree and the boot-time views of it.

use {
    crate::{
        DevTree, DevTreeError, DevTreeIndex, Node, Prop, PropReader, Region, is_enabled, phandle,
        property, regions,
    },
    core::alloc::Layout,
};

/// Bytes of an index buffer that holds the index of any supported board's
/// tree, for programs that keep it in a static buffer (`rpi-board-trees`
/// checks the trees in `targets/` fit, with room for the alignment).
pub const INDEX_BUFFER_BYTES: usize = 128 * 1024;

/// An indexed flattened device tree.
///
/// The index lives in a caller-provided buffer of [`DeviceTree::index_layout`]
/// (at boot, a bump allocation), so the tree can be parsed before any heap
/// exists.
pub struct DeviceTree<'i, 'dt> {
    index: DevTreeIndex<'i, 'dt>,
}

/// A device: one translated `reg` entry of a node that is not memory.
#[derive(Clone)]
pub struct Device<'a, 'i, 'dt> {
    pub node: Node<'a, 'i, 'dt>,
    /// Node name without the unit address
    pub name: &'dt str,
    /// The most specific `compatible` string, or empty
    pub compatible: &'dt str,
    pub phandle: Option<u32>,
    /// Whether the node's `status` is okay
    pub enabled: bool,
    /// The entry, as a CPU physical address range
    pub region: Region,
}

/// Whether `node` describes memory (`device_type = "memory"`).
fn is_memory(node: &Node<'_, '_, '_>) -> bool {
    property(node, "device_type").is_some_and(|prop| prop.str() == Ok("memory"))
}

/// Whether `node` is a region of `/reserved-memory` (Devicetree
/// Specification v0.4, §3.5): a child of that node, which sits at the root.
fn is_reserved_memory(node: &Node<'_, '_, '_>) -> bool {
    node.parent().is_some_and(|parent| {
        parent.name() == Ok("reserved-memory")
            && parent.parent().is_some_and(|root| root.parent().is_none())
    })
}

/// Whether `node` is a `simple-framebuffer` (Linux binding
/// `display/simple-framebuffer.yaml`): its `reg` is pixel memory.
fn is_simple_framebuffer(node: &Node<'_, '_, '_>) -> bool {
    property(node, "compatible").is_some_and(|prop| prop.str() == Ok("simple-framebuffer"))
}

/// The flattened device tree at the start of `bytes`, after checking its
/// header: 32-bit aligned, with the magic, and no longer than `bytes`.
pub(crate) fn blob_from_bytes(bytes: &[u8]) -> Result<DevTree<'_>, DevTreeError> {
    let header = bytes
        .get(..DevTree::MIN_HEADER_SIZE)
        .ok_or(DevTreeError::ParseError)?;
    // SAFETY: the header fits; `read_totalsize` checks the alignment and the
    // magic itself.
    let size = unsafe { DevTree::read_totalsize(header) }?;
    let blob = bytes.get(..size).ok_or(DevTreeError::ParseError)?;
    // SAFETY: aligned (checked above) and exactly `totalsize` long.
    unsafe { DevTree::new(blob) }
}

/// Whether node `name` matches path component `component`: exactly, or by
/// its name without the unit address when `component` has none.
pub(crate) fn matches_component(name: &str, component: &str) -> bool {
    name == component
        || (!component.contains('@')
            && name
                .split_once('@')
                .is_some_and(|(base, _)| base == component))
}

impl<'i, 'dt> DeviceTree<'i, 'dt> {
    /// The blob at `pointer`, after checking its header.
    ///
    /// # Safety
    ///
    /// `pointer` must be 32-bit aligned and point at a flattened device tree
    /// that stays valid and unmodified for `'dt`.
    ///
    /// # Errors
    ///
    /// If the header is not a valid device tree header.
    pub unsafe fn blob_from_raw(pointer: *const u8) -> Result<DevTree<'dt>, DevTreeError> {
        // SAFETY: the caller's contract.
        unsafe { DevTree::from_raw_pointer(pointer) }
    }

    /// The size and alignment of the index buffer for `blob`.
    ///
    /// # Errors
    ///
    /// If the blob's structure cannot be walked.
    pub fn index_layout(blob: &DevTree<'dt>) -> Result<Layout, DevTreeError> {
        DevTreeIndex::get_layout(blob)
    }

    /// Index `blob` into `buffer` (at least [`Self::index_layout`]).
    ///
    /// # Errors
    ///
    /// If the buffer is too small or the blob is malformed.
    pub fn new(blob: DevTree<'dt>, buffer: &'i mut [u8]) -> Result<Self, DevTreeError> {
        Ok(Self {
            index: DevTreeIndex::new(blob, buffer)?,
        })
    }

    /// The underlying index, for the node-level helpers of this crate.
    pub fn index(&self) -> &DevTreeIndex<'i, 'dt> {
        &self.index
    }

    /// The blob's size in bytes.
    pub fn total_size(&self) -> usize {
        self.index.fdt().totalsize()
    }

    /// The node at `path` (`/`-separated from the root; a component may omit
    /// the unit address).
    pub fn node(&self, path: &str) -> Option<Node<'_, 'i, 'dt>> {
        path.split('/')
            .filter(|component| !component.is_empty())
            .try_fold(self.index.root(), |node, component| {
                node.children().find(|child| {
                    child
                        .name()
                        .is_ok_and(|name| matches_component(name, component))
                })
            })
    }

    /// The property at `path`: a node path followed by the property name.
    pub fn property(&self, path: &str) -> Option<Prop<'_, 'i, 'dt>> {
        let (node, name) = path.rsplit_once('/')?;
        property(&self.node(node)?, name)
    }

    /// The board's `model` string.
    pub fn model(&self) -> Option<&'dt str> {
        property(&self.index.root(), "model").and_then(|prop| prop.str().ok())
    }

    /// Usable RAM: the non-empty `reg` entries of every memory node.
    pub fn memory(&self) -> impl Iterator<Item = Region> + '_ {
        self.index
            .nodes()
            .filter(is_memory)
            .flat_map(|node| regions(&node))
            .filter(|region| region.size != 0)
    }

    /// Memory the boot firmware reserved (`/memreserve/` entries).
    ///
    /// Read from the memory reservation block directly (Devicetree
    /// Specification v0.4, §5.3: big-endian 64-bit address and size pairs,
    /// ended by a pair of zeroes): fdt-rs 0.4.5 keeps its entries' fields
    /// private.
    pub fn reserved_memory(&self) -> impl Iterator<Item = Region> + '_ {
        let fdt = self.index.fdt();
        let block = fdt.buf().get(fdt.off_mem_rsvmap()..).unwrap_or_default();
        block
            .as_chunks::<8>()
            .0
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[address, size]| Region {
                start: u64::from_be_bytes(*address),
                size: u64::from_be_bytes(*size),
            })
            .take_while(|region| region.start != 0 || region.size != 0)
    }

    /// The pixel memory of the enabled `simple-framebuffer` nodes: the
    /// framebuffers the firmware set up and left in video memory (the
    /// Raspberry Pi 5's firmware adds one at boot).
    pub fn simple_framebuffers(&self) -> impl Iterator<Item = Region> + '_ {
        self.index
            .nodes()
            .filter(|node| is_simple_framebuffer(node) && is_enabled(node))
            .flat_map(|node| regions(&node))
            .filter(|region| region.size != 0)
    }

    /// The `no-map` regions of `/reserved-memory` (Devicetree Specification v0.4, §3.5):
    /// memory the operating system must neither use nor map, such as the Raspberry Pi 5's
    /// resident TF-A (`atf@0`). Disabled nodes and empty `reg`s are left out; a node with
    /// no `reg` (a pool allocated at run time) has none.
    pub fn no_map_reserved_memory(&self) -> impl Iterator<Item = Region> + '_ {
        self.node("/reserved-memory")
            .into_iter()
            .flat_map(|reserved| reserved.children())
            .filter(|node| crate::is_enabled(node) && property(node, "no-map").is_some())
            .flat_map(|node| regions(&node))
            .filter(|region| region.size != 0)
    }

    /// Whether a loader may put something at `region`: it lies in one memory
    /// node's range, clear of the blob itself, the `/memreserve/` entries and
    /// the `no-map` reservations.
    ///
    /// # Errors
    ///
    /// Which of these it is not.
    pub fn check_free_ram(&self, region: Region) -> Result<(), &'static str> {
        let end = region
            .start
            .checked_add(region.size)
            .ok_or("it wraps around the address space")?;
        let overlaps = |other: Region| {
            region.start < other.start.saturating_add(other.size) && other.start < end
        };
        let blob = self.index.fdt().buf();
        let blob = Region {
            start: blob.as_ptr().addr() as u64,
            size: blob.len() as u64,
        };
        if overlaps(blob) {
            return Err("it covers the device tree");
        }
        if self
            .reserved_memory()
            .chain(self.no_map_reserved_memory())
            .any(overlaps)
        {
            return Err("it covers reserved memory");
        }
        if !self
            .memory()
            .any(|ram| ram.start <= region.start && end <= ram.start.saturating_add(ram.size))
        {
            return Err("it is not in RAM");
        }
        Ok(())
    }

    /// Every translated `reg` entry of every node that is not memory: neither
    /// a `/memory` node nor a `/reserved-memory` region, which is RAM, nor a
    /// `simple-framebuffer`, whose `reg` is the framebuffer the firmware left
    /// in video memory (the Raspberry Pi 5's firmware adds one at boot).
    pub fn devices(&self) -> impl Iterator<Item = Device<'_, 'i, 'dt>> {
        self.index
            .nodes()
            .filter(|node| {
                !is_memory(node) && !is_reserved_memory(node) && !is_simple_framebuffer(node)
            })
            .flat_map(|node| {
                let name = node.name().unwrap_or("");
                let name = name.split_once('@').map_or(name, |(base, _)| base);
                let compatible = property(&node, "compatible")
                    .and_then(|prop| prop.str().ok())
                    .unwrap_or("");
                let phandle = phandle(&node);
                let enabled = is_enabled(&node);
                let owner = node.clone();
                regions(&node).map(move |region| Device {
                    node: owner.clone(),
                    name,
                    compatible,
                    phandle,
                    enabled,
                    region,
                })
            })
    }
}
