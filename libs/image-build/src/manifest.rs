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
//!     interfaces "userspace/shell/interfaces"
//!     serial #true
//! }
//!
//! // Several programs of one binary.
//! binary "every-echo" {
//!     interfaces "userspace/tests/every/interfaces"
//!     program "echo_a"
//!     program "echo_b" {
//!         cores 1
//!     }
//! }
//! ```
//!
//! A path in a list is looked for in the list's own directory, then in the
//! include directories the build script gives, in order (as `-I` of `meddler`).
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
    /// Directories searched for the interfaces the image's components import
    /// from an exporter the image does not bundle. Such an import stays
    /// unlinked at boot (the component's call reports it not granted); a
    /// component that can live without the exporter (the log server, for one)
    /// imports it in every image this way.
    pub(crate) interfaces: Vec<PathBuf>,
    pub(crate) drivers: Vec<DriverEntry>,
    /// The `component` and `program` entries, in order
    pub(crate) components: Vec<ManifestEntry>,
    pub(crate) resources: Vec<ResourceEntry>,
}

impl Manifest {
    /// The list at `path` with the lists its `include` names merged in, each
    /// registered for rebuilds. The paths in all of them are looked for in the
    /// `include` directories.
    ///
    /// An included list holds entries several images share (the platform's
    /// drivers): its entries and `interfaces` come before the including
    /// list's own, in include order. It cannot include further lists or carry
    /// `nucleus`, `privileged` or `cpu-start`. No two drivers, programs or
    /// components, nor two resources, of the merged list can share a name.
    ///
    /// # Panics
    ///
    /// If a list cannot be read, breaks the schema or these rules.
    pub fn read(path: &Path, include: &[PathBuf]) -> Self {
        let list = List { path, include };
        let document = parse(path);
        let mut manifest = Self::default();
        for included_path in document
            .get("include")
            .map_or_default(|node| list.locate_all(node))
        {
            let included = parse(&included_path);
            for key in ["include", "nucleus", "privileged", "cpu-start"] {
                assert!(
                    included.get(key).is_none(),
                    "{}: an included list cannot have `{key}`",
                    included_path.display()
                );
            }
            manifest.append(
                List {
                    path: &included_path,
                    include,
                },
                &included,
            );
        }
        manifest.append(list, &document);
        manifest.check_unique_names(path);
        manifest
    }

    /// Append what `document`, the `list`, declares itself.
    fn append(&mut self, list: List<'_>, document: &KdlDocument) {
        for node in document.nodes() {
            match node.name().value() {
                "interfaces" => self.interfaces.extend(list.locate_all(node)),
                "nucleus" => self.nucleus = Some(binary(node)),
                key @ ("privileged" | "cpu-start") => self.pie_entries.push(PieEntry {
                    key: key.to_string(),
                    name: identifier(list, node),
                    binary: binary(node),
                }),
                "driver" => {
                    let entry = component_entry(list, node, binary(node), node);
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
                        .push(component_entry(list, node, binary(node), node));
                }
                "program" => {
                    self.components
                        .push(program_entry(list, node, binary(node), node));
                }
                "binary" => {
                    let programs = node.children().map_or(&[][..], KdlDocument::nodes);
                    for program in programs
                        .iter()
                        .filter(|child| child.name().value() == "program")
                    {
                        self.components
                            .push(program_entry(list, program, argument(node), node));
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
                // `include`, read by [`Self::read`].
                _ => {}
            }
        }
    }

    /// Panic if two drivers, programs or components, or two resources, of the
    /// merged list at `path` share a name.
    fn check_unique_names(&self, path: &Path) {
        let components = self
            .components
            .iter()
            .chain(self.drivers.iter().map(|driver| &driver.component))
            .map(|entry| entry.name.as_str())
            .collect();
        let resources = self
            .resources
            .iter()
            .map(|resource| resource.name.as_str())
            .collect();
        for mut names in [components, resources] {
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

/// The entry `node` of `list`, running `binary`, whose interfaces
/// `binary_node` declares: the entry itself, or the `binary` node it is in.
fn component_entry(
    list: List<'_>,
    node: &KdlNode,
    binary: String,
    binary_node: &KdlNode,
) -> ManifestEntry {
    ManifestEntry {
        name: identifier(list, node),
        binary,
        active: switch(node, "active"),
        entry: text(node, "entry"),
        interfaces: text(binary_node, "interfaces").map(|relative| list.locate(&relative)),
        exports: setting(binary_node, "exports").map_or_default(|exports| list.locate_all(exports)),
        program: None,
        resources: setting(node, "resources").map_or_default(strings),
        expects_fp_trap: switch(node, "expects-fp-trap"),
    }
}

/// [`component_entry`] for a program.
fn program_entry(
    list: List<'_>,
    node: &KdlNode,
    binary: String,
    binary_node: &KdlNode,
) -> ManifestEntry {
    let entry = component_entry(list, node, binary, binary_node);
    ManifestEntry {
        active: true,
        program: Some(settings_of(list, "program", &entry.name, node)),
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
        serial: switch(node, "serial"),
        layout: switch(node, "layout"),
        device_tree: switch(node, "device-tree"),
        dispatcher: switch(node, "dispatcher"),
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
        super::{Manifest, SCHEMA},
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

    /// The manifest of one list holding `contents`, which may name the directories
    /// `one/interfaces` and `two/interfaces`.
    fn manifest(test: &str, contents: &str) -> Manifest {
        let directory = lists(
            test,
            &[
                ("image.compdl", contents),
                ("one/interfaces/one_v1.if", ""),
                ("two/interfaces/two_v1.if", ""),
            ],
        );
        Manifest::read(&directory.join("image.compdl"), &[])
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

    /// Every `.compdl` file in the directories that hold image kernels.
    fn repository_lists() -> Vec<PathBuf> {
        let kernel = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../kernel");
        let mut found = Vec::new();
        for directory in fs::read_dir(&kernel)
            .unwrap()
            .chain(fs::read_dir(kernel.join("tests")).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_dir())
        {
            found.extend(
                fs::read_dir(directory)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| path.extension().is_some_and(|kind| kind == "compdl")),
            );
        }
        found
    }

    #[test]
    fn every_list_in_the_repository_follows_the_schema() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let schema = Schema::parse(SCHEMA).unwrap();
        let lists = repository_lists();
        assert!(lists.len() > 30, "found only {lists:?}");
        for path in lists {
            let document = KdlDocument::parse_v2(&fs::read_to_string(&path).unwrap())
                .unwrap_or_else(|error| panic!("{}: {error:?}", path.display()));
            assert_eq!(
                schema.violations(&document),
                Vec::<String>::new(),
                "{}",
                path.display()
            );
            // And the rules the schema cannot say (names, sizes, paths, includes).
            Manifest::read(&path, std::slice::from_ref(&repository));
        }
    }

    const FRAGMENT: &str = r#"
        interfaces "log/interfaces"

        driver "uart" {
            binary "uart-pl011"
        }

        driver "xhci" {
            binary "usb-hcd-xhci"
            interfaces "xhci/interfaces"
            exports "shared/interfaces" "log/interfaces"
        }

        component "dispatcher" {
            binary "root-dispatcher"
        }

        resource "font" file="font.bin"
    "#;

    /// The directories [`FRAGMENT`] names.
    const FRAGMENT_FILES: [(&str, &str); 3] = [
        ("base/log/interfaces/log_v1.if", ""),
        ("base/shared/interfaces/shared_v1.if", ""),
        ("drivers/xhci/interfaces/xhci_v1.if", ""),
    ];

    /// Read `image.compdl` of `directory`, a list that includes one with
    /// [`FRAGMENT`], with the include directories of [`FRAGMENT_FILES`].
    fn read_including(directory: &Path) -> Manifest {
        Manifest::read(
            &directory.join("image.compdl"),
            &[directory.join("base"), directory.join("drivers")],
        )
    }

    #[test]
    fn included_entries_come_first_and_paths_are_searched_for() {
        let mut files = FRAGMENT_FILES.to_vec();
        files.extend([
            ("base/platform/platform.compdl", FRAGMENT),
            ("base/platform/font.bin", "the fragment's"),
            (
                "base/font.bin",
                "a base's: the fragment's own directory is first",
            ),
            ("own/interfaces/own_v1.if", ""),
            ("audio/interfaces/audio_v1.if", ""),
            (
                "image.compdl",
                r#"
                    include "platform/platform.compdl"
                    interfaces "own/interfaces"

                    nucleus {
                        binary "nucleus"
                    }

                    driver "audio" {
                        binary "audio-pwm"
                        interfaces "audio/interfaces"
                    }

                    component "wood" {
                        binary "wood"
                    }

                    resource "wad" file="not/made/yet.wad"
                    "#,
            ),
        ]);
        let directory = lists("merge", &files);
        let base = directory.join("base");
        let manifest = read_including(&directory);

        assert_eq!(manifest.nucleus.as_deref(), Some("nucleus"));
        assert_eq!(driver_names(&manifest), ["uart", "xhci", "audio"]);
        assert_eq!(component_names(&manifest), ["dispatcher", "wood"]);

        // Each path is found in the list's own directory or a base.
        let xhci = &manifest.drivers[1].component;
        assert_eq!(
            xhci.interfaces,
            Some(directory.join("drivers/xhci/interfaces"))
        );
        assert_eq!(
            xhci.exports,
            [base.join("shared/interfaces"), base.join("log/interfaces")]
        );
        assert_eq!(
            manifest.drivers[2].component.interfaces,
            Some(directory.join("audio/interfaces"))
        );
        assert!(manifest.drivers[2].component.exports.is_empty());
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
        assert_eq!(
            manifest.interfaces,
            [
                base.join("log/interfaces"),
                directory.join("own/interfaces")
            ]
        );
    }

    #[test]
    #[should_panic(expected = "`none/interfaces` is in none of")]
    fn interfaces_must_exist() {
        manifest("missing", r#"interfaces "none/interfaces""#);
    }

    #[test]
    #[should_panic(expected = "without `..`")]
    fn paths_do_not_climb() {
        manifest("climb", r#"interfaces "one/../one/interfaces""#);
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
                interfaces "one/interfaces"
                exports "two/interfaces"
                program "echo_a"
                program "echo_b" { cores 1 3; serial #true }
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
                interfaces "one/interfaces"
                exports "two/interfaces"
            }
            program "echo_b" {
                binary "echo"
                interfaces "one/interfaces"
                exports "two/interfaces"
                cores 1 3
                serial #true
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
        assert!(settings.serial && grouped.components[2].active);
    }

    #[test]
    fn the_schema_refuses_mistakes() {
        let schema = Schema::parse(SCHEMA).unwrap();
        for text in [
            // Misspelt, misplaced, repeated or missing settings.
            r#"program "a" { binary "a"; seriall #true }"#,
            r#"program "a" { binary "a"; nodes "/soc" }"#,
            r#"driver "a" { binary "a"; dispatcher #true }"#,
            r#"component "a" { binary "a"; serial #true }"#,
            r#"program "a" { binary "a"; binary "b" }"#,
            r#"program "a""#,
            r#"program { binary "a" }"#,
            // Wrong values.
            r#"program "a" { binary "a"; serial "yes" }"#,
            r#"program "a" { binary "a"; cores 64 }"#,
            r#"program "a" { binary "a"; memory 1024 }"#,
            r#"resource "a""#,
            // A binary's programs do not name one, and there is at least one.
            r#"binary "a" { program "b" { binary "c" } }"#,
            r#"binary "a" { interfaces "i" }"#,
            r#"binary "a" { program "b" { interfaces "i" } }"#,
            r#"tape "a""#,
        ] {
            let document = KdlDocument::parse_v2(text).unwrap();
            assert!(!schema.violations(&document).is_empty(), "{text}");
        }
    }

    #[test]
    #[should_panic(expected = "`seriall` is not allowed here")]
    fn reading_a_list_checks_the_schema() {
        manifest("unknown", r#"program "a" { binary "a"; seriall #true }"#);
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
        let mut files = FRAGMENT_FILES.to_vec();
        files.extend([
            ("platform.compdl", FRAGMENT),
            (
                "image.compdl",
                r#"include "platform.compdl"; component "uart" { binary "shell" }"#,
            ),
        ]);
        read_including(&lists("duplicate", &files));
    }

    #[test]
    #[should_panic(expected = "cannot have `include`")]
    fn a_fragment_cannot_include_further() {
        let directory = lists(
            "nested",
            &[
                ("inner.compdl", FRAGMENT),
                ("platform.compdl", r#"include "inner.compdl""#),
                ("image.compdl", r#"include "platform.compdl""#),
            ],
        );
        read_including(&directory);
    }

    #[test]
    #[should_panic(expected = "cannot have `nucleus`")]
    fn a_fragment_cannot_name_the_nucleus() {
        let directory = lists(
            "nucleus",
            &[
                ("platform.compdl", r#"nucleus { binary "nucleus" }"#),
                ("image.compdl", r#"include "platform.compdl""#),
            ],
        );
        read_including(&directory);
    }
}
