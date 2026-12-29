//! A component with its kernel identities: `libcomponent-loader`'s
//! [`Component`](libcomponent_loader::component::Component), its carved
//! `AddressSpace` and the kernel-window address of its table.

use {
    crate::builder::Builder,
    core::ops::Deref,
    libimage::archive,
    nucleus::objects::{
        ArchObjectsImpl, Nucleus,
        arch_objects::{AddressSpaceId, AddressSpaceObject},
    },
};

/// A provisioned component `AddressSpace`, with the keys of
/// `libcomponent-loader`'s component as its own.
pub struct Component {
    pub keys: libcomponent_loader::component::Component,
    /// Carved identity of the component's `AddressSpace`.
    pub address_space: AddressSpaceId,
    /// Kernel-window address of the component table, for bootstrap-origin
    /// grants only.
    pub table_addr: u64,
}

impl Deref for Component {
    type Target = libcomponent_loader::component::Component;

    fn deref(&self) -> &libcomponent_loader::component::Component {
        &self.keys
    }
}

impl Builder<'_> {
    /// Provision a component as the loader's
    /// [`component`](libcomponent_loader::loader::Loader::component) does,
    /// and look up its kernel identities.
    pub fn component(
        &self,
        image: archive::Component<'_>,
        guard: u32,
        slots: &mut crate::keys::SlotCursor,
    ) -> Component {
        self.with_identities(self.loader.component(image, guard, slots))
    }

    /// [`component`](Self::component) with the `AddressSpace`'s FP/SIMD
    /// flag given explicitly: `fp_simd` lets code in it use FP/SIMD. For a
    /// test that loads one image into both kinds of `AddressSpace`.
    pub fn component_with_fp(
        &self,
        guard: u32,
        fp_simd: bool,
        slots: &mut crate::keys::SlotCursor,
    ) -> Component {
        self.with_identities(self.loader.component_with_fp(guard, fp_simd, slots))
    }

    /// `keys` with their kernel identities looked up.
    pub fn with_identities(&self, keys: libcomponent_loader::component::Component) -> Component {
        Component {
            address_space: self.address_space_id(keys.address_space_key),
            table_addr: self.table_address(keys.table_key),
            keys,
        }
    }
}

/// The TTBR0 value an `AddressSpace` activates with: root | ASID << 48.
pub fn ttbr(nucleus: &Nucleus<ArchObjectsImpl>, address_space: AddressSpaceId) -> u64 {
    let space = nucleus
        .address_space(address_space)
        .expect("AddressSpace missing");
    let root = space.translation_root().expect("AddressSpace has no root");
    let asid = space.asid().expect("AddressSpace has no ASID");
    root | (u64::from(asid) << 48)
}
