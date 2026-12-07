//! Host-side image building for Vesper `build.rs` scripts.
//!
//! - [`ElfImage::read`] extracts the loadable sections, `.bss`, symbols, the
//!   `.exports` table and the component's description (its exported
//!   interfaces and imports, `libcomponent-metadata`) from an `AArch64` ELF
//!   file.
//! - [`generate_kernel`] emits the description of the nucleus a manifest
//!   names, which kickstart loads at boot (`KERNEL: libimage::KernelImage`).
//! - [`bundle_components`] emits the components a manifest lists as
//!   page-aligned segments in a `.components` link section plus their
//!   `libimage::ComponentImage` descriptions.
//!
//! [`manifest`] documents the manifest: a component declaration list,
//! `image.compdl`.

mod manifest;
mod schema;

use {
    crate::manifest::Manifest,
    goblin::elf::{
        Elf,
        header::EM_AARCH64,
        section_header::{SHF_EXECINSTR, SHF_WRITE, SHT_NOBITS},
    },
    libcomponent_metadata::{DESCRIPTION_SECTION, Description, Link, Provider},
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
    /// The target record from the `.vesper_target` section
    /// (`libimage::target_record!`); empty without one
    pub target: String,
    /// The component's description records: its exported interfaces and its
    /// imports, in link order
    pub descriptions: Vec<Description>,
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
        let mut target = String::new();
        let mut descriptions = Vec::new();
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
            if name == TARGET_SECTION {
                target = target_text(content(), path);
                continue;
            }
            if name == DESCRIPTION_SECTION {
                descriptions = libcomponent_metadata::decode(&content()).unwrap_or_else(|error| {
                    panic!("{}: unreadable description: {error:?}", path.display())
                });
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
            target,
            descriptions,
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

/// The section holding a component's target record (`libimage::TARGET_SECTION`).
const TARGET_SECTION: &str = ".vesper_target";

/// What the image accepts of its components (`alruna` sets it): `arch` and
/// the union of its boards' `features`, as `key=value` lines.
const ACCEPTED_TARGET_VARIABLE: &str = "VESPER_ACCEPTED_TARGET";

/// The text of a target record section.
fn target_text(content: Vec<u8>, path: &Path) -> String {
    String::from_utf8(content)
        .unwrap_or_else(|_| panic!("{}: the target record is not UTF-8", path.display()))
}

/// Refuse to bundle `binary` when its target `record` is not among what the
/// image accepts ([`target_accepted`]). A build that does not go through
/// `alruna` sets no accepted target and checks nothing.
fn check_component_target(binary: &str, record: &str) {
    println!("cargo::rerun-if-env-changed={ACCEPTED_TARGET_VARIABLE}");
    let Ok(accepted) = env::var(ACCEPTED_TARGET_VARIABLE) else {
        return;
    };
    if let Err(reason) = target_accepted(record, &accepted) {
        panic!("{binary}: {reason}");
    }
}

/// The value of `key` among the `key=value` lines of a target record.
fn record_field<'a>(record: &'a str, key: &str) -> &'a str {
    record
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_default()
}

/// The `features` of a target record.
fn record_features(record: &str) -> impl Iterator<Item = &str> {
    record_field(record, "features")
        .split(',')
        .filter(|feature| !feature.is_empty())
}

/// Whether a component was built hard-float: its target record has `neon`.
fn built_hard_float(record: &str) -> bool {
    record_features(record).any(|feature| feature == "neon")
}

/// Whether a component's target `record` is among what an image `accepted`:
/// the same architecture, and each of its features among the accepted ones.
/// The CPU and the flags are only shown.
///
/// # Errors
///
/// Why the record is not accepted.
fn target_accepted(record: &str, accepted: &str) -> Result<(), String> {
    let field = record_field;
    let features = record_features;
    if record.is_empty() {
        return Err("it records no target: it was not built with alruna".to_owned());
    }
    if field(record, "arch") != field(accepted, "arch") {
        return Err(format!(
            "it is built for {}, the image for {}",
            field(record, "arch"),
            field(accepted, "arch")
        ));
    }
    let missing: Vec<&str> = features(record)
        .filter(|feature| !features(accepted).any(|known| known == *feature))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "it is built with {}, which no board of the image has (cpu {}, target-feature {})",
        missing.join(", "),
        field(record, "cpu"),
        field(record, "target-feature")
    ))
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
/// The hard-float target the [hard-float components](fp_components) are built for.
const FP_TARGET: &str = "aarch64-metta-none-hardfloat";

/// The binaries built for the hard-float target, where their artifacts are:
/// `VESPER_FP_COMPONENTS`, space-separated, which `alruna` sets from the
/// components' `[package.metadata.vesper] hard-float`.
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
/// instructions `fp-scan` found in it (`hits`), whether it was built
/// hard-float (`hard_float`: `neon` in its target record), and whether its
/// manifest entry says it executes FP/SIMD only to show the trap
/// (`expects_fp_trap`).
///
/// - Hits in a hard-float component make it an FP component.
/// - A hard-float component without hits is allowed; it runs integer-only and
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
    hard_float: bool,
    expects_fp_trap: bool,
) -> Result<bool, String> {
    match (hard_float, expects_fp_trap, hits.first()) {
        (true, true, _) => Err(format!(
            "{binary}: a hard-float component cannot also be `expects_fp_trap`"
        )),
        (true, false, hit) => Ok(hit.is_some()),
        (false, true, None) => Err(format!(
            "{binary}: `expects_fp_trap` is set, but it has no FP/SIMD instruction to trap on"
        )),
        // A trap probe with its FP code, or a component without any.
        (false, true, Some(_)) | (false, false, None) => Ok(false),
        (false, false, Some(hit)) => Err(format!(
            "{binary} contains {} FP/SIMD instructions but is not built hard-float (first: {hit}); \
             mark it `[package.metadata.vesper] hard-float` to make it an FP component, or remove \
             the FP code",
            hits.len()
        )),
    }
}

/// [`fp_simd_flag`] for the component binary at `path`, panicking (failing
/// the build) on an error.
fn scanned_fp_simd_flag(path: &Path, binary: &str, record: &str, expects_fp_trap: bool) -> bool {
    let bytes = fs::read(path)
        .unwrap_or_else(|error| panic!("cannot read ELF {}: {error}", path.display()));
    let hits = fp_scan::scan(&bytes)
        .unwrap_or_else(|error| panic!("cannot scan {} for FP/SIMD: {error}", path.display()));
    fp_simd_flag(binary, &hits, built_hard_float(record), expects_fp_trap)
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
/// `include` lists the directories (also relative to the building crate) its
/// paths are looked for in after its own directory, as `-I` of `meddler`.
/// Binaries are cargo binary names, located by [`find_artifact`].
fn load_manifest(manifest: &str, include: &[&str]) -> (PathBuf, Manifest) {
    let directory = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let path = directory.join(manifest);
    let include: Vec<PathBuf> = include.iter().map(|base| directory.join(base)).collect();
    let manifest = Manifest::read(&path, &include);
    (path, manifest)
}

// ─── Nucleus ────────────────────────────────────────────────────────────

/// Generate `$OUT_DIR/kernel_sections.rs` for the nucleus named by the
/// manifest's `nucleus` entry: the section blobs, their metadata, and
/// `KERNEL: libimage::KernelImage`. `include` is as for [`bundle_components`].
pub fn generate_kernel(manifest: &str, include: &[&str]) {
    let (manifest_path, manifest) = load_manifest(manifest, include);
    let binary = manifest
        .nucleus
        .unwrap_or_else(|| panic!("{}: expected a `nucleus`", manifest_path.display()));
    let path = find_artifact(&binary);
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
    /// The target record from the `.vesper_target` section
    /// (`libimage::target_record!`); empty without one
    pub target: String,
}

/// One family of position-independent components: what its manifest entries are called,
/// the operation table every one exports and the section naming what it serves.
#[derive(Debug, Clone, Copy)]
pub struct PieKind {
    /// The manifest key of its entries (`privileged`)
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
    manifest_key: "cpu-start",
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

        let target = elf
            .section_headers
            .iter()
            .find(|header| elf.shdr_strtab.get_at(header.sh_name) == Some(TARGET_SECTION))
            .map_or_default(|header| {
                let start = usize::try_from(header.sh_offset).unwrap_or(usize::MAX);
                let end = start + usize::try_from(header.sh_size).unwrap_or(usize::MAX);
                target_text(bytes[start..end].to_vec(), path)
            });

        Self {
            segments,
            relocations,
            ops_offset,
            compatible,
            target,
        }
    }
}

/// Bundle the `privileged` entries of `manifest` (relative to the crate)
/// into `$OUT_DIR/privileged.rs`: one `pub static <NAME>:
/// libimage::PrivilegedImage` per component plus `pub static PRIVILEGED:
/// &[&PrivilegedImage]`, empty when the manifest lists none.
///
/// Each entry names the component (an identifier) and its cargo `binary`,
/// built with `linker/privileged.ld` as a PIE. `include` is as for
/// [`bundle_components`].
pub fn bundle_privileged(manifest: &str, include: &[&str]) {
    bundle_pie(manifest, include, INTERRUPT_CONTROLLERS);
}

/// Bundle the `cpu-start` entries of `manifest` (relative to the crate) into
/// `$OUT_DIR/cpu_start.rs`: one `pub static <NAME>: libimage::PrivilegedImage` per
/// start-method component, whose `compatible` lists the `enable-method` values it
/// implements, plus `pub static CPU_START: &[&PrivilegedImage]`, empty when the manifest
/// lists none.
///
/// Each entry names the component (an identifier) and its cargo `binary`, built with
/// `linker/cpu-start.ld` as a PIE. `include` is as for [`bundle_components`].
pub fn bundle_cpu_start(manifest: &str, include: &[&str]) {
    bundle_pie(manifest, include, START_METHODS);
}

/// Bundle the manifest entries of `kind` into `$OUT_DIR/<kind.output>`.
fn bundle_pie(manifest: &str, include: &[&str], kind: PieKind) {
    let (_, manifest) = load_manifest(manifest, include);
    let out = out_dir();
    let key = kind.manifest_key;

    let mut components = Vec::new();
    for PieEntry { name, binary, .. } in
        manifest.pie_entries.iter().filter(|entry| entry.key == key)
    {
        let image = PrivilegedElf::read_kind(&find_artifact(binary), kind);
        check_component_target(binary, &image.target);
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

/// A `privileged` or `cpu-start` manifest entry.
struct PieEntry {
    /// Its [`PieKind::manifest_key`]
    key: String,
    name: String,
    binary: String,
}

/// One `component`, `program` or `driver` entry of a bundling manifest.
#[derive(Debug)]
struct ManifestEntry {
    /// Rust identifier stem for the generated statics
    name: String,
    /// Cargo binary name; the ELF is located by [`find_artifact`]
    binary: String,
    /// Whether the component is an active actor (`active #true`, and every
    /// program and driver): it gets an entry where the loader may start its
    /// Threads. Components are passive by default — they only export
    /// procedures and get no entry.
    active: bool,
    /// Entry symbol of an active component (default `_start`)
    entry: Option<String>,
    /// What Kickstart gives the one instance of a program it starts at boot;
    /// `None` for components test builders load
    program: Option<Settings>,
    /// The `resource` entries the component maps read-only
    /// (`resources "..." ...`), by name
    resources: Vec<String>,
    /// The component executes FP/SIMD on purpose to show that it traps
    /// (`expects-fp-trap #true`, fp-trap-test's probe): its FP hits are
    /// allowed and it stays integer-only. See [`fp_simd_flag`].
    expects_fp_trap: bool,
}

/// A `resource` manifest entry: a data file bundled into the boot image
/// that Kickstart maps read-only into the components naming it.
struct ResourceEntry {
    name: String,
    file: PathBuf,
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
    /// `video-memory #true`, `PciHost` for `pci-host #true`
    extra: &'static str,
    /// Whether the instance is attached to the PL011 driver's serial channel
    /// (`serial #true`)
    serial: bool,
    /// Whether the instance may arrange the compositor's outputs
    /// (`layout #true`)
    layout: bool,
    /// Whether the instance gets a read-only copy of the device tree and the
    /// path of its node (`device-tree #true`)
    device_tree: bool,
    /// Whether the program is the root dispatcher (`dispatcher #true`):
    /// Kickstart binds its Thread to the root Scheduler instead of starting it
    dispatcher: bool,
    /// Full paths of device tree nodes a driver serves besides its
    /// `compatible` strings (`nodes "..." ...`)
    nodes: Vec<String>,
    /// The cores every Thread of the component may run on, as a
    /// `libdevice_driver::CoreSet` mask (`cores 1 2`, SMP-33); it
    /// overrides what the binary declares. `None` keeps the declarations
    cores: Option<u64>,
}

/// A `driver` manifest entry: an active component plus what Kickstart
/// gives each instance.
struct DriverEntry {
    component: ManifestEntry,
    settings: Settings,
}

/// Default budget of a driver's Time.
const DEFAULT_DRIVER_BUDGET_NS: u64 = u64::MAX;
/// Default size of a driver's RAM Untyped.
const DEFAULT_DRIVER_MEMORY: u64 = 64 * 1024;

/// The interfaces `image` exports and the functions it imports, for the
/// components template, from its description records (its
/// `<interface>_export!` macros and its `imports.if`, recorded at build time).
fn interface_contexts(image: &ElfImage) -> (Vec<Value>, Vec<Value>) {
    let mut interfaces = Vec::new();
    let mut imports = Vec::new();
    for description in &image.descriptions {
        match description {
            Description::Export(interface) => interfaces.push(context! {
                name => &interface.name,
                type_code => interface.type_code,
            }),
            Description::Imports(imported) => {
                for import in imported {
                    // A device provider is a chain of links; a component
                    // provider has a name.
                    let providers: Vec<_> = import
                        .providers
                        .iter()
                        .map(|provider| match provider {
                            Provider::Device(links) => context! {
                                component => None::<String>,
                                links => links
                                    .iter()
                                    .map(|link| match link {
                                        Link::Property(name) => {
                                            context! { property => true, name }
                                        }
                                        Link::Compatible(name) => {
                                            context! { property => false, name }
                                        }
                                        Link::Parent => context! { parent => true },
                                    })
                                    .collect::<Vec<_>>(),
                            },
                            Provider::Component(name) => context! {
                                component => Some(name.clone()),
                                links => Vec::<Value>::new(),
                            },
                            Provider::Every(max) => context! {
                                component => None::<String>,
                                every => Some(*max),
                                links => Vec::<Value>::new(),
                            },
                        })
                        .collect();
                    for function in &import.functions {
                        imports.push(context! {
                            interface => &import.interface,
                            type_code => import.type_code,
                            function => function.index,
                            providers => &providers,
                            data_bytes => import.data_bytes,
                            placement_slots => import.placement_slots,
                            channel_pages => import.channel_pages,
                            pin_badged => import.pin_badged,
                            lends => function.lends,
                            export => &function.export,
                        });
                    }
                }
            }
        }
    }
    (interfaces, imports)
}

/// What is wrong with the imports of an image's components, given each one's
/// manifest name, binary and description: an import of an interface that a
/// bundled component exports under another type code (another version), and
/// a `via component` provider naming a bundled component that does not export
/// the interface. An import nothing bundled exports stays unlinked at boot, as
/// an image may mean (the log server's `log_v1` in an image without it); a
/// device tree provider is only resolved at boot.
fn import_problems(described: &[(String, String, Vec<Description>)]) -> Vec<String> {
    let exported = |entry: &str, interface: &str| {
        described
            .iter()
            .filter(|(name, _, _)| name == entry)
            .flat_map(|(_, _, descriptions)| descriptions)
            .any(|description| {
                matches!(description, Description::Export(export) if export.name == interface)
            })
    };
    let mut problems = Vec::new();
    for (_, binary, descriptions) in described {
        for description in descriptions {
            let Description::Imports(imports) = description else {
                continue;
            };
            for import in imports {
                for (exporter, _, exporter_descriptions) in described {
                    for exporter_description in exporter_descriptions {
                        if let Description::Export(export) = exporter_description
                            && export.name == import.interface
                            && export.type_code != import.type_code
                        {
                            problems.push(format!(
                                "{binary} imports {} {:#018x}, which {exporter} exports as {:#018x}: \
                                 rebuild them against the same interface",
                                import.interface, import.type_code, export.type_code
                            ));
                        }
                    }
                }
                for provider in &import.providers {
                    if let Provider::Component(name) = provider
                        && described.iter().any(|(entry, _, _)| entry == name)
                        && !exported(name, &import.interface)
                    {
                        problems.push(format!(
                            "{binary} imports {} via component {name}, which does not export it",
                            import.interface
                        ));
                    }
                }
            }
        }
    }
    problems
}

/// Pad `data` with zeros to whole pages.
fn page_padded(mut data: Vec<u8>) -> Vec<u8> {
    let length = data
        .len()
        .next_multiple_of(usize::try_from(PAGE_SIZE).unwrap_or(4096));
    data.resize(length.max(usize::try_from(PAGE_SIZE).unwrap_or(4096)), 0);
    data
}

/// Bundle the `component`, `program` and `driver` entries of `manifest`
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
/// priorities of its `.driver_threads` section, its `budget-ns` and its
/// `memory` size, all listed in
/// `pub static DRIVERS: &[&DriverImage]`, followed by the programs: a
/// `program` entry (with `budget-ns`, `memory`,
/// `video-memory` like a driver's) gets a `DriverImage` with no `compatible`
/// strings, which Kickstart loads once without a device tree node. The
/// bundling image's linker
/// script must place `.components` page-aligned inside its retained image.
///
/// `include` lists the directories (relative to the crate) that the paths in
/// the manifest and the lists it includes are looked for in, after the list's
/// own directory.
pub fn bundle_components(manifest: &str, include: &[&str]) {
    bundle_components_replacing(manifest, include, &[]);
}

/// [`bundle_components`], with the `component` and `program` entries whose binary is
/// the first of a pair of `replacements` bundling the second instead: one
/// manifest for an image and its variant (midi-test with the `fp-mode`
/// synthesiser, `midi-synth-fp` in place of `midi-synth`).
pub fn bundle_components_replacing(
    manifest: &str,
    include: &[&str],
    replacements: &[(&str, &str)],
) {
    let (_, manifest) = load_manifest(manifest, include);
    let out = out_dir();

    let mut bundled = Vec::new();
    let mut components = manifest.components;
    for component in &mut components {
        if let Some((_, replacement)) = replacements
            .iter()
            .find(|(binary, _)| *binary == component.binary)
        {
            component.binary = (*replacement).to_string();
        }
    }
    let driver_entries = manifest.drivers;
    let resources = manifest.resources;
    let fp_components = fp_components();
    let mut programs = Vec::new();
    // Every bundled entry's name, binary and description, for the import check.
    let mut described = Vec::new();
    for component in &components {
        let path = find_component_artifact(&component.binary, &fp_components);
        let image = ElfImage::read(&path);
        check_component_target(&component.binary, &image.target);
        described.push((
            component.name.clone(),
            component.binary.clone(),
            image.descriptions.clone(),
        ));
        let fp_simd = scanned_fp_simd_flag(
            &path,
            &component.binary,
            &image.target,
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
            &out, component, &image, fp_simd, &resources, driver,
        ));
    }
    let mut drivers = Vec::new();
    for driver in &driver_entries {
        let path = find_component_artifact(&driver.component.binary, &fp_components);
        let image = ElfImage::read(&path);
        check_component_target(&driver.component.binary, &image.target);
        described.push((
            driver.component.name.clone(),
            driver.component.binary.clone(),
            image.descriptions.clone(),
        ));
        let fp_simd = scanned_fp_simd_flag(&path, &driver.component.binary, &image.target, false);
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
            &resources,
            Some(driver_context(&driver.settings, &image, "Driver")),
        ));
    }
    let problems = import_problems(&described);
    assert!(
        problems.is_empty(),
        "the image's imports do not fit its exports:\n{}",
        problems.join("\n")
    );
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
                    "{}: names the resource `{name}`, which no `resource` entry defines",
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
    let (interfaces, imports) = interface_contexts(image);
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
        super::{
            DriverThread, built_hard_float, fp_simd_flag, import_problems, parse_threads,
            target_accepted,
        },
        fp_scan::{FpClass, Hit},
        libcomponent_metadata::{
            Description, ExportedInterface, Import, ImportedFunction, Link, Provider,
        },
        std::path::Path,
    };

    fn export(name: &str, type_code: u64) -> Description {
        Description::Export(ExportedInterface {
            name: name.to_owned(),
            type_code,
        })
    }

    fn imports(interface: &str, type_code: u64, provider: Provider) -> Description {
        Description::Imports(vec![Import {
            interface: interface.to_owned(),
            type_code,
            providers: vec![provider],
            data_bytes: 0,
            placement_slots: 0,
            channel_pages: 0,
            pin_badged: false,
            functions: vec![ImportedFunction {
                index: 0,
                lends: false,
                export: format!("{interface}_flush"),
            }],
        }])
    }

    fn entry(name: &str, descriptions: Vec<Description>) -> (String, String, Vec<Description>) {
        (name.to_owned(), format!("{name}-binary"), descriptions)
    }

    /// An import with no bundled exporter stays unlinked, as does one whose
    /// provider is not in the image or is a device tree chain; a matching
    /// exporter passes.
    #[test]
    fn imports_may_stay_unlinked() {
        let log = Provider::Component("log_server".to_owned());
        let device = Provider::Device(vec![Link::Compatible("brcm,bcm2835-mbox".to_owned())]);
        assert!(
            import_problems(&[entry("sdhci", vec![imports("log_v1", 1, log.clone())])]).is_empty()
        );
        assert!(
            import_problems(&[
                entry("sdhci", vec![imports("log_v1", 1, log)]),
                entry("log_server", vec![export("log_v1", 1)]),
                entry("fb", vec![imports("mailbox_v1", 2, device)]),
            ])
            .is_empty()
        );
    }

    /// An exporter of another version, and a named provider that does not export
    /// the interface, are refused.
    #[test]
    fn mismatched_imports_are_refused() {
        let log = Provider::Component("log_server".to_owned());
        let drifted = import_problems(&[
            entry("sdhci", vec![imports("log_v1", 1, log.clone())]),
            entry("log_server", vec![export("log_v1", 9)]),
        ]);
        assert_eq!(drifted.len(), 1, "{drifted:?}");
        assert!(
            drifted[0].contains("sdhci-binary imports log_v1"),
            "{drifted:?}"
        );
        let wrong = import_problems(&[
            entry("sdhci", vec![imports("log_v1", 1, log)]),
            entry("log_server", vec![export("block_v1", 3)]),
        ]);
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(wrong[0].contains("via component log_server"), "{wrong:?}");
    }

    /// An image for rpi3 to rpi5 accepts rpi3 and rpi5 components, soft- and
    /// hard-float; an rpi3-only image refuses an rpi5 component and a plain
    /// hard-float `cortex-a53` one (aes, sha2), whatever their CPU says.
    #[test]
    fn an_image_accepts_only_its_boards_features() {
        let rpi3_to_rpi5 = "arch=aarch64\nfeatures=aes,crc,lse,neon,pmuv3,sha2\n";
        let rpi3 = "arch=aarch64\nfeatures=crc,neon,pmuv3\n";
        let component = |features: &str, cpu: &str| {
            format!("arch=aarch64\nfeatures={features}\ncpu={cpu}\ntarget-feature=\n")
        };
        let rpi3_soft = component("crc,pmuv3", "cortex-a53");
        let rpi3_hard = component("crc,neon,pmuv3", "cortex-a53");
        let rpi5 = component("aes,crc,lse,neon,pmuv3,sha2", "cortex-a76");
        let plain_a53 = component("aes,crc,neon,pmuv3,sha2", "cortex-a53");
        for record in [&rpi3_soft, &rpi3_hard, &rpi5, &plain_a53] {
            assert_eq!(target_accepted(record, rpi3_to_rpi5), Ok(()));
        }
        assert_eq!(target_accepted(&rpi3_soft, rpi3), Ok(()));
        assert_eq!(target_accepted(&rpi3_hard, rpi3), Ok(()));
        for record in [&rpi5, &plain_a53] {
            let refusal = target_accepted(record, rpi3).unwrap_err();
            assert!(refusal.contains("aes"), "{refusal}");
        }
        assert!(target_accepted("", rpi3).is_err(), "no record");
        let riscv = "arch=riscv64\nfeatures=\n";
        assert!(
            target_accepted(riscv, rpi3).is_err(),
            "another architecture"
        );
    }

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
    fn fp_code_in_a_soft_float_component_fails_the_build() {
        // Hard float is what the target record says: `neon` among its features.
        assert!(built_hard_float(
            "arch=aarch64\nfeatures=crc,neon,pmuv3\ncpu=cortex-a53\n"
        ));
        assert!(!built_hard_float("arch=aarch64\nfeatures=crc,pmuv3\n"));
        assert!(!built_hard_float(""));
        let error = fp_simd_flag("stray", &[hit()], false, false).unwrap_err();
        assert!(error.contains("not built hard-float"), "{error}");
        assert_eq!(fp_simd_flag("plain", &[], false, false), Ok(false));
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
