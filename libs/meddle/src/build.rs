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
//!
//! Interface files are found in the include directories: those the build
//! script names inside its own crate, then those the build tooling passes in
//! [`INCLUDE_VARIABLE`] (`alruna` sets it from `build/profiles.kdl`), each with
//! its subdirectories. A build script never names a path outside its crate
//! (`..`): only the build tooling knows where the other repos are.

use {
    crate::Failure,
    std::{
        env, fs,
        path::{Component, Path, PathBuf},
    },
};

/// The environment variable that holds the include directories of the build,
/// as a path list.
pub const INCLUDE_VARIABLE: &str = "VESPER_INTERFACES";

/// Generate the interface crate's module from the interface file `name` into
/// `OUT_DIR`. The file is found in the crate's directory or in the include
/// directories; `include` adds directories of the crate (relative to its
/// manifest directory) before those of the build. The interfaces the file's
/// `installs` clauses name are found the same way.
///
/// # Panics
/// On errors in the interface file, with the rendered diagnostics, which
/// fails the build; on a path that leaves the crate, or an interface file
/// that is in none of the directories.
pub fn interface_crate(name: impl AsRef<Path>, include: &[&str]) {
    let include = include_directories(include);
    let path = find(name.as_ref(), &include);
    write_output(&path, crate::generate_interface(&path, &include));
    rerun_for_includes(&include);
}

/// Generate the client crate's module from the interface file `name` into
/// `OUT_DIR`; the generated code re-exports the interface's types from
/// `interface_crate`. `name` and `include` are as for [`interface_crate`].
///
/// # Panics
/// As [`interface_crate`].
pub fn client_crate(name: impl AsRef<Path>, interface_crate: &str, include: &[&str]) {
    let include = include_directories(include);
    let path = find(name.as_ref(), &include);
    write_output(
        &path,
        crate::generate_client(&path, interface_crate, &include),
    );
    rerun_for_includes(&include);
}

/// Record a component's imports, from `imports_file` (in the crate, relative to
/// its manifest directory), as its description record (`libcomponent-metadata`):
/// write `OUT_DIR/imports.rs`, a static in the description section, which
/// the component includes at its crate root:
///
/// ```ignore
/// include!(concat!(env!("OUT_DIR"), "/imports.rs"));
/// ```
///
/// The imported interfaces are found as for [`interface_crate`].
///
/// # Panics
/// On errors in the imports file or an interface it names, with the rendered
/// diagnostics, which fails the build; on a path that leaves the crate.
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
    let directories = include_directories(include);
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

/// The directories searched for interface files: the crate's `include`, then
/// the build's ([`INCLUDE_VARIABLE`]), each followed by its subdirectories.
fn include_directories(include: &[&str]) -> Vec<PathBuf> {
    println!("cargo::rerun-if-env-changed={INCLUDE_VARIABLE}");
    let build = env::var_os(INCLUDE_VARIABLE).unwrap_or_default();
    let roots = include
        .iter()
        .map(|directory| manifest_relative(Path::new(directory)))
        .chain(env::split_paths(&build));
    let mut directories = Vec::new();
    for directory in roots {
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
    directories
}

/// The interface file `name`, in the crate or in `include`: in exactly one of
/// them.
fn find(name: &Path, include: &[PathBuf]) -> PathBuf {
    let directories: Vec<PathBuf> = std::iter::once(manifest_relative(Path::new(".")))
        .chain(include.iter().cloned())
        .collect();
    match crate::find_interface_file(name, &directories) {
        Ok(Some(path)) => path,
        Ok(None) => panic!(
            "no interface file `{}` in the crate or in {include:?}; is {INCLUDE_VARIABLE} set \
             (alruna sets it)?",
            name.display()
        ),
        Err(failure) => panic!("\n{}", failure.render(false)),
    }
}

fn rerun_for_includes(include: &[PathBuf]) {
    for directory in include {
        println!("cargo::rerun-if-changed={}", directory.display());
    }
}

/// `path`, which must stay inside the crate, under the crate's manifest
/// directory.
fn manifest_relative(path: &Path) -> PathBuf {
    assert!(
        path.components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir)),
        "`{}` leaves the crate: name other repos' files through the include directories ({INCLUDE_VARIABLE})",
        path.display()
    );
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

#[cfg(test)]
mod tests {
    use {
        super::{find, manifest_relative},
        std::{fs, path::Path},
    };

    #[test]
    #[should_panic(expected = "leaves the crate")]
    fn a_path_out_of_the_crate_is_refused() {
        manifest_relative(Path::new("../../interfaces"));
    }

    #[test]
    fn a_path_inside_the_crate_is_under_its_manifest_directory() {
        assert_eq!(
            manifest_relative(Path::new("interfaces/imports.if")),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("interfaces/imports.if")
        );
    }

    /// In the crate or in whichever include directory has it.
    #[test]
    fn an_interface_file_is_found_in_the_include_directories() {
        let scratch = std::env::temp_dir().join(format!("meddle-find-{}", std::process::id()));
        let (first, second) = (scratch.join("first"), scratch.join("second"));
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("a_v1.if"), "").unwrap();
        fs::write(second.join("b_v1.if"), "").unwrap();
        let include = [first.clone(), second.clone()];
        assert_eq!(find(Path::new("a_v1.if"), &include), first.join("a_v1.if"));
        assert_eq!(find(Path::new("b_v1.if"), &include), second.join("b_v1.if"));
        assert_eq!(
            find(Path::new("Cargo.toml"), &include),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("./Cargo.toml")
        );
        fs::remove_dir_all(&scratch).unwrap();
    }

    /// Two files of one name fail, whatever the order; two paths to one file
    /// (a symbolic link) are that file.
    #[test]
    fn a_name_in_two_include_directories_fails() {
        let scratch = std::env::temp_dir().join(format!("meddle-twice-{}", std::process::id()));
        let (first, second, third) = (
            scratch.join("first"),
            scratch.join("second"),
            scratch.join("third"),
        );
        for directory in [&first, &second, &third] {
            fs::create_dir_all(directory).unwrap();
        }
        fs::write(first.join("a_v1.if"), "one").unwrap();
        fs::write(second.join("a_v1.if"), "two").unwrap();
        std::os::unix::fs::symlink(first.join("a_v1.if"), third.join("a_v1.if")).unwrap();
        for include in [
            [first.clone(), second.clone()],
            [second.clone(), first.clone()],
        ] {
            let failure = crate::find_interface_file("a_v1.if", &include).unwrap_err();
            assert!(failure.render(false).contains("must be unique"));
        }
        assert_eq!(
            crate::find_interface_file("a_v1.if", &[first.clone(), third]).unwrap(),
            Some(first.join("a_v1.if"))
        );
        fs::remove_dir_all(&scratch).unwrap();
    }
}
