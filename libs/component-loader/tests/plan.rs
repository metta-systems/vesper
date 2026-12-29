//! Host tests of planning archives over a device tree (COMPONENTS-61): which
//! nodes get a driver instance, which programs the primary and the `tcb`
//! (COMPONENTS-62) lead to, and how a second archive's imports link to the
//! first one's instances.

#[cfg(test)]
mod tests {
    use {
        libcomponent_metadata::{
            Link, Provider,
            archive::{
                Archive, ComponentEntry, Extra, ImportEntry, Kind, ROOT_DISPATCHER, Settings, write,
            },
        },
        libdevicetree::{DevTreeIndex, DeviceTree},
        vesper_component_loader::plan::{Plan, Skip, Skipped, every_exporter, single_exporter},
    };

    const FIXTURE: &[u8] = include_bytes!("fixtures/plan.dtb");

    /// The page of `timer@4000`, which the tests say the kernel keeps.
    const KERNEL_PAGE: u64 = 0x4000;

    /// Index the fixture and run `check` on it.
    fn with_tree(check: impl FnOnce(&DevTreeIndex<'_, '_>)) {
        let words: Vec<u32> = FIXTURE
            .chunks(4)
            .map(|chunk| {
                let mut word = [0; 4];
                word[..chunk.len()].copy_from_slice(chunk);
                u32::from_ne_bytes(word)
            })
            .collect();
        // SAFETY: `words` holds the blob u32-aligned, and outlives the tree.
        let raw = unsafe { DeviceTree::blob_from_raw(words.as_ptr().cast()) }.expect("valid DTB");
        let layout = DeviceTree::index_layout(&raw).expect("index layout");
        let mut buffer = vec![0_u8; layout.size() + layout.align()];
        let tree = DeviceTree::new(raw, &mut buffer).expect("index");
        check(tree.index());
    }

    fn settings() -> Settings {
        Settings {
            nodes: Vec::new(),
            budget_ns: 0,
            memory_bits: 0,
            extra: Extra::Nothing,
            layout: false,
            device_tree: false,
            leaf_nodes_only: false,
            shares_kernel_page: false,
            priority: 0,
            cores: 0,
            threads: Vec::new(),
        }
    }

    fn component(name: &str, kind: Kind) -> ComponentEntry {
        ComponentEntry {
            name: name.to_owned(),
            kind,
            segments: Vec::new(),
            entry: Some(0),
            fp_simd: false,
            exports: Vec::new(),
            interfaces: Vec::new(),
            imports: Vec::new(),
            mappings: Vec::new(),
            compatible: Vec::new(),
            relocations: Vec::new(),
            settings: Some(settings()),
        }
    }

    fn driver(name: &str, compatible: &str) -> ComponentEntry {
        ComponentEntry {
            compatible: vec![compatible.to_owned()],
            ..component(name, Kind::Driver)
        }
    }

    fn program(name: &str) -> ComponentEntry {
        component(name, Kind::Program)
    }

    /// `entry` exporting `interface`.
    fn exporting(mut entry: ComponentEntry, interface: &str) -> ComponentEntry {
        entry
            .interfaces
            .push((interface.to_owned(), type_code(interface)));
        entry
    }

    /// `entry` importing `interface` from `provider`.
    fn importing(mut entry: ComponentEntry, interface: &str, provider: Provider) -> ComponentEntry {
        entry.imports.push(ImportEntry {
            interface: interface.to_owned(),
            type_code: type_code(interface),
            function: 0,
            providers: vec![provider],
            data_bytes: 0,
            placement_slots: 0,
            has_channel: false,
            channel_control_pages: 0,
            channel_pages: 0,
            node_badged: false,
            lends: false,
            export: String::new(),
        });
        entry
    }

    fn type_code(interface: &str) -> u64 {
        interface.bytes().map(u64::from).sum()
    }

    fn by_component(name: &str) -> Provider {
        Provider::Component(name.to_owned())
    }

    /// The platform's archive: drivers for every fixture node, the log server,
    /// the HID program a UART imports from `via every`, the root dispatcher,
    /// a filesystem server and a program nothing imports.
    fn platform() -> Vec<ComponentEntry> {
        let mut sd = driver("sd", "test,sd");
        sd.settings.as_mut().unwrap().leaf_nodes_only = true;
        vec![
            importing(
                importing(driver("uart", "test,uart"), "log_v1", by_component("log")),
                "input_v1",
                Provider::Every(2),
            ),
            sd,
            driver("timer", "test,timer"),
            driver("gpio", "test,gpio"),
            exporting(program("log"), "log_v1"),
            exporting(program("hid"), "input_v1"),
            program("dispatcher"),
            importing(
                exporting(program("fs"), "fs_v1"),
                "log_v1",
                by_component("log"),
            ),
            program("stray"),
        ]
    }

    /// A shell, the primary of `boot.archive`, that imports the filesystem
    /// server and a UART's serial output through the device tree.
    fn shell() -> ComponentEntry {
        importing(
            importing(program("shell"), "fs_v1", by_component("fs")),
            "serial_v1",
            Provider::Device(vec![Link::Compatible("test,uart".to_owned())]),
        )
    }

    /// The `tcb` binding the root dispatcher role to `dispatcher`.
    fn tcb() -> Vec<(String, Vec<String>)> {
        vec![(ROOT_DISPATCHER.to_owned(), vec!["dispatcher".to_owned()])]
    }

    fn names(plan: &Plan<'_>) -> Vec<String> {
        plan.instances()
            .iter()
            .flatten()
            .map(|instance| format!("{} {}", instance.driver.name(), instance.name()))
            .collect()
    }

    fn plan_into<'t>(
        plan: &mut Plan<'t>,
        tree: &'t DevTreeIndex<'t, 't>,
        archive: &Archive<'t>,
        skipped: &mut Vec<String>,
    ) -> core::ops::Range<usize> {
        plan.add(
            tree,
            archive.components(),
            archive.primary(),
            archive.tcb(),
            |page| page == KERNEL_PAGE,
            |skip: Skipped<'_>| skipped.push(skip.to_string()),
        )
    }

    #[test]
    fn drivers_serve_enabled_nodes_and_programs_follow_the_primary() {
        let mut entries = platform();
        entries.push(shell());
        let primary = entries.len() - 1;
        let bytes = write(&entries, &[], &[], Some(primary), &tcb());
        let archive = Archive::open(&bytes).unwrap();
        with_tree(|tree| {
            let mut plan = Plan::new();
            let mut skipped = Vec::new();
            let added = plan_into(&mut plan, tree, &archive, &mut skipped);
            assert_eq!(added, 0..plan.instances().len());
            assert_eq!(plan.filling(ROOT_DISPATCHER), Some(3));
            assert_eq!(plan.unfilled(), None);
            assert_eq!(
                names(&plan),
                [
                    "uart uart@1000",
                    // The UART imports `log` by name and `hid` with `via every`;
                    // the tcb requires `dispatcher`; the shell leads to `fs`;
                    // nothing reaches `stray`.
                    "log -",
                    "hid -",
                    "dispatcher -",
                    "fs -",
                    "shell -",
                ],
                "the disabled UART and the GPIO controller on the disabled bus get none"
            );
            assert_eq!(
                skipped,
                [
                    "Driver sd: sd@3000 has wifi@1 on it, skipped",
                    "Driver timer: timer@4000 shares a page with the kernel, skipped",
                ]
            );
        });
    }

    #[test]
    fn an_archive_without_a_primary_loads_every_program() {
        let bytes = write(&platform(), &[], &[], None, &[]);
        let archive = Archive::open(&bytes).unwrap();
        with_tree(|tree| {
            let mut plan = Plan::new();
            plan_into(&mut plan, tree, &archive, &mut Vec::new());
            assert_eq!(
                names(&plan),
                [
                    "uart uart@1000",
                    "log -",
                    "hid -",
                    "dispatcher -",
                    "fs -",
                    "stray -"
                ]
            );
        });
    }

    #[test]
    fn a_second_archive_links_to_the_first_ones_instances() {
        let first = write(&platform(), &[], &[], None, &tcb());
        // `boot.archive` brings the shell, and its own copies of the UART
        // driver and of `fs`, which the first archive loaded already.
        let second = write(
            &[
                shell(),
                driver("uart", "test,uart"),
                importing(
                    exporting(program("fs"), "fs_v1"),
                    "log_v1",
                    by_component("log"),
                ),
            ],
            &[],
            &[],
            Some(0),
            &[],
        );
        let (first, second) = (
            Archive::open(&first).unwrap(),
            Archive::open(&second).unwrap(),
        );
        with_tree(|tree| {
            let mut plan = Plan::new();
            let platform = plan_into(&mut plan, tree, &first, &mut Vec::new());
            let late = plan_into(&mut plan, tree, &second, &mut Vec::new());
            assert_eq!(
                late,
                platform.end..platform.end + 1,
                "only the shell is new"
            );
            let instances = plan.instances();
            let shell = instances[late.start].as_ref().unwrap();
            assert_eq!(shell.driver.name(), "shell");

            let mut imports = shell.driver.imports();
            let fs = imports.next().unwrap();
            let fs_index = single_exporter(tree, instances, shell, &fs)
                .unwrap()
                .unwrap();
            assert_eq!(instances[fs_index].as_ref().unwrap().driver.name(), "fs");
            let serial = imports.next().unwrap();
            // The UART exports no `serial_v1`, so the chain finds no exporter.
            assert_eq!(single_exporter(tree, instances, shell, &serial), Ok(None));
        });
    }

    #[test]
    fn every_links_each_exporter_but_the_client() {
        let entries = vec![
            exporting(
                importing(program("a"), "display_v1", Provider::Every(1)),
                "display_v1",
            ),
            exporting(program("b"), "display_v1"),
            exporting(program("c"), "display_v1"),
        ];
        let bytes = write(&entries, &[], &[], None, &[]);
        let archive = Archive::open(&bytes).unwrap();
        with_tree(|tree| {
            let mut plan = Plan::new();
            plan_into(&mut plan, tree, &archive, &mut Vec::new());
            let instances = plan.instances();
            let client = instances[0].as_ref().unwrap();
            let import = client.driver.imports().next().unwrap();
            let mut exporters = [0; 4];
            assert_eq!(
                every_exporter(instances, 0, &import, 1, &mut exporters),
                (1, 1),
                "`max 1` links `b` and counts `c` beyond it"
            );
            assert_eq!(exporters[0], 1);
        });
    }

    /// A `tcb` role the first archive requires and does not hold stays
    /// unfilled until a later archive brings a program it is bound to, which
    /// then loads though nothing imports it (COMPONENTS-62).
    #[test]
    fn a_later_archive_fills_a_tcb_role() {
        let first = write(&[shell()], &[], &[], Some(0), &tcb());
        let second = write(
            &[program("stray"), program("dispatcher")],
            &[],
            &[],
            Some(0),
            &[],
        );
        let (first, second) = (
            Archive::open(&first).unwrap(),
            Archive::open(&second).unwrap(),
        );
        with_tree(|tree| {
            let mut plan = Plan::new();
            plan_into(&mut plan, tree, &first, &mut Vec::new());
            assert_eq!(plan.unfilled(), Some(ROOT_DISPATCHER));
            assert_eq!(plan.filling(ROOT_DISPATCHER), None);
            let late = plan_into(&mut plan, tree, &second, &mut Vec::new());
            assert_eq!(names(&plan)[late], ["stray -", "dispatcher -"]);
            assert_eq!(plan.unfilled(), None);
            assert_eq!(plan.filling(ROOT_DISPATCHER), Some(2));
        });
    }

    #[test]
    fn skips_explain_themselves() {
        let skipped = Skipped {
            driver: "sd",
            node: "sd@3000",
            why: Skip::TooManyRegisters,
        };
        assert_eq!(
            skipped.to_string(),
            "Driver sd: sd@3000 has too many registers, skipped"
        );
    }
}
