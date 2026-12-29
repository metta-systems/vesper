//! Component declaration lists (`image.compdl`): what an image bundles, in KDL.
//!
//! ```kdl
//! include "kernel/kickstart/platform.compdl"
//!
//! driver "uart" {
//!     binary "uart-pl011"
//! }
//!
//! program "shell" {
//!     binary "shell"
//!     binding "console_v1" {
//!         role "console"
//!     }
//! }
//!
//! // Several programs of one binary.
//! binary "every-echo" {
//!     program "echo_a"
//!     program "echo_b" {
//!         cores 1
//!     }
//! }
//! ```
//!
//! A component's interfaces are in its ELF (`libcomponent-metadata`), not in
//! the list. A `role` binds the providers its `via role` imports try, in
//! order, once for the whole image:
//!
//! ```kdl
//! role "usb_host" {
//!     device compatible "brcm,bcm2708-usb"
//!     component "xhci"
//! }
//! ```
//!
//! A path in a list is looked for in the list's own directory, then in the
//! directories `alruna` gives (`VESPER_LIST_DIRECTORIES`), in order (as `-I` of
//! `meddler`).
//! It cannot be absolute or contain `..`.
//!
//! `schemas/component-list.schema.kdl` says what a list may hold; every list is
//! checked against it as it is read.

use {
    crate::{
        DEFAULT_DRIVER_BUDGET_NS, DEFAULT_DRIVER_MEMORY, DriverEntry, ManifestEntry, PieEntry,
        ResourceEntry, Settings, rerun_if_changed, schema::Schema,
    },
    kdl::{KdlDocument, KdlNode, KdlValue},
    libcomponent_metadata::{Link, Provider},
    std::{
        fs,
        path::{Component, Path, PathBuf},
    },
};

/// The schema of component declaration lists.
const SCHEMA: &str = include_str!("../../../schemas/component-list.schema.kdl");

/// A list being read: where it is, and the include directories its paths are
/// looked for in after its own.
#[derive(Clone, Copy)]
struct List<'a> {
    path: &'a Path,
    include: &'a [PathBuf],
}

impl List<'_> {
    /// The directories searched, in order.
    fn directories(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(self.path.parent().unwrap_or(Path::new(".")))
            .chain(self.include.iter().map(PathBuf::as_path))
    }

    /// Where `relative` is, if it is in any of the directories.
    fn find(&self, relative: &str) -> Option<PathBuf> {
        assert!(
            Path::new(relative)
                .components()
                .all(|component| matches!(component, Component::Normal(_))),
            "{}: `{relative}` must be relative to an include directory, without `..`",
            self.path.display()
        );
        self.directories()
            .map(|directory| directory.join(relative))
            .find(|path| path.exists())
    }

    /// Where `relative` is.
    fn locate(&self, relative: &str) -> PathBuf {
        self.find(relative).unwrap_or_else(|| {
            panic!(
                "{}: `{relative}` is in none of {:?}",
                self.path.display(),
                self.directories().collect::<Vec<_>>()
            )
        })
    }

    /// Where the arguments of `node` are.
    fn locate_all(&self, node: &KdlNode) -> Vec<PathBuf> {
        strings(node)
            .iter()
            .map(|relative| self.locate(relative))
            .collect()
    }
}

/// What a list and the lists it includes declare, with the paths found.
#[derive(Default)]
pub struct Manifest {
    /// The nucleus binary
    pub(crate) nucleus: Option<String>,
    /// The `privileged` and `cpu-start` entries
    pub(crate) pie_entries: Vec<PieEntry>,
    pub(crate) drivers: Vec<DriverEntry>,
    /// The `component` and `program` entries, in order
    pub(crate) components: Vec<ManifestEntry>,
    pub(crate) resources: Vec<ResourceEntry>,
    /// The `withhold` compatible strings
    pub(crate) withheld: Vec<String>,
    /// Each `role`'s name and the providers it is bound to, in order
    pub(crate) roles: Vec<(String, Vec<Provider>)>,
    /// The list `kickstart` names: what Kickstart bundles, when this list is
    /// only the card's `boot.archive`'s
    pub(crate) kickstart: Option<PathBuf>,
    /// The name of the entry `primary` names, started first
    pub(crate) primary: Option<String>,
    /// Each role of the `tcb` (COMPONENTS-62) and the components the list
    /// binds it to, in order
    pub(crate) tcb: Vec<(String, Vec<String>)>,
}

impl Manifest {
    /// The list at `path` with the `first` lists (the BSP's roles lists, and
    /// for Kickstart its boot set) and the lists its `include` names merged
    /// in, each registered for rebuilds. The paths in all of them are looked
    /// for in the `include` directories.
    ///
    /// The `first` lists come first, as if the list included them. An
    /// included list holds entries several images share (Kickstart's boot set,
    /// the platform's drivers): its entries come before the including list's
    /// own, in include order, and it may include further lists. A list included
    /// more than once is merged once, where it is first included. The merged
    /// list has at most one `nucleus`, one `kickstart`, one `primary`, which
    /// names one of its components, programs or drivers, and one `tcb`, whose roles it
    /// binds to components only, and no two of its entries, two resources or
    /// two roles share a name (the nucleus is named [`crate::NUCLEUS_NAME`]).
    ///
    /// # Panics
    ///
    /// If a list cannot be read, breaks the schema or these rules, or
    /// includes itself through other lists.
    pub fn read(path: &Path, include: &[PathBuf], first: &[PathBuf]) -> Self {
        let mut manifest = Self::default();
        let mut merged = Vec::new();
        for list in first {
            manifest.merge(list, include, &mut Vec::new(), &mut merged);
        }
        manifest.merge(path, include, &mut Vec::new(), &mut merged);
        manifest.check_unique_names(path);
        manifest.check_primary(path);
        manifest.bind_tcb(path);
        manifest
    }

    /// Put in each `tcb` role of the merged list at `path` the components its
    /// `role` entry binds it to; panic if no entry binds it, or one binds it
    /// to a device.
    fn bind_tcb(&mut self, path: &Path) {
        for (role, components) in &mut self.tcb {
            let (_, providers) = self
                .roles
                .iter()
                .find(|(name, _)| name == role)
                .unwrap_or_else(|| {
                    panic!(
                        "{}: `tcb` names role `{role}`, which no `role` entry binds (including the lists it includes)",
                        path.display()
                    )
                });
            *components = providers
                .iter()
                .map(|provider| match provider {
                    Provider::Component(name) => name.clone(),
                    _ => panic!(
                        "{}: `tcb` role `{role}` binds {provider:?}: a tcb role binds components only",
                        path.display()
                    ),
                })
                .collect();
        }
    }

    /// Panic if an entry of the list at `path`, a `boot.archive`'s, is in
    /// `early` too, the list Kickstart bundles: it would be loaded from there.
    pub fn check_apart(&self, path: &Path, early: &Self) {
        let entries = |manifest: &Self| -> Vec<String> {
            manifest
                .components
                .iter()
                .chain(manifest.drivers.iter().map(|driver| &driver.component))
                .map(|entry| entry.name.clone())
                .collect()
        };
        let loaded = entries(early);
        for name in entries(self) {
            assert!(
                !loaded.contains(&name),
                "{}: `{name}` is in the list `kickstart` names too",
                path.display()
            );
        }
    }

    /// Panic if the `primary` of the merged list at `path` names none of its
    /// components, programs or drivers.
    fn check_primary(&self, path: &Path) {
        if let Some(primary) = &self.primary {
            assert!(
                self.components
                    .iter()
                    .chain(self.drivers.iter().map(|driver| &driver.component))
                    .any(|entry| entry.name == *primary),
                "{}: `primary` names `{primary}`, which is no component, program or driver (including the lists it includes)",
                path.display()
            );
        }
    }

    /// Append the list at `path`, after the lists it includes. `reading` holds
    /// the lists whose includes are being merged (to refuse a cycle), `merged`
    /// those already appended.
    fn merge(
        &mut self,
        path: &Path,
        include: &[PathBuf],
        reading: &mut Vec<PathBuf>,
        merged: &mut Vec<PathBuf>,
    ) {
        let canonical = path
            .canonicalize()
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        if merged.contains(&canonical) {
            return;
        }
        assert!(
            !reading.contains(&canonical),
            "{}: includes itself through {}",
            path.display(),
            reading
                .iter()
                .map(|list| list.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let list = List { path, include };
        let document = parse(path);
        reading.push(canonical.clone());
        for included_path in document
            .get("include")
            .map_or_default(|node| list.locate_all(node))
        {
            self.merge(&included_path, include, reading, merged);
        }
        reading.pop();
        self.append(list, &document);
        merged.push(canonical);
    }

    /// Append what `document`, the `list`, declares itself.
    fn append(&mut self, list: List<'_>, document: &KdlDocument) {
        for node in document.nodes() {
            match node.name().value() {
                "nucleus" => {
                    assert!(
                        self.nucleus.is_none(),
                        "{}: a second `nucleus` (including the lists it includes)",
                        list.path.display()
                    );
                    self.nucleus = Some(binary(node));
                }
                "kickstart" => {
                    assert!(
                        self.kickstart.is_none(),
                        "{}: a second `kickstart` (including the lists it includes)",
                        list.path.display()
                    );
                    self.kickstart = Some(list.locate(&argument(node)));
                }
                "primary" => {
                    assert!(
                        self.primary.is_none(),
                        "{}: a second `primary` (including the lists it includes)",
                        list.path.display()
                    );
                    self.primary = Some(argument(node));
                }
                "tcb" => {
                    assert!(
                        self.tcb.is_empty(),
                        "{}: a second `tcb` (including the lists it includes)",
                        list.path.display()
                    );
                    self.tcb = node
                        .children()
                        .map_or(&[][..], KdlDocument::nodes)
                        .iter()
                        .map(|role| (argument(role), Vec::new()))
                        .collect();
                }
                "withhold" => self.withheld.extend(strings(node)),
                key @ ("privileged" | "cpu-start") => self.pie_entries.push(PieEntry {
                    key: key.to_string(),
                    name: identifier(list, node),
                    binary: binary(node),
                }),
                "driver" => {
                    let entry = component_entry(list, node, binary(node));
                    self.drivers.push(DriverEntry {
                        settings: settings_of(list, "driver", &entry.name, node),
                        component: ManifestEntry {
                            active: true,
                            ..entry
                        },
                    });
                }
                "component" => {
                    self.components
                        .push(component_entry(list, node, binary(node)));
                }
                "program" => {
                    self.components
                        .push(program_entry(list, node, binary(node)));
                }
                "binary" => {
                    let programs = node.children().map_or(&[][..], KdlDocument::nodes);
                    for program in programs
                        .iter()
                        .filter(|child| child.name().value() == "program")
                    {
                        self.components
                            .push(program_entry(list, program, argument(node)));
                    }
                }
                "resource" => {
                    let file = node
                        .get("file")
                        .and_then(KdlValue::as_string)
                        .expect("a file, by the schema");
                    self.resources.push(ResourceEntry {
                        name: identifier(list, node),
                        // It may be a build artifact not made yet: bundling it
                        // reports it missing.
                        file: list.find(file).unwrap_or_else(|| file.into()),
                    });
                }
                "role" => self
                    .roles
                    .push((identifier(list, node), providers(list, node))),
                // `include`, read by [`Self::merge`].
                _ => {}
            }
        }
    }

    /// Panic if two entries, or two resources, of the merged list at `path`
    /// share a name.
    fn check_unique_names(&self, path: &Path) {
        let components = self
            .components
            .iter()
            .chain(self.drivers.iter().map(|driver| &driver.component))
            .map(|entry| entry.name.as_str())
            .chain(self.pie_entries.iter().map(|entry| entry.name.as_str()))
            .chain(self.nucleus.as_ref().map(|_| crate::NUCLEUS_NAME))
            .collect();
        let resources = self
            .resources
            .iter()
            .map(|resource| resource.name.as_str())
            .collect();
        let roles = self.roles.iter().map(|(name, _)| name.as_str()).collect();
        for mut names in [components, resources, roles] {
            let names: &mut Vec<&str> = &mut names;
            names.sort_unstable();
            if let Some([name, _]) = names
                .array_windows()
                .find(|[first, second]| first == second)
            {
                panic!(
                    "{}: `{name}` is named twice (including the lists it includes)",
                    path.display()
                );
            }
        }
    }
}

/// Parse the list at `path`, check it against the schema and register it for
/// rebuilds.
fn parse(path: &Path) -> KdlDocument {
    rerun_if_changed(path);
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let document = KdlDocument::parse_v2(&text)
        .unwrap_or_else(|error| panic!("invalid KDL in {}: {error:?}", path.display()));
    let violations = Schema::parse(SCHEMA)
        .unwrap_or_else(|error| panic!("invalid schema: {error}"))
        .violations(&document);
    assert!(
        violations.is_empty(),
        "{}:\n  {}",
        path.display(),
        violations.join("\n  ")
    );
    document
}

/// The string arguments of `node`.
fn strings(node: &KdlNode) -> Vec<String> {
    node.entries()
        .iter()
        .filter(|entry| entry.name().is_none())
        .filter_map(|entry| entry.value().as_string())
        .map(str::to_string)
        .collect()
}

/// The one string argument of `node`, which the schema requires.
fn argument(node: &KdlNode) -> String {
    node.get(0)
        .and_then(KdlValue::as_string)
        .expect("an argument, by the schema")
        .to_string()
}

/// The name of the entry `node` of `list`.
fn identifier(list: List<'_>, node: &KdlNode) -> String {
    let name = argument(node);
    assert!(
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
        "{}: {} name `{name}` must be an identifier",
        list.path.display(),
        node.name().value()
    );
    name
}

/// The providers of the `role` or `binding` entry `node` of `list`, in order:
/// each `device` child a chain spelled as in `imports.if` (`compatible
/// "string"`, `parent` or a property name per step), each `component` child a
/// component, each `role` child (of a `binding`) a role the list binds.
fn providers(list: List<'_>, node: &KdlNode) -> Vec<Provider> {
    let role = argument(node);
    let kind = node.name().value();
    let children = node.children().map_or(&[][..], KdlDocument::nodes);
    assert!(
        !children.is_empty(),
        "{}: {kind} `{role}` binds no provider",
        list.path.display()
    );
    children
        .iter()
        .map(|child| {
            match child.name().value() {
                "component" => return Provider::Component(argument(child)),
                "role" => return Provider::Role(argument(child)),
                _ => {}
            }
            let mut steps = strings(child).into_iter();
            let mut links = Vec::new();
            while let Some(step) = steps.next() {
                links.push(match step.as_str() {
                    "compatible" => {
                        assert!(
                            links.is_empty(),
                            "{}: {kind} `{role}`: a `compatible` link can only start a chain",
                            list.path.display()
                        );
                        Link::Compatible(steps.next().unwrap_or_else(|| {
                            panic!(
                                "{}: {kind} `{role}`: `compatible` needs a string",
                                list.path.display()
                            )
                        }))
                    }
                    "parent" => Link::Parent,
                    _ => Link::Property(step),
                });
            }
            Provider::Device(links)
        })
        .collect()
}

/// The setting `key` of the entry `node`.
fn setting<'a>(node: &'a KdlNode, key: &str) -> Option<&'a KdlNode> {
    node.children()?.get(key)
}

fn text(node: &KdlNode, key: &str) -> Option<String> {
    setting(node, key).map(argument)
}

fn binary(node: &KdlNode) -> String {
    text(node, "binary").expect("a binary, by the schema")
}

fn switch(node: &KdlNode, key: &str) -> bool {
    setting(node, key)
        .and_then(|setting| setting.get(0))
        .and_then(KdlValue::as_bool)
        .unwrap_or(false)
}

/// The entry `node` of `list`, running `binary`.
fn component_entry(list: List<'_>, node: &KdlNode, binary: String) -> ManifestEntry {
    ManifestEntry {
        name: identifier(list, node),
        binary,
        active: switch(node, "active"),
        entry: text(node, "entry"),
        program: None,
        resources: setting(node, "resources").map_or_default(strings),
        expects_fp_trap: switch(node, "expects-fp-trap"),
        bindings: Vec::new(),
    }
}

/// [`component_entry`] for a program, with its `binding` children.
fn program_entry(list: List<'_>, node: &KdlNode, binary: String) -> ManifestEntry {
    let entry = component_entry(list, node, binary);
    let mut bindings: Vec<(String, Vec<Provider>)> = Vec::new();
    for binding in node
        .children()
        .map_or(&[][..], KdlDocument::nodes)
        .iter()
        .filter(|child| child.name().value() == "binding")
    {
        let interface = argument(binding);
        assert!(
            !bindings.iter().any(|(bound, _)| *bound == interface),
            "{}: program `{}` binds {interface} twice",
            list.path.display(),
            entry.name
        );
        bindings.push((interface, providers(list, binding)));
    }
    ManifestEntry {
        active: true,
        program: Some(settings_of(list, "program", &entry.name, node)),
        bindings,
        ..entry
    }
}

/// The settings of the driver or program `name` from its entry `node`.
fn settings_of(list: List<'_>, kind: &str, name: &str, node: &KdlNode) -> Settings {
    let path = list.path;
    let number = |key: &str, default: u64| {
        let Some(value) = setting(node, key).and_then(|setting| setting.get(0)) else {
            return default;
        };
        value
            .as_integer()
            .and_then(|number| u64::try_from(number).ok())
            .unwrap_or_else(|| {
                panic!(
                    "{}: {kind} `{name}` {key} {value} is out of range",
                    path.display()
                )
            })
    };
    let memory = number("memory", DEFAULT_DRIVER_MEMORY);
    assert!(
        memory.is_power_of_two() && memory >= 4096,
        "{}: {kind} `{name}` memory must be a power of two of at least 4096 bytes",
        path.display()
    );
    let extra = match (switch(node, "video-memory"), switch(node, "pci-host")) {
        (false, false) => "Nothing",
        (true, false) => "VideoMemory",
        (false, true) => "PciHost",
        (true, true) => panic!(
            "{}: {kind} `{name}` asks for both video-memory and pci-host",
            path.display()
        ),
    };
    let nodes = setting(node, "nodes").map_or_default(strings);
    assert!(
        nodes.iter().all(|node_path| node_path.starts_with('/')),
        "{}: {kind} `{name}` nodes must be full device tree paths",
        path.display()
    );
    Settings {
        budget_ns: number("budget-ns", DEFAULT_DRIVER_BUDGET_NS),
        memory_bits: u8::try_from(memory.trailing_zeros()).unwrap_or(u8::MAX),
        extra,
        layout: switch(node, "layout"),
        device_tree: switch(node, "device-tree"),
        shares_kernel_page: switch(node, "shares-kernel-page"),
        nodes,
        cores: setting(node, "cores").map(|cores| {
            cores
                .entries()
                .iter()
                .filter_map(|entry| entry.value().as_integer())
                .fold(0, |mask, core| mask | (1 << core))
        }),
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{Link, Manifest, Provider, SCHEMA},
        crate::schema::Schema,
        kdl::KdlDocument,
        std::{
            fs,
            path::{Path, PathBuf},
        },
    };

    /// A fresh directory for one test's lists, holding `files` (path relative
    /// to it, contents).
    fn lists(test: &str, files: &[(&str, &str)]) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("vesper-image-build-{}-{test}", std::process::id()));
        // A leftover from an earlier run, if any; absent is fine.
        drop(fs::remove_dir_all(&directory));
        for (path, contents) in files {
            let path = directory.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        directory
    }

    /// The manifest of one list holding `contents`.
    fn manifest(test: &str, contents: &str) -> Manifest {
        let directory = lists(test, &[("image.compdl", contents)]);
        Manifest::read(&directory.join("image.compdl"), &[], &[])
    }

    fn component_names(manifest: &Manifest) -> Vec<&str> {
        manifest
            .components
            .iter()
            .map(|entry| entry.name.as_str())
            .collect()
    }

    fn driver_names(manifest: &Manifest) -> Vec<&str> {
        manifest
            .drivers
            .iter()
            .map(|driver| driver.component.name.as_str())
            .collect()
    }

    const FRAGMENT: &str = r#"
        driver "uart" {
            binary "uart-pl011"
        }

        driver "xhci" {
            binary "usb-hcd-xhci"
        }

        component "dispatcher" {
            binary "root-dispatcher"
        }

        resource "font" file="font.bin"
    "#;

    /// Read `image.compdl` of `directory`, a list that includes one with
    /// [`FRAGMENT`] from its `base` include directory.
    fn read_including(directory: &Path) -> Manifest {
        Manifest::read(
            &directory.join("image.compdl"),
            &[directory.join("base")],
            &[],
        )
    }

    #[test]
    fn included_entries_come_first_and_paths_are_searched_for() {
        let files = [
            ("base/platform/platform.compdl", FRAGMENT),
            ("base/platform/font.bin", "the fragment's"),
            (
                "base/font.bin",
                "a base's: the fragment's own directory is first",
            ),
            (
                "image.compdl",
                r#"
                    include "platform/platform.compdl"

                    nucleus {
                        binary "nucleus"
                    }

                    driver "audio" {
                        binary "audio-pwm"
                    }

                    component "wood" {
                        binary "wood"
                    }

                    resource "wad" file="not/made/yet.wad"
                    "#,
            ),
        ];
        let directory = lists("merge", &files);
        let base = directory.join("base");
        let manifest = read_including(&directory);

        assert_eq!(manifest.nucleus.as_deref(), Some("nucleus"));
        assert_eq!(driver_names(&manifest), ["uart", "xhci", "audio"]);
        assert_eq!(component_names(&manifest), ["dispatcher", "wood"]);

        // Each path is found in the list's own directory or a base.
        let files: Vec<_> = manifest
            .resources
            .iter()
            .map(|resource| (resource.name.as_str(), resource.file.clone()))
            .collect();
        assert_eq!(
            files,
            [
                ("font", base.join("platform/font.bin")),
                ("wad", PathBuf::from("not/made/yet.wad")),
            ]
        );
    }

    #[test]
    #[should_panic(expected = "`none.compdl` is in none of")]
    fn included_lists_must_exist() {
        manifest("missing", r#"include "none.compdl""#);
    }

    #[test]
    #[should_panic(expected = "without `..`")]
    fn paths_do_not_climb() {
        manifest("climb", r#"include "one/../image.compdl""#);
    }

    #[test]
    #[should_panic(expected = "must be relative")]
    fn paths_are_not_absolute() {
        manifest("absolute", r#"resource "font" file="/font.bin""#);
    }

    #[test]
    fn programs_in_a_binary_are_programs_that_name_it() {
        let grouped = manifest(
            "grouped",
            r#"
            program "before" { binary "first" }
            binary "echo" {
                program "echo_a"
                program "echo_b" { cores 1 3; layout #true }
            }
            program "after" { binary "last" }
            "#,
        );
        let flat = manifest(
            "grouped",
            r#"
            program "before" { binary "first" }
            program "echo_a" {
                binary "echo"
            }
            program "echo_b" {
                binary "echo"
                cores 1 3
                layout #true
            }
            program "after" { binary "last" }
            "#,
        );
        assert_eq!(
            component_names(&grouped),
            ["before", "echo_a", "echo_b", "after"]
        );
        assert_eq!(
            format!("{:?}", grouped.components),
            format!("{:?}", flat.components)
        );
        let settings = grouped.components[2].program.as_ref().unwrap();
        assert_eq!(settings.cores, Some(0b1010));
        assert!(settings.layout && grouped.components[2].active);
    }

    #[test]
    fn the_schema_refuses_mistakes() {
        let schema = Schema::parse(SCHEMA).unwrap();
        for text in [
            // Misspelt, misplaced, repeated or missing settings.
            r#"program "a" { binary "a"; layoutt #true }"#,
            r#"program "a" { binary "a"; nodes "/soc" }"#,
            r#"program "a" { binary "a"; dispatcher #true }"#,
            // A tcb lists roles, at least one.
            r"tcb",
            r#"tcb { component "a" }"#,
            r#"component "a" { binary "a"; layout #true }"#,
            r#"program "a" { binary "a"; serial #true }"#,
            r#"program "a" { binary "a"; binary "b" }"#,
            r#"program "a""#,
            r#"program { binary "a" }"#,
            // Wrong values.
            r#"program "a" { binary "a"; layout "yes" }"#,
            r#"program "a" { binary "a"; cores 64 }"#,
            r#"program "a" { binary "a"; memory 1024 }"#,
            r#"resource "a""#,
            // A binary's programs do not name one, and there is at least one.
            r#"binary "a" { program "b" { binary "c" } }"#,
            r#"binary "a""#,
            // Interfaces are in the component's ELF.
            r#"program "a" { binary "a"; interfaces "i" }"#,
            r#"interfaces "i""#,
            r#"tape "a""#,
        ] {
            let document = KdlDocument::parse_v2(text).unwrap();
            assert!(!schema.violations(&document).is_empty(), "{text}");
        }
    }

    #[test]
    #[should_panic(expected = "`layoutt` is not allowed here")]
    fn reading_a_list_checks_the_schema() {
        manifest("unknown", r#"program "a" { binary "a"; layoutt #true }"#);
    }

    #[test]
    #[should_panic(expected = "memory must be a power of two")]
    fn memory_must_be_a_power_of_two() {
        manifest("memory", r#"program "a" { binary "a"; memory 5000 }"#);
    }

    #[test]
    #[should_panic(expected = "must be an identifier")]
    fn names_must_be_identifiers() {
        manifest("name", r#"program "a-b" { binary "a" }"#);
    }

    #[test]
    #[should_panic(expected = "`uart` is named twice")]
    fn a_name_both_included_and_own_fails() {
        let files = [
            ("platform.compdl", FRAGMENT),
            (
                "image.compdl",
                r#"include "platform.compdl"; component "uart" { binary "shell" }"#,
            ),
        ];
        read_including(&lists("duplicate", &files));
    }

    /// A fragment may include further lists, which come before it; a list
    /// included twice is merged once, where it is first included.
    #[test]
    fn a_fragment_includes_further_lists_once() {
        let directory = lists(
            "nested",
            &[
                ("inner.compdl", FRAGMENT),
                (
                    "platform.compdl",
                    r#"include "inner.compdl"; program "shell" { binary "shell" }"#,
                ),
                (
                    "image.compdl",
                    r#"include "platform.compdl" "inner.compdl"; program "own" { binary "own" }"#,
                ),
            ],
        );
        let manifest = read_including(&directory);
        assert_eq!(component_names(&manifest), ["dispatcher", "shell", "own"]);
        assert_eq!(driver_names(&manifest), ["uart", "xhci"]);
    }

    #[test]
    #[should_panic(expected = "includes itself")]
    fn an_include_cycle_fails() {
        let directory = lists(
            "cycle",
            &[
                ("inner.compdl", r#"include "platform.compdl""#),
                ("platform.compdl", r#"include "inner.compdl""#),
                ("image.compdl", r#"include "platform.compdl""#),
            ],
        );
        read_including(&directory);
    }

    /// A role binds its providers in order: a device chain spelled as in
    /// `imports.if`, or a component.
    #[test]
    fn a_role_binds_its_providers_in_order() {
        let manifest = manifest(
            "role",
            r#"
                role "firmware" {
                    device compatible "raspberrypi,bcm2835-firmware" mboxes
                }
                role "usb_host" {
                    device compatible "brcm,bcm2708-usb"
                    component "xhci"
                }
                role "bus" {
                    device parent clocks
                }
            "#,
        );
        assert_eq!(
            manifest.roles,
            [
                (
                    "firmware".to_owned(),
                    vec![Provider::Device(vec![
                        Link::Compatible("raspberrypi,bcm2835-firmware".to_owned()),
                        Link::Property("mboxes".to_owned()),
                    ])]
                ),
                (
                    "usb_host".to_owned(),
                    vec![
                        Provider::Device(vec![Link::Compatible("brcm,bcm2708-usb".to_owned())]),
                        Provider::Component("xhci".to_owned()),
                    ]
                ),
                (
                    "bus".to_owned(),
                    vec![Provider::Device(vec![
                        Link::Parent,
                        Link::Property("clocks".to_owned()),
                    ])]
                ),
            ]
        );
    }

    /// The BSP's roles lists, wherever they are, come first in every image; a
    /// list that also includes one merges it once.
    #[test]
    fn the_bsp_roles_come_with_every_list() {
        let directory = lists(
            "bsp-roles",
            &[
                (
                    "bsp/roles.compdl",
                    r#"role "firmware" { component "mailbox" }"#,
                ),
                ("image.compdl", r#"program "shell" { binary "shell" }"#),
                (
                    "including.compdl",
                    r#"include "bsp/roles.compdl"; role "power" { component "pm" }"#,
                ),
            ],
        );
        let roles = [directory.join("bsp/roles.compdl")];
        let role_names = |manifest: &Manifest| {
            manifest
                .roles
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        };
        let image = Manifest::read(&directory.join("image.compdl"), &[], &roles);
        assert_eq!(role_names(&image), ["firmware"]);
        assert_eq!(component_names(&image), ["shell"]);
        let including = Manifest::read(&directory.join("including.compdl"), &[], &roles);
        assert_eq!(role_names(&including), ["firmware", "power"]);
    }

    /// Kickstart's boot set comes before the image list handed to its build,
    /// which finds its includes in the include directories; one that also
    /// includes the boot set merges it once.
    #[test]
    fn a_handed_image_list_comes_after_the_boot_set() {
        let directory = lists(
            "handed",
            &[
                (
                    "kickstart/boot.compdl",
                    r#"nucleus { binary "nucleus" }; program "init" { binary "init" }"#,
                ),
                ("kickstart/platform.compdl", FRAGMENT),
                (
                    "images/image.compdl",
                    r#"include "kickstart/platform.compdl" "kickstart/boot.compdl"
                       program "shell" { binary "shell" }"#,
                ),
            ],
        );
        let manifest = Manifest::read(
            &directory.join("images/image.compdl"),
            std::slice::from_ref(&directory),
            &[directory.join("kickstart/boot.compdl")],
        );
        assert_eq!(manifest.nucleus.as_deref(), Some("nucleus"));
        assert_eq!(component_names(&manifest), ["init", "dispatcher", "shell"]);
        assert_eq!(driver_names(&manifest), ["uart", "xhci"]);
    }

    #[test]
    #[should_panic(expected = "`firmware` is named twice")]
    fn a_role_is_bound_once() {
        manifest(
            "role-twice",
            r#"role "firmware" { component "mailbox" }; role "firmware" { component "fb" }"#,
        );
    }

    #[test]
    #[should_panic(expected = "can only start a chain")]
    fn a_role_chain_starts_with_compatible_only() {
        manifest(
            "role-chain",
            r#"role "firmware" { device firmware compatible "x" }"#,
        );
    }

    #[test]
    #[should_panic(expected = "binds no provider")]
    fn a_role_binds_something() {
        manifest("role-empty", r#"role "firmware""#);
    }

    /// A program's `binding` children, in either form of program entry, give
    /// the providers of its `via binding` imports: roles, chains or
    /// components.
    #[test]
    fn a_program_binds_its_via_binding_imports() {
        let manifest = manifest(
            "binding",
            r#"
                program "shell" {
                    binary "shell"
                    binding "console_v1" { role "console"; }
                }
                binary "every" {
                    program "echo_a" {
                        binding "fs_v1" {
                            device compatible "arm,pl011"
                            component "fat"
                        }
                    }
                }
            "#,
        );
        assert_eq!(
            manifest.components[0].bindings,
            [(
                "console_v1".to_owned(),
                vec![Provider::Role("console".to_owned())]
            )]
        );
        assert_eq!(
            manifest.components[1].bindings,
            [(
                "fs_v1".to_owned(),
                vec![
                    Provider::Device(vec![Link::Compatible("arm,pl011".to_owned())]),
                    Provider::Component("fat".to_owned()),
                ]
            )]
        );
    }

    #[test]
    #[should_panic(expected = "program `shell` binds console_v1 twice")]
    fn a_program_binds_an_interface_once() {
        manifest(
            "binding-twice",
            r#"program "shell" { binary "shell"; binding "console_v1" { role "a" }; binding "console_v1" { role "b" } }"#,
        );
    }

    #[test]
    #[should_panic(expected = "`binding` is not allowed here")]
    fn only_programs_have_bindings() {
        manifest(
            "binding-driver",
            r#"driver "uart" { binary "uart"; binding "console_v1" { role "console" } }"#,
        );
    }

    /// Kickstart's boot set comes from a fragment every image includes.
    #[test]
    fn a_fragment_names_the_boot_set() {
        let directory = lists(
            "boot",
            &[
                (
                    "boot.compdl",
                    r#"nucleus { binary "nucleus" }; privileged "gicv2" { binary "irqchip-gicv2" }"#,
                ),
                ("image.compdl", r#"include "boot.compdl""#),
            ],
        );
        let manifest = read_including(&directory);
        assert_eq!(manifest.nucleus.as_deref(), Some("nucleus"));
        assert_eq!(manifest.pie_entries[0].name, "gicv2");
    }

    #[test]
    #[should_panic(expected = "a second `nucleus`")]
    fn an_image_has_one_nucleus() {
        let directory = lists(
            "nuclei",
            &[
                ("boot.compdl", r#"nucleus { binary "nucleus" }"#),
                (
                    "image.compdl",
                    r#"include "boot.compdl"; nucleus { binary "nucleus" }"#,
                ),
            ],
        );
        read_including(&directory);
    }

    #[test]
    #[should_panic(expected = "`nucleus` is named twice")]
    fn no_entry_takes_the_nucleus_name() {
        manifest(
            "nucleus-name",
            r#"nucleus { binary "nucleus" }; program "nucleus" { binary "shell" }"#,
        );
    }

    /// The primary may be an entry of a list the naming list includes.
    #[test]
    fn a_list_names_its_primary_process() {
        let directory = lists(
            "primary",
            &[
                ("programs.compdl", r#"program "shell" { binary "shell" }"#),
                (
                    "image.compdl",
                    r#"include "programs.compdl"; primary "shell""#,
                ),
            ],
        );
        assert_eq!(read_including(&directory).primary.as_deref(), Some("shell"));
        assert!(
            manifest("no-primary", r#"program "shell" { binary "shell" }"#)
                .primary
                .is_none()
        );
    }

    /// A list for the card names the list Kickstart bundles, and shares no
    /// entry with it.
    #[test]
    fn a_card_list_names_kickstarts() {
        let directory = lists(
            "kickstart",
            &[
                ("early.compdl", r#"program "fat_fs" { binary "fat-fs" }"#),
                (
                    "image.compdl",
                    r#"kickstart "early.compdl"; program "shell" { binary "shell" }"#,
                ),
            ],
        );
        let manifest = read_including(&directory);
        assert_eq!(manifest.kickstart, Some(directory.join("early.compdl")));
        assert_eq!(component_names(&manifest), ["shell"]);
        let early = Manifest::read(&directory.join("early.compdl"), &[], &[]);
        manifest.check_apart(Path::new("image.compdl"), &early);
    }

    #[test]
    #[should_panic(expected = "`shell` is in the list `kickstart` names too")]
    fn an_entry_is_in_one_archive() {
        let shell = manifest("card-shell", r#"program "shell" { binary "shell" }"#);
        shell.check_apart(Path::new("image.compdl"), &shell);
    }

    #[test]
    #[should_panic(expected = "a second `primary`")]
    fn an_image_has_one_primary() {
        let directory = lists(
            "primaries",
            &[
                (
                    "programs.compdl",
                    r#"program "shell" { binary "shell" }; primary "shell""#,
                ),
                (
                    "image.compdl",
                    r#"include "programs.compdl"; primary "shell""#,
                ),
            ],
        );
        read_including(&directory);
    }

    #[test]
    #[should_panic(expected = "`primary` names `shell`, which is no component")]
    fn the_primary_is_an_entry_of_the_list() {
        manifest(
            "unknown-primary",
            r#"nucleus { binary "nucleus" }; primary "shell""#,
        );
    }

    /// A `tcb` role carries the components its `role` entry binds, in order
    /// (COMPONENTS-62).
    #[test]
    fn a_tcb_role_binds_components() {
        let trusted = manifest(
            "tcb",
            r#"
            tcb { role "root_dispatcher" }
            role "root_dispatcher" {
                component "dispatcher"
                component "spare"
            }
            "#,
        );
        assert_eq!(
            trusted.tcb,
            [(
                "root_dispatcher".to_owned(),
                vec!["dispatcher".to_owned(), "spare".to_owned()]
            )]
        );
        assert!(manifest("no-tcb", "").tcb.is_empty());
    }

    #[test]
    #[should_panic(expected = "`tcb` names role `root_dispatcher`, which no `role` entry binds")]
    fn a_tcb_role_is_bound() {
        manifest("unbound-tcb", r#"tcb { role "root_dispatcher" }"#);
    }

    #[test]
    #[should_panic(expected = "a tcb role binds components only")]
    fn a_tcb_role_binds_no_device() {
        manifest(
            "device-tcb",
            r#"
            tcb { role "root_dispatcher" }
            role "root_dispatcher" { device compatible "a" }
            "#,
        );
    }

    #[test]
    #[should_panic(expected = "a second `tcb`")]
    fn an_image_has_one_tcb() {
        let directory = lists(
            "tcbs",
            &[
                ("trusted.compdl", r#"tcb { role "a" }"#),
                (
                    "image.compdl",
                    r#"include "trusted.compdl"; tcb { role "a" }"#,
                ),
            ],
        );
        read_including(&directory);
    }
}
