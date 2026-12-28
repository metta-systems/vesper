//! The components' own build settings, from their `Cargo.toml`s: a component
//! that needs hard float says `[package.metadata.vesper] hard-float = true`
//! (every binary of the package), or names its hard-float binaries
//! (`hard-float = ["<binary>", ...]`).

use {
    anyhow::{Context, Result, bail},
    serde_json::Value,
    std::process::Command,
};

/// The hard-float components of the workspace.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HardFloat {
    /// The packages built hard-float as a whole (`hard-float = true`)
    pub packages: Vec<String>,
    /// Every hard-float binary, those of `packages` and the ones named
    pub binaries: Vec<String>,
}

impl HardFloat {
    /// The hard-float components of the workspace cargo runs in, from
    /// `cargo metadata`.
    ///
    /// # Errors
    ///
    /// When cargo fails or a `hard-float` setting is malformed.
    pub fn read(root: &std::path::Path) -> Result<Self> {
        let mut cargo = Command::new("cargo");
        cargo.current_dir(root);
        Self::parse(&metadata(cargo)?)
    }

    /// The hard-float components of `json`, the output of `cargo metadata
    /// --format-version 1`.
    ///
    /// # Errors
    ///
    /// Malformed JSON, or a `hard-float` that is neither a boolean nor a list
    /// of the package's binaries.
    pub fn parse(json: &str) -> Result<Self> {
        let metadata: Value = serde_json::from_str(json).context("reading cargo metadata")?;
        let mut hard_float = Self::default();
        for package in metadata["packages"].as_array().into_iter().flatten() {
            let name = package["name"].as_str().unwrap_or_default();
            let binaries = binaries_of(package);
            match &package["metadata"]["vesper"]["hard-float"] {
                Value::Null | Value::Bool(false) => {}
                Value::Bool(true) => {
                    hard_float.packages.push(name.to_owned());
                    hard_float
                        .binaries
                        .extend(binaries.iter().map(|&binary| binary.to_owned()));
                }
                Value::Array(named) => {
                    for binary in named {
                        let Some(binary) =
                            binary.as_str().filter(|binary| binaries.contains(binary))
                        else {
                            bail!(
                                "{name}: hard-float names {binary}, which is not one of its binaries"
                            );
                        };
                        hard_float.binaries.push(binary.to_owned());
                    }
                }
                other => bail!("{name}: hard-float is true or a list of binaries, not {other}"),
            }
        }
        Ok(hard_float)
    }
}

/// The output of `cargo metadata --format-version 1 --no-deps`, run as
/// `cargo` (its directory and `--config` settings).
///
/// # Errors
///
/// When cargo fails.
fn metadata(mut cargo: Command) -> Result<String> {
    let output = cargo
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .context("running cargo metadata")?;
    if !output.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// The names of the binaries of `package`, an entry of `cargo metadata`.
fn binaries_of(package: &Value) -> Vec<&str> {
    package["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| {
            target["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind == "bin"))
        })
        .filter_map(|target| target["name"].as_str())
        .collect()
}

/// The binaries of `packages` in the workspace `cargo` runs in.
///
/// # Errors
///
/// When cargo fails, or a package is not in the workspace.
pub fn binaries(cargo: Command, packages: &[String]) -> Result<Vec<String>> {
    parse_binaries(&metadata(cargo)?, packages)
}

/// The binaries of `packages`, from `json`, the output of `cargo metadata
/// --format-version 1`.
///
/// # Errors
///
/// Malformed JSON, or a package `json` does not have.
pub fn parse_binaries(json: &str, packages: &[String]) -> Result<Vec<String>> {
    let metadata: Value = serde_json::from_str(json).context("reading cargo metadata")?;
    let mut binaries = Vec::new();
    for name in packages {
        let Some(package) = metadata["packages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|package| package["name"] == name.as_str())
        else {
            bail!("the workspace has no package `{name}`");
        };
        binaries.extend(binaries_of(package).into_iter().map(str::to_owned));
    }
    Ok(binaries)
}

#[cfg(test)]
mod tests {
    use super::{HardFloat, parse_binaries};

    /// A package's binaries are its bin targets, whatever their names; a
    /// package the workspace lacks is refused.
    #[test]
    fn the_binaries_of_named_packages_are_found() {
        let json = format!(
            r#"{{"packages":[{},{}]}}"#,
            package("mailbox-impl", &["mailbox"], "null"),
            package("libgraphics", &[], "null"),
        );
        let named = |names: &[&str]| {
            names
                .iter()
                .map(|&name| name.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            parse_binaries(&json, &named(&["mailbox-impl", "libgraphics"])).unwrap(),
            ["mailbox"]
        );
        parse_binaries(&json, &named(&["shell"])).unwrap_err();
    }

    fn package(name: &str, binaries: &[&str], vesper: &str) -> String {
        let targets: Vec<String> = binaries
            .iter()
            .map(|binary| format!(r#"{{"name":"{binary}","kind":["bin"]}}"#))
            .chain([format!(r#"{{"name":"{name}","kind":["lib"]}}"#)])
            .collect();
        format!(
            r#"{{"name":"{name}","targets":[{}],"metadata":{vesper}}}"#,
            targets.join(",")
        )
    }

    #[test]
    fn hard_float_packages_and_binaries_are_found() {
        let json = format!(
            r#"{{"packages":[{},{},{},{}]}}"#,
            package(
                "compositor",
                &["compositor"],
                r#"{"vesper":{"hard-float":true}}"#
            ),
            package(
                "midi-synth",
                &["midi-synth", "midi-synth-fp"],
                r#"{"vesper":{"hard-float":["midi-synth-fp"]}}"#
            ),
            package("shell", &["shell", "draw-demo"], "null"),
            package("alruna", &["alruna"], r#"{"other":1}"#),
        );
        assert_eq!(
            HardFloat::parse(&json).unwrap(),
            HardFloat {
                packages: vec!["compositor".into()],
                binaries: vec!["compositor".into(), "midi-synth-fp".into()],
            }
        );
    }

    #[test]
    fn malformed_settings_are_refused() {
        for vesper in [
            r#"{"vesper":{"hard-float":"yes"}}"#,
            r#"{"vesper":{"hard-float":["nope"]}}"#,
        ] {
            let json = format!(
                r#"{{"packages":[{}]}}"#,
                package("synth", &["synth"], vesper)
            );
            HardFloat::parse(&json).unwrap_err();
        }
    }
}
