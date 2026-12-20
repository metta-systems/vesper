//! The KDL configs: a BSP's boards (`build/bsp/*.kdl`) and the build profiles
//! (`build/profiles.kdl`).

use {
    anyhow::{Context, Result, anyhow, bail},
    kdl::{KdlDocument, KdlNode, KdlValue},
};

/// A board of a BSP.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Board {
    name: String,
    /// The board's baseline
    rustflags: String,
}

/// The largest core limit: a core set is a `u64`, a bit per core (SMP-32).
const LARGEST_CORE_LIMIT: u64 = 64;

/// A board support package: its boards, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bsp {
    boards: Vec<Board>,
    /// The most cores any board has, which every build sizes its per-core
    /// tables by (SMP-40)
    max_cpus: u64,
    /// The component lists of the roles the BSP's devices fill, paths in the
    /// repo that carries the BSP; every image binds them
    roles: Vec<String>,
}

impl Bsp {
    /// Parse `text`, the contents of a BSP config.
    ///
    /// # Errors
    ///
    /// A KDL syntax error, an unknown or repeated node, or a missing value.
    pub fn parse(text: &str) -> Result<Self> {
        let document = document(text)?;
        check(
            document.nodes(),
            &["max-cpus", "roles", "board"],
            &["board"],
        )?;
        let mut boards: Vec<Board> = Vec::new();
        let mut max_cpus = None;
        let mut roles = Vec::new();
        for node in document.nodes() {
            match node.name().value() {
                "max-cpus" => {
                    max_cpus = Some(core_limit(node)?);
                    continue;
                }
                "roles" => {
                    roles = strings(node)?;
                    continue;
                }
                _ => {}
            }
            let name = argument(node)?;
            if boards.iter().any(|board| board.name == name) {
                bail!("two boards are named `{name}`");
            }
            let settings = children(node);
            check(settings, &["rustflags"], &[]).with_context(|| format!("board `{name}`"))?;
            let rustflags = setting(settings, "rustflags")?
                .with_context(|| format!("board `{name}` needs rustflags"))?;
            boards.push(Board { name, rustflags });
        }
        Ok(Self {
            boards,
            max_cpus: max_cpus.context("the BSP needs `max-cpus`")?,
            roles,
        })
    }

    /// The most cores any board has (SMP-40).
    pub const fn max_cpus(&self) -> u64 {
        self.max_cpus
    }

    /// The BSP's roles lists, paths in the repo that carries it.
    pub fn roles(&self) -> &[String] {
        &self.roles
    }

    /// The rustflags of the baseline of `board_set`, boards joined by `+`:
    /// its oldest board's.
    ///
    /// # Errors
    ///
    /// A board the BSP does not have.
    pub fn baseline(&self, board_set: &str) -> Result<&str> {
        self.baselines(board_set)?
            .first()
            .copied()
            .with_context(|| format!("`{board_set}` names no board"))
    }

    /// The rustflags of the baseline of every board of `board_set`, oldest
    /// first.
    ///
    /// # Errors
    ///
    /// A board the BSP does not have.
    pub fn baselines(&self, board_set: &str) -> Result<Vec<&str>> {
        let wanted: Vec<&str> = board_set.split('+').collect();
        for name in &wanted {
            if !self.boards.iter().any(|board| board.name == *name) {
                let known: Vec<&str> = self
                    .boards
                    .iter()
                    .map(|board| board.name.as_str())
                    .collect();
                bail!(
                    "`{board_set}` is not a board set: boards of {} joined by +",
                    known.join(", ")
                );
            }
        }
        Ok(self
            .boards
            .iter()
            .filter(|board| wanted.contains(&board.name.as_str()))
            .map(|board| board.rustflags.as_str())
            .collect())
    }
}

/// How one kind of crate is built, with the settings of every profile applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// The path of the target spec
    pub target: String,
    /// The path of the linker script
    pub linker_script: Option<String>,
    /// The profile's own rustflags
    pub rustflags: Vec<String>,
    /// Cargo `--config` overrides
    pub cargo_config: Vec<String>,
    /// The profile the crates that need hard float (`[package.metadata.vesper]
    /// hard-float`) build with in its place
    pub hard_float: Option<String>,
}

/// The build profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profiles {
    /// The rustflags of every profile
    pub rustflags: String,
    pub build_std: String,
    pub build_std_features: String,
    /// The directories of shared interface files, given to Meddle's build
    /// scripts
    pub interfaces: Vec<String>,
    pub list: Vec<Profile>,
}

impl Profiles {
    /// Parse `text`, the contents of a profiles config.
    ///
    /// # Errors
    ///
    /// A KDL syntax error, an unknown or repeated node, or a missing value.
    pub fn parse(text: &str) -> Result<Self> {
        let document = document(text)?;
        let nodes = document.nodes();
        check(
            nodes,
            &[
                "rustflags",
                "target",
                "build-std",
                "build-std-features",
                "interfaces",
                "profile",
            ],
            &["profile"],
        )?;
        let interfaces = match nodes
            .iter()
            .find(|node| node.name().value() == "interfaces")
        {
            Some(node) => strings(node)?,
            None => Vec::new(),
        };
        let needed =
            |key| setting(nodes, key)?.with_context(|| format!("the profiles need `{key}`"));
        let target = needed("target")?;

        let mut list: Vec<Profile> = Vec::new();
        for node in nodes.iter().filter(|node| node.name().value() == "profile") {
            let profile = profile(node, &target)?;
            if list.iter().any(|other| other.name == profile.name) {
                bail!("two profiles are named `{}`", profile.name);
            }
            list.push(profile);
        }
        Ok(Self {
            rustflags: needed("rustflags")?,
            build_std: needed("build-std")?,
            build_std_features: needed("build-std-features")?,
            interfaces,
            list,
        })
    }

    /// The profile named `name`.
    ///
    /// # Errors
    ///
    /// There is none.
    pub fn profile(&self, name: &str) -> Result<&Profile> {
        self.list
            .iter()
            .find(|profile| profile.name == name)
            .with_context(|| format!("there is no profile `{name}`"))
    }

    /// Every target spec a profile builds for, once each.
    pub fn targets(&self) -> Vec<&str> {
        let mut targets: Vec<&str> = Vec::new();
        for profile in &self.list {
            if !targets.contains(&profile.target.as_str()) {
                targets.push(&profile.target);
            }
        }
        targets
    }
}

fn profile(node: &KdlNode, default_target: &str) -> Result<Profile> {
    let name = argument(node)?;
    let settings = children(node);
    check(
        settings,
        &[
            "target",
            "linker-script",
            "rustflags",
            "cargo-config",
            "hard-float",
        ],
        &["cargo-config"],
    )
    .with_context(|| format!("profile `{name}`"))?;
    Ok(Profile {
        name,
        target: setting(settings, "target")?.unwrap_or_else(|| default_target.to_owned()),
        linker_script: setting(settings, "linker-script")?,
        rustflags: setting(settings, "rustflags")?.into_iter().collect(),
        cargo_config: settings
            .iter()
            .filter(|child| child.name().value() == "cargo-config")
            .map(argument)
            .collect::<Result<_>>()?,
        hard_float: setting(settings, "hard-float")?,
    })
}

fn document(text: &str) -> Result<KdlDocument> {
    KdlDocument::parse_v2(text).map_err(|error| anyhow!("{error:?}"))
}

/// The children of `node`, none without a block.
fn children(node: &KdlNode) -> &[KdlNode] {
    node.children().map_or(&[], KdlDocument::nodes)
}

/// The one argument of `node`, a string; it takes no other and no property.
fn argument(node: &KdlNode) -> Result<String> {
    if node.entries().len() != 1 {
        bail!("`{}` takes one value", node.name().value());
    }
    node.get(0)
        .and_then(KdlValue::as_string)
        .map(str::to_owned)
        .with_context(|| format!("`{}` needs a string", node.name().value()))
}

/// The arguments of `node`, strings; it takes no property.
fn strings(node: &KdlNode) -> Result<Vec<String>> {
    node.entries()
        .iter()
        .map(|entry| match (entry.name(), entry.value().as_string()) {
            (None, Some(value)) => Ok(value.to_owned()),
            _ => bail!("`{}` takes strings", node.name().value()),
        })
        .collect()
}

/// The value of a `max-cpus` node: one integer, 1 to [`LARGEST_CORE_LIMIT`].
fn core_limit(node: &KdlNode) -> Result<u64> {
    let [entry] = node.entries() else {
        bail!("`max-cpus` takes one value");
    };
    if entry.name().is_some() {
        bail!("`max-cpus` takes a value, not a property");
    }
    entry
        .value()
        .as_integer()
        .and_then(|value| u64::try_from(value).ok())
        .filter(|value| (1..=LARGEST_CORE_LIMIT).contains(value))
        .with_context(|| format!("`max-cpus` is a number of cores, 1 to {LARGEST_CORE_LIMIT}"))
}

/// Refuse among `nodes` any but the `known` ones, and any twice but the
/// `repeatable` ones.
fn check(nodes: &[KdlNode], known: &[&str], repeatable: &[&str]) -> Result<()> {
    for (index, node) in nodes.iter().enumerate() {
        let key = node.name().value();
        if !known.contains(&key) {
            bail!("unknown node `{key}` ({})", known.join(", "));
        }
        let repeated = nodes[..index]
            .iter()
            .any(|other| other.name().value() == key);
        if repeated && !repeatable.contains(&key) {
            bail!("`{key}` is set twice");
        }
    }
    Ok(())
}

/// The value of the setting `key` among `nodes`, if set.
fn setting(nodes: &[KdlNode], key: &str) -> Result<Option<String>> {
    nodes
        .iter()
        .find(|node| node.name().value() == key)
        .map(argument)
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::{Bsp, Profiles};

    const BSP: &str =
        r#"max-cpus 2; board old { rustflags "-C one" }; board new { rustflags "-C two" }"#;
    const COMMON: &str =
        r#"rustflags "-D x"; target "a.json"; build-std "core"; build-std-features "mem""#;

    #[test]
    fn the_baseline_is_the_oldest_boards() {
        let bsp = Bsp::parse(BSP).unwrap();
        assert_eq!(bsp.baseline("new+old").unwrap(), "-C one");
        assert_eq!(bsp.baseline("new").unwrap(), "-C two");
        for unknown in ["", "older", "old+", "old,new", "old+newer"] {
            assert!(bsp.baseline(unknown).is_err(), "{unknown}");
        }
    }

    #[test]
    fn the_raspberry_pi_baselines_match_the_chips() {
        let bsp = Bsp::parse(include_str!("../../bsp/raspberry-pi.kdl")).unwrap();
        let rpi3 = "-C target-cpu=cortex-a53 -C target-feature=-aes,-sha2";
        let rpi4 = "-C target-cpu=cortex-a72 -C target-feature=-aes,-sha2";
        for (board_set, baseline) in [
            ("rpi3", rpi3),
            ("rpi3+rpi4+rpi5", rpi3),
            ("rpi5+rpi4", rpi4),
            ("rpi5", "-C target-cpu=cortex-a76"),
        ] {
            assert_eq!(bsp.baseline(board_set).unwrap(), baseline, "{board_set}");
        }
        // Every board of a set, oldest first, whatever order the set names.
        assert_eq!(
            bsp.baselines("rpi5+rpi3").unwrap(),
            [rpi3, "-C target-cpu=cortex-a76"]
        );
        bsp.baselines("rpi3+pi9").unwrap_err();
        assert_eq!(bsp.max_cpus, 4);
        assert_eq!(bsp.roles(), ["kernel/kickstart/roles.compdl"]);
    }

    #[test]
    fn the_roles_are_lists_the_bsp_names() {
        assert!(Bsp::parse(BSP).unwrap().roles().is_empty());
        assert_eq!(
            Bsp::parse(&format!("{BSP}; roles a.compdl \"b/c.compdl\""))
                .unwrap()
                .roles(),
            ["a.compdl", "b/c.compdl"]
        );
        for wrong in ["roles 1", "roles a=b", "roles a; roles b"] {
            Bsp::parse(&format!("{BSP}; {wrong}")).unwrap_err();
        }
    }

    #[test]
    fn the_core_limit_is_one_number_of_cores() {
        assert_eq!(Bsp::parse(BSP).unwrap().max_cpus, 2);
        let boards = "board a { rustflags x }";
        assert_eq!(
            Bsp::parse(&format!("max-cpus 64; {boards}"))
                .unwrap()
                .max_cpus,
            64
        );
        for wrong in [
            "",
            "max-cpus 0;",
            "max-cpus 65;",
            "max-cpus -1;",
            "max-cpus \"4\";",
            "max-cpus 4.0;",
            "max-cpus 4 4;",
            "max-cpus count=4;",
            "max-cpus 4; max-cpus 4;",
        ] {
            assert!(Bsp::parse(&format!("{wrong} {boards}")).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_profiles_parse() {
        let profiles = Profiles::parse(include_str!("../../profiles.kdl")).unwrap();
        assert_eq!(
            profiles.profile("user").unwrap().hard_float.as_deref(),
            Some("user-fp")
        );
        let nucleus = profiles.profile("nucleus").unwrap();
        assert_eq!(nucleus.hard_float, None);
        assert_eq!(nucleus.target, "targets/aarch64-metta-none-eabi.json");
        assert_eq!(nucleus.linker_script.as_deref(), Some("linker/nucleus.ld"));
        assert!(nucleus.rustflags.is_empty());
        let compositor = profiles.profile("user-fp").unwrap();
        assert_eq!(
            compositor.target,
            "targets/aarch64-metta-none-hardfloat.json"
        );
        assert_eq!(compositor.cargo_config.len(), 6);
        assert_eq!(
            profiles.targets(),
            [
                "targets/aarch64-metta-none-eabi.json",
                "targets/aarch64-metta-none-hardfloat.json"
            ]
        );
        let lint = profiles.profile("lint").unwrap();
        assert!(lint.rustflags.is_empty() && lint.linker_script.is_none());
        profiles.profile("none").unwrap_err();
        assert_eq!(profiles.interfaces, ["interfaces"]);
    }

    #[test]
    fn the_interface_directories_are_names() {
        let profiles = Profiles::parse(&format!("{COMMON}; interfaces a \"b/c\"")).unwrap();
        assert_eq!(profiles.interfaces, ["a", "b/c"]);
        assert!(Profiles::parse(COMMON).unwrap().interfaces.is_empty());
        for wrong in ["interfaces 1", "interfaces a=b"] {
            Profiles::parse(&format!("{COMMON}; {wrong}")).unwrap_err();
        }
    }

    #[test]
    fn mistakes_are_refused() {
        for text in [
            "board",
            "board a",
            "board a { rustflags 1 }",
            "board a { rustflags x y }",
            "board a { rustflags x; rustflags y }",
            "board a { rustflags x; colour red }",
            "board a { rustflags x }; board a { rustflags x }",
            "chip a { rustflags x }",
        ] {
            assert!(
                Bsp::parse(&format!("max-cpus 1; {text}")).is_err(),
                "{text}"
            );
        }
        Profiles::parse(COMMON).unwrap();
        for text in [
            "rustflags x".to_owned(),
            format!("{COMMON}; target b"),
            format!("{COMMON}; colour red"),
            format!("{COMMON}; profile"),
            format!("{COMMON}; profile a; profile a"),
            format!("{COMMON}; profile a {{ colour red }}"),
            format!("{COMMON}; profile a {{ target b; target c }}"),
        ] {
            assert!(Profiles::parse(&text).is_err(), "{text}");
        }
    }
}
