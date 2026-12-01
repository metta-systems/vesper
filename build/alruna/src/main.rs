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

mod config;

use {
    anyhow::{Context, Result},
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

/// The cargo arguments of `build` with `profile`, whose target spec is at `target`.
fn build_arguments(
    profiles: &Profiles,
    profile: &Profile,
    build: &Build,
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
    for package in &build.crates {
        arguments.extend(["-p".to_owned(), package.clone()]);
    }
    arguments
}

/// Run `command`, and fail as it does.
fn execute(mut command: Command) -> Result<ExitCode> {
    let status = command
        .status()
        .with_context(|| format!("running {}", command.get_program().display()))?;
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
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

    match arguments.action {
        Action::Build(build) => {
            let profile = profiles.profile(&build.profile)?;
            let flags = rustflags(
                &profiles,
                bsp.baseline(&build.boards)?,
                profile,
                &build.rustflags,
            );
            let target = env::current_dir()?.join(&profile.target);
            eprintln!(
                "alruna: {} ({}, {}): {} {flags}",
                build.crates.join(" "),
                build.profile,
                build.boards,
                profile.target,
            );
            let mut command = Command::new("cargo");
            command
                .args(build_arguments(&profiles, profile, &build, &target))
                .env("CARGO_TARGET_DIR", &build.target_dir)
                .env("RUSTFLAGS", flags);
            execute(command)
        }
        Action::Run(run) => {
            let flags = rustflags(
                &profiles,
                bsp.baseline(&run.boards)?,
                profiles.profile(&run.profile)?,
                &run.rustflags,
            );
            let mut command = Command::new(&run.program);
            command.args(&run.arguments).env("RUSTFLAGS", flags);
            execute(command)
        }
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{Build, build_arguments, rustflags},
        crate::config::Profiles,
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
            build_arguments(&profiles, profile, &build, Path::new("/root/a.json")).join(" "),
            "build -Zjson-target-spec --target=/root/a.json -Zbuild-std=core \
             -Zbuild-std-features=mem --profile=dev --features=qemu,fp --config a=1 --config b=2 \
             -p one -p two"
        );
    }
}
