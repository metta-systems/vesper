//! Reading a flattened device tree in place, without an index.
//!
//! A driver reads a handful of properties from its copy of the tree once, at
//! start (`device-tree #true`): its own node, found by path, and the nodes
//! its phandles name. [`FlatTree`] walks the structure block for each lookup
//! (Devicetree Specification v0.4, §5.4) and needs no buffer, where the
//! `fdt-rs` index Kickstart builds needs one of [`crate::INDEX_BUFFER_BYTES`].

use {
    crate::{
        DevTreeError, Tree,
        tree::{blob_from_bytes, matches_component},
    },
    core::iter,
};

/// Structure block tokens (§5.4.1).
const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const NOP: u32 = 4;

/// A flattened device tree, read in place.
#[derive(Debug, Clone, Copy)]
pub struct FlatTree<'dt> {
    structs: &'dt [u8],
    strings: &'dt [u8],
    /// Where the structure block starts in the blob.
    structs_offset: usize,
}

/// A node of a [`FlatTree`]: the offset of its `FDT_BEGIN_NODE` token.
#[derive(Debug, Clone, Copy)]
pub struct FlatNode<'dt> {
    tree: FlatTree<'dt>,
    at: usize,
}

impl<'dt> FlatTree<'dt> {
    /// The tree at the start of `bytes` (a driver's copy,
    /// `DriverInit::device_tree`).
    ///
    /// # Errors
    ///
    /// If `bytes` is not 32-bit aligned, is shorter than the tree's header
    /// says, or does not hold a device tree.
    pub fn new(bytes: &'dt [u8]) -> Result<Self, DevTreeError> {
        let blob = blob_from_bytes(bytes)?;
        let block = |offset: usize, size: u32| {
            blob.buf()
                .get(offset..)
                .and_then(|rest| rest.get(..size as usize))
                .ok_or(DevTreeError::ParseError)
        };
        Ok(Self {
            structs: block(blob.off_dt_struct(), blob.size_dt_struct())?,
            strings: block(blob.off_dt_strings(), blob.size_dt_strings())?,
            structs_offset: blob.off_dt_struct(),
        })
    }

    /// The root node.
    pub fn root(self) -> Option<FlatNode<'dt>> {
        let (token, at) = self.token(0)?;
        (token == BEGIN_NODE).then_some(FlatNode { tree: self, at })
    }

    /// The node at `path` (`/`-separated from the root; a component may omit
    /// the unit address), as `DeviceTree::node` finds it.
    pub fn node(self, path: &str) -> Option<FlatNode<'dt>> {
        path.split('/')
            .filter(|component| !component.is_empty())
            .try_fold(self.root()?, |node, component| {
                node.children().find(|child| {
                    child
                        .name()
                        .is_some_and(|name| matches_component(name, component))
                })
            })
    }

    /// Every node, in the order of the structure block.
    pub fn nodes(self) -> impl Iterator<Item = FlatNode<'dt>> {
        let mut next = Some(0);
        iter::from_fn(move || {
            loop {
                let (token, at) = self.token(next?)?;
                next = self.skip(token, at);
                match token {
                    BEGIN_NODE => return Some(FlatNode { tree: self, at }),
                    PROP | END_NODE => {}
                    _ => return None,
                }
            }
        })
    }

    /// The big-endian word at `at` of the structure block.
    fn word(self, at: usize) -> Option<u32> {
        self.structs
            .get(at..)?
            .first_chunk()
            .map(|bytes| u32::from_be_bytes(*bytes))
    }

    /// The first token at or after `at` that is not `FDT_NOP`, and its offset.
    fn token(self, mut at: usize) -> Option<(u32, usize)> {
        loop {
            match self.word(at)? {
                NOP => at += 4,
                token => return Some((token, at)),
            }
        }
    }

    /// The NUL-terminated string at `at` of `block`.
    fn string(block: &'dt [u8], at: usize) -> Option<&'dt str> {
        let rest = block.get(at..)?;
        let len = rest.iter().position(|&byte| byte == 0)?;
        core::str::from_utf8(&rest[..len]).ok()
    }

    /// The offset after the token `token` at `at` and what it carries.
    fn skip(self, token: u32, at: usize) -> Option<usize> {
        match token {
            BEGIN_NODE => {
                let name = Self::string(self.structs, at + 4)?;
                Some((at + 4 + name.len() + 1).next_multiple_of(4))
            }
            PROP => {
                let len = self.word(at + 4)? as usize;
                Some((at + 12 + len).next_multiple_of(4))
            }
            END_NODE => Some(at + 4),
            _ => None,
        }
    }

    /// The offset after the node at `at` and everything in it.
    fn skip_node(self, mut at: usize) -> Option<usize> {
        let mut depth = 0_usize;
        loop {
            let (token, start) = self.token(at)?;
            at = self.skip(token, start)?;
            match token {
                BEGIN_NODE => depth += 1,
                END_NODE => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(at);
                    }
                }
                PROP => {}
                _ => return None,
            }
        }
    }
}

impl<'dt> FlatNode<'dt> {
    /// The node's name, with its unit address.
    pub fn name(self) -> Option<&'dt str> {
        FlatTree::string(self.tree.structs, self.at + 4)
    }

    /// The node's properties, by name and value.
    pub fn properties(self) -> impl Iterator<Item = (&'dt str, &'dt [u8])> {
        let tree = self.tree;
        let mut next = tree.skip(BEGIN_NODE, self.at);
        iter::from_fn(move || {
            let (token, at) = tree.token(next?)?;
            if token != PROP {
                return None;
            }
            next = tree.skip(PROP, at);
            let len = tree.word(at + 4)? as usize;
            let name = FlatTree::string(tree.strings, tree.word(at + 8)? as usize)?;
            Some((name, tree.structs.get(at + 12..at + 12 + len)?))
        })
    }

    /// The value of the property `name`.
    pub fn property(self, name: &str) -> Option<&'dt [u8]> {
        self.properties()
            .find_map(|(found, value)| (found == name).then_some(value))
    }

    /// The node's children, in order.
    pub fn children(self) -> impl Iterator<Item = Self> {
        let tree = self.tree;
        let mut next = tree.skip(BEGIN_NODE, self.at);
        iter::from_fn(move || {
            loop {
                let (token, at) = tree.token(next?)?;
                match token {
                    PROP => next = tree.skip(PROP, at),
                    BEGIN_NODE => {
                        next = tree.skip_node(at);
                        return Some(Self { tree, at });
                    }
                    _ => return None,
                }
            }
        })
    }
}

impl<'dt> Tree<'dt> for FlatTree<'dt> {
    type Node = FlatNode<'dt>;

    fn value(self, node: &FlatNode<'dt>, name: &str) -> Option<&'dt [u8]> {
        node.property(name)
    }

    fn values(self, node: FlatNode<'dt>) -> impl Iterator<Item = (&'dt str, &'dt [u8])> {
        node.properties()
    }

    fn children(self, node: FlatNode<'dt>) -> impl Iterator<Item = FlatNode<'dt>> {
        node.children()
    }

    fn offset(self, node: &FlatNode<'dt>) -> Option<u32> {
        u32::try_from(self.structs_offset + node.at).ok()
    }

    fn by_phandle(self, phandle: u32) -> Option<FlatNode<'dt>> {
        self.nodes().find(|node| {
            node.property("phandle")
                .and_then(|value| crate::cell(value, 0))
                == Some(phandle)
        })
    }
}
