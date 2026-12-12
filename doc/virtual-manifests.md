# Virtual manifests in `alruna`

For [step 4](split.md#step-4-prove-the-boundaries): build every future repo of [split-repos.md](split-repos.md) as a workspace of its own, before any crate moves. `just virtual-check` runs it, and `just test` ends with it.

## Decisions

Maintainer decisions, 2026-12-12:

- The virtual manifests live in `virtual/` at the top of the tree; `virtual/split.compdl` lists them.
- Dev-dependencies count for the graph, like normal and build dependencies.
- Each repo gets a full build and its tests: clippy for the target, every binary with its profile, the device tests in QEMU and the host tests. The QEMU end-to-end runs of the test kernels stay in the tree's Justfile until [7a](split.md#steps-7-and-8-the-split).
- `just test` runs the virtual check too, so it fails until every finding is fixed.
- The workspaces are made outside the tree (the temporary directory's `vesper-virtual`), so the tree's `.cargo/config.toml`, `clippy.toml`, toolchain file and Justfile do not leak into the copies; `alruna` writes their own.
- The build output is removed after each run (`--keep` keeps it for the next), and `just virtual-clean` removes everything.
- `metta-doom` is checked like the others for now, its files copied out of the Wood submodule. Later it will be completely independent and tested on its own.
- `.if` files are found only through the include directories the build tooling passes to Meddle: `alruna` knows the shape of the build. Build scripts and interface files never include a parent path (`..`). The directories are listed once, in `build/profiles.kdl`; in a virtual workspace each is looked up in the repo's own copy, then in those of the repos it depends on. Every cargo run that builds interfaces goes through `alruna`, host tests included; rust-analyzer gets the directories through its own settings.
- A build sees the interface directories of its own repo and of the repos it depends on, never of the others in the image. Image assembly needs none: it matches the imports and exports the ELFs record.
- Every repo keeps its interfaces in `interfaces/` at its root, as this tree does, so the one directory name in `build/profiles.kdl` covers all repos. A repo manifest that lists its own interface directories may come later, for repos with a more complex layout.
- An interface name found in two include directories (different files) fails the build: which one is meant is never left to the order of the directories. Two paths to the same file (a symbolic link) count once. Loud failure is the default.

## The idea

A source in a `.compdl` list can point at a **virtual manifest** instead of a repo:

```kdl
source "vesper-rig" rel="virtual/vesper-rig.compdl"
```

The virtual manifest names the crates that will make up the repo, where they are today:

```kdl
// virtual/vesper-rig.compdl (proposed syntax)
repo "vesper-rig" {
    depends "vesper-build"
    crate "libs/object"
    crate "libs/syscall"
    crate "userspace/runtime"
    // ...
    file "linker/example.ld"   // a non-crate file the repo will hold, if any
}
```

`alruna` builds such a source as if it were a separate checkout: it makes a workspace with copies of the listed crates, and lets them reach only their own repo and the repos named by `depends`. A crate that reaches anything else fails now, in this tree, instead of after the move.

## What `alruna virtual` does

1. **Coverage.** Every package of the tree is listed by exactly one virtual manifest (or is marked as
   staying behind). The same check passed by hand for [split-repos.md](split-repos.md).
2. **Graph check, before cargo.** From `cargo metadata` of the tree, every path dependency (normal,
   build and dev) must stay inside its repo or go to a repo its manifest `depends` on. `alruna`
   reports every violation at once. Cargo would stop at the first one, with an error about a missing
   `workspace.dependencies` entry that does not say which boundary was crossed.
3. **Materialize.** For each repo, a fresh directory `vesper-virtual/<repo>/` in the temporary
   directory, with:
   - a **copy** of each listed crate and file (without `target/`), at the same relative path, less
     what another repo claims inside it (`drivers/usb/protocol` inside `drivers/usb`,
     `kernel/kickstart/roles.compdl` inside `kernel/kickstart`);
   - a generated root `Cargo.toml`: `[workspace] members`, then `[workspace.package]`,
     `[workspace.lints]` and `[profile.*]` from the tree, then `[workspace.dependencies]` with the
     outside crates as in the tree, the repo's own crates as `path`, and every other repo's crates as
     `path = "../<repo>/<crate>"`, the sibling workspace. Cargo reads the manifest of every path
     dependency and stops the whole workspace at the first it cannot resolve, so leaving out the
     repos a repo does not depend on would hide everything behind one crossing; the graph check
     reports those instead;
   - a crate that is a workspace of its own today (`tools/if_lsp`, Room) loses its `[workspace]`
     table and joins as a member;
   - the tree's `Cargo.lock`, `rust-toolchain.toml` and `clippy.toml`, and a `.cargo/config.toml`
     whose test runner is the tree's `just _test-runner` (the CI recipes of `vesper-build`).
4. **Build and test.** Every build of every repo first, in list order, into one target directory
   that all repos share (so `-Zbuild-std` builds `core` once, and an image finds the binaries of the
   repos it bundles); then per repo the target clippy, the device tests and the host tests. Every
   step's output goes to a log; the run continues past failures and ends with a list of them.

The generated root is also the first version of the copy of profiles, lints and dependency versions
that each repo keeps for its own CI ([split.md, build configuration](split.md#build-configuration)).
`alruna` makes it, so it cannot drift from the settings it injects.

## What the experiments showed

Toy workspaces in a scratch directory, cargo 1.102.0-nightly (2026-11-15):

| Setup | Result |
|---|---|
| Member **symlinked** into the virtual workspace, its source does `include_bytes!("../../../data/x")` | Builds: `..` resolves through the real tree, so the reach outside the repo is **hidden** |
| Member **copied** | Fails: `couldn't read libs/base/src/../../../data/secret.bin`, as it will after the move |
| Workspace inheritance (`{ workspace = true }`) in a symlinked or copied member | Resolves against the virtual root |
| `path` dependency on a crate of a **sibling** virtual workspace, which itself inherits from its own root | Builds, offline |
| `git` dependency on a made-up URL with `[patch."<url>"]` to a path, in the manifest, in `.cargo/config.toml` or by `--config` | **Fails**, also offline: cargo loads the original git source before applying the patch |
| `git` dependency on a local `file://` repo (the sibling copy after `git init` and one commit), patched to its path | Builds |

So: **copy, never symlink**. And the cross-repo dependencies are plain `path` dependencies
(proposal). Rehearsing the real `git` dependencies needs a local git repo of each sibling, which
`alruna` can make, but that only tests cargo, not our boundaries; it can wait for step 8.

A dry run on real crates: a virtual `vesper-rig` with the twelve crates of its table, `cargo
metadata --offline`, stops at once with ``error inheriting `libboot` from workspace root manifest's
`workspace.dependencies.libboot` `` in `libs/print`, the first of the violations below.

Copying is cheap: all source directories together are about 20 MB, most of it `tools/` (makesd's
boot files).

## What a virtual build would catch today

### Dependencies across the planned repo graph

From `cargo metadata` against the tables and arrows of [split-repos.md](split-repos.md):

| From | To | Dependencies |
|---|---|---|
| `vesper-rig` | `vesper-nucleus` | `libs/print` and `libs/address` have dev-dependencies on `libs/boot`, `libs/console`, `libs/log`, `libs/test`: their device tests run on the kernel's test harness |
| `vesper-rig` | `vesper-driver-rig` | `libs/device-driver` on `libs/cpu` (`MAX_CPUS`); `libs/heap` on `libs/device-driver` ([open point 7](split-repos.md#open-points)) |
| `vesper-interfaces` | `vesper-driver-rig` | `libs/log-client` on `libs/device-driver` (open point 7) |
| `metta-system`, `metta-gui`, `metta-synth`, `metta-doom` | `vesper-driver-rig` | the dispatcher, log server, shell, compositor, framebuffer, midi-synth and Wood on `libs/device-driver` (open point 7) |
| `metta-system` | `metta-gui` | `userspace/shell` on `compositor-core` and `libs/graphics` |
| `metta-doom` | `metta-gui` | `userspace/wood/vesper` on `compositor-core` |

The split of `libs/device-driver` clears most rows. The shell and Wood using `compositor-core`, and
the rig's device tests using the nucleus's test harness, are new.

### Files reached outside a crate (only a copy catches these)

| Who | Reaches | Why it breaks |
|---|---|---|
| Room (`userspace/wood/room/Cargo.toml`) | `vesper-synth = { path = "../../synth" }` | A relative path out of `metta-doom`; Room is a workspace of its own |
| The device tests of `libs/print`, `libs/address`, `libs/locking`, `libs/exception`, `kernel/nucleus` | the top-level `tests/common/mod.rs` | It is in no repo |
| `libs/image-build`'s schema test | every `.compdl` under `../../kernel` | The kernel's lists are in the nucleus |
| Kickstart and every test kernel (`bundle_components("image.compdl", &["../.."])`) | the whole tree, to find component crates of image lists | The components are in other repos; this is step 5's fetch |
| `libs/devicetree` tests | `targets/*.dtb`, `tools/makesd/boot/*.dtb` | The device trees are in the BSP or `vesper-build` |
| `libs/graphics` tests | `kernel/kickstart/resources/font8x8.bin` | The font is in the nucleus |
| `libs/image-build` | `schemas/component-list.schema.kdl` | `schemas/` is not in any table yet |
| `userspace/tests/audio/midi-player` tests | `userspace/midi-synth/fixtures/` | The fixture is in `metta-synth` |

## Open questions

- **Syntax:** a `repo` node per file, as implemented, or `crate` nodes directly under the `source`.
- **The device tests of `libs/print` and `libs/address`:** they use the nucleus's test harness, so
  they move to the nucleus, or the harness moves to a rig.
- **Profiles naming files:** a profile's `target` and `linker-script` name a file in a source
  (`source="vesper-rig" path="userspace/runtime/user.ld"`), or `alruna` looks them up in the
  sources' directories. The virtual check does the second for now: the repo's own copy first, then
  those of the repos it depends on.
- **The generated root as the repo's copy:** whether `alruna` writes it into the tree at the split
  (step 8), so the repo starts with the copy it was tested with.
- **`git` rehearsal:** whether to also build once with `file://` git sources before step 8.

## Not covered

How the shell and Wood should stop depending on `compositor-core`; which items move out of
`libs/device-driver` (open point 7); building the test kernels outside the nucleus (open point 4).
