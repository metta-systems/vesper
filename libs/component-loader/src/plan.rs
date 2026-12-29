//! Which instances an archive loads, and which instance each import links to
//! (COMPONENTS-61).
//!
//! A [`Plan`] collects the instances of every archive loaded so far. Each
//! [`Plan::add`] plans one more archive over the instances already there:
//!
//! - a driver serves each enabled device tree node, under enabled buses only,
//!   that names one of its `compatible` strings or whose path its image list
//!   entry names, unless an instance serves the node already. The first
//!   matching driver takes the node. A node is skipped when its driver serves
//!   only leaf nodes and the node has a child, when its registers do not fit
//!   the init record, or when they touch a page the kernel keeps and the
//!   driver does not say `shares-kernel-page #true`;
//! - programs load by dependency (COMPONENTS-50): the archive's primary
//!   process, then every program the imports of the primary, of the drivers
//!   the archive loads and of the programs found so far name, by component or
//!   with `via every`. An archive without a primary loads every program. For
//!   each `tcb` role of the archives planned so far that no instance fills
//!   (COMPONENTS-62), the first of the role's programs the archive holds
//!   loads too. A program an earlier
//!   archive loaded, by name, does not load again.
//!
//! [`Plan::unfilled`] names a `tcb` role still unfilled, for the caller to
//! fail on after its last pass.
//!
//! An import links to an instance of any archive planned so far: see
//! [`single_exporter`] and [`every_exporter`].

use {
    core::{fmt, ops::Range},
    libdevice_driver::{
        MAX_DEVICE_PAGES, MAX_REGIONS, MAX_RESETS, NONE_INDEX, RESET_NAME_BYTES, Region, Reset,
    },
    libdevicetree::{
        DevTreeIndex, Node, has_path, is_compatible, is_enabled, linked_phandle, node_by_phandle,
        pci::{msi_parent, resets},
        phandle, regions,
    },
    libimage::archive::{Component, Extra, Import, Kind, Link, Provider, TcbRole},
};

/// Most instances a [`Plan`] holds, over all its archives.
pub const MAX_INSTANCES: usize = 32;

/// Most programs one archive holds: the dependency walk marks them in an
/// array this long.
pub const MAX_PROGRAMS: usize = 64;

/// Most instances one import `via every` is linked to: Meddle allows up to
/// `MAX_EVERY_INSTANCES` (4) of them.
pub const MAX_EVERY_EXPORTERS: usize = 4;

/// Most `tcb` roles all the archives of a [`Plan`] require.
pub const MAX_TCB_ROLES: usize = 4;

const PAGE: u64 = 4096;

/// One planned instance: a driver and the node it serves, or a program.
#[derive(Clone)]
pub struct Instance<'t> {
    pub driver: Component<'t>,
    /// Position of the matched string in the driver's `compatible` list
    pub compatible_index: usize,
    /// The node it serves; none for a program, which has no device
    pub node: Option<Node<'t, 't, 't>>,
    pub regions: [Region; MAX_REGIONS],
    pub region_count: usize,
    /// The pages the regions span, sorted: the first `page_count`
    pub pages: [u64; MAX_DEVICE_PAGES],
    pub page_count: usize,
    /// For a PCI host bridge driver: the regions of its MSI controller and
    /// reset controllers, which follow the node's own
    pub pci: PciLinks,
}

/// Where the registers of a PCI host bridge's linked nodes are among its
/// instance's regions.
#[derive(Clone, Copy)]
pub struct PciLinks {
    /// The MSI controller's, when it is another node
    pub msi_region: Option<usize>,
    pub resets: [Reset; MAX_RESETS],
    pub reset_count: usize,
}

impl PciLinks {
    const NONE: Self = Self {
        msi_region: None,
        resets: [Reset {
            region: NONE_INDEX,
            id: 0,
            name: [0; RESET_NAME_BYTES],
        }; MAX_RESETS],
        reset_count: 0,
    };
}

impl<'t> Instance<'t> {
    /// An instance of a program: a driver without a device tree node.
    const fn program(driver: Component<'t>) -> Self {
        Self {
            driver,
            compatible_index: 0,
            node: None,
            regions: [Region { start: 0, size: 0 }; MAX_REGIONS],
            region_count: 0,
            pages: [0; MAX_DEVICE_PAGES],
            page_count: 0,
            pci: PciLinks::NONE,
        }
    }

    /// Add `region` and its pages; its index among the regions (an earlier
    /// one starting at the same address is reused), `None` if it does not fit
    /// the init record.
    fn add_region(&mut self, region: Region) -> Option<usize> {
        if let Some(index) = self.regions[..self.region_count]
            .iter()
            .position(|known| known.start == region.start)
        {
            return Some(index);
        }
        let index = self.region_count;
        *self.regions.get_mut(index)? = region;
        self.region_count += 1;
        let mut page = region.start & !(PAGE - 1);
        while page < region.start + region.size {
            if !self.pages().contains(&page) {
                *self.pages.get_mut(self.page_count)? = page;
                self.page_count += 1;
            }
            page += PAGE;
        }
        Some(index)
    }

    /// The name of the node it serves, for messages.
    pub fn name(&self) -> &str {
        self.node
            .as_ref()
            .and_then(|node| node.name().ok())
            .unwrap_or("-")
    }

    /// The physical pages its registers span, sorted.
    pub fn pages(&self) -> &[u64] {
        &self.pages[..self.page_count]
    }
}

/// Why [`Plan::add`] left a node without an instance.
#[derive(Clone, Copy, Debug)]
pub enum Skip<'t> {
    /// The driver serves only leaf nodes, and this device is on the node
    HasDevice(&'t str),
    TooManyRegisters,
    SharesKernelPage,
}

/// A node [`Plan::add`] skipped, for the caller to report.
#[derive(Clone, Copy, Debug)]
pub struct Skipped<'t> {
    pub driver: &'t str,
    pub node: &'t str,
    pub why: Skip<'t>,
}

impl fmt::Display for Skipped<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { driver, node, why } = self;
        match why {
            Skip::HasDevice(device) => {
                write!(
                    formatter,
                    "Driver {driver}: {node} has {device} on it, skipped"
                )
            }
            Skip::TooManyRegisters => {
                write!(
                    formatter,
                    "Driver {driver}: {node} has too many registers, skipped"
                )
            }
            Skip::SharesKernelPage => write!(
                formatter,
                "Driver {driver}: {node} shares a page with the kernel, skipped"
            ),
        }
    }
}

/// The instances of every archive planned so far, in load order, and the
/// `tcb` roles those archives require.
pub struct Plan<'t> {
    instances: [Option<Instance<'t>>; MAX_INSTANCES],
    count: usize,
    tcb: [Option<TcbRole<'t>>; MAX_TCB_ROLES],
    tcb_count: usize,
}

impl Default for Plan<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'t> Plan<'t> {
    pub const fn new() -> Self {
        Self {
            instances: [const { None }; MAX_INSTANCES],
            count: 0,
            tcb: [None; MAX_TCB_ROLES],
            tcb_count: 0,
        }
    }

    /// Every planned instance, each `Some`, indexed as [`single_exporter`]
    /// and [`every_exporter`] count them.
    pub fn instances(&self) -> &[Option<Instance<'t>>] {
        &self.instances[..self.count]
    }

    /// The index among [`Self::instances`] of the instance filling the `tcb`
    /// role `role`: of the components the role is bound to, the first loaded.
    pub fn filling(&self, role: &str) -> Option<usize> {
        self.tcb()
            .find(|required| required.name() == role)
            .and_then(|required| self.filler(required))
    }

    /// The first `tcb` role of the archives planned so far that no instance
    /// fills (COMPONENTS-62).
    pub fn unfilled(&self) -> Option<&'t str> {
        self.tcb()
            .find(|required| self.filler(*required).is_none())
            .map(|required| required.name())
    }

    fn tcb(&self) -> impl Iterator<Item = TcbRole<'t>> + '_ {
        self.tcb[..self.tcb_count].iter().flatten().copied()
    }

    fn filler(&self, role: TcbRole<'t>) -> Option<usize> {
        role.components().find_map(|name| {
            self.instances().iter().position(|instance| {
                instance
                    .as_ref()
                    .is_some_and(|loaded| loaded.driver.name() == name)
            })
        })
    }

    /// Take in an instance another loader loaded (COMPONENTS-65), after those
    /// already here: one of `driver`, serving the node of `tree` at `path`, or
    /// a program without a path.
    ///
    /// # Panics
    ///
    /// When no node has that path, or as [`Self::add`] does.
    pub fn restore(
        &mut self,
        tree: &'t DevTreeIndex<'t, 't>,
        driver: Component<'t>,
        compatible_index: usize,
        path: Option<&str>,
    ) {
        self.push(path.map_or_else(
            || Instance::program(driver),
            |path| {
                tree.nodes()
                    .find(|node| has_path(node, path))
                    .and_then(|node| plan_instance(tree, driver, compatible_index, &node))
                    .unwrap_or_else(|| panic!("{}: no node {path}", driver.name()))
            },
        ));
    }

    /// Require the `tcb` roles `roles`, those of one archive (COMPONENTS-62).
    ///
    /// # Panics
    ///
    /// When the archives require more than [`MAX_TCB_ROLES`].
    pub fn require(&mut self, roles: impl Iterator<Item = TcbRole<'t>>) {
        for role in roles {
            if !self.tcb().any(|known| known.name() == role.name()) {
                assert!(
                    self.tcb_count < MAX_TCB_ROLES,
                    "the archives require more than {MAX_TCB_ROLES} tcb roles"
                );
                self.tcb[self.tcb_count] = Some(role);
                self.tcb_count += 1;
            }
        }
    }

    /// Plan the drivers and programs of `components`, one archive's, whose
    /// primary process is `primary` and whose `tcb` roles are `tcb`, over the
    /// device tree `tree`. `kernel_owned` says whether the kernel keeps a
    /// page; each skipped node goes to `skipped`. Returns where the new
    /// instances are among [`Self::instances`].
    ///
    /// # Panics
    ///
    /// When the instances would exceed [`MAX_INSTANCES`], the archive holds
    /// more than [`MAX_PROGRAMS`] programs, or the archives more than
    /// [`MAX_TCB_ROLES`] `tcb` roles.
    pub fn add(
        &mut self,
        tree: &'t DevTreeIndex<'t, 't>,
        components: impl Iterator<Item = Component<'t>> + Clone,
        primary: Option<Component<'t>>,
        tcb: impl Iterator<Item = TcbRole<'t>>,
        kernel_owned: impl Fn(u64) -> bool,
        mut skipped: impl FnMut(Skipped<'t>),
    ) -> Range<usize> {
        let first = self.count;
        let drivers = components
            .clone()
            .filter(|component| component.kind() == Kind::Driver);
        for node in tree.nodes() {
            // A node is driven only when it and every bus above it are enabled: a
            // disabled bus disables what sits on it (QEMU disables a PCI bridge
            // and leaves its children's status alone; the stock Raspberry Pi 4
            // tree disables SPI0 and keeps its `spidev@0` child enabled).
            if !is_enabled(&node) || !ancestors_enabled(&node) || self.serves(&node) {
                continue;
            }
            // A node the manifest names by path takes compatible index 0.
            let Some((driver, compatible_index)) = drivers.clone().find_map(|driver| {
                driver
                    .compatible()
                    .position(|entry| is_compatible(&node, entry))
                    .or_else(|| {
                        driver
                            .nodes()
                            .any(|path| has_path(&node, path))
                            .then_some(0)
                    })
                    .map(|index| (driver, index))
            }) else {
                continue;
            };
            let skip = |why| Skipped {
                driver: driver.name(),
                node: node.name().unwrap_or("?"),
                why,
            };
            if driver.leaf_nodes_only()
                && let Some(device) = node.children().next()
            {
                skipped(skip(Skip::HasDevice(device.name().unwrap_or("a device"))));
                continue;
            }
            let Some(instance) = plan_instance(tree, driver, compatible_index, &node) else {
                skipped(skip(Skip::TooManyRegisters));
                continue;
            };
            if !driver.shares_kernel_page()
                && instance.pages().iter().any(|&page| kernel_owned(page))
            {
                skipped(skip(Skip::SharesKernelPage));
                continue;
            }
            self.push(instance);
        }

        // Programs have no node: one instance each, of those the walk reaches.
        let programs = components.filter(|component| component.kind() == Kind::Program);
        assert!(
            programs.clone().count() <= MAX_PROGRAMS,
            "an archive holds more than {MAX_PROGRAMS} programs"
        );
        let mut reached = [primary.is_none(); MAX_PROGRAMS];
        for (index, program) in programs.clone().enumerate() {
            reached[index] |= primary.is_some_and(|primary| primary.name() == program.name());
        }
        // A `tcb` role of this archive or an earlier one that no instance
        // fills yet takes the first of its programs this archive holds.
        self.require(tcb);
        for role in self.tcb().filter(|role| self.filler(*role).is_none()) {
            if let Some(index) = role
                .components()
                .find_map(|name| programs.clone().position(|program| program.name() == name))
            {
                reached[index] = true;
            }
        }
        let loaded_drivers = first..self.count;
        loop {
            let mut grew = false;
            for (index, program) in programs.clone().enumerate() {
                if reached[index] {
                    continue;
                }
                let mut importers = self.instances[loaded_drivers.clone()]
                    .iter()
                    .flatten()
                    .map(|instance| instance.driver)
                    .chain(primary)
                    .chain(
                        programs
                            .clone()
                            .enumerate()
                            .filter(|&(other, _)| reached[other])
                            .map(|(_, other)| other),
                    );
                if importers.any(|importer| imports_from(importer, program)) {
                    reached[index] = true;
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        for (index, program) in programs.enumerate() {
            let loaded = self.instances().iter().flatten().any(|instance| {
                instance.node.is_none() && instance.driver.name() == program.name()
            });
            if reached[index] && !loaded {
                self.push(Instance::program(program));
            }
        }
        first..self.count
    }

    fn push(&mut self, instance: Instance<'t>) {
        assert!(
            self.count < MAX_INSTANCES,
            "{} on {} is past {MAX_INSTANCES} instances",
            instance.driver.name(),
            instance.name()
        );
        self.instances[self.count] = Some(instance);
        self.count += 1;
    }

    /// Whether a planned instance serves `node`.
    fn serves(&self, node: &Node<'_, '_, '_>) -> bool {
        self.instances().iter().flatten().any(|instance| {
            instance
                .node
                .as_ref()
                .is_some_and(|served| same_node(served, node))
        })
    }
}

/// Whether one of `importer`'s imports names `program` as its provider, by
/// component or with `via every`, for an interface `program` exports.
fn imports_from(importer: Component<'_>, program: Component<'_>) -> bool {
    importer.imports().any(|import| {
        program.exports_interface(import.interface(), import.type_code())
            && import.providers().any(|provider| match provider {
                Provider::Component(name) => name == program.name(),
                Provider::Every(_) => true,
                Provider::Device(_) => false,
            })
    })
}

/// The physical pages `node`'s registers span, sorted and deduplicated, with
/// its register ranges; `None` if they do not fit the init record. A PCI host
/// bridge driver's instance also spans the first register range of its MSI
/// controller, when that is another node, and of each of its reset
/// controllers.
fn plan_instance<'t>(
    tree: &'t DevTreeIndex<'t, 't>,
    driver: Component<'t>,
    compatible_index: usize,
    node: &Node<'t, 't, 't>,
) -> Option<Instance<'t>> {
    let mut instance = Instance {
        driver,
        compatible_index,
        node: Some(node.clone()),
        regions: [Region::default(); MAX_REGIONS],
        region_count: 0,
        pages: [0; MAX_DEVICE_PAGES],
        page_count: 0,
        pci: PciLinks::NONE,
    };
    let first_region = |linked: &Node<'_, '_, '_>| {
        regions(linked)
            .find(|region| region.size != 0)
            .map(|region| Region {
                start: region.start,
                size: region.size,
            })
    };
    for region in regions(node) {
        if region.size == 0 {
            continue;
        }
        instance.add_region(Region {
            start: region.start,
            size: region.size,
        })?;
    }
    if driver.extra() == Extra::PciHost {
        if let Some(controller) = msi_parent(tree, node).filter(|parent| !same_node(parent, node)) {
            instance.pci.msi_region = Some(instance.add_region(first_region(&controller)?)?);
        }
        for reset in resets(tree, node).take(MAX_RESETS) {
            let controller = node_by_phandle(tree, reset.controller)?;
            let region = instance.add_region(first_region(&controller)?)?;
            let mut name = [0; RESET_NAME_BYTES];
            let length = reset.name.len().min(RESET_NAME_BYTES);
            name[..length].copy_from_slice(&reset.name.as_bytes()[..length]);
            instance.pci.resets[instance.pci.reset_count] = Reset {
                region: region as u64,
                id: u64::from(reset.id),
                name,
            };
            instance.pci.reset_count += 1;
        }
    }
    instance.pages[..instance.page_count].sort_unstable();
    Some(instance)
}

/// Whether every ancestor of `node` is enabled.
fn ancestors_enabled(node: &Node<'_, '_, '_>) -> bool {
    let mut current = node.parent();
    while let Some(ancestor) = current {
        if !is_enabled(&ancestor) {
            return false;
        }
        current = ancestor.parent();
    }
    true
}

/// The node `links` lead to from `node` (none for a program, which has no
/// node, so its chain starts with `compatible`): a property step reads the
/// first cell of the current node's property as the phandle of the next node,
/// a `parent` step goes up to the bus the current node sits on (a panel's SPI
/// controller), and a `compatible` first step starts from the first enabled
/// node with that string (a disabled node has no instance; the Raspberry Pi
/// trees describe the Arasan controller twice, once disabled, at one address).
pub fn follow_links<'t>(
    tree: &'t DevTreeIndex<'t, 't>,
    node: Option<&Node<'t, 't, 't>>,
    links: libimage::archive::Links<'_>,
) -> Option<Node<'t, 't, 't>> {
    let mut current = node.cloned();
    for (index, link) in links.iter().enumerate() {
        current = Some(match link {
            Link::Property(property) => {
                node_by_phandle(tree, linked_phandle(current.as_ref()?, property)?)?
            }
            Link::Compatible(compatible) if index == 0 => tree
                .nodes()
                .find(|candidate| is_enabled(candidate) && is_compatible(candidate, compatible))?,
            Link::Compatible(_) => return None,
            Link::Parent => current.as_ref()?.parent()?,
        });
    }
    current
}

/// Whether two views of the device tree name the same node.
pub fn same_node(first: &Node<'_, '_, '_>, second: &Node<'_, '_, '_>) -> bool {
    first.name().ok() == second.name().ok() && phandle(first) == phandle(second)
}

/// An import's providers for messages, as `imports.if` spells them: each a
/// device tree chain, its steps separated by commas, or a component name,
/// separated by `or`.
pub struct Provided<'a>(pub Import<'a>);

impl fmt::Display for Provided<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (place, provider) in self.0.providers().enumerate() {
            if place > 0 {
                formatter.write_str(" or ")?;
            }
            match provider {
                Provider::Device(links) => {
                    formatter.write_str("device ")?;
                    for (index, link) in links.iter().enumerate() {
                        if index > 0 {
                            formatter.write_str(", ")?;
                        }
                        match link {
                            Link::Property(property) => formatter.write_str(property)?,
                            Link::Compatible(compatible) => {
                                write!(formatter, "compatible \"{compatible}\"")?;
                            }
                            Link::Parent => formatter.write_str("parent")?,
                        }
                    }
                }
                Provider::Component(name) => write!(formatter, "component {name}")?,
                Provider::Every(max) => write!(formatter, "every max {max}")?,
            }
        }
        Ok(())
    }
}

/// The instance among `instances` the providers of `import` (by device tree
/// chain or component name) find for the client `client`: the first provider
/// that finds an exporter names it, and one that finds several stops the
/// search (`Err` with their count).
pub fn single_exporter<'t>(
    tree: &'t DevTreeIndex<'t, 't>,
    instances: &[Option<Instance<'t>>],
    client: &Instance<'t>,
    import: &Import<'_>,
) -> Result<Option<usize>, usize> {
    let mut exporter = Ok(None);
    for provider in import.providers() {
        exporter = match provider {
            Provider::Device(links) => {
                let target = follow_links(tree, client.node.as_ref(), links);
                Ok(instances.iter().position(|candidate| {
                    candidate.as_ref().is_some_and(|candidate| {
                        target.as_ref().is_some_and(|target| {
                            candidate
                                .node
                                .as_ref()
                                .is_some_and(|node| same_node(node, target))
                        }) && candidate
                            .driver
                            .exports_interface(import.interface(), import.type_code())
                    })
                }))
            }
            Provider::Component(name) => {
                component_exporter(instances, name, import.interface(), import.type_code())
            }
            // Meddle allows `every` only as the one provider of an import,
            // which [`every_exporter`] links instead.
            Provider::Every(_) => Ok(None),
        };
        if !matches!(exporter, Ok(None)) {
            break;
        }
    }
    exporter
}

/// The instances an import `via every max max` links for the client at
/// `client`: every instance but the client that exports the interface, in
/// load order, at most `max` (and [`MAX_EVERY_EXPORTERS`]) of them, written to
/// `exporters`. Returns how many were written and how many more export it.
pub fn every_exporter(
    instances: &[Option<Instance<'_>>],
    client: usize,
    import: &Import<'_>,
    max: u64,
    exporters: &mut [usize; MAX_EVERY_EXPORTERS],
) -> (usize, usize) {
    let max = usize::try_from(max)
        .unwrap_or(usize::MAX)
        .min(MAX_EVERY_EXPORTERS);
    let (mut found, mut beyond) = (0, 0);
    for (index, candidate) in instances.iter().enumerate() {
        let exports = index != client
            && candidate.as_ref().is_some_and(|candidate| {
                candidate
                    .driver
                    .exports_interface(import.interface(), import.type_code())
            });
        if !exports {
            continue;
        }
        if found < max {
            exporters[found] = index;
            found += 1;
        } else {
            beyond += 1;
        }
    }
    (found, beyond)
}

/// The one instance of the image list component `name` that exports
/// `interface` at `type_code`: `Ok(None)` when no instance does, and `Err`
/// with their count when more than one does.
fn component_exporter(
    instances: &[Option<Instance<'_>>],
    name: &str,
    interface: &str,
    type_code: u64,
) -> Result<Option<usize>, usize> {
    let mut exporters = instances
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            candidate.as_ref().is_some_and(|candidate| {
                let component = candidate.driver;
                component.name() == name && component.exports_interface(interface, type_code)
            })
        })
        .map(|(index, _)| index);
    let first = exporters.next();
    let count = usize::from(first.is_some()) + exporters.count();
    match (first, count) {
        (None, _) => Ok(None),
        (Some(_), 1) => Ok(first),
        (Some(_), count) => Err(count),
    }
}
