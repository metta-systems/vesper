//! Host-side image building for Vesper `build.rs` scripts.
//!
//! - [`ElfImage::read`] extracts the loadable sections, `.bss`, symbols and
//!   the `.exports` table from an `AArch64` ELF file.
//! - [`generate_kernel`] emits the description of the nucleus a manifest
//!   names, which kickstart loads at boot (`KERNEL: libimage::KernelImage`).
//! - [`bundle_components`] emits the components a manifest lists as
//!   page-aligned segments in a `.components` link section plus their
//!   `libimage::ComponentImage` descriptions.

use {
    goblin::elf::{
        Elf,
        header::EM_AARCH64,
        section_header::{SHF_EXECINSTR, SHF_WRITE, SHT_NOBITS},
    },
    minijinja::{Environment, Value, context, syntax::SyntaxConfig},
    std::{
        env, fs,
        path::{Path, PathBuf},
    },
};

pub const PAGE_SIZE: u64 = 4096;

/// Where a component's first resource is mapped (`libimage::RESOURCE_BASE`).
const RESOURCE_BASE: u64 = 0x3c00_0000;

/// Bytes reserved for an export's name in a `.exports` record; the record is
/// the NUL-padded name followed by the little-endian `u64` entry address.
/// `libobject::ppc_export!` emits this layout.
pub const EXPORT_NAME_BYTES: usize = 32;
const EXPORT_RECORD_BYTES: usize = EXPORT_NAME_BYTES + 8;

/// One extracted section.
#[derive(Debug, Clone)]
pub struct Section {
    pub name: String,
    pub virt_addr: u64,
    pub size: u64,
    pub alignment: u64,
    pub writable: bool,
    pub executable: bool,
    /// File content (empty for `.bss`)
    pub data: Vec<u8>,
}

impl Section {
    fn tag(&self) -> String {
        self.name.trim_start_matches('.').to_uppercase()
    }
}

/// The parts of an ELF image the builders use.
#[derive(Debug)]
pub struct ElfImage {
    /// Lowest virtual address of any `PT_LOAD` segment
    pub virt_base: u64,
    /// `.text`, `.rodata`, `.data`, by address
    pub load_sections: Vec<Section>,
    pub bss: Option<Section>,
    /// `(name, address, size)` of every symbol
    pub symbols: Vec<(String, u64, u64)>,
    /// `(name, address)` records from the `.exports` section
    pub exports: Vec<(String, u64)>,
    /// Device tree `compatible` strings from a driver's `.driver_compatible`
    /// section (empty for other components)
    pub driver_compatible: Vec<String>,
    /// The further Threads from a driver's `.driver_threads` section
    pub driver_threads: Vec<DriverThread>,
    /// The `libdevice_driver::Priority` level of the first Thread, from the
    /// `.entry_priority` section (`entry_priority!`); 0, normal, without one
    pub entry_priority: u8,
    /// The `libdevice_driver::CoreSet` mask of the first Thread, from the
    /// `.entry_cores` section (`entry_cores!`); 0, any core, without one
    pub entry_cores: u64,
}

/// One further Thread a driver declares (`libdevice_driver::driver_threads!`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverThread {
    /// The entry's address
    pub entry: u64,
    /// The `libdevice_driver::Priority` level
    pub priority: u8,
    /// The `libdevice_driver::CoreSet` mask; 0, any core
    pub cores: u64,
}

impl ElfImage {
    /// Read and parse an `AArch64` ELF64 file.
    pub fn read(path: &Path) -> Self {
        let bytes = fs::read(path)
            .unwrap_or_else(|error| panic!("cannot read ELF {}: {error}", path.display()));
        let elf = Elf::parse(&bytes)
            .unwrap_or_else(|error| panic!("cannot parse ELF {}: {error}", path.display()));
        assert!(elf.is_64, "{} must be ELF64", path.display());
        assert_eq!(
            elf.header.e_machine,
            EM_AARCH64,
            "{} must be AArch64",
            path.display()
        );

        let virt_base = elf
            .program_headers
            .iter()
            .filter(|header| header.p_type == goblin::elf::program_header::PT_LOAD)
            .map(|header| header.p_vaddr)
            .min()
            .unwrap_or(0);

        let mut load_sections = Vec::new();
        let mut bss = None;
        let mut exports = Vec::new();
        let mut driver_compatible = Vec::new();
        let mut driver_threads = Vec::new();
        let mut entry_priority = 0;
        let mut entry_cores = 0;
        for header in &elf.section_headers {
            let Some(name) = elf.shdr_strtab.get_at(header.sh_name) else {
                continue;
            };
            let content = || {
                let start = usize::try_from(header.sh_offset).unwrap_or(usize::MAX);
                let end = start + usize::try_from(header.sh_size).unwrap_or(usize::MAX);
                bytes[start..end].to_vec()
            };
            if name == ".driver_compatible" {
                driver_compatible = parse_strings(&content(), path);
                continue;
            }
            if name == ".driver_threads" {
                driver_threads = parse_threads(&content(), path);
                continue;
            }
            if name == ".entry_priority" {
                let [level] = content()[..] else {
                    panic!("{}: malformed .entry_priority section", path.display());
                };
                entry_priority = level;
                continue;
            }
            if name == ".entry_cores" {
                let Ok(mask) = <[u8; 8]>::try_from(content().as_slice()) else {
                    panic!("{}: malformed .entry_cores section", path.display());
                };
                entry_cores = u64::from_le_bytes(mask);
                continue;
            }
            if name == ".exports" {
                exports = parse_exports(&content(), path);
                continue;
            }
            if !matches!(name, ".text" | ".rodata" | ".data" | ".bss") || header.sh_size == 0 {
                continue;
            }
            let is_bss = header.sh_type == SHT_NOBITS;
            let section = Section {
                name: name.to_string(),
                virt_addr: header.sh_addr,
                size: header.sh_size,
                alignment: header.sh_addralign,
                writable: header.sh_flags & u64::from(SHF_WRITE) != 0,
                executable: header.sh_flags & u64::from(SHF_EXECINSTR) != 0,
                data: if is_bss { Vec::new() } else { content() },
            };
            if is_bss {
                bss = Some(section);
            } else {
                load_sections.push(section);
            }
        }
        load_sections.sort_by_key(|section| section.virt_addr);

        let symbols = elf
            .syms
            .iter()
            .filter_map(|symbol| {
                let name = elf.strtab.get_at(symbol.st_name)?;
                Some((name.to_string(), symbol.st_value, symbol.st_size))
            })
            .collect();

        Self {
            virt_base,
            load_sections,
            bss,
            symbols,
            exports,
            driver_compatible,
            driver_threads,
            entry_priority,
            entry_cores,
        }
    }

    /// `(address, size)` of the symbol called `name`.
    pub fn symbol(&self, name: &str) -> Option<(u64, u64)> {
        self.symbols
            .iter()
            .find(|(symbol, _, _)| symbol == name)
            .map(|&(_, address, size)| (address, size))
    }
}

/// The NUL-separated strings of a section such as `.driver_compatible`.
fn parse_strings(content: &[u8], path: &Path) -> Vec<String> {
    content
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            std::str::from_utf8(entry)
                .unwrap_or_else(|_| panic!("{}: a string is not UTF-8", path.display()))
                .to_string()
        })
        .collect()
}

/// The records of a driver's `.driver_threads` section
/// (`libdevice_driver::ThreadDeclaration`): 24 bytes each, the entry's
/// little-endian address, then the priority level and seven zeroes, then the
/// little-endian `CoreSet` mask.
fn parse_threads(content: &[u8], path: &Path) -> Vec<DriverThread> {
    let (records, rest) = content.as_chunks::<24>();
    assert!(
        rest.is_empty(),
        "{}: malformed .driver_threads section",
        path.display()
    );
    records
        .iter()
        .map(|record| {
            let (entry, tail) = record.split_first_chunk::<8>().expect("24 bytes");
            let (_, cores) = tail.split_last_chunk::<8>().expect("24 bytes");
            DriverThread {
                entry: u64::from_le_bytes(*entry),
                priority: tail[0],
                cores: u64::from_le_bytes(*cores),
            }
        })
        .collect()
}

fn parse_exports(content: &[u8], path: &Path) -> Vec<(String, u64)> {
    assert_eq!(
        content.len() % EXPORT_RECORD_BYTES,
        0,
        "{}: malformed .exports section",
        path.display()
    );
    content
        .as_chunks::<EXPORT_RECORD_BYTES>()
        .0
        .iter()
        .map(|record| {
            let (name, address) = record.split_at(EXPORT_NAME_BYTES);
            let length = name
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(name.len());
            let name = std::str::from_utf8(&name[..length])
                .unwrap_or_else(|_| panic!("{}: export name is not UTF-8", path.display()));
            let address = u64::from_le_bytes(address.try_into().unwrap_or([0; 8]));
            (name.to_string(), address)
        })
        .collect()
}

/// The `<target-dir>/<triple>` directory under which the embedded images
/// (nucleus, userspace components) are found by [`find_artifact`]:
/// `VESPER_ARTIFACT_DIR` when set (lints, docs and device tests build the
/// bundling crate outside the configuration whose images it embeds), else the
/// build's own target directory.
pub fn artifact_dir() -> PathBuf {
    println!("cargo::rerun-if-env-changed={ARTIFACT_DIR_VARIABLE}");
    if let Some(directory) = env::var_os(ARTIFACT_DIR_VARIABLE) {
        return PathBuf::from(directory);
    }
    let target_dir = env::var_os("CARGO_TARGET_DIR").map_or_else(
        || {
            let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
            manifest
                .ancestors()
                .find(|dir| dir.join("Cargo.lock").exists())
                .unwrap_or(&manifest)
                .join("target")
        },
        PathBuf::from,
    );
    let triple = env::var("TARGET").unwrap_or_default();

    target_dir.join(triple)
}

/// The profile whose images are embedded, named by its output directory
/// (`debug` or `release`): `VESPER_IMAGE_PROFILE` (exported by the Justfile),
/// `release` when unset. The embedded image's profile is independent of the
/// profile the bundling crate is built or linted with.
pub fn image_profile() -> String {
    println!("cargo::rerun-if-env-changed={IMAGE_PROFILE_VARIABLE}");
    env::var(IMAGE_PROFILE_VARIABLE).unwrap_or_else(|_| "release".to_string())
}

const IMAGE_PROFILE_VARIABLE: &str = "VESPER_IMAGE_PROFILE";
const ARTIFACT_DIR_VARIABLE: &str = "VESPER_ARTIFACT_DIR";

/// Locate the built binary `binary` in the [`image_profile`] directory under
/// [`artifact_dir`] and register it for rebuilds.
///
/// # Panics
///
/// If the binary has not been built with that profile.
pub fn find_artifact(binary: &str) -> PathBuf {
    find_artifact_in(&artifact_dir(), binary)
}

fn find_artifact_in(directory: &Path, binary: &str) -> PathBuf {
    let profile = image_profile();
    let path = directory.join(&profile).join(binary);
    assert!(
        path.is_file(),
        "cannot find binary `{binary}` at {}; build it with the `{profile}` profile first",
        path.display()
    );
    rerun_if_changed(&path);
    path
}

const FP_COMPONENTS_VARIABLE: &str = "VESPER_FP_COMPONENTS";
/// The hard-float target the [`fp_components`] are built for.
const FP_TARGET: &str = "aarch64-metta-none-hardfloat";

/// The binaries built for the hard-float target and loaded into an
/// `AddressSpace` that allows FP/SIMD: `VESPER_FP_COMPONENTS`, exported by
/// the Justfile (`fp_components`), space-separated.
fn fp_components() -> Vec<String> {
    println!("cargo::rerun-if-env-changed={FP_COMPONENTS_VARIABLE}");
    env::var(FP_COMPONENTS_VARIABLE)
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// Locate a component's binary: an [FP component](fp_components) in the
/// hard-float target's directory beside [`artifact_dir`], any other there.
fn find_component_artifact(binary: &str, fp_components: &[String]) -> PathBuf {
    if fp_components.iter().any(|listed| listed == binary) {
        let directory = artifact_dir()
            .parent()
            .map_or_else(|| PathBuf::from(FP_TARGET), |parent| parent.join(FP_TARGET));
        find_artifact_in(&directory, binary)
    } else {
        find_artifact(binary)
    }
}

/// The FP/SIMD flag of a component's `AddressSpace`, from the FP/SIMD
/// instructions `fp-scan` found in it (`hits`), whether it is on the
/// [FP list](fp_components) (`listed`), and whether its manifest entry says
/// it executes FP/SIMD only to show the trap (`expects_fp_trap`).
///
/// - Hits in a listed component make it an FP component.
/// - A listed component without hits is allowed; it runs integer-only and
///   never traps.
/// - An `expects_fp_trap` component must have hits, and stays integer-only.
/// - Hits in any other component are an error: it was built hard-float by
///   mistake, or carries stray FP assembly, and must not quietly become an
///   FP component.
///
/// # Errors
///
/// The message for the failed build.
pub fn fp_simd_flag(
    binary: &str,
    hits: &[fp_scan::Hit],
    listed: bool,
    expects_fp_trap: bool,
) -> Result<bool, String> {
    match (listed, expects_fp_trap, hits.first()) {
        (true, true, _) => Err(format!(
            "{binary}: an FP component (in fp_components) cannot also be `expects_fp_trap`"
        )),
        (true, false, hit) => Ok(hit.is_some()),
        (false, true, None) => Err(format!(
            "{binary}: `expects_fp_trap` is set, but it has no FP/SIMD instruction to trap on"
        )),
        // A trap probe with its FP code, or a component without any.
        (false, true, Some(_)) | (false, false, None) => Ok(false),
        (false, false, Some(hit)) => Err(format!(
            "{binary} contains {} FP/SIMD instructions but is not in the Justfile's fp_components \
             (first: {hit}); list it to make it an FP component, or remove the FP code",
            hits.len()
        )),
    }
}

/// [`fp_simd_flag`] for the component binary at `path`, panicking (failing
/// the build) on an error.
fn scanned_fp_simd_flag(
    path: &Path,
    binary: &str,
    fp_components: &[String],
    expects_fp_trap: bool,
) -> bool {
    let bytes = fs::read(path)
        .unwrap_or_else(|error| panic!("cannot read ELF {}: {error}", path.display()));
    let hits = fp_scan::scan(&bytes)
        .unwrap_or_else(|error| panic!("cannot scan {} for FP/SIMD: {error}", path.display()));
    let listed = fp_components.iter().any(|listed| listed == binary);
    fp_simd_flag(binary, &hits, listed, expects_fp_trap)
        .unwrap_or_else(|message| panic!("{message}"))
}

fn rerun_if_changed(path: &Path) {
    println!("cargo::rerun-if-changed={}", path.display());
}

fn out_dir() -> PathBuf {
    PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set for build scripts"))
}

// ─── Manifest ───────────────────────────────────────────────────────────

/// Load the image manifest `manifest` (a path relative to the building
/// crate), with its includes merged, and register it and them for rebuilds.
///
/// A manifest describes what an image embeds: a `[nucleus]` table naming the
/// nucleus binary, and `[[component]]` entries for bundled userspace
/// components. Binaries are cargo binary names, located by [`find_artifact`].
/// See [`read_manifest`] for `include`.
fn load_manifest(manifest: &str) -> (PathBuf, toml::Table) {
    let path = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default()).join(manifest);
    let table = read_manifest(&path);
    (path, table)
}

/// The arrays of entries an included manifest contributes.
const INCLUDED_KINDS: [&str; 3] = ["driver", "component", "resource"];

/// The manifest at `path` with the fragments its top-level `include = [...]`
/// names merged in, each registered for rebuilds.
///
/// A fragment holds entries several images share (the platform's drivers):
/// its `[[driver]]`, `[[component]]` and `[[resource]]` entries come before
/// the including manifest's own, in include order, and its top-level
/// `interfaces` directories before the manifest's. Its relative paths (an
/// entry's `interfaces`, a resource's `file`, the top-level `interfaces`)
/// are relative to the fragment and are made absolute before merging.
/// A fragment cannot include further fragments or carry `[nucleus]`,
/// `[[privileged]]` or `[[cpu_start]]`, and no two drivers or components, nor two resources, of
/// the merged manifest can share a name.
fn read_manifest(path: &Path) -> toml::Table {
    let mut table = parse_manifest(path);
    let Some(includes) = table.remove("include") else {
        return table;
    };
    let includes = includes
        .as_array()
        .unwrap_or_else(|| panic!("{}: `include` lists manifest paths", path.display()))
        .clone();
    let directory = path.parent().unwrap_or(Path::new("."));

    let mut merged = toml::Table::new();
    for include in &includes {
        let fragment_path = directory.join(
            include
                .as_str()
                .unwrap_or_else(|| panic!("{}: `include` lists manifest paths", path.display())),
        );
        let fragment = parse_manifest(&fragment_path);
        for key in ["include", "nucleus", "privileged", "cpu_start"] {
            assert!(
                !fragment.contains_key(key),
                "{}: an included manifest cannot have `{key}`",
                fragment_path.display()
            );
        }
        let fragment = rebased_fragment(&fragment_path, fragment);
        for (key, value) in fragment {
            append_array(&mut merged, &fragment_path, key, value);
        }
    }
    for key in INCLUDED_KINDS.into_iter().chain(["interfaces"]) {
        if let Some(own) = table.remove(key) {
            append_array(&mut merged, path, key.to_string(), own);
        }
    }
    table.extend(merged);
    check_unique_names(path, &table);
    table
}

/// Parse the manifest file at `path` and register it for rebuilds.
fn parse_manifest(path: &Path) -> toml::Table {
    rerun_if_changed(path);
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read manifest {}: {error}", path.display()));
    text.parse()
        .unwrap_or_else(|error| panic!("invalid manifest {}: {error}", path.display()))
}

/// The fragment at `path` with its relative paths made absolute.
fn rebased_fragment(path: &Path, mut fragment: toml::Table) -> toml::Table {
    let directory = path.parent().unwrap_or(Path::new("."));
    let rebase = |value: &mut toml::Value| {
        if let Some(relative) = value.as_str() {
            *value = toml::Value::String(directory.join(relative).display().to_string());
        }
    };
    for (key, value) in &mut fragment {
        let Some(entries) = value.as_array_mut() else {
            panic!("{}: `{key}` must be an array", path.display());
        };
        for entry in entries {
            match key.as_str() {
                "interfaces" => rebase(entry),
                "driver" | "component" | "resource" => {
                    for field in ["interfaces", "file"] {
                        if let Some(value) = entry.get_mut(field) {
                            rebase(value);
                        }
                    }
                    if let Some(exports) =
                        entry.get_mut("exports").and_then(toml::Value::as_array_mut)
                    {
                        exports.iter_mut().for_each(rebase);
                    }
                }
                _ => panic!(
                    "{}: an included manifest cannot have `{key}`",
                    path.display()
                ),
            }
        }
    }
    fragment
}

/// Append the array `value` to `merged[key]`.
fn append_array(merged: &mut toml::Table, path: &Path, key: String, value: toml::Value) {
    let toml::Value::Array(entries) = value else {
        panic!("{}: `{key}` must be an array", path.display());
    };
    match merged
        .entry(key)
        .or_insert_with(|| toml::Value::Array(Vec::new()))
    {
        toml::Value::Array(existing) => existing.extend(entries),
        _ => unreachable!("only arrays are merged"),
    }
}

/// Panic if two drivers or components, or two resources, of the merged
/// manifest at `path` share a name.
fn check_unique_names(path: &Path, table: &toml::Table) {
    let names = |kinds: &[&str]| -> Vec<String> {
        kinds
            .iter()
            .filter_map(|kind| table.get(*kind).and_then(toml::Value::as_array))
            .flatten()
            .filter_map(|entry| entry.get("name").and_then(toml::Value::as_str))
            .map(str::to_string)
            .collect()
    };
    for group in [&["driver", "component"][..], &["resource"][..]] {
        let mut seen = names(group);
        seen.sort();
        if let Some([name, _]) = seen.windows(2).find_map(|pair| {
            <&[String; 2]>::try_from(pair)
                .ok()
                .filter(|[first, second]| first == second)
        }) {
            panic!(
                "{}: `{name}` is named twice (including the fragments it includes)",
                path.display(),
            );
        }
    }
}

// ─── Nucleus ────────────────────────────────────────────────────────────

/// Generate `$OUT_DIR/kernel_sections.rs` for the nucleus named by the
/// manifest's `[nucleus] binary`: the section blobs, their metadata, and
/// `KERNEL: libimage::KernelImage`.
pub fn generate_kernel(manifest: &str) {
    let (manifest_path, table) = load_manifest(manifest);
    let binary = table
        .get("nucleus")
        .and_then(|nucleus| nucleus.get("binary"))
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| panic!("{}: expected [nucleus] binary", manifest_path.display()));
    let path = find_artifact(binary);
    let image = ElfImage::read(&path);
    assert!(
        image.load_sections.iter().any(|section| section.executable),
        "{}: the nucleus has no code; it was linked without the nucleus linker script \
         (a test build overwrites it under the same profile)",
        path.display()
    );
    let out = out_dir();

    let sections: Vec<_> = image
        .load_sections
        .iter()
        .map(|section| {
            let bin_file = format!("kernel_{}.bin", section.name.trim_start_matches('.'));
            fs::write(out.join(&bin_file), &section.data)
                .unwrap_or_else(|error| panic!("cannot write {bin_file}: {error}"));
            println!(
                "cargo::warning=info: Extracted {}: vaddr=0x{:016X}, size=0x{:X}, align={}, perms=R{}{}",
                section.name,
                section.virt_addr,
                section.size,
                section.alignment,
                if section.writable { "W" } else { "-" },
                if section.executable { "X" } else { "-" },
            );
            context! {
                name => match section.name.as_str() {
                    ".text" => "Nucleus code".to_string(),
                    ".rodata" => "Nucleus read-only data".to_string(),
                    ".data" => "Nucleus data".to_string(),
                    other => other.to_string(),
                },
                meta_name => format!("{}_META", section.tag()),
                bin_name => format!("KERNEL_{}_BIN", section.tag()),
                bin_file,
                virt_addr => section.virt_addr,
                size => section.size,
                align => section.alignment,
                r => true,
                w => section.writable,
                x => section.executable,
            }
        })
        .collect();

    let bss = image.bss.as_ref().expect("the nucleus has no .bss section");
    let (vectors, vectors_size) = image
        .symbol("__exception_vectors_start")
        .expect("the nucleus must define __exception_vectors_start");
    assert_eq!(vectors & 0x7FF, 0, "the vector table must be 2 KiB aligned");
    let (stack_virt_bottom, _) = image
        .symbol("__STACK_VIRT_BOTTOM")
        .expect("the nucleus must define __STACK_VIRT_BOTTOM");
    let (nucleus_set_anchor_virt, _) = image
        .symbol("nucleus_set_anchor")
        .expect("the nucleus must export nucleus_set_anchor");
    let (nucleus_set_platform_virt, _) = image
        .symbol("nucleus_set_platform")
        .expect("the nucleus must export nucleus_set_platform");
    let (nucleus_set_board_console_virt, _) = image
        .symbol("nucleus_set_board_console")
        .expect("the nucleus must export nucleus_set_board_console");
    let (nucleus_secondary_idle_virt, _) = image
        .symbol("nucleus_secondary_idle")
        .expect("the nucleus must export nucleus_secondary_idle");

    render(
        "kernel_sections.rs",
        &context! {
            virt_addr => image.virt_base,
            sections => sections,
            bss => context! { virt_addr => bss.virt_addr, size => bss.size, align => bss.alignment },
            vectors => context! {
                virt_addr => vectors,
                size => if vectors_size > 0 { vectors_size } else { 0x800 },
                align => 2048,
            },
            stack_virt_bottom,
            nucleus_set_anchor_virt,
            nucleus_set_platform_virt,
            nucleus_set_board_console_virt,
            nucleus_secondary_idle_virt,
        },
    );
}

/// Render the template of the generated file `file` in `$OUT_DIR` with
/// `context`, and write it there.
fn render(file: &str, context: &Value) {
    render_as(file, file, context);
}

/// Render the template `file` with `context` into `$OUT_DIR/<output>`.
fn render_as(file: &str, output: &str, context: &Value) {
    let mut environment = Environment::new();
    environment.set_syntax(
        SyntaxConfig::builder()
            .trim_blocks(true)
            .build()
            .expect("valid template syntax"),
    );
    environment.add_filter("address", |value: usize| format!("0x{value:016X}"));
    environment.add_filter("hex", |value: usize| format!("0x{value:X}"));
    // An interface type code: 16 lowercase hex digits.
    environment.add_filter("code", |value: usize| format!("0x{value:016x}"));
    // minijinja renders booleans Python-style (`True`/`False`); this replaces
    // the builtin `bool` filter to emit Rust literals.
    environment.add_filter("bool", |value: bool| value.to_string());
    for (name, source) in [
        (
            "kernel_sections.rs",
            include_str!("kernel_sections.template.rs"),
        ),
        ("privileged.rs", include_str!("privileged.template.rs")),
        ("components.rs", include_str!("components.template.rs")),
    ] {
        environment
            .add_template(name, source)
            .unwrap_or_else(|error| panic!("invalid template for {name}: {error}"));
    }
    let rendered = environment
        .get_template(file)
        .and_then(|template| template.render(context))
        .unwrap_or_else(|error| panic!("cannot render {file}: {error:#}"));
    fs::write(out_dir().join(output), rendered)
        .unwrap_or_else(|error| panic!("cannot write {output}: {error}"));
}

// ─── Privileged components ──────────────────────────────────────────────

/// One `PT_LOAD` segment of a privileged component.
#[derive(Debug)]
pub struct PrivilegedSegment {
    /// Offset from the image base (the component is linked at 0)
    pub offset: u64,
    /// In-memory size; bytes past `data` are zeroed
    pub mem_size: u64,
    pub writable: bool,
    pub executable: bool,
    /// File-backed content
    pub data: Vec<u8>,
}

/// The parts of a position-independent privileged component ELF the bundler uses.
#[derive(Debug)]
pub struct PrivilegedElf {
    pub segments: Vec<PrivilegedSegment>,
    /// `(offset, addend)` of every `R_AARCH64_RELATIVE` relocation
    pub relocations: Vec<(u64, u64)>,
    /// Offset of the operation table (`kind.ops_symbol`)
    pub ops_offset: u64,
    /// The device tree strings it serves (`kind.list_section`), in order
    pub compatible: Vec<String>,
}

/// One family of position-independent components: what its manifest entries are called,
/// the operation table every one exports and the section naming what it serves.
#[derive(Debug, Clone, Copy)]
pub struct PieKind {
    /// The manifest key of its entries (`[[privileged]]`)
    pub manifest_key: &'static str,
    /// The exported operation table
    pub ops_symbol: &'static str,
    /// The section of NUL-terminated strings it serves
    pub list_section: &'static str,
    /// Its linker script, for diagnostics
    pub link_script: &'static str,
    /// The generated file and the static listing every image in it
    pub output: &'static str,
    pub list_name: &'static str,
}

/// Interrupt-controller components (`libirqchip`): served by `compatible`.
pub const INTERRUPT_CONTROLLERS: PieKind = PieKind {
    manifest_key: "privileged",
    ops_symbol: "IRQCHIP_OPS",
    list_section: ".irqchip_compatible",
    link_script: "linker/privileged.ld",
    output: "privileged.rs",
    list_name: "PRIVILEGED",
};

/// Start-method components (`libcpu-start`): served by `enable-method`.
pub const START_METHODS: PieKind = PieKind {
    manifest_key: "cpu_start",
    ops_symbol: "CPU_START_OPS",
    list_section: ".cpu_start_enable_method",
    link_script: "linker/cpu-start.ld",
    output: "cpu_start.rs",
    list_name: "CPU_START",
};

impl PrivilegedElf {
    /// Read an interrupt-controller component linked with `linker/privileged.ld`.
    ///
    /// # Panics
    ///
    /// As [`Self::read_kind`].
    pub fn read(path: &Path) -> Self {
        Self::read_kind(path, INTERRUPT_CONTROLLERS)
    }

    /// Read a position-independent component of `kind`.
    ///
    /// # Panics
    ///
    /// If the file is not a PIE `AArch64` ELF linked at 0 with page-aligned
    /// segments, has any relocation other than `R_AARCH64_RELATIVE`, or lacks
    /// the operation table or the list of what it serves.
    pub fn read_kind(path: &Path, kind: PieKind) -> Self {
        use goblin::elf::{
            program_header::{PF_W, PF_X, PT_INTERP, PT_LOAD},
            reloc::R_AARCH64_RELATIVE,
        };

        let display = path.display();
        let bytes =
            fs::read(path).unwrap_or_else(|error| panic!("cannot read ELF {display}: {error}"));
        let elf = Elf::parse(&bytes)
            .unwrap_or_else(|error| panic!("cannot parse ELF {display}: {error}"));
        assert!(elf.is_64, "{display} must be ELF64");
        assert_eq!(
            elf.header.e_machine, EM_AARCH64,
            "{display} must be AArch64"
        );
        assert!(
            !elf.program_headers
                .iter()
                .any(|header| header.p_type == PT_INTERP),
            "{display} must not request an interpreter"
        );
        assert!(
            elf.libraries.is_empty(),
            "{display} must not depend on shared libraries"
        );

        let segments: Vec<_> = elf
            .program_headers
            .iter()
            .filter(|header| header.p_type == PT_LOAD && header.p_memsz > 0)
            .map(|header| {
                assert_eq!(
                    header.p_vaddr % PAGE_SIZE,
                    0,
                    "{display}: segments must be page-aligned (use {})",
                    kind.link_script
                );
                let start = usize::try_from(header.p_offset).unwrap_or(usize::MAX);
                let end = start + usize::try_from(header.p_filesz).unwrap_or(usize::MAX);
                PrivilegedSegment {
                    offset: header.p_vaddr,
                    mem_size: header.p_memsz,
                    writable: header.p_flags & PF_W != 0,
                    executable: header.p_flags & PF_X != 0,
                    data: bytes[start..end].to_vec(),
                }
            })
            .collect();
        assert!(
            segments
                .iter()
                .all(|segment| !(segment.writable && segment.executable)),
            "{display}: a segment is both writable and executable"
        );

        assert_eq!(
            elf.dynrels.len() + elf.pltrelocs.len(),
            0,
            "{display}: only RELA dynamic relocations are supported"
        );
        let relocations = elf
            .dynrelas
            .iter()
            .map(|relocation| {
                assert_eq!(
                    relocation.r_type, R_AARCH64_RELATIVE,
                    "{display}: relocation at 0x{:X} is not R_AARCH64_RELATIVE",
                    relocation.r_offset
                );
                let addend = relocation.r_addend.unwrap_or(0);
                let addend = u64::try_from(addend)
                    .unwrap_or_else(|_| panic!("{display}: negative relocation addend {addend}"));
                assert!(
                    segments.iter().any(|segment| segment.writable
                        && (segment.offset..segment.offset + segment.mem_size)
                            .contains(&relocation.r_offset)),
                    "{display}: relocation at 0x{:X} is outside the writable segment",
                    relocation.r_offset
                );
                (relocation.r_offset, addend)
            })
            .collect();

        let ops_offset = elf
            .syms
            .iter()
            .find(|symbol| elf.strtab.get_at(symbol.st_name) == Some(kind.ops_symbol))
            .map_or_else(
                || panic!("{display}: missing the {} operation table", kind.ops_symbol),
                |symbol| symbol.st_value,
            );

        let compatible = elf
            .section_headers
            .iter()
            .find(|header| elf.shdr_strtab.get_at(header.sh_name) == Some(kind.list_section))
            .map(|header| {
                let start = usize::try_from(header.sh_offset).unwrap_or(usize::MAX);
                let end = start + usize::try_from(header.sh_size).unwrap_or(usize::MAX);
                bytes[start..end]
                    .split(|&byte| byte == 0)
                    .filter(|entry| !entry.is_empty())
                    .map(|entry| {
                        std::str::from_utf8(entry)
                            .unwrap_or_else(|_| panic!("{display}: compatible is not UTF-8"))
                            .to_string()
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|compatible| !compatible.is_empty())
            .unwrap_or_else(|| panic!("{display}: missing the {} list", kind.list_section));

        Self {
            segments,
            relocations,
            ops_offset,
            compatible,
        }
    }
}

/// Bundle the `[[privileged]]` entries of `manifest` (relative to the crate)
/// into `$OUT_DIR/privileged.rs`: one `pub static <NAME>:
/// libimage::PrivilegedImage` per component plus `pub static PRIVILEGED:
/// &[&PrivilegedImage]`, empty when the manifest lists none.
///
/// Each entry names the component (`name`, an identifier) and its cargo
/// `binary`, built with `linker/privileged.ld` as a PIE.
pub fn bundle_privileged(manifest: &str) {
    bundle_pie(manifest, INTERRUPT_CONTROLLERS);
}

/// Bundle the `[[cpu_start]]` entries of `manifest` (relative to the crate) into
/// `$OUT_DIR/cpu_start.rs`: one `pub static <NAME>: libimage::PrivilegedImage` per
/// start-method component, whose `compatible` lists the `enable-method` values it
/// implements, plus `pub static CPU_START: &[&PrivilegedImage]`, empty when the manifest
/// lists none.
///
/// Each entry names the component (`name`, an identifier) and its cargo `binary`, built
/// with `linker/cpu-start.ld` as a PIE.
pub fn bundle_cpu_start(manifest: &str) {
    bundle_pie(manifest, START_METHODS);
}

/// Bundle the manifest entries of `kind` into `$OUT_DIR/<kind.output>`.
fn bundle_pie(manifest: &str, kind: PieKind) {
    let (manifest_path, table) = load_manifest(manifest);
    let out = out_dir();
    let key = kind.manifest_key;

    let mut components = Vec::new();
    let entries = table
        .get(key)
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default();
    for entry in &entries {
        let field = |field_key: &str| {
            entry
                .get(field_key)
                .and_then(toml::Value::as_str)
                .unwrap_or_else(|| {
                    panic!(
                        "{}: a [[{key}]] entry has no {field_key}",
                        manifest_path.display()
                    )
                })
        };
        let name = field("name");
        assert!(
            name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "{}: [[{key}]] component name `{name}` must be an identifier",
            manifest_path.display()
        );
        let binary = field("binary");
        let image = PrivilegedElf::read_kind(&find_artifact(binary), kind);
        let stem = name.to_uppercase();

        let segments: Vec<_> = image
            .segments
            .iter()
            .enumerate()
            .map(|(index, segment)| {
                let bin_file = format!("{key}_{name}_{index}.bin");
                fs::write(out.join(&bin_file), &segment.data)
                    .unwrap_or_else(|error| panic!("cannot write {bin_file}: {error}"));
                context! {
                    blob => format!("{stem}_SEGMENT_{index}"),
                    len => segment.data.len(),
                    bin_file,
                    offset => segment.offset,
                    size => segment.mem_size,
                    writable => segment.writable,
                    executable => segment.executable,
                }
            })
            .collect();
        let relocations: Vec<_> = image
            .relocations
            .iter()
            .map(|(offset, addend)| context! { offset, addend })
            .collect();
        println!(
            "cargo::warning=info: Bundled {key} {name} ({binary}): {} segments, {} relocations, serves [{}]",
            image.segments.len(),
            image.relocations.len(),
            image.compatible.join(", ")
        );
        components.push(context! {
            name,
            binary,
            stem,
            compatible => image.compatible,
            segments,
            relocations,
            ops_offset => image.ops_offset,
        });
    }
    render_as(
        "privileged.rs",
        kind.output,
        &context! { components, page_size => PAGE_SIZE, list_name => kind.list_name },
    );
}

// ─── Components ─────────────────────────────────────────────────────────

/// One `[[component]]` entry of a bundling manifest.
#[derive(Debug)]
struct ManifestEntry {
    /// Rust identifier stem for the generated statics
    name: String,
    /// Cargo binary name; the ELF is located by [`find_artifact`]
    binary: String,
    /// Whether the component is an active actor (`active = true`): it gets
    /// an entry where the loader may start its Threads. Components are passive
    /// by default — they only export procedures and get no entry.
    active: bool,
    /// Entry symbol of an active component (default `_start`)
    entry: Option<String>,
    /// The component's interface directory (`interfaces = "..."`, relative
    /// to the manifest): one `<name>_vN.if` per exported interface and an
    /// `imports.if` of the functions it calls
    interfaces: Option<PathBuf>,
    /// Further directories of interfaces the component exports (`exports =
    /// ["...", ...]`, relative to the manifest): an interface several
    /// components export (`display_v1`) lives in a directory of its own, and
    /// every `.if` there but an `imports.if` counts as exported
    exports: Vec<PathBuf>,
    /// What Kickstart gives the one instance of a program it starts at boot
    /// (a component with `program = true`); `None` for components test builders load
    program: Option<Settings>,
    /// The `[[resource]]` entries the component maps read-only
    /// (`resources = [...]`), by name
    resources: Vec<String>,
    /// The component executes FP/SIMD on purpose to show that it traps
    /// (`expects_fp_trap = true`, fp-trap-test's probe): its FP hits are
    /// allowed and it stays integer-only. See [`fp_simd_flag`].
    expects_fp_trap: bool,
}

/// A `[[resource]]` manifest entry: a data file bundled into the boot image
/// that Kickstart maps read-only into the components naming it.
struct ResourceEntry {
    name: String,
    file: PathBuf,
}

/// The `[[resource]]` entries of a parsed manifest at `path`.
fn read_resources(path: &Path, table: &toml::Table) -> Vec<ResourceEntry> {
    let entries = table
        .get("resource")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    entries
        .iter()
        .map(|entry| {
            let field = |key: &str| entry.get(key).and_then(toml::Value::as_str);
            let name = field("name")
                .unwrap_or_else(|| panic!("{}: a resource has no name", path.display()));
            assert!(
                name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "{}: resource name `{name}` must be an identifier",
                path.display()
            );
            let file = field("file")
                .unwrap_or_else(|| panic!("{}: resource `{name}` has no file", path.display()));
            ResourceEntry {
                name: name.to_string(),
                file: path.parent().unwrap_or(Path::new(".")).join(file),
            }
        })
        .collect()
}

/// What Kickstart gives each instance of a driver or program.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag mirrors an independent manifest key"
)]
struct Settings {
    /// Budget the Time receives: infinite unless the entry names a finite one
    budget_ns: u64,
    /// Size exponent of the RAM Untyped (default 64 KiB)
    memory_bits: u8,
    /// What the instance receives beyond its node's registers and interrupts,
    /// as the `libimage::Extra` variant's name: `VideoMemory` for
    /// `video_memory = true`, `PciHost` for `pci_host = true`
    extra: &'static str,
    /// Whether the instance is attached to the PL011 driver's serial channel
    /// (`serial = true`)
    serial: bool,
    /// Whether the instance may arrange the compositor's outputs
    /// (`layout = true`)
    layout: bool,
    /// Whether the instance gets a read-only copy of the device tree and the
    /// path of its node (`device_tree = true`)
    device_tree: bool,
    /// Whether the program is the root dispatcher (`dispatcher = true`):
    /// Kickstart binds its Thread to the root Scheduler instead of starting it
    dispatcher: bool,
    /// Full paths of device tree nodes a driver serves besides its
    /// `compatible` strings (`nodes = [...]`)
    nodes: Vec<String>,
    /// The cores every Thread of the component may run on, as a
    /// `libdevice_driver::CoreSet` mask (`cores = [...]`, SMP-33); it
    /// overrides what the binary declares. `None` keeps the declarations
    cores: Option<u64>,
}

/// A `[[driver]]` manifest entry: an active component plus what Kickstart
/// gives each instance.
struct DriverEntry {
    component: ManifestEntry,
    settings: Settings,
}

/// Default budget of a driver's Time.
const DEFAULT_DRIVER_BUDGET_NS: u64 = u64::MAX;
/// Default size of a driver's RAM Untyped.
const DEFAULT_DRIVER_MEMORY: u64 = 64 * 1024;

/// The settings of the driver or program `name` from its manifest `entry`.
fn settings_of(path: &Path, kind: &str, name: &str, entry: &toml::Value) -> Settings {
    let number = |key: &str| entry.get(key).and_then(toml::Value::as_integer);
    let budget_ns = number("budget_ns").map_or(DEFAULT_DRIVER_BUDGET_NS, |budget| {
        u64::try_from(budget)
            .unwrap_or_else(|_| panic!("{}: {kind} `{name}` has a negative budget", path.display()))
    });
    let memory = number("memory").map_or(DEFAULT_DRIVER_MEMORY, |memory| {
        u64::try_from(memory)
            .unwrap_or_else(|_| panic!("{}: {kind} `{name}` has negative memory", path.display()))
    });
    assert!(
        memory.is_power_of_two() && memory >= 4096,
        "{}: {kind} `{name}` memory must be a power of two of at least 4096 bytes",
        path.display()
    );
    let switch = |key: &str| {
        entry
            .get(key)
            .and_then(toml::Value::as_bool)
            .unwrap_or(false)
    };
    let extra = match (switch("video_memory"), switch("pci_host")) {
        (false, false) => "Nothing",
        (true, false) => "VideoMemory",
        (false, true) => "PciHost",
        (true, true) => panic!(
            "{}: {kind} `{name}` asks for both video_memory and pci_host",
            path.display()
        ),
    };
    Settings {
        budget_ns,
        memory_bits: u8::try_from(memory.trailing_zeros()).unwrap_or(u8::MAX),
        extra,
        serial: entry
            .get("serial")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        layout: entry
            .get("layout")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        device_tree: entry
            .get("device_tree")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        dispatcher: entry
            .get("dispatcher")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        nodes: entry
            .get("nodes")
            .and_then(toml::Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|node_path| {
                node_path
                    .as_str()
                    .filter(|node_path| node_path.starts_with('/'))
                    .unwrap_or_else(|| {
                        panic!(
                            "{}: {kind} `{name}` nodes must be full device tree paths",
                            path.display()
                        )
                    })
                    .to_string()
            })
            .collect(),
        cores: entry.get("cores").map(|cores| {
            cores
                .as_array()
                .unwrap_or_else(|| {
                    panic!(
                        "{}: {kind} `{name}` cores must be a list of core numbers",
                        path.display()
                    )
                })
                .iter()
                .map(|core| {
                    core.as_integer()
                        .and_then(|core| u32::try_from(core).ok())
                        .filter(|&core| core < u64::BITS)
                        .unwrap_or_else(|| {
                            panic!(
                                "{}: {kind} `{name}` cores must be logical cores 0 to 63",
                                path.display()
                            )
                        })
                })
                .fold(0, |mask, core| mask | (1 << core))
        }),
    }
}

/// The `[[driver]]` entries of a parsed manifest at `path`.
fn read_drivers(path: &Path, table: &toml::Table) -> Vec<DriverEntry> {
    let entries = table
        .get("driver")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    entries
        .iter()
        .map(|entry| {
            let text = |key: &str| {
                entry
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .map(str::to_string)
            };
            let name =
                text("name").unwrap_or_else(|| panic!("{}: a driver has no name", path.display()));
            assert!(
                name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "{}: driver name `{name}` must be an identifier",
                path.display()
            );
            DriverEntry {
                settings: settings_of(path, "driver", &name, entry),
                component: ManifestEntry {
                    binary: text("binary").unwrap_or_else(|| {
                        panic!("{}: driver `{name}` has no binary", path.display())
                    }),
                    entry: None,
                    interfaces: interface_directory(path, entry),
                    exports: export_directories(path, entry),
                    active: true,
                    program: None,
                    resources: Vec::new(),
                    expects_fp_trap: false,
                    name,
                },
            }
        })
        .collect()
}

/// The `[[component]]` entries of a parsed manifest at `path`. An entry with
/// `program = true` is a program: Kickstart starts one instance of it at
/// boot, like a driver without a device tree node.
fn read_components(path: &Path, table: &toml::Table) -> Vec<ManifestEntry> {
    let entries = table
        .get("component")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    entries
        .iter()
        .map(|entry| {
            let field = |key: &str| {
                entry
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .map(str::to_string)
            };
            let name = field("name")
                .unwrap_or_else(|| panic!("{}: a component has no name", path.display()));
            assert!(
                name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "{}: component name `{name}` must be an identifier",
                path.display()
            );
            let active = entry
                .get("active")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            let program = entry
                .get("program")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false)
                .then(|| settings_of(path, "program", &name, entry));
            assert!(
                program.is_none() || active,
                "{}: program `{name}` must be `active`",
                path.display()
            );
            ManifestEntry {
                binary: field("binary").unwrap_or_else(|| {
                    panic!("{}: component `{name}` has no binary", path.display())
                }),
                entry: field("entry"),
                interfaces: interface_directory(path, entry),
                exports: export_directories(path, entry),
                active,
                program,
                resources: entry
                    .get("resources")
                    .and_then(toml::Value::as_array)
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .map(|resource| {
                        resource
                            .as_str()
                            .unwrap_or_else(|| {
                                panic!("{}: `{name}` resources are names", path.display())
                            })
                            .to_string()
                    })
                    .collect(),
                expects_fp_trap: entry
                    .get("expects_fp_trap")
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false),
                name,
            }
        })
        .collect()
}

/// The manifest's top-level `interfaces`, relative to the manifest at `path`:
/// directories searched for the interfaces the image's components import
/// from an exporter the image does not bundle. Such an import stays unlinked
/// at boot (the component's call reports it not granted); a component that
/// can live without the exporter (the log server, for one) imports it in
/// every image this way.
fn searched_interface_directories(path: &Path, table: &toml::Table) -> Vec<PathBuf> {
    table
        .get("interfaces")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|directory| {
            let directory = directory
                .as_str()
                .unwrap_or_else(|| panic!("{}: `interfaces` lists directories", path.display()));
            path.parent().unwrap_or(Path::new(".")).join(directory)
        })
        .collect()
}

/// The `interfaces` directory of a manifest `entry`, relative to the
/// manifest at `path`.
fn interface_directory(path: &Path, entry: &toml::Value) -> Option<PathBuf> {
    let directory = entry.get("interfaces").and_then(toml::Value::as_str)?;
    Some(path.parent().unwrap_or(Path::new(".")).join(directory))
}

/// The `exports` directories of a manifest `entry`, relative to the manifest
/// at `path`: none when absent.
fn export_directories(path: &Path, entry: &toml::Value) -> Vec<PathBuf> {
    entry
        .get("exports")
        .map(|exports| {
            exports
                .as_array()
                .unwrap_or_else(|| panic!("{}: `exports` lists directories", path.display()))
        })
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|directory| {
            let directory = directory
                .as_str()
                .unwrap_or_else(|| panic!("{}: `exports` lists directories", path.display()));
            path.parent().unwrap_or(Path::new(".")).join(directory)
        })
        .collect()
}

/// Panic with the rendered diagnostics of a Meddle `failure`.
fn meddle_failure(failure: &libmeddle::Failure) -> ! {
    panic!("\n{}", failure.render(false))
}

/// The template context of the interface at `path` (in `directory`) that
/// `component` exports, checking that `image` exports every function of it.
fn exported_interface(
    component: &ManifestEntry,
    image: &ElfImage,
    directory: &Path,
    path: &Path,
) -> Value {
    let summary = libmeddle::summarize_interface(path, &[directory.to_path_buf()])
        .unwrap_or_else(|failure| meddle_failure(&failure));
    for index in 0..summary.functions.len() {
        let export = summary.export_name(index).unwrap_or_default();
        assert!(
            image.exports.iter().any(|(name, _)| *name == export),
            "{}: exports no `{export}` for interface `{}` (export it with `{}_export!`)",
            component.binary,
            summary.name,
            summary.name
        );
    }
    context! {
        name => summary.name,
        type_code => summary.type_code,
    }
}

/// The interfaces `component` exports and the functions it imports, for the
/// components template, checking that `image` exports every function of the
/// interfaces it declares; `interface_directories` are those of every
/// component in the manifest, where the imported interfaces are found. The
/// exported interfaces are those of its own directory and of its `exports`
/// directories.
fn interface_contexts(
    component: &ManifestEntry,
    image: &ElfImage,
    interface_directories: &[PathBuf],
) -> (Vec<Value>, Vec<Value>) {
    let mut interfaces = Vec::new();
    for directory in component.interfaces.iter().chain(&component.exports) {
        rerun_if_changed(directory);
        for path in libmeddle::interface_files(directory) {
            rerun_if_changed(&path);
            interfaces.push(exported_interface(component, image, directory, &path));
        }
    }
    let Some(directory) = &component.interfaces else {
        return (interfaces, Vec::new());
    };
    let mut imports = Vec::new();
    let imports_file = directory.join(libmeddle::IMPORTS_FILE);
    if imports_file.is_file() {
        rerun_if_changed(&imports_file);
        let summaries = libmeddle::summarize_imports(&imports_file, interface_directories)
            .unwrap_or_else(|failure| meddle_failure(&failure));
        for summary in summaries {
            // A device provider is a chain of links; a component provider has a name.
            let providers: Vec<_> = summary
                .providers
                .iter()
                .map(|provider| match provider {
                    libmeddle::ProviderSummary::Device(links) => context! {
                        component => None::<String>,
                        links => links
                            .iter()
                            .map(|link| match link {
                                libmeddle::LinkSummary::Property(name) => {
                                    context! { property => true, name }
                                }
                                libmeddle::LinkSummary::Compatible(name) => {
                                    context! { property => false, name }
                                }
                                libmeddle::LinkSummary::Parent => {
                                    context! { parent => true }
                                }
                            })
                            .collect::<Vec<_>>(),
                    },
                    libmeddle::ProviderSummary::Component(name) => context! {
                        component => Some(name.clone()),
                        links => Vec::<Value>::new(),
                    },
                    libmeddle::ProviderSummary::Every(max) => context! {
                        component => None::<String>,
                        every => Some(*max),
                        links => Vec::<Value>::new(),
                    },
                })
                .collect();
            for index in summary.functions {
                imports.push(context! {
                    interface => &summary.interface.name,
                    type_code => summary.interface.type_code,
                    function => index,
                    providers => &providers,
                    data_bytes => summary.interface.data_bytes,
                    placement_slots => summary.interface.placement_slots,
                    channel_pages => summary.interface.channel_pages,
                    pin_badged => summary.interface.pin_badged,
                    lends => summary.interface.lends.get(index).copied().unwrap_or(false),
                    export => summary.interface.export_name(index).unwrap_or_default(),
                });
            }
        }
    }
    (interfaces, imports)
}

/// Pad `data` with zeros to whole pages.
fn page_padded(mut data: Vec<u8>) -> Vec<u8> {
    let length = data
        .len()
        .next_multiple_of(usize::try_from(PAGE_SIZE).unwrap_or(4096));
    data.resize(length.max(usize::try_from(PAGE_SIZE).unwrap_or(4096)), 0);
    data
}

/// Bundle the `[[component]]` and `[[driver]]` entries of `manifest`
/// (relative to the crate) into
/// `$OUT_DIR/components.rs`.
///
/// For each component this emits one page-aligned, page-padded static per
/// file-backed segment in the `.components` link section, and a
/// `pub static <NAME>: libimage::ComponentImage`, plus
/// `pub static COMPONENTS: &[&ComponentImage]`. A driver is an active
/// component plus a `pub static <NAME>_DRIVER: libimage::DriverImage` with
/// the strings of its `.driver_compatible` section, the device tree paths its
/// entry's `nodes` names, its first Thread's
/// priority (`.entry_priority`), the entries and
/// priorities of its `.driver_threads` section, its `budget_ns` and its
/// `memory` size, all listed in
/// `pub static DRIVERS: &[&DriverImage]`, followed by the programs: a
/// `[[component]]` entry with `program = true` (and `budget_ns`, `memory`,
/// `video_memory` like a driver's) gets a `DriverImage` with no `compatible`
/// strings, which Kickstart loads once without a device tree node. The
/// bundling image's linker
/// script must place `.components` page-aligned inside its retained image.
pub fn bundle_components(manifest: &str) {
    bundle_components_replacing(manifest, &[]);
}

/// [`bundle_components`], with the `[[component]]` entries whose binary is
/// the first of a pair of `replacements` bundling the second instead: one
/// manifest for an image and its variant (midi-test with the `fp-mode`
/// synthesiser, `midi-synth-fp` in place of `midi-synth`).
pub fn bundle_components_replacing(manifest: &str, replacements: &[(&str, &str)]) {
    let (manifest_path, table) = load_manifest(manifest);
    let out = out_dir();

    let mut bundled = Vec::new();
    let mut components = read_components(&manifest_path, &table);
    for component in &mut components {
        if let Some((_, replacement)) = replacements
            .iter()
            .find(|(binary, _)| *binary == component.binary)
        {
            component.binary = (*replacement).to_string();
        }
    }
    let driver_entries = read_drivers(&manifest_path, &table);
    let resources = read_resources(&manifest_path, &table);
    let interface_directories: Vec<PathBuf> = components
        .iter()
        .chain(driver_entries.iter().map(|driver| &driver.component))
        .flat_map(|entry| entry.interfaces.iter().chain(&entry.exports).cloned())
        .chain(searched_interface_directories(&manifest_path, &table))
        .collect();
    let fp_components = fp_components();
    let mut programs = Vec::new();
    for component in &components {
        let path = find_component_artifact(&component.binary, &fp_components);
        let image = ElfImage::read(&path);
        let fp_simd = scanned_fp_simd_flag(
            &path,
            &component.binary,
            &fp_components,
            component.expects_fp_trap,
        );
        let stem = component.name.to_uppercase();
        let driver = component
            .program
            .as_ref()
            .map(|settings| driver_context(settings, &image, "Program"));
        if driver.is_some() {
            programs.push(stem.clone());
        }
        bundled.push(component_context(
            &out,
            component,
            &image,
            fp_simd,
            &interface_directories,
            &resources,
            driver,
        ));
    }
    let mut drivers = Vec::new();
    for driver in &driver_entries {
        let path = find_component_artifact(&driver.component.binary, &fp_components);
        let image = ElfImage::read(&path);
        let fp_simd = scanned_fp_simd_flag(&path, &driver.component.binary, &fp_components, false);
        assert!(
            !image.driver_compatible.is_empty() || !driver.settings.nodes.is_empty(),
            "{}: a driver declares its compatible strings with driver_compatible! or its manifest entry names nodes",
            driver.component.binary
        );
        drivers.push(driver.component.name.to_uppercase());
        bundled.push(component_context(
            &out,
            &driver.component,
            &image,
            fp_simd,
            &interface_directories,
            &resources,
            Some(driver_context(&driver.settings, &image, "Driver")),
        ));
    }
    // Programs start after the drivers: they load without a device tree node.
    drivers.extend(programs);
    render(
        "components.rs",
        &context! { components => bundled, drivers },
    );
}

/// The `DriverImage` of a component an instance of which Kickstart loads, for
/// the components template: a driver per device tree node it serves, a
/// program once (its `compatible` list is empty). `what` names it in the
/// static's documentation.
fn driver_context(settings: &Settings, image: &ElfImage, what: &str) -> Value {
    context! {
        what,
        compatible => &image.driver_compatible,
        nodes => &settings.nodes,
        budget_ns => settings.budget_ns,
        memory_bits => settings.memory_bits,
        extra => settings.extra,
        serial => settings.serial,
        layout => settings.layout,
        device_tree => settings.device_tree,
        dispatcher => settings.dispatcher,
        priority => image.entry_priority,
        // The manifest's `cores` overrides every Thread's declaration (SMP-33).
        cores => settings.cores.unwrap_or(image.entry_cores),
        threads => image
            .driver_threads
            .iter()
            .map(|thread| context! {
                entry => thread.entry,
                priority => thread.priority,
                cores => settings.cores.unwrap_or(thread.cores),
            })
            .collect::<Vec<Value>>(),
    }
}

/// The segment statics and the `ComponentImage` of `component` (read as
/// `image`, with the FP/SIMD flag `fp_simd`), and its `DriverImage` if
/// Kickstart loads it (`driver`), for the components template. Writes the
/// segment and resource blobs to `out`.
fn component_context(
    out: &Path,
    component: &ManifestEntry,
    image: &ElfImage,
    fp_simd: bool,
    interface_directories: &[PathBuf],
    resources: &[ResourceEntry],
    driver: Option<Value>,
) -> Value {
    let stem = component.name.to_uppercase();

    let mut blobs = Vec::new();
    let mut segments = Vec::new();
    for section in &image.load_sections {
        assert_eq!(
            section.virt_addr % PAGE_SIZE,
            0,
            "{}: {} must be page-aligned (use the userspace linker script)",
            component.binary,
            section.name
        );
        let data = page_padded(section.data.clone());
        let bin_file = format!(
            "component_{}_{}.bin",
            component.name,
            section.name.trim_start_matches('.')
        );
        fs::write(out.join(&bin_file), &data)
            .unwrap_or_else(|error| panic!("cannot write {bin_file}: {error}"));
        let blob = format!("{stem}_{}_BLOB", section.tag());
        blobs.push(context! { name => &blob, len => data.len(), bin_file });
        segments.push(context! {
            name => &section.name,
            virt_addr => section.virt_addr,
            size => section.size,
            align => section.alignment.max(1),
            writable => section.writable,
            executable => section.executable,
            blob,
        });
    }
    let mut mappings = Vec::new();
    let mut resource_address = RESOURCE_BASE;
    for name in &component.resources {
        let resource = resources
            .iter()
            .find(|resource| resource.name == *name)
            .unwrap_or_else(|| {
                panic!(
                    "{}: names the resource `{name}`, which no [[resource]] defines",
                    component.binary
                )
            });
        rerun_if_changed(&resource.file);
        let content = fs::read(&resource.file).unwrap_or_else(|error| {
            panic!("cannot read resource {}: {error}", resource.file.display())
        });
        let size = content.len();
        let data = page_padded(content);
        let bin_file = format!("component_{}_resource_{name}.bin", component.name);
        fs::write(out.join(&bin_file), &data)
            .unwrap_or_else(|error| panic!("cannot write {bin_file}: {error}"));
        let blob = format!("{stem}_RESOURCE_{}_BLOB", name.to_uppercase());
        blobs.push(context! { name => &blob, len => data.len(), bin_file });
        segments.push(context! {
            name,
            virt_addr => resource_address,
            size,
            align => PAGE_SIZE,
            writable => false,
            executable => false,
            blob,
        });
        mappings.push(context! { name, virt_addr => resource_address, size });
        resource_address += data.len() as u64;
    }
    let bss = image.bss.as_ref().map(|bss| {
        assert_eq!(
            bss.virt_addr % PAGE_SIZE,
            0,
            "{}: .bss must be page-aligned (use the userspace linker script)",
            component.binary
        );
        context! {
            virt_addr => bss.virt_addr,
            size => bss.size,
            align => bss.alignment.max(1),
            writable => bss.writable,
            executable => bss.executable,
        }
    });
    assert!(
        component.active || component.entry.is_none(),
        "{}: `entry` is set but the component is not `active`",
        component.binary
    );
    let entry = component.active.then(|| {
        let symbol = component.entry.as_deref().unwrap_or("_start");
        let (address, _) = image
            .symbol(symbol)
            .unwrap_or_else(|| panic!("{}: missing entry symbol `{symbol}`", component.binary));
        address
    });
    let (interfaces, imports) = interface_contexts(component, image, interface_directories);
    let exports: Vec<_> = image
        .exports
        .iter()
        .map(|(name, address)| context! { name, address })
        .collect();
    context! {
        name => &component.name,
        binary => &component.binary,
        stem,
        blobs,
        segments,
        bss,
        entry,
        exports,
        interfaces,
        imports,
        resources => mappings,
        fp_simd,
        driver,
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{DriverThread, export_directories, fp_simd_flag, parse_threads, read_manifest},
        fp_scan::{FpClass, Hit},
        std::{
            fs,
            path::{Path, PathBuf},
        },
    };

    /// A `.driver_threads` record is 24 bytes: the entry, the priority and
    /// seven zeroes, then the `CoreSet` mask (`libdevice_driver::ThreadDeclaration`).
    #[test]
    fn driver_thread_records_carry_their_cores() {
        let record = |entry: u64, priority: u8, cores: u64| {
            let mut bytes = entry.to_le_bytes().to_vec();
            bytes.push(priority);
            bytes.extend([0; 7]);
            bytes.extend(cores.to_le_bytes());
            bytes
        };
        let section = [record(0x40_1000, 2, 0b10), record(0x40_2000, 0, 0)].concat();
        assert_eq!(
            parse_threads(&section, Path::new("probe")),
            [
                DriverThread {
                    entry: 0x40_1000,
                    priority: 2,
                    cores: 0b10,
                },
                DriverThread {
                    entry: 0x40_2000,
                    priority: 0,
                    cores: 0,
                },
            ]
        );
    }

    #[test]
    #[should_panic(expected = "malformed .driver_threads section")]
    fn a_driver_threads_section_of_the_old_16_byte_records_is_refused() {
        parse_threads(&[0; 16], Path::new("probe"));
    }

    /// A fresh directory for one test's manifests, holding `files` (path
    /// relative to it, contents).
    fn manifests(test: &str, files: &[(&str, &str)]) -> PathBuf {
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

    /// The `field` of every entry of `kind` in `table`.
    fn fields(table: &toml::Table, kind: &str, field: &str) -> Vec<String> {
        table[kind]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry[field].as_str().unwrap().to_string())
            .collect()
    }

    const FRAGMENT: &str = r#"
interfaces = ["../log/interfaces"]

[[driver]]
name = "uart"
binary = "uart-pl011"

[[driver]]
name = "xhci"
binary = "usb-hcd-xhci"
interfaces = "../drivers/xhci/interfaces"
exports = ["../drivers/shared/interfaces"]

[[component]]
name = "dispatcher"
binary = "root-dispatcher"

[[resource]]
name = "font"
file = "font.bin"
"#;

    #[test]
    fn included_entries_come_first_with_their_paths_rebased() {
        let directory = manifests(
            "merge",
            &[
                ("platform/platform.toml", FRAGMENT),
                (
                    "image/image.toml",
                    r#"
include = ["../platform/platform.toml"]
interfaces = ["own/interfaces"]

[nucleus]
binary = "nucleus"

[[driver]]
name = "audio"
binary = "audio-pwm"
interfaces = "audio/interfaces"

[[component]]
name = "wood"
binary = "wood"

[[resource]]
name = "wad"
file = "doom1.wad"
"#,
                ),
            ],
        );
        let table = read_manifest(&directory.join("image/image.toml"));
        // The fragment's directory as the include path names it.
        let platform = directory.join("image").join("../platform");

        assert!(!table.contains_key("include"));
        assert_eq!(table["nucleus"]["binary"].as_str(), Some("nucleus"));
        assert_eq!(fields(&table, "driver", "name"), ["uart", "xhci", "audio"]);
        assert_eq!(fields(&table, "component", "name"), ["dispatcher", "wood"]);
        assert_eq!(fields(&table, "resource", "name"), ["font", "wad"]);

        // The fragment's paths are absolute, under its own directory; the
        // image's own stay relative to the image's manifest.
        let interfaces = table["driver"].as_array().unwrap();
        assert_eq!(
            interfaces[1]["interfaces"].as_str().map(Path::new),
            Some(platform.join("../drivers/xhci/interfaces").as_path())
        );
        assert_eq!(
            interfaces[2]["interfaces"].as_str(),
            Some("audio/interfaces")
        );
        // A fragment's `exports` are rebased as its `interfaces` are.
        let exports = interfaces[1]["exports"].as_array().unwrap();
        assert_eq!(
            exports
                .iter()
                .map(|value| value.as_str().map(Path::new))
                .collect::<Vec<_>>(),
            [Some(
                platform.join("../drivers/shared/interfaces").as_path()
            )]
        );
        assert_eq!(
            fields(&table, "resource", "file"),
            [
                platform.join("font.bin").display().to_string(),
                "doom1.wad".to_string()
            ]
        );
        let searched: Vec<&str> = table["interfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|directory| directory.as_str().unwrap())
            .collect();
        assert_eq!(
            searched,
            [
                platform
                    .join("../log/interfaces")
                    .display()
                    .to_string()
                    .as_str(),
                "own/interfaces"
            ]
        );
    }

    #[test]
    fn a_manifest_without_include_is_unchanged() {
        let directory = manifests("plain", &[("image.toml", FRAGMENT)]);
        let table = read_manifest(&directory.join("image.toml"));
        assert_eq!(fields(&table, "driver", "name"), ["uart", "xhci"]);
        assert_eq!(fields(&table, "resource", "file"), ["font.bin"]);
    }

    #[test]
    #[should_panic(expected = "`uart` is named twice")]
    fn a_name_both_included_and_own_fails() {
        let directory = manifests(
            "duplicate",
            &[
                ("platform.toml", FRAGMENT),
                (
                    "image.toml",
                    "include = [\"platform.toml\"]\n[[component]]\nname = \"uart\"\nbinary = \"shell\"\n",
                ),
            ],
        );
        read_manifest(&directory.join("image.toml"));
    }

    #[test]
    #[should_panic(expected = "cannot have `include`")]
    fn a_fragment_cannot_include_further() {
        let directory = manifests(
            "nested",
            &[
                ("inner.toml", FRAGMENT),
                ("platform.toml", "include = [\"inner.toml\"]\n"),
                ("image.toml", "include = [\"platform.toml\"]\n"),
            ],
        );
        read_manifest(&directory.join("image.toml"));
    }

    #[test]
    #[should_panic(expected = "cannot have `nucleus`")]
    fn a_fragment_cannot_name_the_nucleus() {
        let directory = manifests(
            "nucleus",
            &[
                ("platform.toml", "[nucleus]\nbinary = \"nucleus\"\n"),
                ("image.toml", "include = [\"platform.toml\"]\n"),
            ],
        );
        read_manifest(&directory.join("image.toml"));
    }

    fn hit() -> Hit {
        Hit {
            address: 0x40_0000,
            word: 0x1E62_2800,
            class: FpClass::DataProcessing,
            symbol: Some("main".to_string()),
        }
    }

    #[test]
    fn a_listed_component_is_fp_when_the_scan_finds_fp() {
        assert_eq!(fp_simd_flag("worker", &[hit()], true, false), Ok(true));
        // Listed but without FP code: allowed, and integer-only.
        assert_eq!(fp_simd_flag("worker", &[], true, false), Ok(false));
    }

    #[test]
    fn fp_code_in_an_unlisted_component_fails_the_build() {
        let error = fp_simd_flag("stray", &[hit()], false, false).unwrap_err();
        assert!(
            error.contains("not in the Justfile's fp_components"),
            "{error}"
        );
        assert_eq!(fp_simd_flag("plain", &[], false, false), Ok(false));
    }

    #[test]
    fn export_directories_are_relative_to_the_manifest_and_optional() {
        let manifest = Path::new("/images/test/image.toml");
        let entry: toml::Value =
            toml::from_str(r#"exports = ["../../drivers/display/interfaces", "/abs/interfaces"]"#)
                .unwrap();
        assert_eq!(
            export_directories(manifest, &entry),
            [
                Path::new("/images/test/../../drivers/display/interfaces").to_path_buf(),
                PathBuf::from("/abs/interfaces"),
            ]
        );
        let none: toml::Value = toml::from_str(r#"interfaces = "own""#).unwrap();
        assert!(export_directories(manifest, &none).is_empty());
    }

    #[test]
    #[should_panic(expected = "`exports` lists directories")]
    fn exports_must_be_a_list() {
        let entry: toml::Value = toml::from_str(r#"exports = "one""#).unwrap();
        export_directories(Path::new("image.toml"), &entry);
    }

    #[test]
    fn a_trap_probe_stays_integer_only_and_must_have_fp_code() {
        assert_eq!(fp_simd_flag("probe", &[hit()], false, true), Ok(false));
        let error = fp_simd_flag("probe", &[], false, true).unwrap_err();
        assert!(error.contains("no FP/SIMD instruction"), "{error}");
        let error = fp_simd_flag("probe", &[hit()], true, true).unwrap_err();
        assert!(error.contains("cannot also be"), "{error}");
    }
}
