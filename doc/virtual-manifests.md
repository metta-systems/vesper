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
- `metta-doom` is not rehearsed: it is a repo of its own already (vesper-doom), which `alruna` checks out and builds against this tree ([split.md](split.md#decisions), decision 14). Wood still uses `compositor-core`, which is in `metta-gui`, outside its planned graph.
- `.if` files are found only through the include directories the build tooling passes to Meddle: `alruna` knows the shape of the build. Build scripts and interface files never include a parent path (`..`). The directories are listed once, in `build/profiles.kdl`; in a virtual workspace each is looked up in the repo's own copy, then in those of the repos it depends on. Every cargo run that builds interfaces goes through `alruna`, host tests included; rust-analyzer gets the directories through its own settings.
- A build sees the interface directories of its own repo and of the repos it depends on, never of the others in the image. Image assembly needs none: it matches the imports and exports the ELFs record.
- Every repo keeps its interfaces in `interfaces/` at its root, as this tree does, so the one directory name in `build/profiles.kdl` covers all repos. A repo manifest that lists its own interface directories may come later, for repos with a more complex layout.
- An interface name found in two include directories (different files) fails the build: which one is meant is never left to the order of the directories. Two paths to the same file (a symbolic link) count once. Loud failure is the default.

Maintainer decisions, 2026-12-20, on what the virtual check failed on:

- The tests of `libs/print` and `libs/address` are host tests: they use nothing of the target. The
  device test harness `tests/common` serves only nucleus crates, and the nucleus claims it where it
  is.
- `libs/image-build` has no test that reads the repository's image lists: each kernel's build script
  checks its list, with what it includes, against the schema, and the virtual check builds every
  kernel.
- The 8x8 console font belongs to `metta-gui`, at `libs/graphics/fonts/font8x8.bin`: its readers
  draw with `libs/graphics`.
- `midi-player`, the synthesiser's test program, belongs to `metta-synth`, with its song test; the
  midi-test kernel bundles it.
- The `libs/devicetree` tests read fixtures made for their cases, in `libs/devicetree/tests/fixtures`:
  device tree sources compiled with dtc (`just devicetree-fixtures`), both committed. The checks of
  the board trees themselves (they index in `INDEX_BUFFER_BYTES`, their device regions fit
  Kickstart's array, `Soc::fallback_boot_hardware` is what they say) are the BSP's tests, in
  `drivers/rpi-board-trees` beside the trees.
- The BSP config names the roles lists the BSP carries (`roles "kernel/kickstart/roles.compdl"` in
  `build/bsp/raspberry-pi.kdl`), and `alruna` resolves them: in the tree, in the tree; in a virtual
  check, in the one repo whose copy carries each. It hands every build their paths in `VESPER_ROLES`,
  and the image build merges them into every image list, as if each included them. No image list
  names them, and a build that does not go through `alruna` fails.

Maintainer decisions, 2026-12-22 ([split.md](split.md#decisions), decision 15):

- The kickstart binary bundles its boot set and the image list `alruna` hands it (Kickstart's
  `image` feature, which the test kernels leave off). In a virtual check each repo names its own
  list (`image` in its manifest): `vesper-nucleus` hands its boot set, so the binary builds there
  with nothing else, and `vesper` hands `images/vesper.compdl` and builds the binary with it. A repo
  without one hands none. A build step takes `features=`, and `clippy-features` turns features on
  for a repo's clippy (`kickstart/image` in `vesper-nucleus`, so the binary is linted).
- `vesper` builds the kickstart binary in `vesper-nucleus`'s workspace (`in="vesper-nucleus"` on
  the build step), handing it `vesper`'s list: cargo takes features only for its workspace's own
  packages and builds no dependency's binary. After the split this is
  `alruna build --source vesper-nucleus --image images/vesper.compdl kickstart`.
- `kernel/kickstart/platform.compdl` is the BSP's, at the same path.
- The tests are in test sets, one per repo they test, each a virtual manifest of its own
  (`virtual/<repo>-tests.compdl`, [split-repos.md](split-repos.md), open point 4):
  `vesper-nucleus-tests` holds the kernel tests and their programs and depends on `vesper-nucleus`;
  each other set holds the whole-image tests of its repo with their programs and depends on the
  repo and on `vesper-nucleus`.
- The paths in image lists (`include`, a resource's `file`) are looked for in the list's own
  directory, then in the directories `alruna` hands in `VESPER_LIST_DIRECTORIES`: the tree's root;
  in a virtual check, the building repo's copy, then those of the repos it depends on, as for `.if`
  files. Build scripts do not name them, and a build that does not go through `alruna` fails.

Maintainer decisions, 2026-12-23:

- Wood's test and its driver are in `metta-doom-tests`, and the virtual check builds Wood from its
  checkout for it.
- The shell has no `draw` command; draw-demo, the window the compositor's test images move the
  cursor over, is a test program of `metta-gui-tests` (`userspace/tests/compositor/draw-demo`), so
  the shell no longer uses `metta-gui` ([COMPONENTS-46](agentic/components-design.md#components-46-the-shell-does-not-draw)).
- No test set depends on `vesper-nucleus-tests`: a test program reports through
  `libdevice_driver::report`, mailbox-test's table slots are in `mailbox-test-protocol` (the BSP's
  set), and `driver-protocol` holds only driver-test's compatible indices.
- An image list names a file of a source relative to the source's checkout (wood-test's IWAD is
  `wad/doom1.wad`). After the search directories, `VESPER_LIST_DIRECTORIES` lists the checkouts:
  in the tree, of every source of `sources.compdl`; in a virtual check, of the sources the repo's
  builds build in (`source=`). The SoundFont bank is a submodule of vesper-doom, so it comes with
  the checkout.
- The virtual check trims Wood's SoundFont itself: a repo's `generated` node names a file of its
  copy and the tree's recipe that makes it (`_wood-soundfont`, given the file's path), run before
  the builds.
- Each repo publishes a package after its builds, and `vesper` assembles from packages
  ([split.md](split.md#decisions), decision 16), writes `vesper-output.lock` (decision 17), and builds its
  image again from that lock (decision 18).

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
     `kernel/kickstart/roles.compdl` and `platform.compdl` inside `kernel/kickstart`);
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
4. **Build and test.** The files the repos' `generated` nodes name first, each made in its repo's
   copy by a recipe of the tree's Justfile. Then every build of every repo, in list order, into one target directory
   that all repos share (so `-Zbuild-std` builds `core` once, and an image finds the binaries of the
   repos it bundles); then per repo the target clippy, the device tests and the host tests. Every
   step's output goes to a log; the run continues past failures and ends with a list of them.
   Right after its builds, each repo publishes its package into `<target-dir>/packages/<repo>/`:
   every binary of the packages its builds name, at `<triple>/release/<binary>` (a hard-float
   binary under the hard-float target), and the files its `publish` nodes name, at their paths;
   `package.kdl` lists each with the SHA-256 of its contents, after what the package was built with:
   `rustc -V` where its builds ran, the SHA-256 of its cargo commands (program, arguments, directory
   and variables, with the check's directory and the tree's written as `<virtual>` and `<tree>`), and
   the version of every repo of its closure (the tree's `HEAD`, and `dirty` when the tree has
   uncommitted changes) and of every source its builds built in (the checkout's). A repo that `takes` packages
   (`vesper`) first checks that each is published, that they agree on the toolchain and on each
   version, and that no path is in two of them, and writes the record of what was built (`vesper-output.lock`, in its copy):
   its own version, those versions, the toolchain, and each package's listing and settings hashes
   ([split.md](split.md#decisions), decision 17). It binds the BSP's roles lists from the one
   package that publishes each, not from the BSP's copy. A package some repo takes goes into the
   package store, under the hash of its listing (`--store`, by default the tree's
   `target/package-store`). After the assembling repo's own package, its image is built again from
   its lock: the lock's packages are fetched from the store into `<target-dir>/fetched/`, each
   checked against the lock and its listing, and the rebuilt binaries must be byte for byte those
   of the first build (decision 18). Its builds then find
   their image lists' paths only in its own copy and those packages, and their binaries only in the
   packages (`VESPER_ARTIFACT_DIR`, a path list).
   A build step with `source=` builds in the checkout of a source of `sources.compdl` (Wood, for
   `metta-doom-tests`), brought to its ref and patched onto the copies of the crates of the repo's
   closure alone, so the source's dependency on any other crate fails its build. That closure is the
   test set's, which has `metta-gui`, so it does not check Wood's own graph.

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

`just virtual-check --graph-only` reports none against the tables and arrows of
[split-repos.md](split-repos.md).

### Files reached outside a crate (only a copy catches these)

An image list's `include` and `resource` paths are looked up in its own directory, then in the
building repo's copy and those of the repos it depends on (`VESPER_LIST_DIRECTORIES`), or for
`vesper` in its copy and the packages it takes. A list that names a file of a repo outside them
fails in a copy.

`just virtual-check` passes every step.

## Open questions

- **Syntax:** a `repo` node per file, as implemented, or `crate` nodes directly under the `source`.
- **Profiles naming files:** a profile's `target` and `linker-script` name a file in a source
  (`source="vesper-rig" path="userspace/runtime/user.ld"`), or `alruna` looks them up in the
  sources' directories. The virtual check does the second for now: the repo's own copy first, then
  those of the repos it depends on.
- **The generated root as the repo's copy:** whether `alruna` writes it into the tree at the split
  (step 8), so the repo starts with the copy it was tested with.
- **`git` rehearsal:** whether to also build once with `file://` git sources before step 8.

## Not covered

How Wood should stop depending on `compositor-core`; which items move out of
`libs/device-driver` (open point 7); where the test sets live after the split (open point 4).
