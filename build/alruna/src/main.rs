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

mod components;
mod config;

use {
    anyhow::{Context, Result, bail},
    components::HardFloat,
    config::{Bsp, Profile, Profiles},
    std::{
        env, fs,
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
    #[argh(subcommand)]
    action: Action,
}

#[derive(argh::FromArgs)]
#[argh(subcommand)]
enum Action {
    Build(Build),
    Run(Run),
    HardFloat(HardFloatList),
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
    /// the crates
    #[argh(positional)]
    crates: Vec<String>,
}

/// Run a command with the resolved RUSTFLAGS; its target is its own affair.
#[derive(argh::FromArgs)]
#[argh(subcommand, name = "run")]
struct Run {
    /// the boards, joined by +
    #[argh(option)]
    boards: String,
    /// the build profile
    #[argh(option)]
    profile: String,
    /// more rustflags, after the resolved ones
    #[argh(option, default = "String::new()")]
    rustflags: String,
    /// the program
    #[argh(positional)]
    program: String,
    /// its arguments
    #[argh(positional, greedy)]
    arguments: Vec<String>,
}

/// The RUSTFLAGS of `profile` over `baseline`, then `extra`.
fn rustflags(profiles: &Profiles, baseline: &str, profile: &Profile, extra: &str) -> String {
    [profiles.rustflags.as_str(), baseline]
        .into_iter()
        .chain(profile.rustflags.iter().map(String::as_str))
        .chain([extra.trim()])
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
fn resolve_accepted(bsp: &Bsp, profiles: &Profiles, board_set: &str) -> Result<String> {
    let root = env::current_dir()?;
    let mut cfgs = Vec::new();
    for baseline in bsp.baselines(board_set)? {
        for target in profiles.targets() {
            let flags = format!("{} {baseline}", profiles.rustflags);
            cfgs.push(rustc_cfg(&root.join(target), &flags)?);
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

/// Run cargo for `build` of `crates` with the profile named `profile_name`;
/// whether it succeeded.
fn cargo_build(
    bsp: &Bsp,
    profiles: &Profiles,
    profile_name: &str,
    build: &Build,
    crates: &[String],
    hard_float: &HardFloat,
) -> Result<bool> {
    let profile = profiles.profile(profile_name)?;
    let flags = rustflags(
        profiles,
        bsp.baseline(&build.boards)?,
        profile,
        &build.rustflags,
    );
    let target = env::current_dir()?.join(&profile.target);
    eprintln!(
        "alruna: {} ({profile_name}, {}): {} {flags}",
        crates.join(" "),
        build.boards,
        profile.target,
    );
    let mut command = Command::new("cargo");
    command
        .args(build_arguments(profiles, profile, build, crates, &target))
        .env("CARGO_TARGET_DIR", &build.target_dir)
        .env("VESPER_TARGET", resolve_target(&target, &flags)?)
        .env(
            "VESPER_ACCEPTED_TARGET",
            resolve_accepted(bsp, profiles, &build.boards)?,
        )
        .env("VESPER_FP_COMPONENTS", hard_float.binaries.join(" "))
        .env("RUSTFLAGS", flags);
    execute(command)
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

    let hard_float = HardFloat::read()?;
    let succeeded = match arguments.action {
        Action::Build(build) => {
            let profile = profiles.profile(&build.profile)?;
            let (plain, marked) = split_hard_float(&build.crates, profile, &hard_float);
            let mut succeeded = true;
            for (profile_name, crates) in [
                (Some(build.profile.as_str()), plain),
                (profile.hard_float.as_deref(), marked),
            ] {
                if let Some(profile_name) = profile_name
                    && !crates.is_empty()
                    && succeeded
                {
                    succeeded =
                        cargo_build(&bsp, &profiles, profile_name, &build, &crates, &hard_float)?;
                }
            }
            succeeded
        }
        Action::Run(run) => {
            let profile = profiles.profile(&run.profile)?;
            let flags = rustflags(
                &profiles,
                bsp.baseline(&run.boards)?,
                profile,
                &run.rustflags,
            );
            let target = env::current_dir()?.join(&profile.target);
            let mut command = Command::new(&run.program);
            command
                .args(&run.arguments)
                .env("VESPER_TARGET", resolve_target(&target, &flags)?)
                .env(
                    "VESPER_ACCEPTED_TARGET",
                    resolve_accepted(&bsp, &profiles, &run.boards)?,
                )
                .env("VESPER_FP_COMPONENTS", hard_float.binaries.join(" "))
                .env("RUSTFLAGS", flags);
            execute(command)?
        }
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
            Build, accepted_target, build_arguments, rustflags, split_hard_float, target_record,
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
        let flags =
            |name, extra| rustflags(&profiles, "-C cpu", profiles.profile(name).unwrap(), extra);
        assert_eq!(flags("plain", ""), "-D x -C cpu");
        assert_eq!(
            flags("linked", " --cfg y"),
            "-D x -C cpu -C link-arg=--script=l.ld -C pie --cfg y"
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
