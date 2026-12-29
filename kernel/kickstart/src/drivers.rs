//! Loading the bundled drivers and programs at boot: the plan of the device
//! tree's instances (`libcomponent_loader::plan`), wired by
//! `libcomponent_loader::wiring` over Kickstart's bootstrap environment, which
//! writes init pages through the direct map, copies the firmware's device
//! tree, and mints Frames over the pages the kernel keeps.

use {
    crate::{
        bootstrap::{
            BootState, CoreRoot, device_tree_blob, device_untypeds, interrupt_controllers,
            kernel_owned_device_ranges, video_untypeds,
        },
        device_tree,
    },
    core::{cell::RefCell, fmt},
    libaddress::PhysAddr,
    libcomponent_loader::{
        handoff::Handoff,
        keys::SlotCursor,
        loader::{Loader, Pages},
        plan::{MAX_INSTANCES, Plan},
        wiring::{self, Authority, DeviceTreeCopy, Environment, Loaded, Piece},
    },
    libcpu::smp::MAX_CPUS,
    libdevice_driver::{DriverInit, MAX_DEVICE_TREE_BYTES},
    libdevicetree::DevTreeIndex,
    libimage::archive,
    libkickstart_loader::{
        builder::Builder,
        component::Component,
        keys::boot_key,
        loader::{update_init, write_init},
    },
    libobject::{KeySlot, RawKey, Rights},
    nucleus::{
        api::key_entry::KeyEntry,
        objects::{ArchObjectsImpl, KeyTable, Nucleus},
    },
};

#[cfg(test_image)]
use nucleus::objects::carved::CarvedId;

const PAGE: u64 = 4096;
const PAGE_BITS: u8 = 12;

/// Most driver instances one boot loads: the platform's drivers and programs
/// (card.compdl and platform.compdl in kernel/kickstart) and an image's own, with room to grow.
pub const MAX_DRIVER_INSTANCES: usize = MAX_INSTANCES;

/// The boot keys driver loading draws on.
#[derive(Clone, Copy)]
pub struct BootKeys {
    pub self_table: RawKey,
    pub untyped: RawKey,
    pub boot_time: RawKey,
    pub root_scheduler: RawKey,
    /// Each online core's boot Time and root Scheduler, by logical index
    pub core_roots: [Option<CoreRoot>; MAX_CPUS],
    pub irq_control: RawKey,
    pub boot_thread: RawKey,
    /// The debug console grant, which every component gets a `WRITE` copy of
    #[cfg(debug_kernel)]
    pub debug_console: RawKey,
}

impl BootKeys {
    pub fn of(boot: &BootState) -> Self {
        Self {
            self_table: boot.self_table_key,
            untyped: boot.boot_untyped_key,
            boot_time: boot.boot_time_key,
            root_scheduler: boot.root_scheduler_key,
            core_roots: boot.core_roots,
            irq_control: boot.irq_control_key,
            boot_thread: boot.boot_thread_key,
            #[cfg(debug_kernel)]
            debug_console: boot.debug_console_key,
        }
    }

    /// What the shared wiring draws on.
    fn authority(&self) -> Authority<'_> {
        Authority {
            untyped: self.untyped,
            boot_time: self.boot_time,
            root_scheduler: self.root_scheduler,
            core_roots: &self.core_roots,
            irq_control: self.irq_control,
            boot_thread: self.boot_thread,
            #[cfg(debug_kernel)]
            debug_console: self.debug_console,
        }
    }
}

/// A loaded driver instance, before its Threads start.
pub struct LoadedDriver<'a> {
    /// The driver or program, from the image's archive
    pub driver: archive::Component<'static>,
    /// The node it drives
    pub node: &'a str,
    pub component: Component,
    /// The driver's first Thread, the one its interrupts wake, in the boot
    /// table
    pub thread: RawKey,
    /// What the driver's init page holds
    pub init: &'a DriverInit,
    /// First slot of the driver's table nothing occupies
    pub first_free_slot: u32,
    /// Physical address of the driver's init page
    #[cfg(test_image)]
    pub init_page: u64,
}

#[cfg(test_image)]
impl LoadedDriver<'_> {
    /// Grant the driver a `SEND` key to the test's report Notification
    /// `notification`, badged `badge`, at the first free slot of its table, and
    /// record it in its init page (`DriverInit::report`), which the driver
    /// signals (`libdevice_driver::report`).
    pub fn grant_report(&self, notification: CarvedId, badge: u64) {
        update_init(self.init_page, |init: &mut DriverInit| {
            let slot = u32::try_from(init.first_free_slot).expect("a slot fits in u32");
            // SAFETY: the driver's retained table; its Threads have not started.
            unsafe { &mut *KeyTable::at_carve(self.component.table_addr) }
                .insert(
                    KeySlot(slot),
                    KeyEntry::new_carved(notification, Rights(Rights::SEND), badge),
                    self.component.guard,
                )
                .unwrap_or_else(|failure| {
                    panic!("report grant failed: {:?}", failure.error.code())
                });
            init.report = libdevice_driver::local_key(init.table, slot).to_wire();
            init.first_free_slot += 1;
        });
    }
}

/// Whether `page` touches a range the kernel drives itself.
fn kernel_owned(page: u64) -> bool {
    kernel_owned_device_ranges()
        .iter()
        .any(|&(start, size)| page < start + size && start < page + PAGE)
}

/// The instances of `drivers`, one archive's drivers and programs whose
/// primary process is `primary` and whose `tcb` roles are `tcb`, on the boot
/// device tree (`Plan::add`, COMPONENTS-61), reporting the nodes it skips;
/// then, unless one of them is the component loader, those of the unpacked
/// `boot.archive`, when one was handed over.
///
/// # Panics
///
/// After the last pass, if a `tcb` role is filled by no instance
/// (COMPONENTS-62). With a component loader, that pass is the loader's.
fn plan(
    drivers: impl Iterator<Item = archive::Component<'static>> + Clone,
    primary: Option<archive::Component<'static>>,
    tcb: impl Iterator<Item = archive::TcbRole<'static>>,
) -> Plan<'static> {
    let tree = device_tree::at_el1().index();
    let report = |skipped| crate::early_println!("🥾 {skipped}");
    let mut plan = Plan::new();
    plan.add(tree, drivers, primary, tcb, kernel_owned, report);
    if plan.filling(archive::COMPONENT_LOADER).is_some() {
        return plan;
    }
    if let Some(late) = crate::boot_archive::handed() {
        plan.add(
            tree,
            late.components(),
            late.primary(),
            late.tcb(),
            kernel_owned,
            report,
        );
    }
    if let Some(role) = plan.unfilled() {
        panic!("🥾 no component fills the tcb role {role}");
    }
    plan
}

/// How many instances [`load_drivers`] loads for `drivers`, `primary` and
/// `tcb`: one per enabled node they serve, skipping the nodes it cannot load,
/// and one per program the primary and the `tcb` lead to. For sizing the boot
/// pools before the nucleus exists.
pub fn instance_count(
    drivers: impl Iterator<Item = archive::Component<'static>> + Clone,
    primary: Option<archive::Component<'static>>,
    tcb: impl Iterator<Item = archive::TcbRole<'static>>,
) -> usize {
    plan(drivers, primary, tcb).instances().len()
}

/// Kickstart's bootstrap environment for the shared wiring.
struct BootEnvironment<'b> {
    builder: &'b Builder<'b>,
    nucleus: RefCell<&'b mut Nucleus<ArchObjectsImpl>>,
    root_scheduler: RawKey,
}

impl BootEnvironment<'_> {
    /// The device Untypeds in `first_slot..first_slot + count` of the boot
    /// table.
    fn pieces(&self, first_slot: u32, count: u32) -> impl Iterator<Item = Piece> {
        (first_slot..first_slot + count).map(|slot| {
            let key = boot_key(slot, 1);
            let region = *self
                .builder
                .entry(key)
                .as_untyped()
                .unwrap_or_else(|error| panic!("🥾 device Untyped {slot}: {:?}", error.code()));
            Piece {
                key,
                base: region.paddr,
                size_bits: region.size_bits,
                used: u64::try_from(region.watermark_bytes()).unwrap_or(u64::MAX),
            }
        })
    }
}

impl Environment for BootEnvironment<'_> {
    fn tree(&self) -> &'static DevTreeIndex<'static, 'static> {
        device_tree::at_el1().index()
    }

    fn write<T>(&self, pages: Pages, offset: u64, value: T) {
        write_init(pages.paddr + offset, value);
    }

    fn update<T, Output>(&self, pages: Pages, update: impl FnOnce(&mut T) -> Output) -> Output {
        update_init(pages.paddr, update)
    }

    fn load_component(
        &self,
        _loader: &Loader<'_>,
        component: &libcomponent_loader::component::Component,
        image: archive::Component<'_>,
        archive_guard: u32,
        slots: &mut SlotCursor,
    ) {
        self.builder
            .load_component(component, image, archive_guard, slots);
    }

    fn device_untypeds(&self) -> impl Iterator<Item = Piece> {
        // The video memory's are the first of them.
        let video_count = video_untypeds().count;
        let range = device_untypeds();
        self.pieces(range.first_slot + video_count, range.count - video_count)
    }

    fn video_untypeds(&self) -> impl Iterator<Item = Piece> {
        let range = video_untypeds();
        self.pieces(range.first_slot, range.count)
    }

    fn device_tree_copy(&self, loader: &Loader<'_>, slots: &mut SlotCursor) -> DeviceTreeCopy {
        let blob = device_tree_blob();
        assert!(
            blob.size <= MAX_DEVICE_TREE_BYTES,
            "🥾 the device tree is larger than {MAX_DEVICE_TREE_BYTES} bytes"
        );
        let pages = u32::try_from(blob.size.div_ceil(PAGE)).unwrap_or(u32::MAX);
        let first = slots.take(pages);
        let incarnation = loader.retype_frames(first, pages).incarnation();
        let base = Builder::contiguous_frames(first, incarnation, pages);
        // SAFETY: both through the kernel's physical window: the blob is
        // reserved for the whole boot, and the Frames were carved just above
        // for this copy alone; the regions do not overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(
                PhysAddr::new(blob.phys).user_to_kernel().as_ptr::<u8>(),
                PhysAddr::new(base).user_to_kernel().as_mut_ptr::<u8>(),
                usize::try_from(blob.size).unwrap_or(0),
            );
        }
        DeviceTreeCopy {
            first,
            incarnation,
            pages,
            len: blob.size,
        }
    }

    fn kernel_owned(&self, page: u64) -> bool {
        kernel_owned(page)
    }

    fn kernel_page_frame(
        &self,
        component: &libcomponent_loader::component::Component,
        page: u64,
        slot: u32,
    ) -> RawKey {
        let table_addr = self.builder.table_address(component.table_key);
        // SAFETY: the component's retained table, borrowed for this bootstrap
        // grant only; no capability invocation overlaps it.
        unsafe { &mut *KeyTable::at_carve(table_addr) }
            .insert(
                KeySlot(slot),
                KeyEntry::new_frame(page, PAGE_BITS, true, Rights(Rights::READ | Rights::WRITE)),
                component.guard,
            )
            .unwrap_or_else(|failure| {
                panic!("🥾 kernel page grant failed: {:?}", failure.error.code())
            })
    }

    fn interrupt_controller(&self, phandle: u32) -> Option<u8> {
        interrupt_controllers().index_of(phandle)
    }

    fn boot_core(&self) -> usize {
        nucleus::core_record::current().index as usize
    }

    fn thread_address(&self, thread: RawKey) -> Option<u64> {
        self.builder
            .entry(thread)
            .thread_id()
            .ok()
            .map(|id| id.address)
    }

    fn own_archive(&self) -> &'static [u8] {
        crate::embed::archive_bytes()
    }

    fn boot_archive(&self) -> &'static [u8] {
        crate::boot_archive::handed_bytes().unwrap_or(&[])
    }

    fn archive_page(&self, archive: &[u8], index: u32, slot: u32) -> RawKey {
        self.builder.retained_page(archive, index, slot)
    }

    fn describe_kernel(&self, handoff: &mut Handoff) {
        for (slot, &phandle) in handoff
            .controllers
            .iter_mut()
            .zip(interrupt_controllers().phandles())
        {
            *slot = u64::from(phandle);
            handoff.controller_count += 1;
        }
        let ranges = kernel_owned_device_ranges();
        assert!(
            ranges.len() <= handoff.kernel_ranges.len(),
            "🥾 the kernel keeps more ranges than a component loader is told"
        );
        for (slot, &(start, size)) in handoff.kernel_ranges.iter_mut().zip(ranges) {
            *slot = [start, size];
            handoff.kernel_range_count += 1;
        }
    }

    fn join_boot_thread(&self) -> bool {
        let mut nucleus = self.nucleus.borrow_mut();
        let Some(root) = self.builder.entry(self.root_scheduler).carved_id().ok() else {
            return false;
        };
        let Some(boot) = nucleus.this_core.current_thread else {
            return false;
        };
        nucleus
            .thread_mut(boot)
            .expect("the boot Thread exists")
            .scheduler = Some(root);
        nucleus.join_scheduler(boot, root);
        true
    }

    fn log(&self, message: fmt::Arguments<'_>) {
        crate::early_println!("🥾 {message}");
    }
}

/// Load one instance of the bundled `drivers` per enabled device tree node
/// they serve and one per program the primary and the `tcb` of `image`, their
/// archive, lead to (`Plan::add`), wire every instance's imports, then,
/// instance by instance, call `before_start` and start its Threads
/// (`wiring::load`). Boot-table slots come from `slots`. Returns how many
/// instances started.
pub fn load_drivers(
    nucleus: &mut Nucleus<ArchObjectsImpl>,
    builder: &Builder<'_>,
    keys: BootKeys,
    drivers: impl Iterator<Item = archive::Component<'static>> + Clone,
    image: archive::Archive<'static>,
    slots: &mut SlotCursor,
    mut before_start: impl FnMut(&LoadedDriver<'_>),
) -> usize {
    let plan = plan(drivers, image.primary(), image.tcb());
    let environment = BootEnvironment {
        builder,
        nucleus: RefCell::new(nucleus),
        root_scheduler: keys.root_scheduler,
    };
    wiring::load(
        &environment,
        builder,
        &keys.authority(),
        &plan,
        None,
        slots,
        |loaded: &Loaded<'_>| {
            before_start(&LoadedDriver {
                driver: loaded.driver,
                node: loaded.node,
                component: builder.with_identities(*loaded.component),
                thread: loaded.thread,
                init: loaded.init,
                first_free_slot: loaded.first_free_slot,
                #[cfg(test_image)]
                init_page: loaded.init_page.paddr,
            });
        },
    )
}
