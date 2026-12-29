//! A component's `AddressSpace` with its own table, root chain and ASID, and
//! loading its segments into it.
//!
//! A component comes from the image's archive (`libimage::archive`). A
//! read-only segment's pages, and those of the resources it maps, are Frames
//! the caller's [`PageSource`] hands over, mapped at the component's link
//! address with the segment's permissions and then moved into an archive
//! table, which keeps their mapping records. A writable segment (`.data`) is
//! copied into fresh Frames for each instance, so instances never share
//! statics. `.bss` is fresh, zeroed Frames.

use {
    crate::{
        keys::{SlotCursor, TABLE_SIZE_BITS, table_key},
        loader::Loader,
        paging::{LEAF_SPAN, PAGE},
    },
    libimage::{PAGE_BYTES, archive},
    libobject::{AddressSpaceKey, FrameKey, KeySlot, KeyTableKey, ObjectType, RawKey, Rights},
};

/// A provisioned component `AddressSpace`.
#[derive(Clone, Copy)]
pub struct Component {
    /// The loader's key to the `AddressSpace` (full rights)
    pub address_space_key: RawKey,
    /// The loader's key to the component's table (full rights): the loader
    /// installs into it through ordinary invocations
    pub table_key: RawKey,
    /// The component table's guard; every component-local key carries it
    pub guard: u32,
    /// The L2 table covering low VAs (image span and private regions)
    pub l2: RawKey,
    pub asid: u16,
}

impl Component {
    /// A key into this component's own table.
    pub fn local_key(&self, index: u32, incarnation: u32) -> RawKey {
        table_key(self.guard, index, incarnation)
    }

    /// The component table as an invocable destination for the loader.
    pub fn table(&self) -> KeyTableKey {
        KeyTableKey::from_key(self.table_key)
    }
}

/// Where a loader gets the pages of a component's file-backed segments.
pub trait PageSource {
    /// A Frame key in the loader's own table, in slot `scratch`, for page
    /// `index` of the read-only `pages` (a segment's or resource's, inside
    /// the image's archive). The loader maps it and moves it into the
    /// component's archive table before it asks for the next page.
    fn read_only_page(&mut self, pages: &[u8], index: u64, scratch: u32) -> RawKey;

    /// Fill `frame`, a fresh one-page Frame in the loader's own table, with
    /// page `index` of the writable segment's `pages`.
    fn copy_page(&mut self, pages: &[u8], index: u64, frame: RawKey);
}

/// Frame rights for a segment: code is read-only and executable at EL0, data
/// is read/write and never executable, everything else read-only.
fn segment_rights(writable: bool, executable: bool) -> Rights {
    match (writable, executable) {
        (false, true) => Rights(Rights::READ | Rights::EXECUTE),
        (true, false) => Rights(Rights::READ | Rights::WRITE),
        (false, false) => Rights(Rights::READ),
        (true, true) => panic!("a component segment may not be both writable and executable"),
    }
}

/// Most 2 MiB spans one component image may touch.
const MAX_SPANS: usize = 16;

impl Loader<'_> {
    /// Provision a component: carve its table with `guard`, `CopyDerive` its
    /// key into the well-known self-table slot, create its `AddressSpace`
    /// with Retype and bind the table to it (which installs the
    /// `Thread.Return` sentinel at Slot(1)), `CopyDerive` its key into the
    /// self-`AddressSpace` slot, then give it a root chain and an ASID. The
    /// `AddressSpace` allows FP/SIMD when `image`, the component it is for,
    /// does (`archive::Component::fp_simd`).
    pub fn component(
        &self,
        image: archive::Component<'_>,
        guard: u32,
        slots: &mut SlotCursor,
    ) -> Component {
        self.component_with_fp(guard, image.fp_simd(), slots)
    }

    /// [`component`](Self::component) with the `AddressSpace`'s FP/SIMD
    /// flag given explicitly: `fp_simd` lets code in it use FP/SIMD. For a
    /// test that loads one image into both kinds of `AddressSpace`.
    pub fn component_with_fp(
        &self,
        guard: u32,
        fp_simd: bool,
        slots: &mut SlotCursor,
    ) -> Component {
        let table_key = self
            .untyped
            .retype(
                ObjectType::KEY_TABLE,
                TABLE_SIZE_BITS,
                guard,
                1,
                self.self_table,
                slots.take(1),
                Rights::all(),
            )
            .unwrap_or_else(|error| panic!("component KeyTable Retype failed: {:?}", error.code()));
        // The self-table capability anchors the component's invocations:
        // the syscall entry sources the caller's own-table guard from it.
        let table = KeyTableKey::from_key(table_key);
        let self_table_key = self
            .self_table
            .copy_derive(table_key, &table, KeySlot::SELF_KEYTABLE.0, Rights::all())
            .unwrap_or_else(|error| {
                panic!("component self-table CopyDerive failed: {:?}", error.code())
            });
        assert_eq!(
            self_table_key,
            crate::keys::table_key(guard, KeySlot::SELF_KEYTABLE.0, 1),
            "the component's self-table key must be the one DriverInit names"
        );
        // A component AddressSpace is created inert through Retype, then
        // bound to the table through `AddressSpace.Bind`, which installs the
        // `Thread.Return` sentinel at Slot(1).
        let address_space_key = self
            .untyped
            .retype_address_space(fp_simd, 1, self.self_table, slots.take(1), Rights::all())
            .unwrap_or_else(|error| {
                panic!("component AddressSpace Retype failed: {:?}", error.code())
            });
        AddressSpaceKey::from_key(address_space_key)
            .bind(&table)
            .unwrap_or_else(|error| {
                panic!("component AddressSpace.Bind failed: {:?}", error.code())
            });
        // Drivers map and export through this key (`DriverInit::address_space`).
        let self_address_space_key = self
            .self_table
            .copy_derive(
                address_space_key,
                &table,
                KeySlot::SELF_ADDRESS_SPACE.0,
                Rights::all(),
            )
            .unwrap_or_else(|error| {
                panic!(
                    "component self-AddressSpace CopyDerive failed: {:?}",
                    error.code()
                )
            });
        assert_eq!(
            self_address_space_key,
            crate::keys::table_key(guard, KeySlot::SELF_ADDRESS_SPACE.0, 1),
            "the component's self-AddressSpace key must be the one DriverInit names"
        );
        let l2 = self.root_chain(address_space_key, slots);
        let asid = self.assign_asid(address_space_key);
        Component {
            address_space_key,
            table_key,
            guard,
            l2,
            asid,
        }
    }

    /// Map `image` into `component`'s `AddressSpace` at its link addresses,
    /// with its pages from `source`.
    ///
    /// L3 tables are carved for every 2 MiB span the image touches. The
    /// mapped page capabilities are moved into a new archive table with
    /// `archive_guard`, which keeps their mapping records.
    pub fn load_component(
        &self,
        component: &Component,
        image: archive::Component<'_>,
        archive_guard: u32,
        slots: &mut SlotCursor,
        source: &mut impl PageSource,
    ) {
        let bss_ranges = bss(image).map(|bss| (bss.virt_addr, bss.virt_addr + bss.size));
        let ranges = page_runs(image)
            .map(|run| (run.virt_addr, run.virt_addr + run.pages.len() as u64))
            .chain(bss_ranges);
        // One L3 table per 2 MiB span any range touches, each carved once.
        let mut carved = [u64::MAX; MAX_SPANS];
        let mut carved_count = 0;
        let mut loadable = false;
        for (start, end) in ranges {
            loadable |= start < end;
            for span in (start / LEAF_SPAN)..=((end.max(start + 1) - 1) / LEAF_SPAN) {
                if carved[..carved_count].contains(&span) {
                    continue;
                }
                assert!(
                    carved_count < MAX_SPANS,
                    "component `{}` spans too much",
                    image.name()
                );
                carved[carved_count] = span;
                carved_count += 1;
                Self::map_table(
                    self.carve_tables(slots.take(1), 1),
                    component.l2,
                    span * LEAF_SPAN,
                );
            }
        }
        assert!(loadable, "component `{}` has nothing to load", image.name());

        let pages: usize = page_runs(image)
            .map(|run| run.pages.len() / PAGE_BYTES)
            .sum();
        let bits =
            u8::try_from((pages + 1).next_power_of_two().trailing_zeros()).unwrap_or(u8::MAX);
        let frames_key = self
            .untyped
            .retype(
                ObjectType::KEY_TABLE,
                bits.max(1),
                archive_guard,
                1,
                self.self_table,
                slots.take(1),
                Rights::all(),
            )
            .unwrap_or_else(|error| panic!("component archive Retype failed: {:?}", error.code()));
        let frames_table = KeyTableKey::from_key(frames_key);
        let scratch = slots.take(1);
        let mut next_slot = 1;
        for run in page_runs(image) {
            let rights = segment_rights(run.writable, run.executable);
            assert_eq!(
                run.pages.as_ptr() as u64 % PAGE,
                0,
                "segment data must be page-aligned"
            );
            if run.writable {
                // Each instance writes its own statics: a copy in fresh Frames.
                // Mapped in place, the instances of one driver would share
                // them, and the first one's writes would be the next one's
                // starting values.
                let count = u32::try_from(run.pages.len() as u64 / PAGE).unwrap_or(u32::MAX);
                let first = slots.take(count);
                let incarnation = self.retype_frames(first, count).incarnation();
                for index in 0..count {
                    source.copy_page(
                        run.pages,
                        u64::from(index),
                        self.key(first + index, incarnation),
                    );
                }
                self.map_frames(
                    first,
                    incarnation,
                    count,
                    component.address_space_key,
                    run.virt_addr,
                    rights,
                );
                continue;
            }
            for index in 0..run.pages.len() as u64 / PAGE {
                let frame = source.read_only_page(run.pages, index, scratch);
                FrameKey::from_key(frame)
                    .map(
                        component.address_space_key,
                        run.virt_addr + index * PAGE,
                        rights,
                        libobject::FrameAttribute::Default,
                    )
                    .unwrap_or_else(|error| {
                        panic!(
                            "{} {} Frame.Map failed: {:?}",
                            image.name(),
                            run.name,
                            error.code()
                        )
                    });
                self.self_table
                    .transfer(frame, &frames_table, next_slot)
                    .unwrap_or_else(|error| {
                        panic!("component page Move failed: {:?}", error.code())
                    });
                next_slot += 1;
            }
        }

        for bss in bss(image) {
            let count = u32::try_from(bss.size.div_ceil(PAGE)).unwrap_or(u32::MAX);
            let first = slots.take(count);
            let frames = self.retype_frames(first, count);
            self.map_frames(
                first,
                frames.incarnation(),
                count,
                component.address_space_key,
                bss.virt_addr,
                Rights(Rights::READ | Rights::WRITE),
            );
        }
    }
}

/// A run of pages a component maps: a file-backed segment or a resource.
pub struct PageRun<'a> {
    /// The segment's or resource's name
    pub name: &'a str,
    pub virt_addr: u64,
    /// Its pages, page-aligned and whole
    pub pages: &'a [u8],
    pub writable: bool,
    pub executable: bool,
}

/// The pages `image` maps: its file-backed segments, then the resources it
/// maps, read-only.
pub fn page_runs<'a>(image: archive::Component<'a>) -> impl Iterator<Item = PageRun<'a>> {
    let segments = image
        .segments()
        .filter(|segment| !segment.data.is_empty())
        .map(|segment| PageRun {
            name: segment.name,
            virt_addr: segment.virt_addr,
            pages: segment.data,
            writable: segment.writable,
            executable: segment.executable,
        });
    let resources = image.mappings().map(|mapping| PageRun {
        name: mapping.name,
        virt_addr: mapping.virt_addr,
        pages: mapping.data,
        writable: false,
        executable: false,
    });
    segments.chain(resources)
}

/// The segments of `image` without file data (`.bss`): fresh, zeroed Frames.
pub fn bss<'a>(image: archive::Component<'a>) -> impl Iterator<Item = archive::Segment<'a>> {
    image.segments().filter(|segment| segment.data.is_empty())
}
