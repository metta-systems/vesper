//! Host-side image building for Vesper `build.rs` scripts.
//!
//! - [`ElfImage::read`] extracts the loadable sections, `.bss`, symbols, the
//!   `.exports` table and the component's description (its exported
//!   interfaces and imports, `libcomponent-metadata`) from an `AArch64` ELF
//!   file.
//! - [`bundle_components`] packs everything a manifest lists, the nucleus and
//!   Kickstart's position-independent components included, into the image's
//!   archive (`libimage::archive`), linked into a `.components` section.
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
    libcomponent_metadata::{DESCRIPTION_SECTION, Description, Provider, archive},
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
pub const EXPORT_NAME_BYTES: usize = 64;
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
    /// Whether the driver serves only nodes without children (a
    /// `.driver_leaf_nodes_only` section, `driver_leaf_nodes_only!`)
    pub driver_leaf_nodes_only: bool,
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
        let mut driver_leaf_nodes_only = false;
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
            if name == ".driver_leaf_nodes_only" {
                driver_leaf_nodes_only = true;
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
            driver_leaf_nodes_only,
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
/// The CPU and the flags are only shown. No record a component reads depends
/// on the system's core count, so the core limit is not part of it (SMP-40).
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

/// The `<target-dir>/<triple>` directories under which the embedded images
/// (nucleus, userspace components) are found by [`find_artifact`], in order:
/// the path list `VESPER_ARTIFACT_DIR` when set (lints, docs and device tests
/// build the bundling crate outside the configuration whose images it embeds;
/// an image made of packages finds each binary in its package), else the
/// build's own target directory.
pub fn artifact_dirs() -> Vec<PathBuf> {
    println!("cargo::rerun-if-env-changed={ARTIFACT_DIR_VARIABLE}");
    if let Some(directories) = env::var_os(ARTIFACT_DIR_VARIABLE) {
        return env::split_paths(&directories).collect();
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

    vec![target_dir.join(triple)]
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
/// the first of the [`artifact_dirs`] that has it and register it for
/// rebuilds.
///
/// # Panics
///
/// If the binary has not been built with that profile.
pub fn find_artifact(binary: &str) -> PathBuf {
    find_artifact_in(&artifact_dirs(), binary)
}

fn find_artifact_in(directories: &[PathBuf], binary: &str) -> PathBuf {
    let profile = image_profile();
    let candidates: Vec<PathBuf> = directories
        .iter()
        .map(|directory| directory.join(&profile).join(binary))
        .collect();
    let path = candidates
        .iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!(
                "cannot find binary `{binary}` at any of {candidates:?}; build it with the `{profile}` profile first"
            )
        });
    rerun_if_changed(path);
    path.clone()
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
/// hard-float target's directories beside the [`artifact_dirs`], any other
/// there.
fn find_component_artifact(binary: &str, fp_components: &[String]) -> PathBuf {
    if fp_components.iter().any(|listed| listed == binary) {
        let directories: Vec<PathBuf> = artifact_dirs()
            .iter()
            .map(|directory| {
                directory
                    .parent()
                    .map_or_else(|| PathBuf::from(FP_TARGET), |parent| parent.join(FP_TARGET))
            })
            .collect();
        find_artifact_in(&directories, binary)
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
/// Its paths are looked for in its own directory, then in the
/// [`LIST_DIRECTORIES_VARIABLE`] directories, as `-I` of `meddler`.
/// The BSP's roles lists ([`ROLES_VARIABLE`]) come with it.
/// Binaries are cargo binary names, located by [`find_artifact`].
fn load_manifest(manifest: &str) -> Manifest {
    Manifest::read(
        &crate_directory().join(manifest),
        &list_directories(),
        &bsp_roles(),
    )
}

/// Load what Kickstart bundles of the image list handed to the build in
/// [`IMAGE_VARIABLE`]: the list its `kickstart` names, or without one the list
/// itself. The crate's `boot` list (Kickstart's boot set) is merged in after
/// the BSP's roles lists, as if that list included it. The paths in all of
/// them are looked for as [`load_manifest`]'s.
fn load_handed_manifest(boot: &str) -> Manifest {
    let directories = list_directories();
    let mut first = bsp_roles();
    let image = handed_image();
    let list = Manifest::read(&image, &directories, &first)
        .kickstart
        .unwrap_or(image);
    first.push(crate_directory().join(boot));
    Manifest::read(&list, &directories, &first)
}

/// The image list of [`IMAGE_VARIABLE`].
fn handed_image() -> PathBuf {
    println!("cargo::rerun-if-env-changed={IMAGE_VARIABLE}");
    PathBuf::from(env::var_os(IMAGE_VARIABLE).unwrap_or_else(|| {
        panic!(
            "{IMAGE_VARIABLE} is not set: build through alruna, which sets it from its `--image`"
        )
    }))
}

fn crate_directory() -> PathBuf {
    PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default())
}

/// The directories of [`LIST_DIRECTORIES_VARIABLE`].
fn list_directories() -> Vec<PathBuf> {
    println!("cargo::rerun-if-env-changed={LIST_DIRECTORIES_VARIABLE}");
    let directories = env::var_os(LIST_DIRECTORIES_VARIABLE).unwrap_or_else(|| {
        panic!(
            "{LIST_DIRECTORIES_VARIABLE} is not set: build through alruna, which sets it from the shape of the build"
        )
    });
    env::split_paths(&directories).collect()
}

/// The directories the paths in image lists (`include`, a resource's `file`)
/// are looked for in, after the list's own directory: absolute paths, as a
/// path list. `alruna` sets it: the tree's root; in a virtual check, the
/// building repo's copy, then those of the repos it depends on.
pub const LIST_DIRECTORIES_VARIABLE: &str = "VESPER_LIST_DIRECTORIES";

/// The lists of [`ROLES_VARIABLE`].
fn bsp_roles() -> Vec<PathBuf> {
    println!("cargo::rerun-if-env-changed={ROLES_VARIABLE}");
    let roles = env::var_os(ROLES_VARIABLE).unwrap_or_else(|| {
        panic!("{ROLES_VARIABLE} is not set: build through alruna, which sets it from the BSP's `roles`")
    });
    env::split_paths(&roles).collect()
}

/// The BSP's roles lists, which every image binds: absolute paths, as a path
/// list (`alruna` sets it from the BSP config's `roles`).
pub const ROLES_VARIABLE: &str = "VESPER_ROLES";

/// The image list [`write_boot_archive`] writes, which names the one Kickstart
/// bundles with its boot set or is that one too ([`bundle_handed_image`]): an
/// absolute path (`alruna` sets it from its `--image`, in a virtual check from
/// the repo's `image`).
pub const IMAGE_VARIABLE: &str = "VESPER_IMAGE";

// ─── Nucleus ────────────────────────────────────────────────────────────

/// The archive name of the nucleus, which no other entry of a list may take.
pub const NUCLEUS_NAME: &str = "nucleus";

/// The nucleus symbols its archive entry exports, for Kickstart: the vector
/// table (first), the bottom of the kernel stacks, and the boot-only entries
/// it calls.
pub const NUCLEUS_EXPORTS: [&str; 6] = [
    "__exception_vectors_start",
    "__STACK_VIRT_BOTTOM",
    "nucleus_set_anchor",
    "nucleus_set_platform",
    "nucleus_set_board_console",
    "nucleus_secondary_idle",
];

/// Write `$OUT_DIR/components.rs` for an archive of `length` bytes.
fn render_components(length: usize) {
    let rendered =
        include_str!("components.template.rs").replace("{{length}}", &length.to_string());
    fs::write(out_dir().join("components.rs"), rendered)
        .unwrap_or_else(|error| panic!("cannot write components.rs: {error}"));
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
    /// Its kind in the archive
    pub archive_kind: archive::Kind,
}

/// Interrupt-controller components (`libirqchip`): served by `compatible`.
pub const INTERRUPT_CONTROLLERS: PieKind = PieKind {
    manifest_key: "privileged",
    ops_symbol: "IRQCHIP_OPS",
    list_section: ".irqchip_compatible",
    link_script: "linker/privileged.ld",
    archive_kind: archive::Kind::InterruptController,
};

/// Start-method components (`libcpu-start`): served by `enable-method`.
pub const START_METHODS: PieKind = PieKind {
    manifest_key: "cpu-start",
    ops_symbol: "CPU_START_OPS",
    list_section: ".cpu_start_enable_method",
    link_script: "linker/cpu-start.ld",
    archive_kind: archive::Kind::StartMethod,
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
    /// The providers of each `via binding` import of a program, by interface
    /// (`binding "console_v1" { ... }`); empty for other entries
    bindings: Vec<(String, Vec<Provider>)>,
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
    /// Whether the instance may arrange the compositor's outputs
    /// (`layout #true`)
    layout: bool,
    /// Whether the instance gets a read-only copy of the device tree and the
    /// path of its node (`device-tree #true`)
    device_tree: bool,
    /// Whether the driver receives a device Frame for a kernel-owned page
    /// its node's registers share (`shares-kernel-page #true`)
    shares_kernel_page: bool,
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

/// Put in place of each `via role` provider of `descriptions` the providers
/// the image list binds the role to (`roles`), keeping their order among the
/// import's other providers; returns each import's interface and role that no
/// `role` entry binds, whose provider is dropped (the import stays unlinked
/// if nothing else provides it).
fn bind_roles(
    descriptions: &mut [Description],
    roles: &[(String, Vec<Provider>)],
) -> Vec<(String, String)> {
    let mut unbound = Vec::new();
    for description in descriptions {
        let Description::Imports(imports) = description else {
            continue;
        };
        for import in imports {
            import.providers = core::mem::take(&mut import.providers)
                .into_iter()
                .flat_map(|provider| {
                    let Provider::Role(role) = provider else {
                        return vec![provider];
                    };
                    roles.iter().find(|(name, _)| *name == role).map_or_else(
                        || {
                            unbound.push((import.interface.clone(), role.clone()));
                            Vec::new()
                        },
                        |(_, providers)| providers.clone(),
                    )
                })
                .collect();
        }
    }
    unbound
}

/// Put in place of each `via binding` provider of `descriptions`, those of
/// the list's entry `name`, the providers the entry's `bindings` give its
/// interface (which may name roles, bound next by [`bind_roles`]).
///
/// # Panics
///
/// On a `via binding` import the entry does not bind: a program without its
/// `binding`, or any other entry, which has none. On a `binding` for an
/// interface the entry does not import, or imports other than `via binding`.
fn bind_bindings(
    descriptions: &mut [Description],
    bindings: &[(String, Vec<Provider>)],
    name: &str,
    program: bool,
) {
    let mut used = vec![false; bindings.len()];
    for description in descriptions {
        let Description::Imports(imports) = description else {
            continue;
        };
        // One record per function: each record of the interface is bound.
        for import in imports {
            let interface = &import.interface;
            let bound = bindings.iter().position(|(bound, _)| bound == interface);
            match (import.providers.contains(&Provider::Binding), bound) {
                (false, None) => {}
                (false, Some(_)) => {
                    panic!("program `{name}` binds {interface}, but does not import it via binding")
                }
                (true, None) if program => panic!(
                    "program `{name}` imports {interface} via binding, but its entry has no `binding \"{interface}\"`"
                ),
                (true, None) => panic!(
                    "`{name}` imports {interface} via binding, which only a program's entry binds"
                ),
                (true, Some(index)) => {
                    used[index] = true;
                    // Meddle makes `via binding` the import's only provider.
                    import.providers.clone_from(&bindings[index].1);
                }
            }
        }
    }
    if let Some(index) = used.iter().position(|used| !used) {
        panic!(
            "program `{name}` binds {}, which it does not import",
            bindings[index].0
        );
    }
}

/// Warn that `binary`'s imports of the `unbound` roles (interface, role) stay
/// unlinked unless another of their providers finds an exporter.
fn warn_unbound(unbound: Vec<(String, String)>, binary: &str) {
    for (interface, role) in unbound {
        println!(
            "cargo::warning={binary} imports {interface} via role {role}, which the image list does not bind"
        );
    }
}

/// What is wrong with the imports of an image's components, given each one's
/// manifest name, binary and description: an import of an interface that a
/// bundled component exports under another type code (another version), and
/// a `via component` provider naming a bundled component that does not export
/// the interface. An import nothing bundled exports stays unlinked at boot, as
/// an image may mean (the log server's `log_v1` in an image without it); a
/// device tree provider is only resolved at boot.
fn import_problems(described: &[Described]) -> Vec<String> {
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

/// Bundle every entry of `manifest` (relative to the crate) into the image's
/// archive (`doc/split.md`, decision 10), `$OUT_DIR/archive.bin`, and
/// `$OUT_DIR/components.rs`, which links it page-aligned into the
/// `.components` section and gives
/// `pub fn archive() -> libimage::archive::Archive<'static>`.
///
/// The archive holds every entry's loadable pages and records and every
/// resource they map: first the `nucleus` (named [`NUCLEUS_NAME`], exporting
/// [`NUCLEUS_EXPORTS`]), the `privileged` and the `cpu-start` entries, which
/// Kickstart lays out itself, then in manifest order the components and
/// programs, then the drivers. A driver's or program's records also carry its image list
/// settings, the strings of its `.driver_compatible` section, its first
/// Thread's priority (`.entry_priority`) and its `.driver_threads`. A
/// `program` (with `budget-ns`, `memory`, `video-memory` like a driver's) has
/// no `compatible` strings: Kickstart loads it once, without a device tree
/// node. The bundling image's linker script must place `.components`
/// page-aligned inside its retained image.
///
/// The paths in the manifest and the lists it includes are looked for in the
/// list's own directory, then in the [`LIST_DIRECTORIES_VARIABLE`]
/// directories.
pub fn bundle_components(manifest: &str) {
    bundle_components_replacing(manifest, &[]);
}

/// [`bundle_components`] for Kickstart: its `boot` list (relative to the
/// crate) with what it starts, from the image list handed to the build in
/// [`IMAGE_VARIABLE`]: the list its `kickstart` names, or the list itself.
/// Without one the build fails.
pub fn bundle_handed_image(boot: &str) {
    bundle(load_handed_manifest(boot), &[]);
}

/// [`bundle_components`], with the `component` and `program` entries whose binary is
/// the first of a pair of `replacements` bundling the second instead: one
/// manifest for an image and its variant (midi-test with `midi-synth-fp` in
/// place of `midi-synth`).
pub fn bundle_components_replacing(manifest: &str, replacements: &[(&str, &str)]) {
    bundle(load_manifest(manifest), replacements);
}

/// Write the card's `boot.archive` (components-design.md, the boot archives)
/// to `path`: every entry of the image list handed in [`IMAGE_VARIABLE`],
/// without Kickstart's boot set, with the list's `primary`, its payload
/// compressed at [`BOOT_ARCHIVE_LEVEL`]. It takes the settings Kickstart's
/// build takes, from the same variables, checks the entries as
/// [`bundle_components`] does, their imports against the exports of the list
/// Kickstart bundles too, and checks that the file unpacks to the archive.
///
/// # Panics
///
/// On whatever fails Kickstart's build of the same list, an entry both lists
/// hold, or a file that does not unpack to its archive.
pub fn write_boot_archive(path: &Path) {
    let image = handed_image();
    let directories = list_directories();
    let roles = bsp_roles();
    let manifest = Manifest::read(&image, &directories, &roles);
    let mut described = Vec::new();
    if let Some(kickstart) = &manifest.kickstart {
        let early = Manifest::read(kickstart, &directories, &roles);
        manifest.check_apart(&image, &early);
        archive_entries(&early, &mut described);
    }
    let (archived, resources) = archive_entries(&manifest, &mut described);
    let bytes = checked_archive(
        &archived,
        &resources,
        &manifest.withheld,
        manifest.primary.as_deref(),
        &manifest.tcb,
    );
    let block =
        lz4hc::block::compress_hc_to_vec(&bytes[archive::PREFIX_BYTES..], BOOT_ARCHIVE_LEVEL);
    let stored = archive::compressed(&bytes, &block);
    let mut unpacked = vec![0; bytes.len()];
    archive::unpack(&stored, &mut unpacked)
        .unwrap_or_else(|error| panic!("the compressed archive does not unpack: {error:?}"));
    assert!(
        unpacked == bytes,
        "the compressed archive unpacks to another archive"
    );
    fs::write(path, &stored)
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
}

/// The LZ4HC level `boot.archive` is compressed at: the highest, whose output
/// the reference liblz4's matches in size (components-design.md, the boot
/// archives).
const BOOT_ARCHIVE_LEVEL: u8 = 12;

/// Bundle the entries of `manifest`, with `replacements` as
/// [`bundle_components_replacing`].
fn bundle(mut manifest: Manifest, replacements: &[(&str, &str)]) {
    for component in &mut manifest.components {
        if let Some((_, replacement)) = replacements
            .iter()
            .find(|(binary, _)| *binary == component.binary)
        {
            component.binary = (*replacement).to_string();
        }
    }
    let (archived, resources) = archive_entries(&manifest, &mut Vec::new());
    let bytes = checked_archive(
        &archived,
        &resources,
        &manifest.withheld,
        manifest.primary.as_deref(),
        &manifest.tcb,
    );
    fs::write(out_dir().join("archive.bin"), &bytes)
        .unwrap_or_else(|error| panic!("cannot write archive.bin: {error}"));
    render_components(bytes.len());
}

/// The name, the binary and the description of an archive's entry.
type Described = (String, String, Vec<Description>);

/// The archive entries of `manifest`, in the order of [`bundle_components`],
/// and the resources they map, after checking its imports against its exports
/// and those `described` holds, the entries of an archive loaded earlier. Its
/// own are added there.
fn archive_entries(
    manifest: &Manifest,
    described: &mut Vec<Described>,
) -> (Vec<archive::ComponentEntry>, Vec<archive::ResourceEntry>) {
    let components = &manifest.components;
    let driver_entries = &manifest.drivers;
    let resources = &manifest.resources;
    let roles = &manifest.roles;
    let fp_components = fp_components();
    // The archive's entries (decision 10): Kickstart's own first, then the
    // components; and the resources the components map.
    let mut archived: Vec<_> = manifest
        .nucleus
        .iter()
        .map(|binary| nucleus_entry(binary))
        .collect();
    for entry in &manifest.pie_entries {
        let kind = if entry.key == INTERRUPT_CONTROLLERS.manifest_key {
            INTERRUPT_CONTROLLERS
        } else {
            START_METHODS
        };
        archived.push(pie_entry(&entry.name, &entry.binary, kind));
    }
    let mut archived_resources: Vec<archive::ResourceEntry> = Vec::new();
    for name in components
        .iter()
        .chain(driver_entries.iter().map(|driver| &driver.component))
        .flat_map(|entry| &entry.resources)
    {
        if archived_resources
            .iter()
            .any(|resource| resource.name == *name)
        {
            continue;
        }
        let file = &resources
            .iter()
            .find(|resource| resource.name == *name)
            .unwrap_or_else(|| panic!("`{name}` is mapped, but no `resource` entry defines it"))
            .file;
        rerun_if_changed(file);
        archived_resources.push(archive::ResourceEntry {
            name: name.clone(),
            data: fs::read(file)
                .unwrap_or_else(|error| panic!("cannot read resource {}: {error}", file.display())),
        });
    }
    for component in components {
        let path = find_component_artifact(&component.binary, &fp_components);
        let mut image = ElfImage::read(&path);
        check_component_target(&component.binary, &image.target);
        bind_bindings(
            &mut image.descriptions,
            &component.bindings,
            &component.name,
            component.program.is_some(),
        );
        warn_unbound(
            bind_roles(&mut image.descriptions, roles),
            &component.binary,
        );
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
        archived.push(archive_entry(
            component,
            if component.program.is_some() {
                archive::Kind::Program
            } else {
                archive::Kind::Component
            },
            &image,
            fp_simd,
            component.program.as_ref(),
            &archived_resources,
        ));
    }
    for driver in driver_entries {
        let path = find_component_artifact(&driver.component.binary, &fp_components);
        let mut image = ElfImage::read(&path);
        check_component_target(&driver.component.binary, &image.target);
        bind_bindings(
            &mut image.descriptions,
            &driver.component.bindings,
            &driver.component.name,
            false,
        );
        warn_unbound(
            bind_roles(&mut image.descriptions, roles),
            &driver.component.binary,
        );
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
        archived.push(archive_entry(
            &driver.component,
            archive::Kind::Driver,
            &image,
            fp_simd,
            Some(&driver.settings),
            &archived_resources,
        ));
    }
    let problems = import_problems(described);
    assert!(
        problems.is_empty(),
        "the image's imports do not fit its exports:\n{}",
        problems.join("\n")
    );
    (archived, archived_resources)
}

/// The archive (`doc/split.md`, decision 10) of `components` whose primary
/// process is the one named `primary` and whose `tcb` roles are `tcb`'s
/// (COMPONENTS-62), checked to read back with every entry.
fn checked_archive(
    components: &[archive::ComponentEntry],
    resources: &[archive::ResourceEntry],
    withheld: &[String],
    primary: Option<&str>,
    tcb: &[(String, Vec<String>)],
) -> Vec<u8> {
    let primary_index = primary.map(|name| {
        components
            .iter()
            .position(|component| component.name == name)
            .unwrap_or_else(|| panic!("the primary process `{name}` is not in the archive"))
    });
    let bytes = archive::write(components, resources, withheld, primary_index, tcb);
    let read = archive::Archive::open(&bytes)
        .unwrap_or_else(|error| panic!("the archive does not read back: {error:?}"));
    assert_eq!(
        read.primary().map(|component| component.name()),
        primary,
        "the archive lost its primary process"
    );
    assert!(
        read.tcb()
            .map(|role| role.name())
            .eq(tcb.iter().map(|(role, _)| role.as_str())),
        "the archive lost its tcb roles"
    );
    for component in components {
        let entry = read
            .component(&component.name)
            .unwrap_or_else(|| panic!("the archive lost `{}`", component.name));
        assert_eq!(
            entry.segments().count(),
            component.segments.len(),
            "the archive lost segments of `{}`",
            component.name
        );
        assert_eq!(
            entry.imports().count(),
            component.imports.len(),
            "the archive lost imports of `{}`",
            component.name
        );
    }
    bytes
}

/// The entry address of `component` (read as `image`): its `entry` symbol, or
/// `_start`, for an active one; none for a passive one.
fn entry_address(component: &ManifestEntry, image: &ElfImage) -> Option<u64> {
    assert!(
        component.active || component.entry.is_none(),
        "{}: `entry` is set but the component is not `active`",
        component.binary
    );
    component.active.then(|| {
        let symbol = component.entry.as_deref().unwrap_or("_start");
        let (address, _) = image
            .symbol(symbol)
            .unwrap_or_else(|| panic!("{}: missing entry symbol `{symbol}`", component.binary));
        address
    })
}

/// The archive entry of `component` (read as `image`, with the FP/SIMD flag
/// `fp_simd`): its loadable pages and records (`doc/split.md`, decision 10).
/// `settings` are a driver's or program's; the resources it maps are placed
/// from `RESOURCE_BASE` on, one after another, each on whole pages.
fn archive_entry(
    component: &ManifestEntry,
    kind: archive::Kind,
    image: &ElfImage,
    fp_simd: bool,
    settings: Option<&Settings>,
    resources: &[archive::ResourceEntry],
) -> archive::ComponentEntry {
    let segment = |section: &Section| {
        // Read-only pages map in place and writable ones copy page by page.
        assert_eq!(
            section.virt_addr % PAGE_SIZE,
            0,
            "{}: {} must be page-aligned (use the userspace linker script)",
            component.binary,
            section.name
        );
        archive::SegmentEntry {
            name: section.name.clone(),
            virt_addr: section.virt_addr,
            size: section.size,
            alignment: section.alignment.max(1),
            writable: section.writable,
            executable: section.executable,
            data: section.data.clone(),
        }
    };
    let mut imports = Vec::new();
    let mut interfaces = Vec::new();
    for description in &image.descriptions {
        match description {
            Description::Export(interface) => {
                interfaces.push((interface.name.clone(), interface.type_code));
            }
            Description::Imports(imported) => {
                for import in imported {
                    for function in &import.functions {
                        imports.push(archive::ImportEntry {
                            interface: import.interface.clone(),
                            type_code: import.type_code,
                            function: function.index,
                            providers: import.providers.clone(),
                            data_bytes: import.data_bytes,
                            placement_slots: import.placement_slots,
                            has_channel: import.has_channel,
                            channel_control_pages: u32::try_from(import.channel_control_pages)
                                .unwrap_or_else(|_| {
                                    panic!(
                                        "{}: `{}` has {} control pages",
                                        component.binary,
                                        import.interface,
                                        import.channel_control_pages
                                    )
                                }),
                            channel_pages: import.channel_pages,
                            node_badged: import.node_badged,
                            lends: function.lends,
                            export: function.export.clone(),
                        });
                    }
                }
            }
        }
    }
    let mut resource_address = RESOURCE_BASE;
    let mappings = component
        .resources
        .iter()
        .map(|name| {
            let size = resources
                .iter()
                .find(|resource| resource.name == *name)
                .map_or(0, |resource| resource.data.len() as u64);
            let mapping = (name.clone(), resource_address);
            resource_address += size.next_multiple_of(PAGE_SIZE);
            mapping
        })
        .collect();
    let settings = settings.map(|settings| archive::Settings {
        nodes: settings.nodes.clone(),
        budget_ns: settings.budget_ns,
        memory_bits: settings.memory_bits,
        extra: match settings.extra {
            "VideoMemory" => archive::Extra::VideoMemory,
            "PciHost" => archive::Extra::PciHost,
            _ => archive::Extra::Nothing,
        },
        layout: settings.layout,
        device_tree: settings.device_tree,
        leaf_nodes_only: image.driver_leaf_nodes_only,
        shares_kernel_page: settings.shares_kernel_page,
        priority: image.entry_priority,
        // The manifest's `cores` overrides every Thread's declaration (SMP-33).
        cores: settings.cores.unwrap_or(image.entry_cores),
        threads: image
            .driver_threads
            .iter()
            .map(|thread| archive::ThreadEntry {
                entry: thread.entry,
                priority: thread.priority,
                cores: settings.cores.unwrap_or(thread.cores),
            })
            .collect(),
    });
    archive::ComponentEntry {
        name: component.name.clone(),
        kind,
        segments: image
            .load_sections
            .iter()
            .chain(&image.bss)
            .map(segment)
            .collect(),
        entry: entry_address(component, image),
        fp_simd,
        exports: image.exports.clone(),
        interfaces,
        imports,
        mappings,
        compatible: image.driver_compatible.clone(),
        relocations: Vec::new(),
        settings,
    }
}

/// The archive entry of the nucleus `binary`: its sections, `.bss`, and as
/// exports the symbols Kickstart needs (`NUCLEUS_EXPORTS`).
fn nucleus_entry(binary: &str) -> archive::ComponentEntry {
    let path = find_artifact(binary);
    let image = ElfImage::read(&path);
    assert!(
        image.load_sections.iter().any(|section| section.executable),
        "{}: the nucleus has no code; it was linked without the nucleus linker script \
         (a test build overwrites it under the same profile)",
        path.display()
    );
    check_component_target(binary, &image.target);
    let bss = image.bss.as_ref().expect("the nucleus has no .bss section");
    let segments = image
        .load_sections
        .iter()
        .chain([bss])
        .map(|section| {
            // Kickstart maps every section with its own permissions.
            assert_eq!(
                section.virt_addr % PAGE_SIZE,
                0,
                "{}: {} must be page-aligned (use linker/nucleus.ld)",
                path.display(),
                section.name
            );
            archive::SegmentEntry {
                name: section.name.clone(),
                virt_addr: section.virt_addr,
                size: section.size,
                alignment: section.alignment.max(1),
                writable: section.writable,
                executable: section.executable,
                data: section.data.clone(),
            }
        })
        .collect();
    let exports = NUCLEUS_EXPORTS
        .iter()
        .map(|symbol| {
            let (address, _) = image
                .symbol(symbol)
                .unwrap_or_else(|| panic!("{}: the nucleus must define {symbol}", path.display()));
            (symbol.to_string(), address)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        exports[0].1 & 0x7FF,
        0,
        "the vector table must be 2 KiB aligned"
    );
    println!(
        "cargo::warning=info: Bundled the nucleus ({binary}): {} sections",
        image.load_sections.len()
    );
    archive::ComponentEntry {
        name: NUCLEUS_NAME.to_string(),
        kind: archive::Kind::Nucleus,
        segments,
        entry: None,
        fp_simd: false,
        exports,
        interfaces: Vec::new(),
        imports: Vec::new(),
        mappings: Vec::new(),
        compatible: Vec::new(),
        relocations: Vec::new(),
        settings: None,
    }
}

/// The archive entry of the position-independent component `name` of `kind`
/// (`binary`): its segments by offset, its relocations, what it serves as
/// `compatible`, and its operation table as its one export.
fn pie_entry(name: &str, binary: &str, kind: PieKind) -> archive::ComponentEntry {
    let image = PrivilegedElf::read_kind(&find_artifact(binary), kind);
    check_component_target(binary, &image.target);
    println!(
        "cargo::warning=info: Bundled {} {name} ({binary}): {} segments, {} relocations, serves [{}]",
        kind.manifest_key,
        image.segments.len(),
        image.relocations.len(),
        image.compatible.join(", ")
    );
    archive::ComponentEntry {
        name: name.to_string(),
        kind: kind.archive_kind,
        segments: image
            .segments
            .into_iter()
            .enumerate()
            .map(|(index, segment)| archive::SegmentEntry {
                name: format!("segment {index}"),
                virt_addr: segment.offset,
                size: segment.mem_size,
                alignment: PAGE_SIZE,
                writable: segment.writable,
                executable: segment.executable,
                data: segment.data,
            })
            .collect(),
        entry: None,
        fp_simd: false,
        exports: vec![(kind.ops_symbol.to_string(), image.ops_offset)],
        interfaces: Vec::new(),
        imports: Vec::new(),
        mappings: Vec::new(),
        compatible: image.compatible,
        relocations: image.relocations,
        settings: None,
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{
            DriverThread, bind_bindings, bind_roles, built_hard_float, fp_simd_flag,
            import_problems, parse_threads, target_accepted,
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
            has_channel: false,
            channel_control_pages: 0,
            channel_pages: 0,
            node_badged: false,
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

    /// A role's bound providers take its place, in order among the import's
    /// others; an unbound role is reported and dropped.
    #[test]
    fn roles_are_replaced_by_their_bound_providers() {
        let device = Provider::Device(vec![Link::Compatible("brcm,bcm2708-usb".to_owned())]);
        let xhci = Provider::Component("xhci".to_owned());
        let roles = [("usb_host".to_owned(), vec![device.clone(), xhci.clone()])];
        let mut descriptions = vec![
            imports("usb_hcd_v1", 1, Provider::Role("usb_host".to_owned())),
            imports("log_v1", 2, Provider::Role("log".to_owned())),
        ];
        let Description::Imports(first) = &mut descriptions[0] else {
            unreachable!()
        };
        first[0].providers.push(Provider::Every(1));
        let unbound = bind_roles(&mut descriptions, &roles);
        assert_eq!(unbound, [("log_v1".to_owned(), "log".to_owned())]);
        let providers: Vec<_> = descriptions
            .iter()
            .map(|description| match description {
                Description::Imports(imports) => imports[0].providers.clone(),
                Description::Export(_) => unreachable!(),
            })
            .collect();
        assert_eq!(providers, [vec![device, xhci, Provider::Every(1)], vec![]]);
    }

    /// The providers of `descriptions`' first import of each description.
    fn first_providers(descriptions: &[Description]) -> Vec<Vec<Provider>> {
        descriptions
            .iter()
            .map(|description| match description {
                Description::Imports(imports) => imports[0].providers.clone(),
                Description::Export(_) => unreachable!(),
            })
            .collect()
    }

    /// A program's `binding` takes the place of its `via binding` import: a
    /// role, which [`bind_roles`] then binds, or a device chain; its other
    /// imports keep their providers.
    #[test]
    fn a_binding_takes_the_place_of_via_binding() {
        let pl011 = Provider::Device(vec![Link::Compatible("arm,pl011".to_owned())]);
        let log = Provider::Component("log_server".to_owned());

        let mut descriptions = vec![
            imports("console_v1", 1, Provider::Binding),
            imports("log_v1", 2, log.clone()),
        ];
        let bindings = [(
            "console_v1".to_owned(),
            vec![Provider::Role("console".to_owned())],
        )];
        bind_bindings(&mut descriptions, &bindings, "shell", true);
        let roles = [("console".to_owned(), vec![pl011.clone()])];
        assert!(bind_roles(&mut descriptions, &roles).is_empty());
        assert_eq!(
            first_providers(&descriptions),
            [vec![pl011.clone()], vec![log]]
        );

        let mut descriptions = vec![imports("console_v1", 1, Provider::Binding)];
        bind_bindings(
            &mut descriptions,
            &[("console_v1".to_owned(), vec![pl011.clone()])],
            "shell",
            true,
        );
        assert_eq!(first_providers(&descriptions), [vec![pl011]]);
    }

    #[test]
    #[should_panic(
        expected = "program `shell` imports console_v1 via binding, but its entry has no `binding \"console_v1\"`"
    )]
    fn a_via_binding_import_needs_a_binding() {
        let mut descriptions = vec![imports("console_v1", 1, Provider::Binding)];
        bind_bindings(&mut descriptions, &[], "shell", true);
    }

    #[test]
    #[should_panic(expected = "program `shell` binds fs_v1, which it does not import")]
    fn a_binding_needs_an_import() {
        let mut descriptions = vec![imports("console_v1", 1, Provider::Binding)];
        let bindings = [
            (
                "console_v1".to_owned(),
                vec![Provider::Role("console".to_owned())],
            ),
            (
                "fs_v1".to_owned(),
                vec![Provider::Component("fat".to_owned())],
            ),
        ];
        bind_bindings(&mut descriptions, &bindings, "shell", true);
    }

    #[test]
    #[should_panic(expected = "program `shell` binds log_v1, but does not import it via binding")]
    fn a_binding_needs_a_via_binding_import() {
        let mut descriptions = vec![imports(
            "log_v1",
            1,
            Provider::Component("log_server".to_owned()),
        )];
        let bindings = [("log_v1".to_owned(), vec![Provider::Role("log".to_owned())])];
        bind_bindings(&mut descriptions, &bindings, "shell", true);
    }

    /// A driver's entry has no `binding`, so its `via binding` import is
    /// refused.
    #[test]
    #[should_panic(
        expected = "`uart` imports console_v1 via binding, which only a program's entry binds"
    )]
    fn a_driver_cannot_import_via_binding() {
        let mut descriptions = vec![imports("console_v1", 1, Provider::Binding)];
        bind_bindings(&mut descriptions, &[], "uart", false);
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
