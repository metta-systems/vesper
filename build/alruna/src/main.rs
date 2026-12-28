//! alruna: Vesper's build tool (Ölrún, the valkyrie of magical arts).
//!
//! It resolves the build settings of a crate, from a BSP config (the baseline
//! of the boards) and the profiles config (how each kind of crate is built),
//! and runs cargo with them.
//!
//! ```text
//! alruna --bsp build/bsp/raspberry-pi.kdl --profiles build/profiles.kdl \
//!     build --boards rpi3+rpi4 --profile user --target-dir target/rpi3+rpi4 sdhci
//! ```
//!
//! A crate that needs hard float says so in its `Cargo.toml` (see
//! [`components`]): `build` builds it with its profile's `hard-float`
//! profile, and every build learns the hard-float binaries in
//! `VESPER_FP_COMPONENTS`, for image-build.
//!
//! `virtual` builds and tests every future repo of the split as a workspace of
//! its own, from copies of its crates (see [`repos`]).
//!
//! `build --source` and `run --source` work in a repo built outside this tree,
//! checked out at its ref and patched onto this tree's crates (see
//! [`sources`]).

mod components;
mod config;
mod repos;
mod sources;
mod store;

use {
    anyhow::{Context, Result, bail},
    components::HardFloat,
    config::{Bsp, Profile, Profiles},
    std::{
        env,
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        process::{Command, ExitCode},
    },
};

/// Build Vesper crates.
#[derive(argh::FromArgs)]
struct Arguments {
    /// the KDL config of the boards
    #[argh(option)]
    bsp: PathBuf,
    /// the KDL config of the build profiles
    #[argh(option)]
    profiles: PathBuf,
    /// the image list the kickstart binary bundles after its boot set (in a
    /// virtual check, each repo's `image` instead)
    #[argh(option)]
    image: Option<PathBuf>,
    /// the list of repos built outside this tree (default: sources.compdl)
    #[argh(option, default = "PathBuf::from(sources::LIST)")]
    sources: PathBuf,
    #[argh(subcommand)]
    action: Action,
}

#[derive(argh::FromArgs)]
#[argh(subcommand)]
enum Action {
    Assemble(Assemble),
    Build(Build),
    BuildImage(BuildImage),
    PruneStore(PruneStore),
    Run(Run),
    HardFloat(HardFloatList),
    Virtual(Virtual),
}

/// Build and test every repo of a split list as a workspace of its own, from
/// copies of its crates; report everything that fails.
#[derive(argh::FromArgs)]
#[argh(subcommand, name = "virtual")]
struct Virtual {
    /// the boards, joined by +
    #[argh(option)]
    boards: String,
    /// where the workspaces are made (default: the temporary directory's
    /// `vesper-virtual`)
    #[argh(option)]
    dir: Option<PathBuf>,
    /// keep the build output for the next run
    #[argh(switch)]
    keep: bool,
    /// only check that every crate is in one repo and the dependencies follow
    /// the repos' graph
    #[argh(switch)]
    graph_only: bool,
    /// remove the workspaces and their build output, and do nothing else
    #[argh(switch)]
    clean: bool,
    /// the list of sources (default: virtual/split.compdl)
    #[argh(option, default = "PathBuf::from(\"virtual/split.compdl\")")]
    list: PathBuf,
    /// the repos to build and test (default: all)
    #[argh(positional, greedy)]
    repos: Vec<String>,
}

/// Where cargo runs, where a profile's target spec and linker script are
/// found, and where image lists find their files and binaries.
#[derive(Clone)]
struct Place {
    /// The directory cargo runs in
    root: PathBuf,
    /// The directories the files are looked for in, in order
    search: Vec<PathBuf>,
    /// The `--config` settings cargo runs with here
    config: Vec<String>,
    /// The directories image lists' paths are looked for in, in order
    lists: Vec<PathBuf>,
    /// The `<target-dir>/<triple>` directories image lists' binaries are found
    /// in (`VESPER_ARTIFACT_DIR`); none: the build's own
    artifacts: Vec<PathBuf>,
}

impl Place {
    /// The directory alruna runs in, the files at the paths the profiles give;
    /// image lists find their files in it, then in the checkout of every source
    /// of the list at `sources`.
    fn here(sources: &Path) -> Result<Self> {
        let root = env::current_dir()?;
        Ok(Self {
            lists: [root.clone()]
                .into_iter()
                .chain(sources::checkouts(&root, sources)?)
                .collect(),
            root,
            search: vec![PathBuf::new()],
            config: Vec::new(),
            artifacts: Vec::new(),
        })
    }

    /// Where a build runs: in the source named `source` of the list at
    /// `sources` (see [`sources::place`]), else here.
    fn of(source: Option<&str>, sources: &Path) -> Result<Self> {
        source.map_or_else(
            || Self::here(sources),
            |name| sources::place(&env::current_dir()?, sources, name),
        )
    }

    /// Where `file` is: under the first directory that has it, else under the
    /// first directory (for the tool that opens it to report).
    fn find(&self, file: &str) -> PathBuf {
        self.search
            .iter()
            .map(|directory| directory.join(file))
            .find(|path| self.root.join(path).exists())
            .unwrap_or_else(|| {
                self.search
                    .first()
                    .map_or_else(PathBuf::new, Clone::clone)
                    .join(file)
            })
    }

    /// The absolute path of `profile`'s target spec.
    fn target(&self, profile: &Profile) -> PathBuf {
        self.root.join(self.find(&profile.target))
    }

    /// The include directories of Meddle's build scripts, as the path list of
    /// `VESPER_INTERFACES`: each of `directories` in every search directory that
    /// has it.
    fn interfaces(&self, directories: &[String]) -> Result<OsString> {
        let found = directories.iter().flat_map(|directory| {
            self.search
                .iter()
                .map(move |search| self.root.join(search).join(directory))
                .filter(|path| path.is_dir())
        });
        Ok(env::join_paths(found)?)
    }

    /// The directories image lists' paths are looked for in, as the path list
    /// of `VESPER_LIST_DIRECTORIES`.
    fn list_directories(&self) -> Result<OsString> {
        Ok(env::join_paths(&self.lists)?)
    }
}

/// Print the hard-float binaries, or packages, of the workspace, separated by
/// spaces.
#[derive(argh::FromArgs)]
#[argh(subcommand, name = "hard-float")]
struct HardFloatList {
    /// the packages built hard-float as a whole, not the binaries
    #[argh(switch)]
    packages: bool,
}

/// Build the kickstart binary with the image list `--image`, from the packages
/// a lock names: fetched from the store, each checked against the lock and its
/// own listing. The image list's paths are found in this tree and the packages,
/// its binaries and the roles lists only in the packages.
#[derive(argh::FromArgs)]
#[argh(subcommand, name = "assemble")]
struct Assemble {
    /// the record of what was built (`vesper-output.lock`)
    #[argh(option)]
    lock: PathBuf,
    /// the package store (default: target/package-store)
    #[argh(option, default = "PathBuf::from(store::DEFAULT)")]
    store: PathBuf,
    /// the boards, joined by +
    #[argh(option)]
    boards: String,
    /// the directory cargo builds in; the packages are fetched into its
    /// `fetched`
    #[argh(option)]
    target_dir: PathBuf,
    /// more rustflags, after the resolved ones (`--cfg qemu` for a QEMU image)
    #[argh(option, default = "String::new()")]
    rustflags: String,
}

/// Build an image from this tree's directories, for hardware or with build
/// variants: every repo it is made of in the tree's workspace, each cut into
/// its package; then the image from those packages, the record of what was
/// built (`target/<config>/vesper-output.lock`), and the image again from that
/// record, which must be the same.
#[derive(argh::FromArgs)]
#[argh(subcommand, name = "build-image")]
struct BuildImage {
    /// the boards, joined by +
    #[argh(option)]
    boards: String,
    /// the build variants, joined by commas: `qemu`, `debug_kernel`, `test_image`,
    /// each `--cfg <variant>` for every crate; none builds for hardware. The
    /// image builds into target/<boards>[-<variant>+…][-debug]
    #[argh(option, default = "String::new()")]
    variants: String,
    /// the cargo profile (default: release)
    #[argh(option, default = "String::from(\"release\")")]
    cargo_profile: String,
    /// more rustflags for every crate, after the variants' cfgs
    #[argh(option, default = "String::new()")]
    rustflags: String,
    /// the repo whose image it is (default: vesper)
    #[argh(option, default = "String::from(\"vesper\")")]
    repo: String,
    /// the list of repos (default: virtual/split.compdl)
    #[argh(option, default = "PathBuf::from(\"virtual/split.compdl\")")]
    list: PathBuf,
    /// the package store the packages go to (default: target/package-store)
    #[argh(option, default = "PathBuf::from(store::DEFAULT)")]
    store: PathBuf,
}

/// Delete the packages of the store that no build's record of what was built
/// (`target/<config>/vesper-output.lock`) names.
#[derive(argh::FromArgs)]
#[argh(subcommand, name = "prune-store")]
struct PruneStore {
    /// the package store (default: target/package-store)
    #[argh(option, default = "PathBuf::from(store::DEFAULT)")]
    store: PathBuf,
}

/// Build crates with a profile for a board set.
#[derive(argh::FromArgs)]
#[argh(subcommand, name = "build")]
struct Build {
    /// the boards, joined by +
    #[argh(option)]
    boards: String,
    /// the build profile
    #[argh(option)]
    profile: String,
    /// the directory cargo builds in
    #[argh(option)]
    target_dir: PathBuf,
    /// the cargo profile (default: release)
    #[argh(option, default = "String::from(\"release\")")]
    cargo_profile: String,
    /// the crates' features, joined by commas
    #[argh(option, default = "String::new()")]
    features: String,
    /// more rustflags, after the resolved ones
    #[argh(option, default = "String::new()")]
    rustflags: String,
    /// the repo of the source list the crates are in (default: this tree)
    #[argh(option)]
    source: Option<String>,
    /// the crates
    #[argh(positional)]
    crates: Vec<String>,
}

/// Run a command with the tree's shape (the interface directories) and, with a
/// profile, the resolved RUSTFLAGS; its target is its own affair. Without a
/// profile it is a host build: no RUSTFLAGS, no target.
#[derive(argh::FromArgs)]
#[argh(subcommand, name = "run")]
struct Run {
    /// the boards, joined by + (needed with a profile)
    #[argh(option, default = "String::new()")]
    boards: String,
    /// the build profile
    #[argh(option)]
    profile: Option<String>,
    /// more rustflags, after the resolved ones
    #[argh(option, default = "String::new()")]
    rustflags: String,
    /// run in this repo of the source list (default: this tree); cargo gets
    /// its settings
    #[argh(option)]
    source: Option<String>,
    /// the program
    #[argh(positional)]
    program: String,
    /// its arguments
    #[argh(positional, greedy)]
    arguments: Vec<String>,
}

/// The RUSTFLAGS of `profile` over `baseline`, then `extra`; the linker script
/// is found from `place`.
fn rustflags(
    profiles: &Profiles,
    baseline: &str,
    profile: &Profile,
    place: &Place,
    extra: &str,
) -> String {
    let script = profile
        .linker_script
        .as_deref()
        .map(|script| format!("-C link-arg=--script={}", place.find(script).display()));
    [profiles.rustflags.clone(), baseline.to_owned()]
        .into_iter()
        .chain(script)
        .chain(profile.rustflags.iter().cloned())
        .chain([extra.trim().to_owned()])
        .filter(|flags| !flags.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The cargo arguments of `build` of `crates` with `profile`, whose target spec
/// is at `target`.
fn build_arguments(
    profiles: &Profiles,
    profile: &Profile,
    build: &Build,
    crates: &[String],
    target: &Path,
) -> Vec<String> {
    let mut arguments = vec![
        "build".to_owned(),
        "-Zjson-target-spec".to_owned(),
        format!("--target={}", target.display()),
        format!("-Zbuild-std={}", profiles.build_std),
        format!("-Zbuild-std-features={}", profiles.build_std_features),
        format!("--profile={}", build.cargo_profile),
    ];
    if !build.features.is_empty() {
        arguments.push(format!("--features={}", build.features));
    }
    for setting in &profile.cargo_config {
        arguments.extend(["--config".to_owned(), setting.clone()]);
    }
    for package in crates {
        arguments.extend(["-p".to_owned(), package.clone()]);
    }
    arguments
}

/// `crates` split into those to build with `profile` and those to build with
/// its hard-float profile: the packages `hard_float` names, when it has one.
fn split_hard_float(
    crates: &[String],
    profile: &Profile,
    hard_float: &HardFloat,
) -> (Vec<String>, Vec<String>) {
    if profile.hard_float.is_none() {
        return (crates.to_vec(), Vec::new());
    }
    let (marked, plain) = crates
        .iter()
        .cloned()
        .partition(|package| hard_float.packages.contains(package));
    (plain, marked)
}

/// The target record of a build (`VESPER_TARGET`, which the userspace runtime
/// puts in `.vesper_target`): `arch` and `features` from `cfg`, rustc's
/// `--print cfg` output, then `cpu` and `target-feature` from `flags`, for
/// display.
fn target_record(cfg: &str, flags: &str) -> String {
    let (arch, features) = arch_and_features(cfg);

    // A codegen option is `-C name=value` or `-Cname=value`.
    let mut cpu = String::new();
    let mut target_features = Vec::new();
    let mut words = flags.split_whitespace();
    while let Some(word) = words.next() {
        let option = match word.strip_prefix("-C") {
            Some("") => words.next().unwrap_or_default(),
            Some(option) => option,
            None => continue,
        };
        if let Some(name) = option.strip_prefix("target-cpu=") {
            name.clone_into(&mut cpu);
        } else if let Some(list) = option.strip_prefix("target-feature=") {
            target_features.push(list);
        }
    }
    format!(
        "arch={arch}\nfeatures={}\ncpu={cpu}\ntarget-feature={}\n",
        features.join(","),
        target_features.join(",")
    )
}

/// The `target_arch` and the sorted `target_feature`s of `cfg`, rustc's
/// `--print cfg` output.
fn arch_and_features(cfg: &str) -> (String, Vec<String>) {
    let value = |line: &str, key: &str| {
        line.strip_prefix(key)?
            .strip_prefix("=\"")?
            .strip_suffix('"')
            .map(str::to_owned)
    };
    let arch = cfg
        .lines()
        .find_map(|line| value(line, "target_arch"))
        .unwrap_or_default();
    let mut features: Vec<String> = cfg
        .lines()
        .filter_map(|line| value(line, "target_feature"))
        .collect();
    features.sort();
    (arch, features)
}

/// What an image accepts of its components (`VESPER_ACCEPTED_TARGET`, which
/// image-build checks every component's record against): the architecture
/// and the union of the features of `cfgs`, one per board of the set and
/// target spec of the profiles.
///
/// # Errors
///
/// When the cfgs name different architectures.
fn accepted_target(cfgs: &[String]) -> Result<String> {
    let mut arch = None;
    let mut union: Vec<String> = Vec::new();
    for cfg in cfgs {
        let (this_arch, features) = arch_and_features(cfg);
        match &arch {
            None => arch = Some(this_arch),
            Some(known) if *known != this_arch => {
                bail!("the boards' targets name two architectures, {known} and {this_arch}")
            }
            Some(_) => {}
        }
        for feature in features {
            if !union.contains(&feature) {
                union.push(feature);
            }
        }
    }
    union.sort();
    Ok(format!(
        "arch={}\nfeatures={}\n",
        arch.unwrap_or_default(),
        union.join(",")
    ))
}

/// rustc's `--print cfg` for `target` with `flags`.
fn rustc_cfg(target: &Path, flags: &str) -> Result<String> {
    let output = Command::new("rustc")
        .args(["-Zunstable-options", "--print", "cfg", "--target"])
        .arg(target)
        .args(flags.split_whitespace())
        .output()
        .context("running rustc --print cfg")?;
    if !output.status.success() {
        bail!(
            "rustc --print cfg failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// The target record of a build for `target` with `flags`, from rustc.
fn resolve_target(target: &Path, flags: &str) -> Result<String> {
    Ok(target_record(&rustc_cfg(target, flags)?, flags))
}

/// What an image for `board_set` accepts of its components, from rustc: each
/// board's baseline on every target spec of the profiles.
fn resolve_accepted(
    bsp: &Bsp,
    profiles: &Profiles,
    board_set: &str,
    place: &Place,
) -> Result<String> {
    let mut cfgs = Vec::new();
    for baseline in bsp.baselines(board_set)? {
        for target in profiles.targets() {
            let flags = format!("{} {baseline}", profiles.rustflags);
            cfgs.push(rustc_cfg(&place.root.join(place.find(target)), &flags)?);
        }
    }
    accepted_target(&cfgs)
}

/// Run `command`; whether it succeeded.
fn execute(mut command: Command) -> Result<bool> {
    let status = command
        .status()
        .with_context(|| format!("running {}", command.get_program().display()))?;
    Ok(status.success())
}

/// What the builds of one run share.
struct Settings<'a> {
    bsp: &'a Bsp,
    profiles: &'a Profiles,
    hard_float: &'a HardFloat,
    /// Where the BSP's roles lists are
    roles: &'a [PathBuf],
    /// Where the image list Kickstart bundles is, if any
    image: Option<&'a Path>,
    /// The boards, joined by `+`
    boards: &'a str,
    /// Print each build's settings
    verbose: bool,
}

impl Settings<'_> {
    /// The RUSTFLAGS of `profile` and `extra`, its linker script found from
    /// `place`.
    fn flags(&self, profile: &Profile, extra: &str, place: &Place) -> Result<String> {
        Ok(rustflags(
            self.profiles,
            self.bsp.baseline(self.boards)?,
            profile,
            place,
            extra,
        ))
    }

    /// `command` with `flags` as its RUSTFLAGS, the target record of
    /// `profile`, what an image accepts and the hard-float binaries.
    fn apply(
        &self,
        mut command: Command,
        profile: &Profile,
        flags: String,
        place: &Place,
    ) -> Result<Command> {
        command
            .env(
                "VESPER_TARGET",
                resolve_target(&place.target(profile), &flags)?,
            )
            .env(
                "VESPER_ACCEPTED_TARGET",
                resolve_accepted(self.bsp, self.profiles, self.boards, place)?,
            )
            .env("VESPER_FP_COMPONENTS", self.hard_float.binaries.join(" "))
            .env("RUSTFLAGS", flags);
        self.shape(command, place)
    }

    /// `command` with what any build needs to know of the tree's shape and the
    /// BSP: the include directories of Meddle's build scripts, the core limit
    /// that sizes the nucleus's and Kickstart's per-core tables
    /// (`libcpu::smp::MAX_CPUS`, SMP-40), the roles lists every image binds,
    /// the directories image lists' paths are found in and the image list
    /// Kickstart bundles (without one, its build fails).
    fn shape(&self, mut command: Command, place: &Place) -> Result<Command> {
        // libmeddle::build::INCLUDE_VARIABLE
        command
            .env(
                "VESPER_INTERFACES",
                place.interfaces(&self.profiles.interfaces)?,
            )
            .env("VESPER_MAX_CPUS", self.bsp.max_cpus().to_string())
            // vesper_image_build::ROLES_VARIABLE
            .env("VESPER_ROLES", env::join_paths(self.roles)?)
            // vesper_image_build::LIST_DIRECTORIES_VARIABLE
            .env("VESPER_LIST_DIRECTORIES", place.list_directories()?);
        if !place.artifacts.is_empty() {
            // vesper_image_build::ARTIFACT_DIR_VARIABLE
            command.env("VESPER_ARTIFACT_DIR", env::join_paths(&place.artifacts)?);
        }
        // vesper_image_build::IMAGE_VARIABLE
        match self.image {
            Some(image) => command.env("VESPER_IMAGE", image),
            None => command.env_remove("VESPER_IMAGE"),
        };
        Ok(command)
    }

    /// The cargo command of `build` of `crates` with the profile named
    /// `profile_name`, run in `place`.
    fn cargo_build(
        &self,
        profile_name: &str,
        build: &Build,
        crates: &[String],
        place: &Place,
    ) -> Result<Command> {
        let profile = self.profiles.profile(profile_name)?;
        let flags = self.flags(profile, &build.rustflags, place)?;
        let target = place.target(profile);
        if self.verbose {
            eprintln!(
                "📕 alruna: {} ({profile_name}, {}): {} {flags}",
                crates.join(" "),
                self.boards,
                profile.target,
            );
        }
        let mut command = Command::new("cargo");
        command
            .current_dir(&place.root)
            .args(build_arguments(
                self.profiles,
                profile,
                build,
                crates,
                &target,
            ))
            .env("CARGO_TARGET_DIR", &build.target_dir);
        for setting in &place.config {
            command.args(["--config", setting]);
        }
        self.apply(command, profile, flags, place)
    }

    /// The cargo commands of `build`: its crates with its profile, then those
    /// that need hard float with the profile's hard-float profile.
    fn cargo_builds(&self, build: &Build, place: &Place) -> Result<Vec<Command>> {
        let profile = self.profiles.profile(&build.profile)?;
        let (plain, marked) = split_hard_float(&build.crates, profile, self.hard_float);
        let mut commands = Vec::new();
        for (profile_name, crates) in [
            (Some(build.profile.as_str()), plain),
            (profile.hard_float.as_deref(), marked),
        ] {
            if let Some(profile_name) = profile_name
                && !crates.is_empty()
            {
                commands.push(self.cargo_build(profile_name, build, &crates, place)?);
            }
        }
        Ok(commands)
    }
}

/// Where the roles lists of `bsp` are in `root`, the repo that carries it.
///
/// # Errors
///
/// A list `root` does not have.
fn bsp_roles(bsp: &Bsp, root: &Path) -> Result<Vec<PathBuf>> {
    bsp.roles()
        .iter()
        .map(|list| {
            let path = root.join(list);
            if !path.is_file() {
                bail!("the BSP's roles list {list} is not in {}", root.display());
            }
            Ok(path)
        })
        .collect()
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn main() -> Result<ExitCode> {
    let arguments: Arguments = argh::from_env();
    let bsp = Bsp::parse(&read(&arguments.bsp)?)
        .with_context(|| format!("in {}", arguments.bsp.display()))?;
    let profiles = Profiles::parse(&read(&arguments.profiles)?)
        .with_context(|| format!("in {}", arguments.profiles.display()))?;

    let root = env::current_dir()?;
    let hard_float = HardFloat::read(&root)?;
    let roles = bsp_roles(&bsp, &root)?;
    let image = arguments
        .image
        .map(|list| {
            let path = root.join(&list);
            if !path.is_file() {
                bail!("the image list {} is not a file", path.display());
            }
            Ok(path)
        })
        .transpose()?;
    let settings = |boards, verbose| Settings {
        bsp: &bsp,
        profiles: &profiles,
        hard_float: &hard_float,
        roles: &roles,
        image: image.as_deref(),
        boards,
        verbose,
    };
    let succeeded = match arguments.action {
        Action::Assemble(assemble) => {
            if image.is_none() {
                bail!("assemble needs the image list, --image");
            }
            let fetched = store::fetch(
                &read(&assemble.lock)?,
                &root.join(&assemble.store),
                &assemble.target_dir.join("fetched"),
            )?;
            let roles = repos::carried_roles(bsp.roles(), &fetched)?;
            let place = repos::made_of(Place::here(&arguments.sources)?, root.clone(), &fetched);
            // The image is the kickstart binary with its list (decision 15 of doc/split.md).
            let build = Build {
                boards: assemble.boards,
                profile: "kickstart".to_owned(),
                target_dir: assemble.target_dir,
                cargo_profile: "release".to_owned(),
                features: "image".to_owned(),
                rustflags: assemble.rustflags,
                source: None,
                crates: vec!["kickstart".to_owned()],
            };
            let settings = Settings {
                roles: &roles,
                ..settings(&build.boards, true)
            };
            let mut succeeded = true;
            for command in settings.cargo_builds(&build, &place)? {
                succeeded = succeeded && execute(command)?;
            }
            succeeded
        }
        Action::Build(build) => {
            let place = Place::of(build.source.as_deref(), &arguments.sources)?;
            // Select the profile from the workspace we actually build. When
            // bundling, image-build also needs external binary locations.
            let mut components = if build.source.is_some() {
                HardFloat::read(&place.root)?
            } else {
                hard_float.clone()
            };
            if build.profile == "kickstart" {
                for checkout in place.lists.iter().filter(|path| **path != place.root) {
                    if checkout.join("Cargo.toml").is_file() {
                        components
                            .binaries
                            .extend(HardFloat::read(checkout)?.binaries);
                    }
                }
            }
            let settings = Settings {
                hard_float: &components,
                ..settings(&build.boards, true)
            };
            let mut succeeded = true;
            for command in settings.cargo_builds(&build, &place)? {
                succeeded = succeeded && execute(command)?;
            }
            succeeded
        }
        Action::Run(run) => {
            let place = Place::of(run.source.as_deref(), &arguments.sources)?;
            let settings = settings(&run.boards, true);
            let mut command = Command::new(&run.program);
            command.current_dir(&place.root);
            match run.arguments.split_first() {
                // After the subcommand: an external one (clippy) passes them on
                // to the cargo it runs, which it does not for settings before it.
                Some((subcommand, rest)) if run.program == "cargo" => {
                    command.arg(subcommand);
                    for setting in &place.config {
                        command.args(["--config", setting]);
                    }
                    command.args(rest);
                }
                _ => {
                    command.args(&run.arguments);
                }
            }
            let command = match &run.profile {
                Some(profile_name) => {
                    let profile = profiles.profile(profile_name)?;
                    let flags = settings.flags(profile, &run.rustflags, &place)?;
                    settings.apply(command, profile, flags, &place)?
                }
                None => settings.shape(command, &place)?,
            };
            execute(command)?
        }
        Action::BuildImage(request) => {
            let built = repos::build_image(
                &settings(&request.boards, false),
                &request,
                &arguments.sources,
            );
            // Every build that changes something adds packages; only pruning removes them.
            let store = root.join(&request.store);
            let size = store::size(&store)?;
            if size > store::PRUNE_HINT_BYTES {
                eprintln!(
                    "⚠️ alruna: the package store {} holds {} MiB; `just prune-store` (`alruna \
                     prune-store`) deletes the packages no build's record names",
                    store.display(),
                    size / (1024 * 1024)
                );
            }
            built?;
            true
        }
        Action::PruneStore(request) => {
            let store = root.join(&request.store);
            let records = store::records(&root.join("target"))?;
            let (deleted, freed) = store::prune(&store, &records)?;
            eprintln!(
                "🧹 alruna: deleted {deleted} packages, {} MiB, from {}; kept what {} records name",
                freed / (1024 * 1024),
                store.display(),
                records.len()
            );
            true
        }
        Action::Virtual(request) => repos::check(
            &settings(&request.boards, false),
            &request,
            &arguments.sources,
        )?,
        Action::HardFloat(list) => {
            let names = if list.packages {
                &hard_float.packages
            } else {
                &hard_float.binaries
            };
            println!("{}", names.join(" "));
            true
        }
    };
    Ok(if succeeded {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use {
        super::{
            Build, Place, accepted_target, build_arguments, rustflags, split_hard_float,
            target_record,
        },
        crate::{components::HardFloat, config::Profiles},
        std::path::{Path, PathBuf},
    };

    const PROFILES: &str = r#"
        rustflags "-D x"
        target "a.json"
        build-std "core"
        build-std-features "mem"
        profile plain
        profile linked { linker-script "l.ld"; rustflags "-C pie"; cargo-config "a=1"; cargo-config "b=2" }
    "#;

    #[test]
    fn rustflags_go_from_the_general_to_the_builders_own() {
        let profiles = Profiles::parse(PROFILES).unwrap();
        let flags = |name, place: &Place, extra| {
            rustflags(
                &profiles,
                "-C cpu",
                profiles.profile(name).unwrap(),
                place,
                extra,
            )
        };
        let here = Place {
            root: PathBuf::from("/tree"),
            search: vec![PathBuf::new()],
            config: Vec::new(),
            lists: Vec::new(),
            artifacts: Vec::new(),
        };
        assert_eq!(flags("plain", &here, ""), "-D x -C cpu");
        assert_eq!(
            flags("linked", &here, " --cfg y"),
            "-D x -C cpu -C link-arg=--script=l.ld -C pie --cfg y"
        );
    }

    /// A virtual workspace finds a profile's files in the first repo that has
    /// them: its own, then those it depends on.
    #[test]
    fn a_profiles_files_are_found_in_the_first_repo_that_has_them() {
        let scratch = std::env::temp_dir().join(format!("alruna-place-{}", std::process::id()));
        for repo in ["own", "rig", "build"] {
            std::fs::create_dir_all(scratch.join(repo).join("linker")).unwrap();
        }
        std::fs::write(scratch.join("rig/linker/l.ld"), "").unwrap();
        std::fs::write(scratch.join("build/linker/l.ld"), "").unwrap();
        let place = Place {
            root: scratch.join("own"),
            search: ["own", "rig", "build"]
                .map(|repo| scratch.join(repo))
                .to_vec(),
            config: Vec::new(),
            lists: Vec::new(),
            artifacts: Vec::new(),
        };
        assert_eq!(place.find("linker/l.ld"), scratch.join("rig/linker/l.ld"));
        assert_eq!(
            place.find("linker/none.ld"),
            scratch.join("own/linker/none.ld")
        );
        // The interface directories: every repo that has one, none that lacks it.
        std::fs::create_dir_all(scratch.join("own/interfaces")).unwrap();
        std::fs::create_dir_all(scratch.join("build/interfaces")).unwrap();
        let interfaces = place
            .interfaces(&["interfaces".to_owned(), "missing".to_owned()])
            .unwrap();
        assert_eq!(
            std::env::split_paths(&interfaces).collect::<Vec<_>>(),
            [
                scratch.join("own/interfaces"),
                scratch.join("build/interfaces")
            ]
        );
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn the_flags_of_a_virtual_build_name_the_found_script() {
        let profiles = Profiles::parse(PROFILES).unwrap();
        let place = Place {
            root: PathBuf::from("/v/drivers"),
            search: vec![PathBuf::from("/v/drivers")],
            config: Vec::new(),
            lists: Vec::new(),
            artifacts: Vec::new(),
        };
        assert_eq!(
            rustflags(
                &profiles,
                "",
                profiles.profile("linked").unwrap(),
                &place,
                ""
            ),
            "-D x -C link-arg=--script=/v/drivers/l.ld -C pie"
        );
    }

    #[test]
    fn the_target_record_has_rustcs_features_and_the_flags_cpu() {
        let cfg = "debug_assertions\ntarget_arch=\"aarch64\"\ntarget_feature=\"pmuv3\"\n\
                   target_feature=\"crc\"\ntarget_feature=\"neon\"\ntarget_os=\"vesper\"\n";
        let flags = "-D warnings -C target-cpu=cortex-a53 -C target-feature=-aes,-sha2 \
                     -Ctarget-feature=+crc -C link-arg=--script=l.ld";
        assert_eq!(
            target_record(cfg, flags),
            "arch=aarch64\nfeatures=crc,neon,pmuv3\ncpu=cortex-a53\n\
             target-feature=-aes,-sha2,+crc\n"
        );
        assert_eq!(
            target_record("target_arch=\"aarch64\"\n", "-D warnings"),
            "arch=aarch64\nfeatures=\ncpu=\ntarget-feature=\n"
        );
    }

    #[test]
    fn an_image_accepts_the_union_of_its_boards_features() {
        let rpi3 = "target_arch=\"aarch64\"\ntarget_feature=\"crc\"\n".to_owned();
        let rpi3_hard =
            "target_arch=\"aarch64\"\ntarget_feature=\"neon\"\ntarget_feature=\"crc\"\n".to_owned();
        let rpi5 = "target_arch=\"aarch64\"\ntarget_feature=\"crc\"\ntarget_feature=\"aes\"\n\
                    target_feature=\"lse\"\n"
            .to_owned();
        assert_eq!(
            accepted_target(&[rpi3.clone(), rpi3_hard, rpi5]).unwrap(),
            "arch=aarch64\nfeatures=aes,crc,lse,neon\n"
        );
        let riscv = "target_arch=\"riscv64\"\n".to_owned();
        accepted_target(&[rpi3, riscv]).unwrap_err();
    }

    /// With a hard-float profile, the marked packages build apart; without one,
    /// every crate builds with the profile itself.
    #[test]
    fn hard_float_crates_build_with_the_hard_float_profile() {
        let profiles = Profiles::parse(
            r#"
            rustflags ""
            target "a.json"
            build-std "core"
            build-std-features "mem"
            profile user { hard-float "user-fp" }
            profile user-fp
            "#,
        )
        .unwrap();
        let hard_float = HardFloat {
            packages: vec!["compositor".into()],
            binaries: vec!["compositor".into(), "midi-synth-fp".into()],
        };
        let crates: Vec<String> = ["shell", "compositor", "midi-synth"]
            .map(String::from)
            .to_vec();
        let user = profiles.profile("user").unwrap();
        assert_eq!(
            split_hard_float(&crates, user, &hard_float),
            (
                vec!["shell".into(), "midi-synth".into()],
                vec!["compositor".into()]
            )
        );
        let fp = profiles.profile("user-fp").unwrap();
        assert_eq!(
            split_hard_float(&crates, fp, &hard_float),
            (crates.clone(), Vec::<String>::new())
        );
    }

    #[test]
    fn cargo_is_told_the_whole_build() {
        let profiles = Profiles::parse(PROFILES).unwrap();
        let build = Build {
            boards: "old".into(),
            profile: "linked".into(),
            target_dir: PathBuf::from("t"),
            cargo_profile: "dev".into(),
            features: "qemu,fp".into(),
            rustflags: String::new(),
            source: None,
            crates: vec!["one".into(), "two".into()],
        };
        let profile = profiles.profile("linked").unwrap();
        assert_eq!(
            build_arguments(
                &profiles,
                profile,
                &build,
                &build.crates,
                Path::new("/root/a.json")
            )
            .join(" "),
            "build -Zjson-target-spec --target=/root/a.json -Zbuild-std=core \
             -Zbuild-std-features=mem --profile=dev --features=qemu,fp --config a=1 --config b=2 \
             -p one -p two"
        );
    }
}
