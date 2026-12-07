//! Generate interface and client crates from a build script.
//!
//! An interface crate's `build.rs` calls [`interface_crate`] and its
//! `lib.rs` includes the result at the crate root:
//!
//! ```ignore
//! include!(concat!(env!("OUT_DIR"), "/mailbox_v1.rs"));
//! ```
//!
//! A client crate does the same with [`client_crate`].

use {
    crate::Failure,
    std::{
        env, fs,
        path::{Path, PathBuf},
    },
};

/// Generate the interface crate's module from `interface_file` (relative
/// to the crate's manifest directory) into `OUT_DIR`. `include` lists the
/// directories (also relative to the manifest directory) searched for the
/// interfaces the file's `installs` clauses name; nothing else is searched, so
/// a file that installs another interface lists the directory holding it,
/// `"."` included if it is the file's own.
///
/// # Panics
/// On errors in the interface file, with the rendered diagnostics, which
/// fails the build.
pub fn interface_crate(interface_file: impl AsRef<Path>, include: &[&str]) {
    let path = manifest_relative(interface_file.as_ref());
    let include = include_directories(include);
    write_output(&path, crate::generate_interface(&path, &include));
    rerun_for_includes(&include);
}

/// Generate the client crate's module from `interface_file` (relative to
/// the crate's manifest directory) into `OUT_DIR`; the generated code
/// re-exports the interface's types from `interface_crate`. `include` is as for
/// [`interface_crate`].
///
/// # Panics
/// On errors in the interface file, with the rendered diagnostics, which
/// fails the build.
pub fn client_crate(interface_file: impl AsRef<Path>, interface_crate: &str, include: &[&str]) {
    let path = manifest_relative(interface_file.as_ref());
    let include = include_directories(include);
    write_output(
        &path,
        crate::generate_client(&path, interface_crate, &include),
    );
    rerun_for_includes(&include);
}

/// Record a component's imports, from `imports_file` (relative to the crate's
/// manifest directory), as its description record (`libcomponent-metadata`):
/// write `OUT_DIR/imports.rs`, a static in the description section, which
/// the component includes at its crate root:
///
/// ```ignore
/// include!(concat!(env!("OUT_DIR"), "/imports.rs"));
/// ```
///
/// The imported interfaces are looked up in each directory of `include`
/// (relative to the manifest directory) and in its subdirectories, so the
/// shared `interfaces` tree is named once.
///
/// # Panics
/// On errors in the imports file or an interface it names, with the rendered
/// diagnostics, which fails the build.
pub fn component_imports(imports_file: impl AsRef<Path>, include: &[&str]) {
    component_imports_as(imports_file, include, "imports.rs");
}

/// [`component_imports`] into `OUT_DIR/<output>`, for a crate with several
/// binaries that import differently.
///
/// # Panics
/// As [`component_imports`].
pub fn component_imports_as(imports_file: impl AsRef<Path>, include: &[&str], output: &str) {
    let path = manifest_relative(imports_file.as_ref());
    println!("cargo::rerun-if-changed={}", path.display());
    let mut directories = Vec::new();
    for directory in include_directories(include) {
        let mut subdirectories: Vec<PathBuf> = fs::read_dir(&directory)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|entry| entry.is_dir())
            .collect();
        subdirectories.sort();
        directories.push(directory);
        directories.extend(subdirectories);
    }
    rerun_for_includes(&directories);
    let record = match crate::describe_imports(&path, &directories) {
        Ok(record) => record,
        Err(failure) => panic!("\n{}", failure.render(false)),
    };
    let source = format!(
        "// The component's imports, recorded by `libmeddle::build::component_imports`.\n\
         #[cfg_attr(target_os = \"vesper\", unsafe(link_section = \"{}\"))]\n\
         #[used]\n\
         static VESPER_IMPORTS: [u8; {}] = {:?};\n",
        libcomponent_metadata::DESCRIPTION_SECTION,
        record.len(),
        record
    );
    let Some(out_directory) = env::var_os("OUT_DIR").map(PathBuf::from) else {
        panic!("OUT_DIR is not set: call this from a build script");
    };
    let output = out_directory.join(output);
    if let Err(error) = fs::write(&output, source) {
        panic!("cannot write {}: {error}", output.display());
    }
}

fn include_directories(include: &[&str]) -> Vec<PathBuf> {
    include
        .iter()
        .map(|directory| manifest_relative(Path::new(directory)))
        .collect()
}

fn rerun_for_includes(include: &[PathBuf]) {
    for directory in include {
        println!("cargo::rerun-if-changed={}", directory.display());
    }
}

fn manifest_relative(path: &Path) -> PathBuf {
    env::var_os("CARGO_MANIFEST_DIR").map_or_else(
        || path.to_owned(),
        |directory| PathBuf::from(directory).join(path),
    )
}

fn write_output(interface_file: &Path, generated: Result<String, Failure>) {
    println!("cargo::rerun-if-changed={}", interface_file.display());
    let source = match generated {
        Ok(source) => source,
        Err(failure) => panic!("\n{}", failure.render(false)),
    };
    let stem = interface_file
        .file_stem()
        .map_or_default(|stem| stem.to_string_lossy().into_owned());
    let out_directory = env::var_os("OUT_DIR").map(PathBuf::from);
    let Some(out_directory) = out_directory else {
        panic!("OUT_DIR is not set: call this from a build script");
    };
    let output = out_directory.join(format!("{stem}.rs"));
    if let Err(error) = fs::write(&output, source) {
        panic!("cannot write {}: {error}", output.display());
    }
}
