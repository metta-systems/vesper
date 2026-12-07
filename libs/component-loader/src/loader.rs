//! Page tables, Frames and guarded stacks, through invocations on the
//! loader's own table.

use {
    crate::{
        component::Component,
        keys::{SlotCursor, table_key},
        paging::{LEAF_SPAN, PAGE},
    },
    libobject::{
        ASIDPoolKey, AddressSpaceKey, FrameKey, KeyTableKey, ObjectType, PageTableKey, RawKey,
        Rights, StackPoolHandle, UntypedKey, stack_pool::FAULT_SLOT_BYTES,
    },
};

/// A loader's authority: the Untyped it carves from, its own table (the
/// destination of every Retype, with its guard) and the ASID pool its
/// components' `AddressSpace`s get their ASIDs from.
pub struct Loader<'a> {
    pub untyped: &'a UntypedKey,
    pub self_table: &'a KeyTableKey,
    /// The guard of `self_table`, which every key the loader names carries
    pub guard: u32,
    pub asid_pool: RawKey,
}

impl Loader<'_> {
    /// A key into the loader's own table, from a bare slot index and
    /// incarnation.
    pub fn key(&self, index: u32, incarnation: u32) -> RawKey {
        table_key(self.guard, index, incarnation)
    }

    /// Retype `count` 4 KiB page tables into consecutive slots from `first`.
    pub fn carve_tables(&self, first: u32, count: u32) -> RawKey {
        self.untyped
            .retype(
                ObjectType::PAGE_TABLE,
                12,
                0,
                count,
                self.self_table,
                first,
                Rights::all(),
            )
            .unwrap_or_else(|error| panic!("PageTable Retype failed: {:?}", error.code()))
    }

    /// Install `table` under `parent` (a page table or, for a root, an
    /// `AddressSpace`) for `vaddr`.
    pub fn map_table(table: RawKey, parent: RawKey, vaddr: u64) {
        PageTableKey::from_key(table)
            .map(parent, vaddr)
            .unwrap_or_else(|error| panic!("PageTable.Map failed: {:?}", error.code()));
    }

    /// Retype `count` 4 KiB Frames into consecutive slots from `first`.
    pub fn retype_frames(&self, first: u32, count: u32) -> RawKey {
        self.untyped
            .retype(
                ObjectType::FRAME,
                12,
                0,
                count,
                self.self_table,
                first,
                Rights::all(),
            )
            .unwrap_or_else(|error| panic!("Frame Retype failed: {:?}", error.code()))
    }

    /// The physical base of a one-page Frame.
    pub fn frame_paddr(frame: RawKey) -> u64 {
        let (paddr, size) = FrameKey::from_key(frame)
            .get_extent()
            .unwrap_or_else(|error| panic!("Frame.GetExtent failed: {:?}", error.code()));
        assert_eq!(size, PAGE);
        paddr
    }

    /// Physical base of `count` consecutive Frames starting at slot `first`,
    /// checking that they are contiguous.
    pub fn contiguous_frames(&self, first: u32, incarnation: u32, count: u32) -> u64 {
        let base = Self::frame_paddr(self.key(first, incarnation));
        for index in 0..count {
            assert_eq!(
                Self::frame_paddr(self.key(first + index, incarnation)),
                base + u64::from(index) * PAGE,
                "the Frames must be contiguous"
            );
        }
        base
    }

    /// Map `count` Frames from slot `first` at consecutive pages from `vaddr`
    /// in `target`.
    pub fn map_frames(
        &self,
        first: u32,
        incarnation: u32,
        count: u32,
        target: RawKey,
        vaddr: u64,
        rights: Rights,
    ) {
        for index in 0..count {
            FrameKey::from_key(self.key(first + index, incarnation))
                .map(
                    target,
                    vaddr + u64::from(index) * PAGE,
                    rights,
                    libobject::FrameAttribute::Default,
                )
                .unwrap_or_else(|error| panic!("Frame.Map failed: {:?}", error.code()));
        }
    }

    /// A root/L1/L2 chain toward VA 0 for `address_space`, from three fresh
    /// slots. Returns the L2 key.
    pub fn root_chain(&self, address_space: RawKey, slots: &mut SlotCursor) -> RawKey {
        let first = slots.take(3);
        let root = self.carve_tables(first, 3);
        Self::map_table(root, address_space, 0);
        let l1 = self.key(first + 1, root.incarnation());
        let l2 = self.key(first + 2, root.incarnation());
        Self::map_table(l1, root, 0);
        Self::map_table(l2, l1, 0);
        l2
    }

    /// Bind the lowest free ASID of the loader's pool to `address_space`,
    /// whose root must already be installed.
    pub fn assign_asid(&self, address_space: RawKey) -> u16 {
        ASIDPoolKey::from_key(self.asid_pool)
            .assign(address_space)
            .unwrap_or_else(|error| panic!("ASIDPool.Assign failed: {:?}", error.code()))
    }

    /// `pages` fresh RW Frames at `vaddr`, mapped in one `AddressSpace`
    /// only, under a new L3 table below `l2`. `vaddr` must start a 2 MiB
    /// span the root does not map yet. Returns the contiguous physical base.
    pub fn private_pages(
        &self,
        address_space: RawKey,
        l2: RawKey,
        vaddr: u64,
        pages: u32,
        slots: &mut SlotCursor,
    ) -> u64 {
        self.private_pages_with_rights(
            address_space,
            l2,
            vaddr,
            pages,
            Rights(Rights::READ | Rights::WRITE),
            slots,
        )
    }

    /// [`Self::private_pages`] mapped with `rights` only: `READ` alone for
    /// data the component reads but the loader writes.
    pub fn private_pages_with_rights(
        &self,
        address_space: RawKey,
        l2: RawKey,
        vaddr: u64,
        pages: u32,
        rights: Rights,
        slots: &mut SlotCursor,
    ) -> u64 {
        assert_eq!(vaddr % LEAF_SPAN, 0);
        Self::map_table(self.carve_tables(slots.take(1), 1), l2, vaddr);
        let first = slots.take(pages);
        let frames = self.retype_frames(first, pages);
        self.map_frames(
            first,
            frames.incarnation(),
            pages,
            address_space,
            vaddr,
            rights,
        );
        self.contiguous_frames(first, frames.incarnation(), pages)
    }
}

/// A 2 MiB span of an `AddressSpace` reserved for Thread stacks, each with an
/// unmapped guard page below it and above it.
pub struct StackRegion {
    address_space: RawKey,
    base: u64,
    /// Next free page index in the span; page 0 is the first guard.
    next_page: u64,
}

/// One mapped stack: `[bottom, top)`, 16-byte aligned, guarded on both sides.
#[derive(Clone, Copy, Debug)]
pub struct UserStack {
    pub bottom: u64,
    pub top: u64,
}

impl Loader<'_> {
    /// Reserve the 2 MiB span at `base` in `component` for stacks.
    pub fn stack_region(
        &self,
        component: &Component,
        base: u64,
        slots: &mut SlotCursor,
    ) -> StackRegion {
        assert_eq!(base % LEAF_SPAN, 0, "a stack region spans one L3 table");
        Self::map_table(self.carve_tables(slots.take(1), 1), component.l2, base);
        StackRegion {
            address_space: component.address_space_key,
            base,
            next_page: 1,
        }
    }

    /// Map a `pages`-page EL0 stack in `region`, leaving the page below it
    /// and the page above it unmapped as guards.
    pub fn user_stack(
        &self,
        region: &mut StackRegion,
        pages: u32,
        slots: &mut SlotCursor,
    ) -> UserStack {
        self.guarded_pages(region, pages, slots).0
    }

    /// Map `pages` fresh RW pages in `region` between unmapped guard pages,
    /// as [`user_stack`](Self::user_stack) does: the span and the key of its
    /// first Frame.
    pub fn guarded_pages(
        &self,
        region: &mut StackRegion,
        pages: u32,
        slots: &mut SlotCursor,
    ) -> (UserStack, RawKey) {
        let first_page = region.next_page;
        region.next_page = first_page + u64::from(pages) + 1;
        assert!(
            region.next_page * PAGE < LEAF_SPAN,
            "stack region exhausted (it must keep its trailing guard page)"
        );
        let first = slots.take(pages);
        let frames = self.retype_frames(first, pages);
        let bottom = region.base + first_page * PAGE;
        self.map_frames(
            first,
            frames.incarnation(),
            pages,
            region.address_space,
            bottom,
            Rights(Rights::READ | Rights::WRITE),
        );
        let span = UserStack {
            bottom,
            top: bottom + u64::from(pages) * PAGE,
        };
        (span, self.key(first, frames.incarnation()))
    }

    /// Map `count` stacks of `pages` pages each in `region`, every stack with
    /// an unmapped guard page below it and the last with one above it, and make
    /// a stack pool of them in the region's `AddressSpace`.
    ///
    /// The pool spans `[guard][stack]…[stack]`: its stacks are
    /// `(pages + 1) * PAGE` bytes apart, so a call's stack pointer starts at the
    /// top of a mapped stack with the guard of the next stack above it.
    ///
    /// # Panics
    ///
    /// When the region is exhausted, or the kernel refuses the pool.
    pub fn stack_pool(
        &self,
        region: &mut StackRegion,
        pages: u32,
        count: u32,
        slots: &mut SlotCursor,
    ) -> StackPoolHandle {
        let base = self.pool_stacks(region, pages, count, slots);
        AddressSpaceKey::from_key(region.address_space)
            .create_stack_pool(base, (u64::from(pages) + 1) * PAGE, u64::from(count), None)
            .unwrap_or_else(|error| panic!("CreateStackPool failed: {:?}", error.code()))
    }

    /// A [`stack_pool`](Self::stack_pool) for a fault handler's Invocation:
    /// the pool also gets a fault area, one more guarded page in `region`
    /// whose slot `i` (`FAULT_SLOT_BYTES` each) receives the fault frame of a
    /// fault handled on stack `i`.
    ///
    /// # Panics
    ///
    /// When one page has too few slots for `count` stacks, or as
    /// [`stack_pool`](Self::stack_pool) does.
    pub fn fault_handler_pool(
        &self,
        region: &mut StackRegion,
        pages: u32,
        count: u32,
        slots: &mut SlotCursor,
    ) -> StackPoolHandle {
        assert!(
            u64::from(count) * FAULT_SLOT_BYTES <= PAGE,
            "a one-page fault area holds {} slots",
            PAGE / FAULT_SLOT_BYTES
        );
        let base = self.pool_stacks(region, pages, count, slots);
        let (_, fault_area) = self.guarded_pages(region, 1, slots);
        AddressSpaceKey::from_key(region.address_space)
            .create_stack_pool(
                base,
                (u64::from(pages) + 1) * PAGE,
                u64::from(count),
                Some(fault_area),
            )
            .unwrap_or_else(|error| {
                panic!("fault handler CreateStackPool failed: {:?}", error.code())
            })
    }

    /// Map the `count` stacks of a pool in `region`; the pool's base, the
    /// guard page below its first stack.
    fn pool_stacks(
        &self,
        region: &mut StackRegion,
        pages: u32,
        count: u32,
        slots: &mut SlotCursor,
    ) -> u64 {
        let mut base = 0;
        for index in 0..count {
            let stack = self.user_stack(region, pages, slots);
            if index == 0 {
                base = stack.bottom - PAGE;
            }
        }
        base
    }
}
