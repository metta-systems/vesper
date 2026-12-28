//! Virtual manifests (`virtual/*.compdl`): the future repos of the split, each
//! built and tested as a workspace of its own from copies of its crates, before
//! any crate moves (`doc/virtual-manifests.md`).
//!
//! A list names the repos in the order they build:
//!
//! ```kdl
//! source "vesper-rig" rel="virtual/vesper-rig.compdl"
//! ```
//!
//! and each manifest says what the repo holds and how it is built and tested:
//!
//! ```kdl
//! repo "vesper-drivers" {
//!     depends "vesper-privileged-rig" "vesper-interfaces"
//!     crate "drivers/sdhci"
//!     crate "tools/makesd" host=#true          // built and tested on the host only
//!     crate "bin/chainboot" device-tests=#false
//!     file "linker/privileged.ld"              // a file or directory that is not a crate
//!     generated "target/x.bin" recipe="_x"     // made in the copy by `just _x <its path>`,
//!                                               // before the builds
//!     build "user" "sdhci"                      // a profile and its packages; features=, rustflags=,
//!                                               // in= (a repo it depends on, to build there),
//!                                               // source= (a source of sources.compdl, to build
//!                                               // in its checkout, on the copies it may use)
//!     host-test "sdhci" "sdhci"                 // package and test; features=, rustflags=
//!     cargo-test "makesd"                       // `cargo test -p` on the host; features=
//!     image "images/vesper.compdl"              // the image list its Kickstart builds bundle
//!     clippy-features "kickstart/image"         // features the target clippy turns on
//!     publish "kernel/kickstart/platform.compdl" // files of its package, beside its binaries
//!     takes "vesper-nucleus" "vesper-bsp-bcm"    // the packages its image lists are made of
//! }
//! ```
//!
//! A repo may use the crates of the repos it `depends` on, and theirs in turn;
//! a repo depends only on repos listed before it, and takes only their
//! packages.
//!
//! After its builds, each repo publishes its package into
//! `<target-dir>/packages/<repo>/`: every binary its builds make, at
//! `<triple>/release/<binary>`, and its `publish` files at their paths, listed
//! with their hashes in `package.kdl` after what it was built with (the
//! toolchain, its settings' hash, the versions of the repos of its closure). A
//! repo that `takes` packages refuses packages built against different
//! versions, and finds its image lists' paths only in its own copy and those
//! packages, and their binaries only in the packages.
//!
//! [`build_image`] makes an image the same way, but in the tree's own
//! workspace, for hardware or with build variants: it also puts the packages into the store
//! (see [`crate::store`]), writes the record of what was built
//! (`<repo>-output.lock`), and builds the image again from that record.

use {
    crate::{
        Build, BuildImage, Place, Settings, Virtual,
        components::{self, HardFloat},
        sources::{self, Version},
        store,
    },
    anyhow::{Context, Result, anyhow, bail},
    kdl::{KdlDocument, KdlEntry, KdlNode},
    serde_json::Value,
    sha2::{Digest, Sha256},
    std::{
        collections::BTreeMap,
        env,
        fs::{self, File},
        path::{Path, PathBuf},
        process::{Command, Stdio},
    },
    toml_edit::{Array, DocumentMut, Item, Table, value},
};

/// The target the device builds and tests are made for, under the target
/// directory.
pub(crate) const TRIPLE: &str = "aarch64-metta-none-eabi";

/// One step of a run and how it went.
struct Outcome {
    repo: String,
    step: String,
    log: PathBuf,
    succeeded: bool,
}

/// Check the repos of `request`'s list: every crate in one repo, the
/// dependencies along the repos' graph; then each repo's workspace made from
/// copies, every build of every repo, and each repo's clippy, device tests and
/// host tests. Every failure is reported; whether there was none.
///
/// # Errors
///
/// A malformed list or manifest, a workspace that cannot be made, or a
/// source (of the list at `sources`) that cannot be brought to its ref.
pub fn check(settings: &Settings, request: &Virtual, sources: &Path) -> Result<bool> {
    let root = env::current_dir()?;
    let directory = request
        .dir
        .clone()
        .unwrap_or_else(|| env::temp_dir().join("vesper-virtual"));
    if request.clean {
        if directory.exists() {
            fs::remove_dir_all(&directory)
                .with_context(|| format!("removing {}", directory.display()))?;
        }
        eprintln!("🧹 alruna: removed {}", directory.display());
        return Ok(true);
    }

    let repos = read(&root, &request.list)?;
    for wanted in &request.repos {
        if !repos.iter().any(|repo| repo.name == *wanted) {
            bail!("❌ the list has no repo `{wanted}`");
        }
    }
    let packages = packages(&root, &repos)?;
    let mut findings = check_coverage(&repos, &packages);
    findings.extend(check_graph(&repos, &packages));
    for finding in &findings {
        eprintln!("ℹ️ alruna: {finding}");
    }
    eprintln!(
        "ℹ️ alruna: {} crates in {} repos: {} outside the repos' graph",
        packages.len(),
        repos.len(),
        findings.len()
    );
    if request.graph_only {
        return Ok(findings.is_empty());
    }

    let logs = directory.join("logs");
    if logs.exists() {
        fs::remove_dir_all(&logs)?;
    }
    fs::create_dir_all(&logs)?;
    for index in 0..repos.len() {
        materialize(&repos, index, &root, &directory)?;
    }
    eprintln!("📦 alruna: workspaces in {}", directory.display());
    let copies: Vec<PathBuf> = repos
        .iter()
        .map(|repo| directory.join(&repo.name))
        .collect();
    let roles = carried_roles(settings.bsp.roles(), &copies)?;
    let settings = &Settings {
        roles: &roles,
        ..*settings
    };

    let target_dir = directory
        .join("target")
        .join(format!("{}-qemu", settings.boards));
    let host_target_dir = directory.join("target/host");
    let selected: Vec<usize> = (0..repos.len())
        .filter(|&index| request.repos.is_empty() || request.repos.contains(&repos[index].name))
        .collect();
    let mut outcomes = Vec::new();
    let source_list = sources::Sources::parse(&read_text(sources)?)
        .with_context(|| sources.display().to_string())?;
    let checkouts = selected
        .iter()
        .map(|&index| used_checkouts(&repos[index], &source_list, &root))
        .collect::<Result<Vec<_>>>()?;

    // The files a recipe of the tree makes, before the builds that bundle them.
    for &index in &selected {
        let repo = &repos[index];
        for generated in &repo.generated {
            let command = generate(
                &root,
                &generated.recipe,
                &directory.join(&repo.name).join(&generated.path),
            );
            let label = format!("generate {}", generated.path);
            outcomes.push(run(&logs, &repo.name, &label, outcomes.len(), command)?);
        }
    }

    // Every build first, each repo's followed by its package: an image bundles what repos listed
    // before and after it build, or the packages it takes.
    let tree: DocumentMut = read_text(&root.join("Cargo.toml"))?.parse()?;
    // Every repo is a copy of the tree, so the tree's commit stands for each repo's until the split.
    let tree_version = sources::version(&root)?;
    for (&index, checkouts) in selected.iter().zip(&checkouts) {
        let repo = &repos[index];
        let place = place(&repos, index, &directory, checkouts);
        let image = repo_image(repo, &directory.join(&repo.name))?;
        let roles = repo_roles(repo, settings, &target_dir);
        if !repo.takes.is_empty() {
            // The packages must agree; the record of what was built is the build command's.
            let taken = lock(repo, &tree_version, &target_dir).and_then(|_| match &roles {
                Ok(_) => Ok(()),
                Err(error) => Err(anyhow!("{error:#}")),
            });
            outcomes.push(record(
                &logs,
                &repo.name,
                "take packages",
                outcomes.len(),
                taken,
            )?);
        }
        // Recorded as the failed take step above: nothing to build an image from.
        let Ok(roles) = roles else { continue };
        let settings = &Settings {
            image: image.as_deref(),
            roles: &roles,
            ..*settings
        };
        let place_of = |step: &BuildStep| {
            let step_place = match (&step.within, &step.source) {
                // A binary of a repo built outside this tree, patched onto the copies of the
                // crates this repo may use.
                (None, Some(name)) => sources::patched_place(
                    &root,
                    sources,
                    name,
                    sources::Onto {
                        manifest: &reachable_crates(&tree, &repos, index)?,
                        root: &directory,
                        state: &directory.join("target/sources"),
                        search: place.search.clone(),
                    },
                )?,
                // A binary of a repo this one depends on, with this repo's image list.
                (Some(name), _) => {
                    let Some(within) = closure(&repos, index)
                        .into_iter()
                        .find(|&reached| repos[reached].name == *name)
                    else {
                        bail!(
                            "`{}` builds in `{name}`, which it does not depend on",
                            repo.name
                        );
                    };
                    self::place(&repos, within, &directory, checkouts)
                }
                (None, None) => place.clone(),
            };
            Ok(take(step_place, repo, &directory, &target_dir))
        };
        let output = Output {
            target_dir: &target_dir,
            cfgs: QEMU_CFGS,
            cargo_profile: CARGO_PROFILE,
        };
        let built = build_steps(
            settings,
            repo,
            output,
            place_of,
            |label, command| {
                outcomes.push(run(&logs, &repo.name, &label, outcomes.len(), command)?);
                Ok(())
            },
            |command| described(command, &[(&directory, "<virtual>"), (&root, "<tree>")]),
        )?;
        let published = publish(
            &repos,
            index,
            &built,
            &tree_version,
            (&source_list, &root),
            (output, &directory.join(&repo.name)),
            settings.hard_float,
        );
        outcomes.push(record(
            &logs,
            &repo.name,
            "package",
            outcomes.len(),
            published,
        )?);
    }

    for (&index, checkouts) in selected.iter().zip(&checkouts) {
        let repo = &repos[index];
        let place = take(
            place(&repos, index, &directory, checkouts),
            repo,
            &directory,
            &target_dir,
        );
        let image = repo_image(repo, &directory.join(&repo.name))?;
        // Packages it cannot take failed its take step already.
        let Ok(roles) = repo_roles(repo, settings, &target_dir) else {
            continue;
        };
        let settings = &Settings {
            image: image.as_deref(),
            roles: &roles,
            ..*settings
        };
        let device = |profile_name: &str, cfgs: &str, arguments: &[&str], excluded: &[&str]| {
            let profile = settings.profiles.profile(profile_name)?;
            let mut command = Command::new("cargo");
            command
                .current_dir(&place.root)
                .args(arguments)
                .arg("-Zjson-target-spec")
                .arg(format!("--target={}", place.target(profile).display()))
                .arg(format!("-Zbuild-std={}", settings.profiles.build_std))
                .arg(format!(
                    "-Zbuild-std-features={}",
                    settings.profiles.build_std_features
                ))
                .arg("--workspace");
            for package in excluded {
                command.args(["--exclude", package]);
            }
            command
                .env("CARGO_TARGET_DIR", &target_dir)
                .env("VESPER_ARTIFACT_DIR", target_dir.join(TRIPLE));
            let flags = settings.flags(profile, cfgs, &place)?;
            settings.apply(command, profile, flags, &place)
        };

        if !target_packages(repo, &packages).is_empty() {
            // As the tree's `_cross-clippy`: test programs use what only `test_image` builds have.
            let mut command = device(
                "lint",
                "--cfg qemu --cfg test_image",
                &["clippy"],
                &host_packages(repo, &packages),
            )?;
            if !repo.clippy_features.is_empty() {
                command.arg(format!("--features={}", repo.clippy_features.join(",")));
            }
            command.args(["--", "--deny", "warnings", "--allow", "deprecated"]);
            outcomes.push(run(&logs, &repo.name, "clippy", outcomes.len(), command)?);
        }
        let untested = untested_packages(repo, &packages);
        if untested.len() < repo.crates.len() {
            let command = device("test", "--cfg qemu", &["test", "--tests"], &untested)?;
            outcomes.push(run(
                &logs,
                &repo.name,
                "device tests",
                outcomes.len(),
                command,
            )?);
        }
        for test in &repo.host_tests {
            let mut command = Command::new("cargo");
            command
                .current_dir(&place.root)
                .args(["test", "-p", &test.package])
                .arg(format!("--features={}", test.features))
                .args(["--test", &test.test])
                .env("CARGO_TARGET_DIR", &host_target_dir)
                .env(
                    "RUSTFLAGS",
                    format!("{} {}", settings.profiles.rustflags, test.rustflags).trim(),
                );
            let label = format!("host test {} {}", test.package, test.test);
            let command = settings.shape(command, &place)?;
            outcomes.push(run(&logs, &repo.name, &label, outcomes.len(), command)?);
        }
        for test in &repo.cargo_tests {
            let mut command = Command::new("cargo");
            command.current_dir(&place.root).arg("test");
            for package in &test.packages {
                command.args(["-p", package]);
            }
            if !test.features.is_empty() {
                command.arg(format!("--features={}", test.features));
            }
            command
                .env("CARGO_TARGET_DIR", &host_target_dir)
                .env_remove("RUSTFLAGS");
            let label = format!("cargo test {}", test.packages.join(" "));
            let command = settings.shape(command, &place)?;
            outcomes.push(run(&logs, &repo.name, &label, outcomes.len(), command)?);
        }
    }

    let failed: Vec<&Outcome> = outcomes
        .iter()
        .filter(|outcome| !outcome.succeeded)
        .collect();
    eprintln!(
        "\n{} alruna: {} of {} steps failed, {} dependencies outside the repos' graph",
        if failed.is_empty() { "✅" } else { "❌" },
        failed.len(),
        outcomes.len(),
        findings.len()
    );
    for outcome in &failed {
        eprintln!(
            "❌ alruna:   {}: {} ({})",
            outcome.repo,
            outcome.step,
            outcome.log.display()
        );
    }
    if !request.keep {
        let output = directory.join("target");
        if output.exists() {
            fs::remove_dir_all(&output)
                .with_context(|| format!("removing {}", output.display()))?;
        }
    }
    Ok(findings.is_empty() && failed.is_empty())
}

/// Build the image of the repo `request.repo` from this tree's directories,
/// for hardware or with build variants, into the target directory of its
/// [`configuration`] (`doc/split.md`, decisions 20 and 22).
/// First every repo it takes, in the tree's own workspace, each cut into its
/// package by its manifest and put into the store; then the image, from those
/// packages only. It writes the record of what was built
/// (`<repo>-output.lock`, beside the packages), then builds the image again from
/// the packages the record names, fetched from the store: it must come out the
/// same, byte for byte.
///
/// # Errors
///
/// A malformed list, a repo that takes nothing, a build that fails, packages
/// that disagree, or an image that differs when built from its record.
pub fn build_image(settings: &Settings, request: &BuildImage, sources: &Path) -> Result<()> {
    let root = env::current_dir()?;
    let repos = read(&root, &request.list)?;
    let Some(assembler) = repos.iter().position(|repo| repo.name == request.repo) else {
        bail!("the list has no repo `{}`", request.repo);
    };
    let assembling = &repos[assembler];
    if assembling.takes.is_empty() {
        bail!(
            "`{}` takes no packages, so it makes no image",
            assembling.name
        );
    }
    let (config, cfgs) = configuration(settings.boards, &request.variants, &request.cargo_profile)?;
    let target_dir = root.join("target").join(config);
    let cfgs = format!("{cfgs} {}", request.rustflags).trim().to_owned();
    let output = Output {
        target_dir: &target_dir,
        cfgs: &cfgs,
        cargo_profile: &request.cargo_profile,
    };
    let store = root.join(&request.store);
    let source_list = sources::Sources::parse(&read_text(sources)?)
        .with_context(|| sources.display().to_string())?;
    // Every repo is a directory of the tree, so the tree's commit stands for each repo's.
    let tree_version = sources::version(&root)?;
    let here = Place::here(sources)?;
    let place_of = |step: &BuildStep| match &step.source {
        Some(name) => Place::of(Some(name), sources),
        None => Ok(here.clone()),
    };
    let describe = |command: &Command| described(command, &[(&root, "<tree>")]);

    let mut members = Vec::new();
    for name in &assembling.takes {
        members.push(
            repos
                .iter()
                .position(|repo| repo.name == *name)
                .with_context(|| format!("the list has no repo `{name}`"))?,
        );
    }
    // In the list's order, as the check builds them: the nucleus's kickstart bundles the boot
    // set's binaries, which the drivers and the BSP build before it.
    members.sort_unstable();
    for &index in members.iter().chain([&assembler]) {
        let repo = &repos[index];
        for generated in &repo.generated {
            let path = root.join(&generated.path);
            let command = generate(&root, &generated.recipe, &path);
            executed(&repo.name, &format!("generate {}", generated.path), command)?;
        }
    }
    for &index in &members {
        let repo = &repos[index];
        let image = repo_image(repo, &root)?;
        let settings = &Settings {
            image: image.as_deref(),
            ..*settings
        };
        let built = build_steps(
            settings,
            repo,
            output,
            &place_of,
            |label, command| executed(&repo.name, &label, command),
            describe,
        )?;
        publish(
            &repos,
            index,
            &built,
            &tree_version,
            (&source_list, &root),
            (output, &root),
            settings.hard_float,
        )?;
        store::put(
            &repo.name,
            &package_directory(&target_dir, &repo.name),
            &store,
        )?;
    }

    let record = lock(assembling, &tree_version, &target_dir)?;
    let record_path = target_dir.join(format!("{}-output.lock", assembling.name));
    fs::write(&record_path, &record)?;
    let image = repo_image(assembling, &root)?;
    let assemble = |packages: &[PathBuf], suffix: &str| {
        let roles = carried_roles(settings.bsp.roles(), packages)?;
        let settings = &Settings {
            image: image.as_deref(),
            roles: &roles,
            ..*settings
        };
        build_steps(
            settings,
            assembling,
            output,
            |step| Ok(made_of(place_of(step)?, root.clone(), packages)),
            |label, command| executed(&assembling.name, &format!("{label}{suffix}"), command),
            describe,
        )
    };
    let packages: Vec<PathBuf> = assembling
        .takes
        .iter()
        .map(|name| package_directory(&target_dir, name))
        .collect();
    let built = assemble(&packages, "")?;
    write_boot_archive(
        &Settings {
            image: image.as_deref(),
            roles: &carried_roles(settings.bsp.roles(), &packages)?,
            ..*settings
        },
        &assembling.name,
        &made_of(here.clone(), root.clone(), &packages),
        output,
    )?;
    publish(
        &repos,
        assembler,
        &built,
        &tree_version,
        (&source_list, &root),
        (output, &root),
        settings.hard_float,
    )?;
    let fetched = store::fetch(&record, &store, &target_dir.join("fetched"))?;
    assemble(&fetched, " from the record")?;
    same_binaries(
        &package_directory(&target_dir, &assembling.name),
        &target_dir,
    )?;
    eprintln!(
        "🌀 alruna: {}: the same image from its record; the record is {}",
        assembling.name,
        record_path.display()
    );
    Ok(())
}

/// Write the card's `boot.archive` (components-design.md, the boot archives)
/// of `settings`' image list into `output`'s target directory, for `repo`:
/// image-build's `boot-archive`, beside alruna's own binary, reads the list
/// and the binaries `place` finds as Kickstart's build does.
///
/// # Errors
///
/// A `boot-archive` that cannot start or that fails.
fn write_boot_archive(
    settings: &Settings,
    repo: &str,
    place: &Place,
    output: Output,
) -> Result<()> {
    let mut command = Command::new(env::current_exe()?.with_file_name("boot-archive"));
    command
        .arg(output.target_dir.join("boot.archive"))
        .env(
            "VESPER_ACCEPTED_TARGET",
            crate::resolve_accepted(settings.bsp, settings.profiles, settings.boards, place)?,
        )
        .env(
            "VESPER_FP_COMPONENTS",
            settings.hard_float.binaries.join(" "),
        )
        .env("VESPER_IMAGE_PROFILE", output.profile_directory())
        // Its `cargo::` lines are for build scripts; Kickstart's build shows the same warnings.
        .stdout(Stdio::null());
    executed(repo, "write boot.archive", settings.shape(command, place)?)
}

/// Run `command`, step `label` of `repo`, failing when it does.
///
/// # Errors
///
/// A command that cannot start or that fails.
fn executed(repo: &str, label: &str, command: Command) -> Result<()> {
    eprintln!("🌀 alruna: {repo}: {label}");
    if !crate::execute(command)? {
        bail!("❌ `{repo}`: {label} failed");
    }
    Ok(())
}

/// The roles lists the builds of `repo` bind: for a repo that takes packages,
/// those of the packages, under `target_dir`; for any other, the lists of the
/// repos' copies that `settings` holds.
///
/// # Errors
///
/// A list none of the packages, or more than one, carries.
fn repo_roles(repo: &Repo, settings: &Settings, target_dir: &Path) -> Result<Vec<PathBuf>> {
    if repo.takes.is_empty() {
        return Ok(settings.roles.to_vec());
    }
    let packages: Vec<PathBuf> = repo
        .takes
        .iter()
        .map(|name| package_directory(target_dir, name))
        .collect();
    carried_roles(settings.bsp.roles(), &packages)
}

/// Where each of the BSP's roles `lists` is: in the one of `carriers` (repo
/// copies, or the packages an image is made of) that has it, whoever builds
/// the image.
///
/// # Errors
///
/// A list none of `carriers`, or more than one, has.
pub(crate) fn carried_roles(lists: &[String], carriers: &[PathBuf]) -> Result<Vec<PathBuf>> {
    lists
        .iter()
        .map(|list| {
            let found: Vec<PathBuf> = carriers
                .iter()
                .map(|carrier| carrier.join(list))
                .filter(|path| path.is_file())
                .collect();
            match <[PathBuf; 1]>::try_from(found) {
                Ok([path]) => Ok(path),
                Err(found) => bail!(
                    "the BSP's roles list {list} must be in one of {carriers:?}, not {}",
                    found.len()
                ),
            }
        })
        .collect()
}

/// Where the image list of `repo` is: in its directory `directory` (its copy,
/// or the tree). Without one, a build of Kickstart in the repo fails.
///
/// # Errors
///
/// A list the directory does not have.
fn repo_image(repo: &Repo, directory: &Path) -> Result<Option<PathBuf>> {
    repo.image
        .as_ref()
        .map(|list| {
            let path = directory.join(list);
            if !path.is_file() {
                bail!(
                    "the image list {list} of `{}` is not in {}",
                    repo.name,
                    directory.display()
                );
            }
            Ok(path)
        })
        .transpose()
}

/// Where the repo at `index` builds: its workspace in `directory`, a profile's
/// files found in it, then in the repos it depends on; image lists' paths also
/// in `checkouts`.
fn place(repos: &[Repo], index: usize, directory: &Path, checkouts: &[PathBuf]) -> Place {
    let search: Vec<PathBuf> = closure(repos, index)
        .into_iter()
        .map(|reached| directory.join(&repos[reached].name))
        .collect();
    Place {
        root: directory.join(&repos[index].name),
        lists: search.iter().chain(checkouts).cloned().collect(),
        search,
        config: Vec::new(),
        artifacts: Vec::new(),
    }
}

/// The cargo profile every build of a check is made with.
const CARGO_PROFILE: &str = "release";

/// The rustflags a QEMU build adds before each step's own.
const QEMU_CFGS: &str = "--cfg qemu";

/// The build variants an image can be built for (`doc/split.md`, decisions 11
/// to 13), in the order their cfgs are passed, as the Justfile's
/// `_alruna-build` passes them.
const VARIANTS: [&str; 3] = ["debug_kernel", "qemu", "test_image"];

/// The configuration of an image for `boards` with `variants` (joined by
/// commas) and `cargo_profile`: its name, `<boards>[-<variant>+…][-debug]` as
/// the Justfile names it, and the cfgs of its variants.
///
/// # Errors
///
/// A variant that is not one of [`VARIANTS`].
fn configuration(boards: &str, variants: &str, cargo_profile: &str) -> Result<(String, String)> {
    let named: Vec<&str> = variants
        .split(',')
        .filter(|variant| !variant.is_empty())
        .collect();
    if let Some(unknown) = named.iter().find(|variant| !VARIANTS.contains(variant)) {
        bail!(
            "`{unknown}` is no build variant; the variants are {}",
            VARIANTS.join(", ")
        );
    }
    let mut name = boards.to_owned();
    if !named.is_empty() {
        name = format!("{name}-{}", named.join("+"));
    }
    if cargo_profile == "dev" {
        name.push_str("-debug");
    }
    let cfgs: Vec<String> = VARIANTS
        .iter()
        .filter(|variant| named.contains(variant))
        .map(|variant| format!("--cfg {variant}"))
        .collect();
    Ok((name, cfgs.join(" ")))
}

/// Where a run's builds go and how they are made.
#[derive(Clone, Copy)]
struct Output<'a> {
    target_dir: &'a Path,
    /// The rustflags every step gets before its own
    cfgs: &'a str,
    cargo_profile: &'a str,
}

impl<'a> Output<'a> {
    /// The directory cargo puts the profile's binaries in: `debug` for `dev`.
    fn profile_directory(&self) -> &'a str {
        match self.cargo_profile {
            "dev" => "debug",
            other => other,
        }
    }
}

/// The build of `step` into `output`.
fn step_build(settings: &Settings, step: &BuildStep, output: Output) -> Build {
    Build {
        boards: settings.boards.to_owned(),
        profile: step.profile.clone(),
        target_dir: output.target_dir.to_path_buf(),
        cargo_profile: output.cargo_profile.to_owned(),
        features: step.features.clone(),
        rustflags: format!("{} {}", output.cfgs, step.rustflags)
            .trim()
            .to_owned(),
        source: None,
        crates: step.packages.clone(),
    }
}

/// What a repo's builds were: each step with the place it built in, and their
/// cargo commands [`described`], for the settings hash.
type Built<'repo> = (Vec<(Place, &'repo BuildStep)>, Vec<String>);

/// The builds of `repo` into `output`: each step built where `place_of` puts
/// it, every cargo command handed to `execute` with its label and described by
/// `describe`.
///
/// # Errors
///
/// A step without a place, settings that do not resolve, or `execute` failing.
fn build_steps<'repo>(
    settings: &Settings,
    repo: &'repo Repo,
    output: Output,
    mut place_of: impl FnMut(&BuildStep) -> Result<Place>,
    mut execute: impl FnMut(String, Command) -> Result<()>,
    describe: impl Fn(&Command) -> String,
) -> Result<Built<'repo>> {
    let mut builds = Vec::new();
    let mut commands = Vec::new();
    for step in &repo.builds {
        let place = place_of(step)?;
        let build = step_build(settings, step, output);
        for mut command in settings.cargo_builds(&build, &place)? {
            // Kickstart's build bundles the binaries of the profile it is built with. An
            // incremental build depends on the builds before it, so an image would not come out
            // the same from its record.
            command
                .env("VESPER_IMAGE_PROFILE", output.profile_directory())
                .env("CARGO_INCREMENTAL", "0");
            commands.push(describe(&command));
            execute(format!("build {}", step.profile), command)?;
        }
        builds.push((place, step));
    }
    Ok((builds, commands))
}

/// Publish the package of the repo at `index` under `output` from what it
/// `built` there, after the version `tree` of every repo of its closure and of
/// every source of `sources` it built in; its published files from `copy`.
///
/// # Errors
///
/// See [`built_binaries`], [`BuiltWith::of`] and [`publish_package`].
fn publish(
    repos: &[Repo],
    index: usize,
    (builds, commands): &Built,
    tree: &Version,
    sources: (&sources::Sources, &Path),
    (output, copy): (Output, &Path),
    hard_float: &HardFloat,
) -> Result<()> {
    let repo = &repos[index];
    let binaries = built_binaries(builds)?;
    let built_with = BuiltWith::of(repos, index, builds, commands, tree, sources)?;
    publish_package(
        repo,
        &binaries,
        &built_with,
        output,
        hard_float,
        (copy, &package_directory(output.target_dir, &repo.name)),
    )
}

/// The command that makes the file `path` with the tree's recipe `recipe`.
fn generate(root: &Path, recipe: &str, path: &Path) -> Command {
    let mut command = Command::new("just");
    command
        .arg("--justfile")
        .arg(root.join("Justfile"))
        .arg("--working-directory")
        .arg(root)
        .arg(recipe)
        .arg(path);
    command
}

/// That every binary the package at `package` lists is, byte for byte, the one
/// under `target_dir`.
///
/// # Errors
///
/// An unreadable listing or binary, or binaries that differ.
fn same_binaries(package: &Path, target_dir: &Path) -> Result<()> {
    let mut different = Vec::new();
    for node in document(&read_text(&package.join(PACKAGE_LISTING))?)?.nodes() {
        if node.name().value() != "binary" {
            continue;
        }
        let [path] = exactly(arguments(node)?, "a package's entry has one path")?;
        let read =
            |file: PathBuf| fs::read(&file).with_context(|| format!("reading {}", file.display()));
        if read(package.join(&path))? != read(target_dir.join(&path))? {
            different.push(path);
        }
    }
    if !different.is_empty() {
        bail!(
            "built from the record's packages, these differ: {}",
            different.join(", ")
        );
    }
    Ok(())
}

/// The hard-float target, whose directory image-build finds the hard-float
/// binaries in, beside [`TRIPLE`]'s.
const FP_TRIPLE: &str = "aarch64-metta-none-hardfloat";

/// The file of a package that lists what it holds.
pub(crate) const PACKAGE_LISTING: &str = "package.kdl";

/// Where the package of the repo `name` is, under `target_dir`.
fn package_directory(target_dir: &Path, name: &str) -> PathBuf {
    target_dir.join("packages").join(name)
}

/// The binaries of `builds`, each step with the place it built in.
///
/// # Errors
///
/// A package cargo does not know there, or a binary built twice.
fn built_binaries(builds: &[(Place, &BuildStep)]) -> Result<Vec<String>> {
    let mut binaries = Vec::new();
    for (place, step) in builds {
        let mut cargo = Command::new("cargo");
        cargo.current_dir(&place.root);
        for setting in &place.config {
            cargo.args(["--config", setting]);
        }
        for binary in components::binaries(cargo, &step.packages)? {
            if binaries.contains(&binary) {
                bail!("the binary `{binary}` is built twice");
            }
            binaries.push(binary);
        }
    }
    Ok(binaries)
}

/// What a package was built with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BuiltWith {
    /// `rustc -V` where its builds ran; none without builds
    toolchain: Option<String>,
    /// The SHA-256 of its builds' resolved settings ([`described`])
    settings: String,
    /// The version of each repo of its closure (`repo`) and of each source its
    /// builds built in (`source`): the kind, the name and the version
    versions: Vec<(String, String, Version)>,
}

impl BuiltWith {
    /// What the package of the repo at `index` was built with: its `builds`
    /// (each step with the place it built in), their cargo commands
    /// `described`, the tree's version `tree` for every repo of its closure,
    /// and the version of every source of `sources`, in the tree at `root`, its
    /// builds built in.
    ///
    /// # Errors
    ///
    /// rustc or git failing, a source the list lacks, or builds that ran with
    /// different toolchains.
    fn of(
        repos: &[Repo],
        index: usize,
        builds: &[(Place, &BuildStep)],
        described: &[String],
        tree: &Version,
        (sources, root): (&sources::Sources, &Path),
    ) -> Result<Self> {
        let mut toolchain = None;
        for (place, _) in builds {
            let found = toolchain_at(&place.root)?;
            if toolchain.get_or_insert_with(|| found.clone()) != &found {
                bail!(
                    "its builds ran with {} and {found}",
                    toolchain.unwrap_or_default()
                );
            }
        }
        let mut versions: Vec<(String, String, Version)> = closure(repos, index)
            .into_iter()
            .map(|reached| ("repo".to_owned(), repos[reached].name.clone(), tree.clone()))
            .collect();
        for name in repos[index]
            .builds
            .iter()
            .filter_map(|step| step.source.as_ref())
        {
            if !versions
                .iter()
                .any(|(kind, known, _)| kind == "source" && known == name)
            {
                let checkout = root.join(&sources.source(name)?.path);
                versions.push((
                    "source".to_owned(),
                    name.clone(),
                    sources::version(&checkout)?,
                ));
            }
        }
        Ok(Self {
            toolchain,
            settings: sha256(described.join("\n").as_bytes()),
            versions,
        })
    }

    /// The nodes of a package's listing that say this.
    fn nodes(&self) -> Vec<KdlNode> {
        let mut nodes = Vec::new();
        if let Some(toolchain) = &self.toolchain {
            nodes.push(node("toolchain", toolchain));
        }
        nodes.push(node("settings", &self.settings));
        nodes.extend(
            self.versions
                .iter()
                .map(|(kind, name, version)| version_node(kind, name, version)),
        );
        nodes
    }
}

/// The node `kind` with the one argument `value`.
fn node(kind: &str, value: &str) -> KdlNode {
    let mut node = KdlNode::new(kind);
    node.push(KdlEntry::new(value));
    node
}

/// The node `kind` (`repo` or `source`) of `name` at `version`.
fn version_node(kind: &str, name: &str, version: &Version) -> KdlNode {
    let mut node = node(kind, name);
    node.push(KdlEntry::new_prop("commit", version.commit.as_str()));
    node.push(KdlEntry::new_prop("dirty", version.dirty));
    node
}

/// `rustc -V` in `directory`, whose toolchain file picks the toolchain.
///
/// # Errors
///
/// When rustc fails.
fn toolchain_at(directory: &Path) -> Result<String> {
    let output = Command::new("rustc")
        .current_dir(directory)
        .arg("-V")
        .output()
        .context("running rustc -V")?;
    if !output.status.success() {
        bail!(
            "rustc -V in {} failed: {}",
            directory.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The resolved settings of the cargo command `command`, for the settings hash:
/// its program, arguments, directory and every variable it sets, sorted, with
/// each directory of `named` written as its name (the check's as `<virtual>`,
/// the tree as `<tree>`), so the hash does not depend on where they are.
fn described(command: &Command, named: &[(&Path, &str)]) -> String {
    let relative = |text: &std::ffi::OsStr| {
        named.iter().fold(
            text.to_string_lossy().into_owned(),
            |text, (directory, name)| text.replace(&directory.display().to_string(), name),
        )
    };
    let mut variables: Vec<String> = command
        .get_envs()
        .map(|(key, value)| {
            format!(
                "{}={}",
                key.to_string_lossy(),
                value.map_or_else(String::new, relative)
            )
        })
        .collect();
    variables.sort();
    let mut parts = vec![relative(command.get_program())];
    parts.extend(command.get_args().map(relative));
    parts.extend(
        command
            .get_current_dir()
            .map(|dir| relative(dir.as_os_str())),
    );
    parts.extend(variables);
    parts.join(" ")
}

/// The SHA-256 of `contents`, in hex.
pub(crate) fn sha256(contents: &[u8]) -> String {
    Sha256::digest(contents)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Publish `repo`'s package into `package`, made anew: its `binaries` from
/// `output`, where image-build looks for them (a `hard_float` binary under
/// [`FP_TRIPLE`]), and its `publish` files from its copy at `copy`; listed
/// with their hashes in [`PACKAGE_LISTING`], after what it was `built_with`.
///
/// # Errors
///
/// A binary that was not built, or a published path that is not a file of the
/// copy.
fn publish_package(
    repo: &Repo,
    binaries: &[String],
    built_with: &BuiltWith,
    output: Output,
    hard_float: &HardFloat,
    (copy, package): (&Path, &Path),
) -> Result<()> {
    if package.exists() {
        fs::remove_dir_all(package)?;
    }
    let mut listing = KdlDocument::new();
    listing.nodes_mut().extend(built_with.nodes());
    for binary in binaries {
        let triple = if hard_float.binaries.contains(binary) {
            FP_TRIPLE
        } else {
            TRIPLE
        };
        let path = format!("{triple}/{}/{binary}", output.profile_directory());
        listing.nodes_mut().push(listed(
            "binary",
            &path,
            &output.target_dir.join(&path),
            &package.join(&path),
        )?);
    }
    for file in &repo.publish {
        let source = copy.join(file);
        if !source.is_file() {
            bail!(
                "`{}` publishes `{file}`, which is not a file of its copy",
                repo.name
            );
        }
        listing
            .nodes_mut()
            .push(listed("file", file, &source, &package.join(file))?);
    }
    fs::create_dir_all(package)?;
    fs::write(package.join(PACKAGE_LISTING), listing.to_string())?;
    Ok(())
}

/// `source` copied to `destination`, as the node `kind` of a package's listing:
/// its path in the package and the hash of its contents.
fn listed(kind: &str, path: &str, source: &Path, destination: &Path) -> Result<KdlNode> {
    let contents = fs::read(source).with_context(|| format!("reading {}", source.display()))?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(destination, &contents)?;
    let mut node = node(kind, path);
    node.push(KdlEntry::new_prop("hash", sha256(&contents)));
    Ok(node)
}

/// `place` made to take the packages `repo` takes, under `target_dir`: image
/// lists' paths found only in the repo's copy in `directory` and the packages,
/// and binaries only in the packages.
fn take(place: Place, repo: &Repo, directory: &Path, target_dir: &Path) -> Place {
    if repo.takes.is_empty() {
        return place;
    }
    let packages: Vec<PathBuf> = repo
        .takes
        .iter()
        .map(|name| package_directory(target_dir, name))
        .collect();
    made_of(place, directory.join(&repo.name), &packages)
}

/// `place` made to build an image of `packages`: image lists' paths found only
/// in `own` (the assembling repo) and the packages, and binaries only in the
/// packages.
pub(crate) fn made_of(mut place: Place, own: PathBuf, packages: &[PathBuf]) -> Place {
    place.lists = [own].into_iter().chain(packages.iter().cloned()).collect();
    place.artifacts = packages
        .iter()
        .map(|package| package.join(TRIPLE))
        .collect();
    place
}

/// The lock of `repo`, at the version `own`, from the packages it takes under
/// `target_dir`: the version of every repo and source they were built against,
/// the toolchain, and each package's listing hash and settings hash. The
/// packages must be published, built with one toolchain and against the same
/// version of each repo and source, and no path or binary may be in two of
/// them.
///
/// # Errors
///
/// A package that is missing or has a malformed listing, packages that
/// disagree on a version or the toolchain, or a path or binary two packages
/// hold.
fn lock(repo: &Repo, own: &Version, target_dir: &Path) -> Result<String> {
    let mut holders: BTreeMap<(String, String), &str> = BTreeMap::new();
    let mut versions: Vec<(String, String, Version, &str)> = Vec::new();
    let mut toolchain: Option<(String, &str)> = None;
    let mut packages = Vec::new();
    for name in &repo.takes {
        let listing = package_directory(target_dir, name).join(PACKAGE_LISTING);
        let text = read_text(&listing)
            .with_context(|| format!("the package of `{name}` is not published"))?;
        let mut settings = String::new();
        for node in document(&text)?.nodes() {
            let kind = node.name().value();
            let [value] = exactly(arguments(node)?, "a package's entry has one argument")?;
            match kind {
                "binary" | "file" => {
                    if let Some(earlier) = holders.insert((kind.to_owned(), value.clone()), name) {
                        bail!(
                            "the packages of `{earlier}` and `{name}` both hold the {kind} `{value}`"
                        );
                    }
                }
                "toolchain" => match &toolchain {
                    Some((known, earlier)) if *known != value => bail!(
                        "the package of `{earlier}` was built with {known}, that of `{name}` with {value}"
                    ),
                    Some(_) => {}
                    None => toolchain = Some((value, name)),
                },
                "settings" => settings = value,
                "repo" | "source" => {
                    let version = Version {
                        commit: text_property(node, "commit")?.with_context(|| {
                            format!("{}: `{value}` has no commit", listing.display())
                        })?,
                        dirty: flag(node, "dirty", false)?,
                    };
                    match versions
                        .iter()
                        .find(|(known_kind, known, ..)| known_kind == kind && *known == value)
                    {
                        Some((.., known, earlier)) if *known != version => bail!(
                            "the package of `{earlier}` was built against {kind} `{value}` at {}, that of `{name}` at {}",
                            known.commit,
                            version.commit
                        ),
                        Some(_) => {}
                        None => versions.push((kind.to_owned(), value, version, name)),
                    }
                }
                other => bail!("{}: unknown entry `{other}`", listing.display()),
            }
        }
        let mut package = node("package", name);
        package.push(KdlEntry::new_prop("listing", sha256(text.as_bytes())));
        package.push(KdlEntry::new_prop("settings", settings));
        packages.push(package);
    }

    let mut lock = KdlDocument::new();
    lock.nodes_mut().push(version_node("repo", &repo.name, own));
    lock.nodes_mut().extend(
        versions
            .iter()
            .map(|(kind, name, version, _)| version_node(kind, name, version)),
    );
    if let Some((toolchain, _)) = &toolchain {
        lock.nodes_mut().push(node("toolchain", toolchain));
    }
    lock.nodes_mut().extend(packages);
    Ok(format!(
        "// The packages `{}`'s images are made of, and what they were built with; alruna writes it.\n{lock}",
        repo.name
    ))
}

/// The checkouts, in the tree at `root`, of the sources of `sources` that the
/// builds of `repo` build in (`source=`).
///
/// # Errors
///
/// A source the list does not have.
fn used_checkouts(repo: &Repo, sources: &sources::Sources, root: &Path) -> Result<Vec<PathBuf>> {
    let mut checkouts = Vec::new();
    for name in repo.builds.iter().filter_map(|step| step.source.as_ref()) {
        let checkout = root.join(&sources.source(name)?.path);
        if !checkouts.contains(&checkout) {
            checkouts.push(checkout);
        }
    }
    Ok(checkouts)
}

/// The log of step `number` of the run, under `logs`.
fn log_path(logs: &Path, repo: &str, step: &str, number: usize) -> PathBuf {
    logs.join(format!(
        "{number:03}-{repo}-{}.log",
        step.replace([' ', '/'], "-")
    ))
}

/// The outcome of `result`, step `number` of the run that alruna does itself,
/// with its error, if any, in a log under `logs`.
fn record(
    logs: &Path,
    repo: &str,
    step: &str,
    number: usize,
    result: Result<()>,
) -> Result<Outcome> {
    let log = log_path(logs, repo, step, number);
    let succeeded = result.is_ok();
    fs::write(
        &log,
        result
            .err()
            .map_or_else(String::new, |error| format!("{error:#}\n")),
    )?;
    eprintln!(
        "{} alruna: {repo}: {step} ... {}",
        if succeeded { "✅" } else { "❌" },
        if succeeded { "ok" } else { "FAILED" }
    );
    Ok(Outcome {
        repo: repo.to_owned(),
        step: step.to_owned(),
        log,
        succeeded,
    })
}

/// Run `command`, step `number` of the run, with its output in a log under
/// `logs`.
fn run(
    logs: &Path,
    repo: &str,
    step: &str,
    number: usize,
    mut command: Command,
) -> Result<Outcome> {
    let log = log_path(logs, repo, step, number);
    let file = File::create(&log).with_context(|| format!("creating {}", log.display()))?;
    command.stdout(file.try_clone()?).stderr(file);
    eprint!("❓ alruna: {repo}: {step} ... ");
    let succeeded = command
        .status()
        .with_context(|| format!("running {}", command.get_program().display()))?
        .success();
    eprintln!(
        "\r{} alruna: {repo}: {step} ... {}",
        if succeeded { "✅" } else { "❌" },
        if succeeded { "ok" } else { "FAILED" }
    );
    Ok(Outcome {
        repo: repo.to_owned(),
        step: step.to_owned(),
        log,
        succeeded,
    })
}

/// A crate of a repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crate {
    /// Its directory, relative to the tree
    pub path: String,
    /// Built and tested on the host only
    pub host: bool,
    /// Among the device tests (`cargo test` on the target)
    pub device_tests: bool,
}

/// Packages built with one profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildStep {
    pub profile: String,
    pub packages: Vec<String>,
    /// The packages' features, joined by commas
    pub features: String,
    /// The repo, one this one depends on, whose workspace the packages build
    /// in (`in=`), with this repo's image list; this repo's own without one
    pub within: Option<String>,
    /// The source of `sources.compdl` whose checkout the packages build in
    /// (`source=`), on the copies of the crates this repo may use
    pub source: Option<String>,
    /// Added to `--cfg qemu` (`--cfg test_image` for test programs)
    pub rustflags: String,
}

/// One integration test run on the host: `cargo test -p <package> --test <test>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostTest {
    pub package: String,
    pub test: String,
    pub features: String,
    /// Added to the profiles' rustflags
    pub rustflags: String,
}

/// `cargo test -p <package>...` on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoTest {
    pub packages: Vec<String>,
    pub features: String,
}

/// A file of the repo's copy that a recipe of the tree's Justfile makes before
/// the builds: `just <recipe> <the file's absolute path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generated {
    /// Relative to the repo's copy
    pub path: String,
    pub recipe: String,
}

/// A future repo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Repo {
    pub name: String,
    pub depends: Vec<String>,
    pub crates: Vec<Crate>,
    /// Files and directories that are not crates
    pub files: Vec<String>,
    pub generated: Vec<Generated>,
    pub builds: Vec<BuildStep>,
    pub host_tests: Vec<HostTest>,
    pub cargo_tests: Vec<CargoTest>,
    /// The image list, one of its own files, that the builds of Kickstart in
    /// this repo bundle after the boot set
    pub image: Option<String>,
    /// Features the target clippy turns on, for binaries that need them
    pub clippy_features: Vec<String>,
    /// Files of its copy that its package carries
    pub publish: Vec<String>,
    /// The repos whose packages its builds take
    pub takes: Vec<String>,
}

impl Repo {
    /// Parse `text`, the contents of a virtual manifest.
    ///
    /// # Errors
    ///
    /// A KDL syntax error, an unknown node, or a missing or malformed value.
    pub fn parse(text: &str) -> Result<Self> {
        let document = document(text)?;
        let [node] = document.nodes() else {
            bail!("a virtual manifest holds one `repo`");
        };
        if node.name().value() != "repo" {
            bail!("unknown node `{}` (repo)", node.name().value());
        }
        let [name] = exactly(arguments(node)?, "`repo` takes one name")?;
        let mut repo = Self {
            name,
            ..Self::default()
        };
        for child in node.children().map_or(&[][..], KdlDocument::nodes) {
            let values = arguments(child)?;
            match child.name().value() {
                "depends" => repo.depends.extend(values),
                "crate" => {
                    let [path] = exactly(values, "`crate` takes one path")?;
                    repo.crates.push(Crate {
                        path,
                        host: flag(child, "host", false)?,
                        device_tests: flag(child, "device-tests", true)?,
                    });
                }
                "file" => repo.files.extend(values),
                "generated" => {
                    let [path] = exactly(values, "`generated` takes one path")?;
                    let recipe = text_property(child, "recipe")?
                        .with_context(|| format!("`generated \"{path}\"` needs recipe="))?;
                    repo.generated.push(Generated { path, recipe });
                }
                "build" => {
                    let Some((profile, names)) = values.split_first() else {
                        bail!("`build` takes a profile and its packages");
                    };
                    let within = text_property(child, "in")?;
                    let source = text_property(child, "source")?;
                    if within.is_some() && source.is_some() {
                        bail!("a `build` has in= or source=, not both");
                    }
                    repo.builds.push(BuildStep {
                        profile: profile.clone(),
                        packages: names.to_vec(),
                        features: text_property(child, "features")?.unwrap_or_default(),
                        within,
                        source,
                        rustflags: text_property(child, "rustflags")?.unwrap_or_default(),
                    });
                }
                "host-test" => {
                    let [package, test_name] =
                        exactly(values, "`host-test` takes a package and a test")?;
                    repo.host_tests.push(HostTest {
                        package,
                        test: test_name,
                        features: text_property(child, "features")?
                            .unwrap_or_else(|| "host-tests".to_owned()),
                        rustflags: text_property(child, "rustflags")?.unwrap_or_default(),
                    });
                }
                "cargo-test" => repo.cargo_tests.push(CargoTest {
                    packages: values,
                    features: text_property(child, "features")?.unwrap_or_default(),
                }),
                "image" => {
                    let [path] = exactly(values, "`image` takes one path")?;
                    if repo.image.replace(path).is_some() {
                        bail!("a repo has one `image`");
                    }
                }
                "clippy-features" => repo.clippy_features.extend(values),
                "publish" => repo.publish.extend(values),
                "takes" => repo.takes.extend(values),
                other => bail!(
                    "unknown node `{other}` (depends, crate, file, generated, build, host-test, cargo-test, image, clippy-features, publish, takes)"
                ),
            }
        }
        Ok(repo)
    }

    /// The packages of `packages` that are this repo's crates and pass `filter`.
    fn package_names<'a>(
        &self,
        packages: &'a [Package],
        filter: impl Fn(&Crate) -> bool,
    ) -> Vec<&'a str> {
        self.crates
            .iter()
            .filter(|krate| filter(krate))
            .filter_map(|krate| packages.iter().find(|package| package.dir == krate.path))
            .map(|package| package.name.as_str())
            .collect()
    }
}

/// The sources of a list: each repo's name and its manifest's path.
///
/// # Errors
///
/// A KDL syntax error, an unknown node, or a source without `rel`.
pub fn parse_list(text: &str) -> Result<Vec<(String, String)>> {
    document(text)?
        .nodes()
        .iter()
        .map(|node| {
            if node.name().value() != "source" {
                bail!("unknown node `{}` (source)", node.name().value());
            }
            let [name] = exactly(arguments(node)?, "`source` takes one name")?;
            let rel = text_property(node, "rel")?
                .with_context(|| format!("source `{name}` needs rel="))?;
            Ok((name, rel))
        })
        .collect()
}

/// The repos of the list at `list`, whose manifests are relative to `root`.
///
/// # Errors
///
/// An unreadable or malformed list or manifest, a manifest naming another repo
/// than its source, or a repo depending on, or taking the package of, one not
/// listed before it.
pub fn read(root: &Path, list: &Path) -> Result<Vec<Repo>> {
    let mut repos: Vec<Repo> = Vec::new();
    for (name, rel) in parse_list(&read_text(list)?).with_context(|| list.display().to_string())? {
        let repo = Repo::parse(&read_text(&root.join(&rel))?).with_context(|| rel.clone())?;
        if repo.name != name {
            bail!("source `{name}` points at the manifest of `{}`", repo.name);
        }
        for depended in &repo.depends {
            if !repos.iter().any(|earlier| earlier.name == *depended) {
                bail!("`{name}` depends on `{depended}`, which is not listed before it");
            }
        }
        for taken in &repo.takes {
            if !repos.iter().any(|earlier| earlier.name == *taken) {
                bail!("`{name}` takes the package of `{taken}`, which is not listed before it");
            }
        }
        repos.push(repo);
    }
    Ok(repos)
}

/// A package, from `cargo metadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// Its directory, relative to the tree
    pub dir: String,
    /// The directory and kind (`normal`, `build`, `dev`) of each path dependency
    pub dependencies: Vec<(String, String)>,
}

/// The packages of `json`, the output of `cargo metadata --format-version 1
/// --no-deps`, with their paths relative to `root`.
///
/// # Errors
///
/// Malformed JSON.
pub fn parse_packages(json: &str, root: &Path) -> Result<Vec<Package>> {
    let metadata: Value = serde_json::from_str(json).context("reading cargo metadata")?;
    let relative = |path: &str| {
        Path::new(path)
            .strip_prefix(root)
            .map_or_else(|_| path.to_owned(), |path| path.display().to_string())
    };
    Ok(metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|package| Package {
            name: package["name"].as_str().unwrap_or_default().to_owned(),
            dir: relative(
                Path::new(package["manifest_path"].as_str().unwrap_or_default())
                    .parent()
                    .and_then(Path::to_str)
                    .unwrap_or_default(),
            ),
            dependencies: package["dependencies"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|dependency| {
                    let path = dependency["path"].as_str()?;
                    let kind = dependency["kind"].as_str().unwrap_or("normal");
                    Some((relative(path), kind.to_owned()))
                })
                .collect(),
        })
        .collect())
}

/// The packages of the workspace at `root`, and of every listed crate that is
/// a workspace of its own.
///
/// # Errors
///
/// When cargo fails.
pub fn packages(root: &Path, repos: &[Repo]) -> Result<Vec<Package>> {
    let root = fs::canonicalize(root)?;
    let mut packages = parse_packages(&metadata(&root.join("Cargo.toml"))?, &root)?;
    for krate in repos.iter().flat_map(|repo| &repo.crates) {
        let manifest = root.join(&krate.path).join("Cargo.toml");
        if packages.iter().any(|package| package.dir == krate.path) || !manifest.exists() {
            continue;
        }
        let own = parse_packages(&metadata(&manifest)?, &root)?;
        packages.extend(own.into_iter().filter(|package| package.dir == krate.path));
    }
    Ok(packages)
}

fn metadata(manifest: &Path) -> Result<String> {
    let output = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .arg("--manifest-path")
        .arg(manifest)
        .output()
        .context("running cargo metadata")?;
    if !output.status.success() {
        bail!(
            "cargo metadata of {} failed: {}",
            manifest.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// Which repo holds each crate directory.
fn owners(repos: &[Repo]) -> BTreeMap<&str, usize> {
    let mut owners = BTreeMap::new();
    for (index, repo) in repos.iter().enumerate() {
        for krate in &repo.crates {
            owners.insert(krate.path.as_str(), index);
        }
    }
    owners
}

/// The repo at `index` and every repo it depends on, directly or not.
fn closure(repos: &[Repo], index: usize) -> Vec<usize> {
    let mut reached = vec![index];
    let mut next = 0;
    while let Some(&current) = reached.get(next) {
        for depended in &repos[current].depends {
            if let Some(found) = repos.iter().position(|repo| repo.name == *depended)
                && !reached.contains(&found)
            {
                reached.push(found);
            }
        }
        next += 1;
    }
    reached
}

/// Every package of `packages` in exactly one repo, and every listed crate a
/// package: what is wrong, one line each.
pub fn check_coverage(repos: &[Repo], packages: &[Package]) -> Vec<String> {
    let mut findings = Vec::new();
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for repo in repos {
        for krate in &repo.crates {
            if let Some(first) = seen.insert(&krate.path, &repo.name) {
                findings.push(format!(
                    "{} is listed by both {first} and {}",
                    krate.path, repo.name
                ));
            }
            if !packages.iter().any(|package| package.dir == krate.path) {
                findings.push(format!("{}: {} is not a package", repo.name, krate.path));
            }
        }
    }
    for package in packages {
        if !seen.contains_key(package.dir.as_str()) {
            findings.push(format!("{} ({}) is in no repo", package.dir, package.name));
        }
    }
    findings
}

/// Every path dependency inside its repo or in a repo the repo depends on:
/// what crosses the graph, one line each.
pub fn check_graph(repos: &[Repo], packages: &[Package]) -> Vec<String> {
    let owners = owners(repos);
    let mut findings = Vec::new();
    for package in packages {
        let Some(&from) = owners.get(package.dir.as_str()) else {
            continue;
        };
        let allowed = closure(repos, from);
        for (dependency, kind) in &package.dependencies {
            let message = match owners.get(dependency.as_str()) {
                Some(to) if allowed.contains(to) => continue,
                Some(&to) => format!(
                    "is in {}, which {} does not depend on",
                    repos[to].name, repos[from].name
                ),
                None => "is in no repo".to_owned(),
            };
            findings.push(format!(
                "{}: {} -> {dependency} ({kind}) {message}",
                repos[from].name, package.dir
            ));
        }
    }
    findings
}

/// Make the workspace of the repo at `index` in `directory`: copies of its
/// crates and files from `root` (without what another repo claims inside
/// them), a root manifest, the lock file and the toolchain and lint settings,
/// and a cargo config whose test runner is the tree's (`vesper-build`'s CI
/// recipes).
///
/// # Errors
///
/// When a file cannot be read or written.
pub fn materialize(repos: &[Repo], index: usize, root: &Path, directory: &Path) -> Result<()> {
    let repo = &repos[index];
    let workspace = directory.join(&repo.name);
    if workspace.exists() {
        fs::remove_dir_all(&workspace)
            .with_context(|| format!("removing {}", workspace.display()))?;
    }
    let mut claims: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for (owner, other) in repos.iter().enumerate() {
        let paths = other
            .crates
            .iter()
            .map(|krate| &krate.path)
            .chain(&other.files);
        for path in paths {
            claims.insert(PathBuf::from(path), owner);
        }
    }
    let skip = |path: &Path| {
        let name = path.file_name().and_then(|name| name.to_str());
        matches!(name, Some("target" | ".git" | ".jj"))
            || claims.get(path).is_some_and(|&owner| owner != index)
    };
    let own: Vec<&Path> = repo
        .files
        .iter()
        .chain(repo.crates.iter().map(|krate| &krate.path))
        .map(Path::new)
        .collect();
    for &path in &own {
        // A crate inside another of the repo's paths comes with that one.
        let nested = own
            .iter()
            .any(|&outer| outer != path && path.starts_with(outer));
        if !nested {
            copy(root, path, &workspace, &skip)
                .with_context(|| format!("copying {}", path.display()))?;
        }
    }
    // A crate that is a workspace of its own today joins this one.
    for krate in &repo.crates {
        let manifest = workspace.join(&krate.path).join("Cargo.toml");
        let mut document: DocumentMut = read_text(&manifest)?.parse()?;
        if document.remove("workspace").is_some() {
            fs::write(&manifest, document.to_string())?;
        }
    }

    let tree: DocumentMut = read_text(&root.join("Cargo.toml"))?.parse()?;
    fs::write(
        workspace.join("Cargo.toml"),
        root_manifest(&tree, repos, index)?,
    )?;
    for file in ["Cargo.lock", "rust-toolchain.toml", "clippy.toml"] {
        fs::copy(root.join(file), workspace.join(file))
            .with_context(|| format!("copying {file}"))?;
    }
    fs::create_dir_all(workspace.join(".cargo"))?;
    fs::write(
        workspace.join(".cargo/config.toml"),
        format!(
            "[build]\npipelining = true\n\n[target.aarch64-metta-none-eabi]\nrunner = \
             \"just --justfile {justfile} --working-directory {root} _test-runner\"\n",
            justfile = root.join("Justfile").display(),
            root = root.display(),
        ),
    )?;
    Ok(())
}

/// Copy `relative` from `root` into `workspace`, without the paths `skip`
/// refuses inside it. A symbolic link stays a link to the same relative path,
/// so one that leaves the repo breaks in the copy as it will after the move.
fn copy(
    root: &Path,
    relative: &Path,
    workspace: &Path,
    skip: &dyn Fn(&Path) -> bool,
) -> Result<()> {
    let source = root.join(relative);
    let destination = workspace.join(relative);
    if fs::symlink_metadata(&source)?.file_type().is_symlink() {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        std::os::unix::fs::symlink(fs::read_link(&source)?, &destination)
            .with_context(|| format!("linking {}", destination.display()))?;
    } else if source.is_dir() {
        fs::create_dir_all(&destination)?;
        for entry in fs::read_dir(&source)? {
            let inner = relative.join(entry?.file_name());
            if !skip(&inner) {
                copy(root, &inner, workspace, skip)?;
            }
        }
    } else {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&source, &destination).with_context(|| format!("copying {}", source.display()))?;
    }
    Ok(())
}

/// The root manifest of the workspace of the repo at `index`: its crates as
/// members, the tree's package fields, lints and profiles, and the tree's
/// dependencies, the crates of other repos at their sibling workspace's copy.
///
/// Every repo's crates are there, also those of repos this one does not depend
/// on: cargo reads the manifest of every path dependency and stops the whole
/// workspace at the first it cannot resolve, which would hide everything else.
/// [`check_graph`] reports those dependencies instead.
///
/// # Errors
///
/// When the tree's manifest lacks a `workspace` table.
pub fn root_manifest(tree: &DocumentMut, repos: &[Repo], index: usize) -> Result<String> {
    let owners = owners(repos);
    let tree_workspace = tree
        .get("workspace")
        .and_then(Item::as_table)
        .context("the tree's Cargo.toml has no [workspace]")?;

    let mut dependencies = Table::new();
    if let Some(tree_dependencies) = tree_workspace.get("dependencies").and_then(Item::as_table) {
        for (name, item) in tree_dependencies {
            let path = item.get("path").and_then(Item::as_str);
            let Some(path) = path else {
                dependencies.insert(name, item.clone());
                continue;
            };
            match owners.get(path) {
                Some(&owner) if owner == index => {
                    dependencies.insert(name, item.clone());
                }
                Some(&owner) => {
                    let mut moved = item.clone();
                    moved["path"] = value(format!("../{}/{path}", repos[owner].name));
                    dependencies.insert(name, moved);
                }
                // In no repo: the coverage check reports it.
                None => {}
            }
        }
    }

    let mut members = Array::new();
    for krate in &repos[index].crates {
        members.push(krate.path.as_str());
    }
    let mut workspace = Table::new();
    if let Some(resolver) = tree_workspace.get("resolver") {
        workspace.insert("resolver", resolver.clone());
    }
    workspace.insert("members", value(members));
    for key in ["package", "lints"] {
        if let Some(item) = tree_workspace.get(key) {
            workspace.insert(key, item.clone());
        }
    }
    workspace.insert("dependencies", Item::Table(dependencies));

    let mut document = DocumentMut::new();
    document.insert("workspace", Item::Table(workspace));
    if let Some(profiles) = tree.get("profile") {
        document.insert("profile", profiles.clone());
    }
    Ok(document.to_string())
}

/// The crates the repo at `index` may use, as `[workspace.dependencies]`: the
/// tree's dependencies on the crates of the repos in its closure, each at its
/// repo's copy (relative to the directory the workspaces are in). A source
/// built for the repo is patched onto them, so its dependency on any other
/// crate of the tree fails its build.
///
/// # Errors
///
/// When the tree's manifest lacks `[workspace.dependencies]`.
pub fn reachable_crates(tree: &DocumentMut, repos: &[Repo], index: usize) -> Result<DocumentMut> {
    let owners = owners(repos);
    let reachable = closure(repos, index);
    let tree_dependencies = tree
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Item::as_table)
        .context("the tree's Cargo.toml has no [workspace.dependencies]")?;
    let mut dependencies = Table::new();
    for (name, item) in tree_dependencies {
        let Some(path) = item.get("path").and_then(Item::as_str) else {
            continue;
        };
        if let Some(&owner) = owners.get(path)
            && reachable.contains(&owner)
        {
            let mut copy = item.clone();
            copy["path"] = value(format!("{}/{path}", repos[owner].name));
            dependencies.insert(name, copy);
        }
    }
    let mut workspace = Table::new();
    workspace.insert("dependencies", Item::Table(dependencies));
    let mut document = DocumentMut::new();
    document.insert("workspace", Item::Table(workspace));
    Ok(document)
}

/// The packages of the repo cargo builds for the target: all but the host
/// crates.
pub fn target_packages<'a>(repo: &Repo, packages: &'a [Package]) -> Vec<&'a str> {
    repo.package_names(packages, |krate| !krate.host)
}

/// The packages left out of the target clippy: the host crates.
pub fn host_packages<'a>(repo: &Repo, packages: &'a [Package]) -> Vec<&'a str> {
    repo.package_names(packages, |krate| krate.host)
}

/// The packages left out of the device tests.
pub fn untested_packages<'a>(repo: &Repo, packages: &'a [Package]) -> Vec<&'a str> {
    repo.package_names(packages, |krate| krate.host || !krate.device_tests)
}

pub(crate) fn read_text(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

pub(crate) fn document(text: &str) -> Result<KdlDocument> {
    KdlDocument::parse_v2(text).map_err(|error| anyhow!("{error:?}"))
}

/// The positional values of `node`, all strings.
pub(crate) fn arguments(node: &KdlNode) -> Result<Vec<String>> {
    node.entries()
        .iter()
        .filter(|entry| entry.name().is_none())
        .map(|entry| {
            entry
                .value()
                .as_string()
                .map(str::to_owned)
                .with_context(|| format!("`{}` takes strings", node.name().value()))
        })
        .collect()
}

/// The `N` values of `values`; `what` says what is expected.
pub(crate) fn exactly<const N: usize>(values: Vec<String>, what: &str) -> Result<[String; N]> {
    <[String; N]>::try_from(values).map_err(|values| anyhow!("{what}, not {} values", values.len()))
}

/// The string property `key` of `node`, if set.
pub(crate) fn text_property(node: &KdlNode, key: &str) -> Result<Option<String>> {
    node.get(key)
        .map(|found| {
            found
                .as_string()
                .map(str::to_owned)
                .with_context(|| format!("`{key}` needs a string"))
        })
        .transpose()
}

/// The boolean property `key` of `node`, `default` when unset.
fn flag(node: &KdlNode, key: &str, default: bool) -> Result<bool> {
    node.get(key).map_or(Ok(default), |found| {
        found
            .as_bool()
            .with_context(|| format!("`{key}` needs #true or #false"))
    })
}

#[cfg(test)]
mod tests {
    use {
        super::{
            BuiltWith, Generated, HardFloat, Output, Package, Place, Repo, Version, arguments,
            carried_roles, check_coverage, check_graph, closure, configuration, described,
            document, lock, materialize, package_directory, parse_list, parse_packages,
            publish_package, reachable_crates, read, root_manifest, sha256, take, used_checkouts,
        },
        std::{fs, path::Path},
        toml_edit::DocumentMut,
    };

    fn repo(text: &str) -> Repo {
        Repo::parse(text).unwrap()
    }

    fn package(name: &str, dir: &str, dependencies: &[(&str, &str)]) -> Package {
        Package {
            name: name.into(),
            dir: dir.into(),
            dependencies: dependencies
                .iter()
                .map(|(dir, kind)| ((*dir).to_owned(), (*kind).to_owned()))
                .collect(),
        }
    }

    /// Three repos: `low`, `mid` on `low`, and `high` on `mid` (so on `low` too).
    fn three() -> Vec<Repo> {
        vec![
            repo(r#"repo low { crate "libs/a" }"#),
            repo(r#"repo mid { depends low; crate "libs/b"; crate "tools/t" host=#true }"#),
            repo(r#"repo high { depends mid; crate "apps/c" device-tests=#false }"#),
        ]
    }

    #[test]
    fn a_manifest_names_its_crates_files_builds_and_tests() {
        let parsed = repo(
            r#"repo "drivers" {
                depends "rig" "interfaces"
                crate "drivers/sdhci"
                crate "tools/makesd" host=#true
                crate "bin/chainboot" device-tests=#false
                file "linker/privileged.ld" "targets"
                generated "target/x.bin" recipe="_x"
                build "user" "sdhci" "uart"
                build "user" "probe" rustflags="--cfg test_image" features="image" in="rig"
                build "user" "wood" source="metta-doom"
                host-test "sdhci" "sdhci"
                host-test "objects" "object_type" features="extra" rustflags="--cfg debug_kernel"
                cargo-test "makesd" "fp-scan" features="a/alloc"
                image "images/vesper.compdl"
                clippy-features "kickstart/image" "a/b"
                publish "kernel/kickstart/platform.compdl"
                takes "rig" "interfaces"
            }"#,
        );
        assert_eq!(parsed.publish, ["kernel/kickstart/platform.compdl"]);
        assert_eq!(parsed.takes, ["rig", "interfaces"]);
        assert_eq!(parsed.name, "drivers");
        assert_eq!(parsed.depends, ["rig", "interfaces"]);
        let flags: Vec<_> = parsed
            .crates
            .iter()
            .map(|krate| (krate.path.as_str(), krate.host, krate.device_tests))
            .collect();
        assert_eq!(
            flags,
            [
                ("drivers/sdhci", false, true),
                ("tools/makesd", true, true),
                ("bin/chainboot", false, false)
            ]
        );
        assert_eq!(parsed.files, ["linker/privileged.ld", "targets"]);
        assert_eq!(
            parsed.generated,
            [Generated {
                path: "target/x.bin".to_owned(),
                recipe: "_x".to_owned()
            }]
        );
        assert_eq!(parsed.builds[0].profile, "user");
        assert_eq!(parsed.builds[0].packages, ["sdhci", "uart"]);
        assert_eq!(parsed.builds[0].rustflags, "");
        assert_eq!(parsed.builds[1].packages, ["probe"]);
        assert_eq!(parsed.builds[1].rustflags, "--cfg test_image");
        assert_eq!(parsed.builds[0].features, "");
        assert_eq!(parsed.builds[1].features, "image");
        assert_eq!(parsed.builds[0].within, None);
        assert_eq!(parsed.builds[1].within.as_deref(), Some("rig"));
        assert_eq!(parsed.builds[1].source, None);
        assert_eq!(parsed.builds[2].within, None);
        assert_eq!(parsed.builds[2].source.as_deref(), Some("metta-doom"));
        assert_eq!(parsed.clippy_features, ["kickstart/image", "a/b"]);
        assert_eq!(parsed.host_tests[0].features, "host-tests");
        assert_eq!(parsed.host_tests[1].features, "extra");
        assert_eq!(parsed.host_tests[1].rustflags, "--cfg debug_kernel");
        assert_eq!(parsed.cargo_tests[0].packages, ["makesd", "fp-scan"]);
        assert_eq!(parsed.cargo_tests[0].features, "a/alloc");
        assert_eq!(parsed.image.as_deref(), Some("images/vesper.compdl"));
        assert_eq!(repo("repo a").image, None);
    }

    #[test]
    fn mistakes_are_refused() {
        for text in [
            "",
            "crate a",
            "repo",
            "repo a b",
            "repo a; repo b",
            "repo a { crate }",
            "repo a { crate x y }",
            "repo a { crate x host=1 }",
            "repo a { build }",
            "repo a { build user p in=b source=c }",
            "repo a { generated x }",
            "repo a { generated x y recipe=r }",
            "repo a { host-test p }",
            "repo a { image }",
            "repo a { image x; image y }",
            "repo a { colour red }",
        ] {
            assert!(Repo::parse(text).is_err(), "{text}");
        }
        assert_eq!(
            parse_list(r#"source a rel="virtual/a.compdl"; source b rel="b""#).unwrap(),
            [
                ("a".to_owned(), "virtual/a.compdl".to_owned()),
                ("b".to_owned(), "b".to_owned())
            ]
        );
        for text in ["source a", "source rel=x", "repo a"] {
            assert!(parse_list(text).is_err(), "{text}");
        }
    }

    /// A package carries its binaries where image-build looks for them and its
    /// published files at their paths, listed with their hashes; a repo that
    /// takes packages finds its lists' files only in its copy and them, and
    /// its binaries only in them; two packages holding one path are refused.
    #[test]
    fn a_package_is_published_and_taken() {
        let scratch = std::env::temp_dir().join(format!("alruna-package-{}", std::process::id()));
        let target = scratch.join("target");
        for (path, contents) in [
            ("target/aarch64-metta-none-eabi/release/mailbox", "elf"),
            (
                "target/aarch64-metta-none-hardfloat/release/compositor",
                "fp elf",
            ),
            ("bsp/kernel/kickstart/platform.compdl", "driver"),
        ] {
            fs::create_dir_all(scratch.join(path).parent().unwrap()).unwrap();
            fs::write(scratch.join(path), contents).unwrap();
        }
        let bsp = repo(r#"repo bsp { publish "kernel/kickstart/platform.compdl" }"#);
        let hard_float = HardFloat {
            packages: Vec::new(),
            binaries: vec!["compositor".to_owned()],
        };
        let binaries = ["mailbox".to_owned(), "compositor".to_owned()];
        let published = package_directory(&target, "bsp");
        let tree = Version {
            commit: "c0ffee".to_owned(),
            dirty: true,
        };
        let built_with = BuiltWith {
            toolchain: Some("rustc 1.0".to_owned()),
            settings: "5e77".to_owned(),
            versions: vec![("repo".to_owned(), "bsp".to_owned(), tree.clone())],
        };
        let publish = |repo: &Repo, binaries: &[String]| {
            publish_package(
                repo,
                binaries,
                &built_with,
                Output {
                    target_dir: &target,
                    cfgs: "",
                    cargo_profile: "release",
                },
                &hard_float,
                (&scratch.join("bsp"), &published),
            )
        };
        publish(&bsp, &binaries).unwrap();
        assert_eq!(
            fs::read_to_string(published.join("aarch64-metta-none-hardfloat/release/compositor"))
                .unwrap(),
            "fp elf"
        );
        let listing = fs::read_to_string(published.join("package.kdl")).unwrap();
        let entries: Vec<(String, String)> = document(&listing)
            .unwrap()
            .nodes()
            .iter()
            .map(|node| {
                (
                    node.name().value().to_owned(),
                    arguments(node).unwrap().remove(0),
                )
            })
            .collect();
        assert_eq!(
            entries,
            [
                ("toolchain", "rustc 1.0"),
                ("settings", "5e77"),
                ("repo", "bsp"),
                ("binary", "aarch64-metta-none-eabi/release/mailbox"),
                ("binary", "aarch64-metta-none-hardfloat/release/compositor"),
                ("file", "kernel/kickstart/platform.compdl"),
            ]
            .map(|(kind, path)| (kind.to_owned(), path.to_owned()))
        );
        assert!(listing.contains(&format!("hash=\"{}\"", sha256(b"elf"))));
        // FIPS 180-2's test vector.
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        // A binary that was not built, or a published path the copy lacks.
        publish(&bsp, &["gone".to_owned()]).unwrap_err();
        publish(&repo(r#"repo bsp { publish "missing.compdl" }"#), &[]).unwrap_err();
        publish(&bsp, &binaries).unwrap();

        // The roles lists an image made of packages binds are found in them, as
        // in the repos' copies.
        assert_eq!(
            carried_roles(
                &["kernel/kickstart/platform.compdl".to_owned()],
                std::slice::from_ref(&published)
            )
            .unwrap(),
            [published.join("kernel/kickstart/platform.compdl")]
        );

        let image = repo(r#"repo image { takes "bsp" }"#);
        let own = Version {
            commit: "c0ffee".to_owned(),
            dirty: false,
        };
        let locked = lock(&image, &own, &target).unwrap();
        let listing_hash = sha256(listing.as_bytes());
        for line in [
            "repo image commit=c0ffee dirty=#false",
            "repo bsp commit=c0ffee dirty=#true",
            r#"toolchain "rustc 1.0""#,
        ] {
            assert!(locked.contains(line), "{line} in {locked}");
        }
        assert!(
            locked.contains(&format!(
                "package bsp listing={listing_hash} settings=\"5e77\""
            )) || locked.contains(&format!(
                "package bsp listing=\"{listing_hash}\" settings=\"5e77\""
            )),
            "{locked}"
        );
        let place = take(
            Place {
                root: scratch.join("nucleus"),
                search: vec![scratch.join("nucleus")],
                config: Vec::new(),
                lists: vec![scratch.join("nucleus")],
                artifacts: Vec::new(),
            },
            &image,
            &scratch,
            &target,
        );
        assert_eq!(place.lists, [scratch.join("image"), published.clone()]);
        assert_eq!(place.artifacts, [published.join("aarch64-metta-none-eabi")]);
        assert_eq!(place.search, [scratch.join("nucleus")]);

        // A package that is not published; two that hold one binary, or were
        // built with another toolchain or against another version of a repo.
        let both = repo(r#"repo image { takes "bsp" "gui" }"#);
        lock(&both, &own, &target).unwrap_err();
        fs::create_dir_all(package_directory(&target, "gui")).unwrap();
        for (gui, refusal) in [
            (listing.as_str(), "both hold"),
            (r#"toolchain "rustc 2.0""#, "built with"),
            ("repo bsp commit=beef", "built against"),
        ] {
            fs::write(package_directory(&target, "gui").join("package.kdl"), gui).unwrap();
            let refused = lock(&both, &own, &target).unwrap_err();
            assert!(refused.to_string().contains(refusal), "{refused}");
        }
        fs::write(
            package_directory(&target, "gui").join("package.kdl"),
            r#"toolchain "rustc 1.0"; repo bsp commit=c0ffee dirty=#true; repo gui commit=c0ffee"#,
        )
        .unwrap();
        lock(&both, &own, &target).unwrap();
        fs::remove_dir_all(&scratch).unwrap();
    }

    /// A build's settings are described without where the check and the tree
    /// are, with the variables in a fixed order.
    #[test]
    fn a_builds_settings_do_not_depend_on_where_it_runs() {
        let describe = |directory: &str, root: &str| {
            let mut command = std::process::Command::new("cargo");
            command
                .current_dir(format!("{directory}/drivers"))
                .args(["build", &format!("--target={root}/targets/x.json")])
                .env("RUSTFLAGS", "-C cpu")
                .env("CARGO_TARGET_DIR", format!("{directory}/target"));
            described(
                &command,
                &[
                    (Path::new(directory), "<virtual>"),
                    (Path::new(root), "<tree>"),
                ],
            )
        };
        assert_eq!(
            describe("/tmp/v", "/home/a/tree"),
            "cargo build --target=<tree>/targets/x.json <virtual>/drivers \
             CARGO_TARGET_DIR=<virtual>/target RUSTFLAGS=-C cpu"
        );
        assert_eq!(
            describe("/tmp/v", "/home/a/tree"),
            describe("/w", "/src/tree")
        );
    }

    /// An image's configuration is named as the Justfile names it, its cfgs
    /// come in one order whatever order the variants are named in, and an
    /// unknown variant is refused.
    #[test]
    fn a_configuration_is_named_by_its_variants_and_profile() {
        let configured = |variants: &str, cargo_profile: &str| {
            configuration("rpi3+rpi4", variants, cargo_profile).unwrap()
        };
        assert_eq!(
            configured("", "release"),
            ("rpi3+rpi4".into(), String::new())
        );
        assert_eq!(
            configured("qemu,test_image", "release"),
            (
                "rpi3+rpi4-qemu+test_image".into(),
                "--cfg qemu --cfg test_image".into()
            )
        );
        assert_eq!(
            configured("qemu,debug_kernel", "dev"),
            (
                "rpi3+rpi4-qemu+debug_kernel-debug".into(),
                "--cfg debug_kernel --cfg qemu".into()
            )
        );
        configuration("rpi3", "noserial", "release").unwrap_err();
    }

    /// A repo takes only the packages of repos listed before it.
    #[test]
    fn a_package_is_taken_only_from_an_earlier_repo() {
        let scratch = std::env::temp_dir().join(format!("alruna-takes-{}", std::process::id()));
        fs::create_dir_all(&scratch).unwrap();
        fs::write(scratch.join("low.compdl"), "repo low").unwrap();
        fs::write(scratch.join("high.compdl"), "repo high { takes low }").unwrap();
        for (list, accepted) in [("low high", true), ("high low", false)] {
            let sources: Vec<String> = list
                .split(' ')
                .map(|name| format!(r#"source {name} rel="{name}.compdl""#))
                .collect();
            fs::write(scratch.join("split.compdl"), sources.join("\n")).unwrap();
            assert_eq!(
                read(&scratch, &scratch.join("split.compdl")).is_ok(),
                accepted,
                "{list}"
            );
        }
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_repo_reaches_what_it_depends_on_and_theirs() {
        let repos = three();
        assert_eq!(closure(&repos, 0), [0]);
        assert_eq!(closure(&repos, 2), [2, 1, 0]);
    }

    #[test]
    fn every_package_is_in_exactly_one_repo() {
        let mut repos = three();
        let packages = [
            package("a", "libs/a", &[]),
            package("b", "libs/b", &[]),
            package("t", "tools/t", &[]),
            package("c", "apps/c", &[]),
        ];
        assert!(check_coverage(&repos, &packages).is_empty());
        let listed_twice = repos[0].crates[0].clone();
        repos[2].crates.push(listed_twice);
        repos[2].crates[0].path = "apps/gone".into();
        let mut extra = packages.to_vec();
        extra.push(package("lost", "libs/lost", &[]));
        assert_eq!(
            check_coverage(&repos, &extra),
            [
                "high: apps/gone is not a package",
                "libs/a is listed by both low and high",
                "apps/c (c) is in no repo",
                "libs/lost (lost) is in no repo"
            ]
        );
    }

    #[test]
    fn dependencies_stay_in_the_graph() {
        let repos = three();
        let packages = [
            package("a", "libs/a", &[("libs/b", "dev")]),
            package("b", "libs/b", &[("libs/a", "normal")]),
            package(
                "c",
                "apps/c",
                &[("libs/a", "normal"), ("vendor/x", "build")],
            ),
        ];
        assert_eq!(
            check_graph(&repos, &packages),
            [
                "low: libs/a -> libs/b (dev) is in mid, which low does not depend on",
                "high: apps/c -> vendor/x (build) is in no repo"
            ]
        );
    }

    #[test]
    fn cargo_metadata_gives_directories_relative_to_the_tree() {
        let json = r#"{"packages": [{"name": "b", "manifest_path": "/t/libs/b/Cargo.toml",
            "dependencies": [{"name": "a", "path": "/t/libs/a", "kind": "dev"},
                             {"name": "serde", "kind": null}]}]}"#;
        assert_eq!(
            parse_packages(json, Path::new("/t")).unwrap(),
            [package("b", "libs/b", &[("libs/a", "dev")])]
        );
    }

    #[test]
    fn the_root_manifest_holds_what_the_repo_may_use() {
        let tree: DocumentMut = r#"
            [workspace]
            members = ["libs/a", "libs/b", "apps/c"]
            resolver = "3"

            [workspace.package]
            edition = "2024"

            [workspace.dependencies]
            a = { path = "libs/a", package = "lib-a" }
            b = { path = "libs/b" }
            c = { path = "apps/c" }
            serde = { version = "1" }

            [workspace.lints.clippy]
            absolute_paths = "deny"

            [profile.release]
            lto = true
        "#
        .parse()
        .unwrap();
        let manifest: DocumentMut = root_manifest(&tree, &three(), 1).unwrap().parse().unwrap();
        let workspace = &manifest["workspace"];
        assert_eq!(workspace["resolver"].as_str(), Some("3"));
        let members: Vec<_> = workspace["members"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|member| member.as_str())
            .collect();
        assert_eq!(members, ["libs/b", "tools/t"]);
        assert_eq!(workspace["package"]["edition"].as_str(), Some("2024"));
        let dependencies = &workspace["dependencies"];
        assert_eq!(dependencies["a"]["path"].as_str(), Some("../low/libs/a"));
        assert_eq!(dependencies["a"]["package"].as_str(), Some("lib-a"));
        assert_eq!(dependencies["b"]["path"].as_str(), Some("libs/b"));
        // Not mid's to use (the graph check says so), but there for cargo to read.
        assert_eq!(dependencies["c"]["path"].as_str(), Some("../high/apps/c"));
        assert_eq!(dependencies["serde"]["version"].as_str(), Some("1"));
        assert_eq!(
            workspace["lints"]["clippy"]["absolute_paths"].as_str(),
            Some("deny")
        );
        assert_eq!(manifest["profile"]["release"]["lto"].as_bool(), Some(true));
    }

    /// Image lists find the files of the sources a repo builds in, once each;
    /// a source the list lacks is refused.
    #[test]
    fn a_repo_lists_the_checkouts_of_the_sources_it_builds_in() {
        let sources = crate::sources::Sources::parse(
            r#"tree git="t"
            source "doom" path="userspace/wood" git="g" ref="main""#,
        )
        .unwrap();
        let builds = repo(
            r#"repo tests {
                build "user" "driver"
                build "user" "wood" source="doom"
                build "user" "tools" source="doom"
            }"#,
        );
        assert_eq!(
            used_checkouts(&builds, &sources, Path::new("/tree")).unwrap(),
            [Path::new("/tree/userspace/wood")]
        );
        assert!(
            used_checkouts(&repo("repo a"), &sources, Path::new("/tree"))
                .unwrap()
                .is_empty()
        );
        let unknown = repo(r#"repo a { build "user" "x" source="other" }"#);
        used_checkouts(&unknown, &sources, Path::new("/tree")).unwrap_err();
    }

    /// What a source built for a repo is patched onto: only the crates of the
    /// repo's closure, at their copies.
    #[test]
    fn a_source_reaches_only_the_crates_of_the_closure() {
        let tree: DocumentMut = r#"
            [workspace.dependencies]
            a = { path = "libs/a", package = "lib-a" }
            b = { path = "libs/b" }
            c = { path = "apps/c" }
            serde = { version = "1" }
        "#
        .parse()
        .unwrap();
        let reachable = reachable_crates(&tree, &three(), 1).unwrap();
        let dependencies = reachable["workspace"]["dependencies"].as_table().unwrap();
        let names: Vec<_> = dependencies.iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(dependencies["a"]["path"].as_str(), Some("low/libs/a"));
        assert_eq!(dependencies["a"]["package"].as_str(), Some("lib-a"));
        assert_eq!(dependencies["b"]["path"].as_str(), Some("mid/libs/b"));
    }

    /// A crate inside another comes with it, once; a symbolic link stays a
    /// link to the same relative path.
    #[test]
    fn a_nested_crate_and_its_links_are_copied_once() {
        let scratch = std::env::temp_dir().join(format!("alruna-copy-{}", std::process::id()));
        let tree = scratch.join("tree");
        let crates = ["synth", "synth/fp"];
        for krate in crates {
            fs::create_dir_all(tree.join(krate).join("src")).unwrap();
            fs::write(
                tree.join(krate).join("Cargo.toml"),
                format!("[package]\nname = \"{}\"\n", krate.replace('/', "-")),
            )
            .unwrap();
        }
        fs::write(tree.join("synth/imports.if"), "").unwrap();
        std::os::unix::fs::symlink("../imports.if", tree.join("synth/fp/imports.if")).unwrap();
        fs::write(
            tree.join("Cargo.toml"),
            "[workspace]\nmembers = [\"synth\", \"synth/fp\"]\n",
        )
        .unwrap();
        for file in ["Cargo.lock", "rust-toolchain.toml", "clippy.toml"] {
            fs::write(tree.join(file), "").unwrap();
        }
        let repos = [repo(r#"repo "music" { crate "synth"; crate "synth/fp" }"#)];
        let virtual_directory = scratch.join("virtual");
        materialize(&repos, 0, &tree, &virtual_directory).unwrap();
        let link = virtual_directory.join("music/synth/fp/imports.if");
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("../imports.if"));
        assert!(link.is_file(), "the link resolves inside the copy");
        fs::remove_dir_all(&scratch).unwrap();
    }

    /// A roles list is found in the one repo that carries it, whichever repo
    /// builds; none, or two, is refused.
    #[test]
    fn the_bsp_roles_are_in_the_repo_that_carries_them() {
        let scratch = std::env::temp_dir().join(format!("alruna-roles-{}", std::process::id()));
        let repos: Vec<_> = three()
            .iter()
            .map(|repo| scratch.join(&repo.name))
            .collect();
        for (repo, list) in [
            ("mid", "roles.compdl"),
            ("low", "both.compdl"),
            ("high", "both.compdl"),
        ] {
            fs::create_dir_all(scratch.join(repo)).unwrap();
            fs::write(scratch.join(repo).join(list), "").unwrap();
        }
        assert_eq!(
            carried_roles(&["roles.compdl".to_owned()], &repos).unwrap(),
            [scratch.join("mid/roles.compdl")]
        );
        assert!(carried_roles(&[], &repos).unwrap().is_empty());
        for wrong in ["none.compdl", "both.compdl"] {
            carried_roles(&[wrong.to_owned()], &repos).unwrap_err();
        }
        fs::remove_dir_all(&scratch).unwrap();
    }
}
