//! The package store: every package an image can be made of, kept by the
//! SHA-256 of its listing (`<store>/<repo>/<listing hash>/`), so that a lock
//! names exactly the packages to fetch (`doc/split.md`, decisions 16 and 17).
//!
//! Until there is a remote store, the store is a directory, by default
//! [`DEFAULT`] in the tree. A package goes in, and comes out, through
//! [`copy_package`], which checks every file against its listing.

use {
    crate::repos::{
        PACKAGE_LISTING, arguments, document, exactly, read_text, sha256, text_property,
    },
    anyhow::{Context, Result, bail},
    std::{
        fs,
        path::{Path, PathBuf},
    },
};

/// The store when none is named, relative to the tree.
pub const DEFAULT: &str = "target/package-store";

/// Put the package `name` at `package` into `store`, under the hash of its
/// listing, unless it is there already.
///
/// # Errors
///
/// An unreadable or malformed listing, a file that does not match it, or a
/// copy that fails.
pub fn put(name: &str, package: &Path, store: &Path) -> Result<()> {
    let hash = sha256(read_text(&package.join(PACKAGE_LISTING))?.as_bytes());
    let kept = store.join(name).join(&hash);
    if kept.join(PACKAGE_LISTING).is_file() {
        return Ok(());
    }
    copy_package(package, &kept)
}

/// Fetch the packages the lock `lock` names from `store` into `into`, each
/// made anew at `into/<repo>`; where they are, in the lock's order. A package
/// must be in the store under the lock's listing hash, and every file must
/// match its listing.
///
/// # Errors
///
/// A malformed lock, a package the store does not have, a listing whose hash
/// is not the lock's, or a file that does not match the listing.
pub fn fetch(lock: &str, store: &Path, into: &Path) -> Result<Vec<PathBuf>> {
    let mut fetched = Vec::new();
    for node in document(lock)?.nodes() {
        if node.name().value() != "package" {
            continue;
        }
        let [name] = exactly(arguments(node)?, "a lock's `package` names one repo")?;
        let hash = text_property(node, "listing")?
            .with_context(|| format!("the lock's package `{name}` has no listing hash"))?;
        let kept = store.join(&name).join(&hash);
        let listing = read_text(&kept.join(PACKAGE_LISTING)).with_context(|| {
            format!(
                "the store {} has no package `{name}` {hash}",
                store.display()
            )
        })?;
        if sha256(listing.as_bytes()) != hash {
            bail!(
                "the listing of `{name}` in {} is not the one the lock names ({hash})",
                kept.display()
            );
        }
        let destination = into.join(&name);
        if destination.exists() {
            fs::remove_dir_all(&destination)?;
        }
        copy_package(&kept, &destination)?;
        fetched.push(destination);
    }
    Ok(fetched)
}

/// Copy the package at `from` to `to`: its listing and every binary and file
/// the listing names, each checked against its hash first. Nothing else of
/// `from` is copied.
///
/// # Errors
///
/// An unreadable or malformed listing, a missing file, a file whose contents
/// do not match its hash, or a copy that fails.
fn copy_package(from: &Path, to: &Path) -> Result<()> {
    let listing = read_text(&from.join(PACKAGE_LISTING))?;
    for node in document(&listing)?.nodes() {
        if !matches!(node.name().value(), "binary" | "file") {
            continue;
        }
        let [path] = exactly(arguments(node)?, "a package's entry has one path")?;
        let hash = text_property(node, "hash")?
            .with_context(|| format!("{}: `{path}` has no hash", from.display()))?;
        let source = from.join(&path);
        let contents =
            fs::read(&source).with_context(|| format!("reading {}", source.display()))?;
        if sha256(&contents) != hash {
            bail!("{} does not match its listing", source.display());
        }
        let destination = to.join(&path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&destination, contents)?;
    }
    fs::create_dir_all(to)?;
    fs::write(to.join(PACKAGE_LISTING), listing)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use {
        super::{fetch, put},
        crate::repos::sha256,
        std::fs,
    };

    /// A package goes into the store under its listing's hash and comes out
    /// whole into a fresh directory; a lock naming another listing, a package
    /// the store lacks, or a file changed in the store is refused.
    #[test]
    fn a_package_is_kept_and_fetched_by_its_listing() {
        let scratch = std::env::temp_dir().join(format!("alruna-store-{}", std::process::id()));
        let package = scratch.join("package");
        fs::create_dir_all(package.join("triple/release")).unwrap();
        fs::write(package.join("triple/release/mailbox"), "elf").unwrap();
        fs::write(package.join("stray"), "not listed").unwrap();
        let listing = format!(
            "toolchain \"rustc 1.0\"\nbinary \"triple/release/mailbox\" hash=\"{}\"\n",
            sha256(b"elf")
        );
        fs::write(package.join("package.kdl"), &listing).unwrap();
        let store = scratch.join("store");
        put("bsp", &package, &store).unwrap();
        let hash = sha256(listing.as_bytes());
        assert!(
            store
                .join("bsp")
                .join(&hash)
                .join("triple/release/mailbox")
                .is_file()
        );
        assert!(!store.join("bsp").join(&hash).join("stray").exists());
        // Already kept: nothing to do.
        put("bsp", &package, &store).unwrap();

        let lock =
            format!("repo image commit=c0ffee\npackage bsp listing=\"{hash}\" settings=\"5e77\"\n");
        let into = scratch.join("fetched");
        assert_eq!(fetch(&lock, &store, &into).unwrap(), [into.join("bsp")]);
        assert_eq!(
            fs::read_to_string(into.join("bsp/triple/release/mailbox")).unwrap(),
            "elf"
        );

        let other = format!("package bsp listing=\"{}\"", sha256(b"other"));
        fetch(&other, &store, &into).unwrap_err();
        fetch(&format!("package gui listing=\"{hash}\""), &store, &into).unwrap_err();
        fs::write(
            store.join("bsp").join(&hash).join("triple/release/mailbox"),
            "changed",
        )
        .unwrap();
        let changed = fetch(&lock, &store, &into).unwrap_err();
        assert!(changed.to_string().contains("does not match"), "{changed}");
        // A changed listing no longer has the lock's hash.
        fs::write(
            store.join("bsp").join(&hash).join("package.kdl"),
            "toolchain \"x\"",
        )
        .unwrap();
        fetch(&lock, &store, &into).unwrap_err();
        fs::remove_dir_all(&scratch).unwrap();
    }

    /// A package whose file does not match its listing is not put in the store.
    #[test]
    fn a_package_that_does_not_match_its_listing_is_not_kept() {
        let scratch = std::env::temp_dir().join(format!("alruna-store-bad-{}", std::process::id()));
        fs::create_dir_all(&scratch).unwrap();
        fs::write(scratch.join("mailbox"), "elf").unwrap();
        fs::write(
            scratch.join("package.kdl"),
            format!("binary mailbox hash=\"{}\"", sha256(b"other")),
        )
        .unwrap();
        put("bsp", &scratch, &scratch.join("store")).unwrap_err();
        fs::remove_dir_all(&scratch).unwrap();
    }
}
