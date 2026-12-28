//! The sources built outside this tree (`sources.compdl`): repos alruna keeps
//! checked out at their ref, and builds with this tree's settings.
//!
//! ```kdl
//! tree git="https://github.com/metta-systems/vesper.git"
//! source "metta-doom" path="userspace/wood" git="git@github.com:metta-systems/vesper-doom.git" ref="main"
//! ```
//!
//! A `local "name" path="../checkout"` entry uses an existing workspace as-is.
//! For a managed source, `ref` is a branch, a tag or a full commit id. Before every build of a
//! source, alruna clones it when it is missing and otherwise brings it to its
//! ref ([`Source::update`]).
//!
//! A source names this tree's crates as git dependencies on the `tree` URL.
//! alruna patches them to the crates here, so a source builds against this
//! tree, in lockstep with it. This bridge lasts until the split, after which a
//! source builds on its own and its ELF is assembled prebuilt (`doc/split.md`,
//! decision 14).

use {
    crate::{
        Place,
        repos::{arguments, document, exactly, read_text, text_property},
    },
    anyhow::{Context, Result, bail},
    std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
    },
    toml_edit::{DocumentMut, InlineTable, Item, Table, value},
};

/// The list of sources, in the tree's root.
pub const LIST: &str = "sources.compdl";

/// A repo built outside this tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub name: String,
    /// Where it is checked out, relative to the tree's root
    pub path: PathBuf,
    /// Local development workspaces have no remote to update.
    pub remote: Option<Remote>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    git: String,
    reference: String,
}

/// The sources of the list, and the URL they name this tree by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    /// The git URL a source's manifest names this tree's crates by
    pub tree: String,
    pub list: Vec<Source>,
}

impl Sources {
    /// Parse `text`, the contents of a source list.
    ///
    /// # Errors
    ///
    /// A KDL syntax error, an unknown or repeated node, or a missing value.
    pub fn parse(text: &str) -> Result<Self> {
        let mut tree = None;
        let mut list: Vec<Source> = Vec::new();
        for node in document(text)?.nodes() {
            let property = |key| {
                text_property(node, key)?
                    .with_context(|| format!("`{}` needs {key}=", node.name().value()))
            };
            match node.name().value() {
                "tree" if tree.is_none() => tree = Some(property("git")?),
                "tree" => bail!("two `tree` nodes"),
                "source" | "local" => {
                    let [name] = exactly(arguments(node)?, "`source` takes one name")?;
                    if list.iter().any(|source| source.name == name) {
                        bail!("two sources are named `{name}`");
                    }
                    list.push(Source {
                        path: PathBuf::from(property("path")?),
                        remote: if node.name().value() == "local" {
                            None
                        } else {
                            Some(Remote {
                                git: property("git")?,
                                reference: property("ref")?,
                            })
                        },
                        name,
                    });
                }
                other => bail!("unknown node `{other}` (tree, source, local)"),
            }
        }
        Ok(Self {
            tree: tree.context("the source list needs `tree git=`")?,
            list,
        })
    }

    /// The source named `name`.
    ///
    /// # Errors
    ///
    /// When the list has no such source.
    pub fn source(&self, name: &str) -> Result<&Source> {
        self.list
            .iter()
            .find(|source| source.name == name)
            .with_context(|| format!("`{name}` is not in {LIST}"))
    }
}

/// Where the sources of the list at `list` are checked out in the tree at
/// `root`, in list order, whether they are there yet or not.
///
/// # Errors
///
/// An unreadable or malformed list.
pub fn checkouts(root: &Path, list: &Path) -> Result<Vec<PathBuf>> {
    let sources = Sources::parse(&read_text(list)?).with_context(|| list.display().to_string())?;
    Ok(sources
        .list
        .iter()
        .map(|source| root.join(&source.path))
        .collect())
}

/// Where the source `name` of the list at `list` builds, brought to its ref:
/// cargo runs in its checkout, with the patch onto this tree at `root` and a
/// lock file of its own under `root`'s `target/sources`. A profile's files
/// are found in the checkout, then in this tree.
///
/// # Errors
///
/// An unreadable or malformed list or manifest, a source that cannot be
/// brought to its ref, or a dependency on this tree's crates that this tree
/// does not have.
pub fn place(root: &Path, list: &Path, name: &str) -> Result<Place> {
    let tree: DocumentMut = read_text(&root.join("Cargo.toml"))?.parse()?;
    patched_place(
        root,
        list,
        name,
        Onto {
            manifest: &tree,
            root,
            state: &root.join("target/sources"),
            search: vec![root.to_path_buf()],
        },
    )
}

/// What a source is patched onto, and where its build keeps its state.
pub struct Onto<'a> {
    /// A manifest whose `[workspace.dependencies]` are the crates the source
    /// may build against, at paths under `root`
    pub manifest: &'a DocumentMut,
    pub root: &'a Path,
    /// The directory the patch and the lock file go to, per source
    pub state: &'a Path,
    /// Where a profile's files are looked for after the checkout
    pub search: Vec<PathBuf>,
}

/// Where the source `name` of the list at `list` (relative to `root`, this
/// tree) builds, brought to its ref: cargo runs in its checkout, with the
/// patch onto the crates of `onto`. A profile's files are found in the
/// checkout, then in `onto`'s search directories.
///
/// # Errors
///
/// An unreadable or malformed list or manifest, a source that cannot be
/// brought to its ref, or a dependency on this tree's crates that `onto` does
/// not have.
pub fn patched_place(root: &Path, list: &Path, name: &str, onto: Onto<'_>) -> Result<Place> {
    let sources = Sources::parse(&read_text(list)?).with_context(|| list.display().to_string())?;
    let source = sources.source(name)?;
    let checkout = root.join(&source.path);
    source.update(&checkout)?;

    let own: DocumentMut = read_text(&checkout.join("Cargo.toml"))?.parse()?;
    let state = onto.state.join(name);
    fs::create_dir_all(&state)?;
    let patch_file = state.join("patch.toml");
    fs::write(
        &patch_file,
        patch(onto.manifest, &own, &sources.tree, onto.root)?,
    )?;
    let lock = state.join("Cargo.lock");
    seed_lock(
        &checkout.join("Cargo.lock"),
        &lock,
        &state.join("Cargo.lock.source"),
    )?;

    let search: Vec<PathBuf> = [checkout.clone()].into_iter().chain(onto.search).collect();
    Ok(Place {
        lists: search.clone(),
        search,
        root: checkout,
        artifacts: Vec::new(),
        // shortcut: -Zbuild-std resolves the standard library with these
        // patches too and warns that each went unused there; harmless noise
        // until build-std stops taking config patches.
        config: vec![
            patch_file.display().to_string(),
            format!("resolver.lockfile-path={:?}", lock.display().to_string()),
            // Fetch this tree's git URL with the user's git setup (its SSH keys).
            "net.git-fetch-with-cli=true".to_owned(),
        ],
    })
}

/// The cargo config that patches the dependencies of the `source` manifest on
/// `tree_git` to the crates of the `tree` manifest, in the tree at `root`.
///
/// # Errors
///
/// A dependency on `tree_git` that the tree's `[workspace.dependencies]` does
/// not name, or names without a path.
pub fn patch(
    tree: &DocumentMut,
    source: &DocumentMut,
    tree_git: &str,
    root: &Path,
) -> Result<String> {
    let ours = tree
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Item::as_table_like)
        .context("the tree's Cargo.toml has no [workspace.dependencies]")?;
    let wanted = source
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Item::as_table_like)
        .context("the source's Cargo.toml has no [workspace.dependencies]")?;
    let mut patches = Table::new();
    for (name, dependency) in wanted.iter() {
        if dependency.get("git").and_then(Item::as_str) != Some(tree_git) {
            continue;
        }
        let crate_here = ours.get(name);
        let path = crate_here
            .and_then(|found| found.get("path"))
            .and_then(Item::as_str)
            .with_context(|| {
                format!("`{name}` is not among the crates the source is patched onto")
            })?;
        let mut local_crate = InlineTable::new();
        local_crate.insert("path", root.join(path).display().to_string().into());
        if let Some(package) = crate_here
            .and_then(|found| found.get("package"))
            .and_then(Item::as_str)
        {
            local_crate.insert("package", package.into());
        }
        patches.insert(name, value(local_crate));
    }
    let mut by_url = Table::new();
    by_url.set_implicit(true);
    by_url.insert(tree_git, Item::Table(patches));
    let mut document = DocumentMut::new();
    document.insert("patch", Item::Table(by_url));
    Ok(document.to_string())
}

/// Start `lock` over from the source's own `source_lock` whenever that one
/// changes (`copy` keeps what it was), so cargo resolves the patch on the
/// source's versions and never rewrites the source's own lock file.
fn seed_lock(source_lock: &Path, lock: &Path, copy: &Path) -> Result<()> {
    let Ok(current) = fs::read(source_lock) else {
        // No lock file of its own yet: cargo makes ours from scratch.
        return Ok(());
    };
    if fs::read(copy).ok().as_ref() != Some(&current) {
        fs::write(lock, &current)?;
        fs::write(copy, &current)?;
    }
    Ok(())
}

impl Source {
    /// Clone the source into `checkout` when it is missing, otherwise bring it
    /// to its ref.
    ///
    /// - A commit is checked out wherever the checkout is.
    /// - At a branch or tag, a checkout already there or ahead of it (commits
    ///   not pushed yet) stays as it is; one behind fast-forwards. One that went
    ///   another way is refused.
    /// - A checkout with uncommitted changes is never moved.
    /// - jj keeps git's HEAD at `@-` and owns the working copy, so a jj checkout
    ///   that has to move is refused with the jj commands that move it.
    /// - When the remote cannot be reached, the checkout is built as it is.
    ///
    /// # Errors
    ///
    /// When git fails, or the checkout cannot be brought to the ref.
    pub fn update(&self, checkout: &Path) -> Result<()> {
        let name = &self.name;
        let Some(Remote {
            git: url,
            reference,
        }) = &self.remote
        else {
            if !checkout.join("Cargo.toml").is_file() {
                bail!("missing local workspace at {}", checkout.display());
            }
            return Ok(());
        };
        let commit = is_commit(reference);
        if !checkout.exists() {
            eprintln!("🎭 alruna: {name}: cloning {url} at {reference}");
            let destination = checkout.display().to_string();
            if commit {
                git(None, &["clone", "--recurse-submodules", url, &destination])?;
                git(Some(checkout), &["checkout", "--detach", reference])?;
                git(
                    Some(checkout),
                    &["submodule", "update", "--init", "--recursive"],
                )?;
            } else {
                git(
                    None,
                    &[
                        "clone",
                        "--recurse-submodules",
                        "--branch",
                        reference,
                        url,
                        &destination,
                    ],
                )?;
            }
            return Ok(());
        }

        let wanted = if commit {
            reference.clone()
        } else {
            let output = Command::new("git")
                .args(["ls-remote", url])
                .args(remote_refs(reference))
                .output()
                .context("running git ls-remote")?;
            if !output.status.success() {
                eprintln!(
                    "⚠️ alruna: warning: {name}: {} cannot be reached, building {} as it is: {}",
                    url,
                    checkout.display(),
                    String::from_utf8_lossy(&output.stderr).trim()
                );
                return Ok(());
            }
            remote_commit(&String::from_utf8_lossy(&output.stdout), reference)
                .with_context(|| format!("{url}: no branch or tag `{reference}`"))?
        };
        let head = git(Some(checkout), &["rev-parse", "HEAD"])?;
        if head == wanted {
            return Ok(());
        }
        if !has_commit(checkout, &wanted)? {
            git(
                Some(checkout),
                &["fetch", "--recurse-submodules=no", "origin"],
            )?;
            if !has_commit(checkout, &wanted)? {
                bail!(
                    "{name}: origin of {} has no commit {wanted}",
                    checkout.display()
                );
            }
        }
        if !commit {
            if is_ancestor(checkout, &wanted, &head)? {
                eprintln!(
                    "⬆️ alruna: {name}: {head} is ahead of {reference} ({wanted}), building it"
                );
                return Ok(());
            }
            if !is_ancestor(checkout, &head, &wanted)? {
                bail!(
                    "{name}: {} is at {head}, which is neither behind nor ahead of {reference} \
                     ({wanted}); rebase or reset it",
                    checkout.display()
                );
            }
        }
        if checkout.join(".jj").exists() {
            let target = if commit {
                reference.clone()
            } else {
                format!("{reference}@origin")
            };
            bail!(
                "{name}: {} is at {head}, behind {reference} ({wanted}); in it run `jj git fetch` \
                 and then `jj new {target}`, or `jj rebase -d {target}` to keep your changes",
                checkout.display()
            );
        }
        if !git(
            Some(checkout),
            &["status", "--porcelain", "--untracked-files=no"],
        )?
        .is_empty()
        {
            bail!(
                "{name}: {} has uncommitted changes; commit or stash them to update it to \
                 {reference} ({wanted})",
                checkout.display()
            );
        }
        let on_branch = Command::new("git")
            .current_dir(checkout)
            .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
            .output()
            .context("running git symbolic-ref")?
            .stdout;
        if !commit && String::from_utf8_lossy(&on_branch).trim() == reference.as_str() {
            git(Some(checkout), &["merge", "--ff-only", &wanted])?;
        } else {
            git(Some(checkout), &["checkout", "--detach", &wanted])?;
        }
        git(
            Some(checkout),
            &["submodule", "update", "--init", "--recursive"],
        )?;
        if commit {
            eprintln!("⬆️ alruna: {name}: updated to {wanted}");
        } else {
            eprintln!("⬆️ alruna: {name}: updated to {reference} ({wanted})");
        }
        Ok(())
    }
}

/// Whether `reference` is a full commit id rather than a branch or tag.
fn is_commit(reference: &str) -> bool {
    reference.len() == 40 && reference.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The remote refs `reference` may be: a branch, a tag, and the commit an
/// annotated tag points at.
fn remote_refs(reference: &str) -> [String; 3] {
    [
        format!("refs/heads/{reference}"),
        format!("refs/tags/{reference}"),
        format!("refs/tags/{reference}^{{}}"),
    ]
}

/// The commit `reference` names in `listing`, the output of `git ls-remote`
/// for [`remote_refs`]: an annotated tag's commit, else the tag's or branch's.
fn remote_commit(listing: &str, reference: &str) -> Option<String> {
    let lines: Vec<(&str, &str)> = listing
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect();
    let [branch, tag, peeled] = remote_refs(reference);
    [peeled, tag, branch].iter().find_map(|wanted| {
        lines
            .iter()
            .find(|(_, name)| name == wanted)
            .map(|(commit, _)| (*commit).to_owned())
    })
}

/// Whether `checkout` has the commit `commit`.
fn has_commit(checkout: &Path, commit: &str) -> Result<bool> {
    Ok(Command::new("git")
        .current_dir(checkout)
        .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
        .output()
        .context("running git cat-file")?
        .status
        .success())
}

/// Whether `older` is an ancestor of `newer` (or the same commit).
fn is_ancestor(checkout: &Path, older: &str, newer: &str) -> Result<bool> {
    Ok(Command::new("git")
        .current_dir(checkout)
        .args(["merge-base", "--is-ancestor", older, newer])
        .status()
        .context("running git merge-base")?
        .success())
}

/// What a checkout is at: git's `HEAD` (in a jj checkout, `@-`), and whether
/// its working copy has uncommitted changes to tracked files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub commit: String,
    pub dirty: bool,
}

/// The [`Version`] of the git checkout `checkout`.
///
/// # Errors
///
/// When git fails.
pub fn version(checkout: &Path) -> Result<Version> {
    Ok(Version {
        commit: git(Some(checkout), &["rev-parse", "HEAD"])?,
        // --no-optional-locks: reading the state does not rewrite git's index.
        dirty: !git(
            Some(checkout),
            &[
                "--no-optional-locks",
                "status",
                "--porcelain",
                "--untracked-files=no",
            ],
        )?
        .is_empty(),
    })
}

/// Run git with `arguments`, in `directory` if given; its output, trimmed.
fn git(directory: Option<&Path>, arguments: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    let output = command.args(arguments).output().context("running git")?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use {
        super::{Sources, is_commit, patch, remote_commit},
        std::path::{Path, PathBuf},
        toml_edit::DocumentMut,
    };

    #[test]
    fn the_list_names_the_tree_and_each_source() {
        let sources = Sources::parse(
            r#"
            tree git="https://example.org/tree.git"
            source "doom" path="userspace/wood" git="git@example.org:doom.git" ref="main"
            "#,
        )
        .unwrap();
        assert_eq!(sources.tree, "https://example.org/tree.git");
        let doom = sources.source("doom").unwrap();
        assert_eq!(doom.path, PathBuf::from("userspace/wood"));
        let remote = doom.remote.as_ref().unwrap();
        assert_eq!(remote.git, "git@example.org:doom.git");
        assert_eq!(remote.reference, "main");
        sources.source("other").unwrap_err();
    }

    #[test]
    fn local_sources_only_check_the_workspace_exists() {
        let sources = Sources::parse("tree git=\"t\"\nlocal \"app\" path=\".\"").unwrap();
        let app = sources.source("app").unwrap();
        assert!(app.remote.is_none());
        app.update(&app.path).unwrap();
        assert!(app.update(&app.path.join("missing-workspace")).is_err());
    }

    #[test]
    fn mistakes_in_the_list_are_refused() {
        let tree = r#"tree git="t""#;
        let refused = |text: &str| Sources::parse(text).is_err();
        assert!(refused(r#"source "a" path="p" git="g" ref="r""#), "no tree");
        assert!(refused(&format!("{tree}\n{tree}")), "two trees");
        assert!(
            refused(&format!(
                r#"{tree}
            source "a" path="p" git="g""#
            )),
            "no ref"
        );
        assert!(
            refused(&format!(
                r#"{tree}
            source "a" path="p" git="g" ref="r"
            source "a" path="q" git="g" ref="r""#
            )),
            "two named a"
        );
        assert!(refused(&format!("{tree}\nother")), "unknown node");
    }

    #[test]
    fn a_ref_is_a_commit_only_as_a_full_id() {
        assert!(is_commit("0123456789abcdef0123456789abcdef01234567"));
        assert!(!is_commit("0123456"));
        assert!(!is_commit("main"));
    }

    #[test]
    fn an_annotated_tag_resolves_to_its_commit() {
        let listing = "aaa\trefs/heads/v1\nbbb\trefs/tags/v1\nccc\trefs/tags/v1^{}\n";
        assert_eq!(remote_commit(listing, "v1").as_deref(), Some("ccc"));
        assert_eq!(
            remote_commit("bbb\trefs/tags/v1\n", "v1").as_deref(),
            Some("bbb")
        );
        assert_eq!(
            remote_commit("aaa\trefs/heads/main\n", "main").as_deref(),
            Some("aaa")
        );
        assert_eq!(remote_commit("", "main"), None);
    }

    #[test]
    fn the_sources_dependencies_on_the_tree_are_patched_to_its_crates() {
        let tree: DocumentMut = r#"
            [workspace.dependencies]
            libuser = { path = "userspace/runtime", package = "vesper-user-runtime" }
            log-client = { path = "libs/log-client" }
            anyhow = { version = "1.0" }
        "#
        .parse()
        .unwrap();
        let source: DocumentMut = r#"
            [workspace.dependencies]
            libuser = { git = "https://example.org/tree.git", branch = "develop", package = "vesper-user-runtime" }
            log-client = { git = "https://example.org/tree.git" }
            anyhow = { version = "1.0" }
            room = { path = "room" }
            other = { git = "https://example.org/other.git" }
        "#
        .parse()
        .unwrap();
        let config: DocumentMut = patch(
            &tree,
            &source,
            "https://example.org/tree.git",
            Path::new("/tree"),
        )
        .unwrap()
        .parse()
        .unwrap();
        let patches = config["patch"]["https://example.org/tree.git"]
            .as_table()
            .unwrap();
        assert_eq!(patches.len(), 2);
        assert_eq!(
            patches["libuser"]["path"].as_str(),
            Some("/tree/userspace/runtime")
        );
        assert_eq!(
            patches["libuser"]["package"].as_str(),
            Some("vesper-user-runtime")
        );
        assert_eq!(
            patches["log-client"]["path"].as_str(),
            Some("/tree/libs/log-client")
        );
        assert!(patches["log-client"].get("package").is_none());

        let unknown: DocumentMut = r#"
            [workspace.dependencies]
            missing = { git = "https://example.org/tree.git" }
        "#
        .parse()
        .unwrap();
        patch(
            &tree,
            &unknown,
            "https://example.org/tree.git",
            Path::new("/tree"),
        )
        .unwrap_err();
    }
}
