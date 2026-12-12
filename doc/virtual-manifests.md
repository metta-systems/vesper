# Virtual manifests in `alruna`

Research for [step 4](split.md#step-4-prove-the-boundaries): build every future repo of
[split-repos.md](split-repos.md) as a workspace of its own, before any crate moves. Nothing here is
decided; the proposals are marked as such, and the questions are at the end.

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

`alruna` builds such a source as if it were a separate checkout: it makes a workspace with copies of
the listed crates, and lets them reach only their own repo and the repos named by `depends`. A crate
that reaches anything else fails now, in this tree, instead of after the move.

## What `alruna` does with a virtual source (proposal)

1. **Coverage.** Every package of the tree is listed by exactly one virtual manifest (or is marked as
   staying behind). The same check passed by hand for [split-repos.md](split-repos.md).
2. **Graph check, before cargo.** From `cargo metadata` of the tree, every path dependency (normal,
   build and dev) must stay inside its repo or go to a repo its manifest `depends` on. `alruna`
   reports every violation at once. Cargo would stop at the first one, with an error about a missing
   `workspace.dependencies` entry that does not say which boundary was crossed.
3. **Materialize.** For each repo, a fresh directory `target/virtual/<repo>/` with:
   - a **copy** of each listed crate (without `target/`), at the same relative path;
   - the listed files;
   - a generated root `Cargo.toml`: `[workspace] members`, then `[workspace.package]`,
     `[workspace.lints]` and `[profile.*]` from `alruna`'s settings, then `[workspace.dependencies]`
     with the outside crates as in the tree, the repo's own crates as `path`, and the crates of the
     repos it depends on as `path = "../<repo>/<crate>"`, the sibling virtual workspace. Nothing else
     is listed, so a crate cannot inherit a dependency its repo does not have;
   - the tree's `Cargo.lock`, so outside crates keep their versions (cargo drops what is unused).
4. **Build and test** each repo in dependency order with `--offline`, from inside its directory,
   with the profiles `alruna build` already uses.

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
| The build scripts of 18 components (all drivers with imports, the shell, midi-synth) | `../../interfaces`, as the search path for `.if` files in `imports.if` | The `.if` files are in `vesper-interfaces`; the component's repo has no `interfaces/` directory |
| Kickstart and every test kernel (`bundle_components("image.compdl", &["../.."])`) | the whole tree, to find component crates of image lists | The components are in other repos; this is step 5's fetch |
| `libs/devicetree` tests | `targets/*.dtb`, `tools/makesd/boot/*.dtb` | The device trees are in the BSP or `vesper-build` |
| `libs/graphics` tests | `kernel/kickstart/resources/font8x8.bin` | The font is in the nucleus |
| `libs/image-build` | `schemas/component-list.schema.kdl` | `schemas/` is not in any table yet |
| `userspace/tests/audio/midi-player` tests | `userspace/midi-synth/fixtures/` | The fixture is in `metta-synth` |
| `alruna`'s profiles | `targets/*.json`, `linker/*.ld`, `userspace/runtime/user.ld`, `bin/chainboot/src/link.ld`, relative to where `alruna` runs | Each file belongs to one repo, so a profile has to name the source that holds it |

## Open questions

- **Where the virtual manifests live:** `virtual/` at the top of the tree, or `build/virtual/`.
- **Syntax:** a `repo` node per file as above, or `crate` nodes directly under the `source`.
- **Dev-dependencies:** do they count for the graph? If yes, the device tests of `libs/print` and
  `libs/address` move to the nucleus, or the test harness moves to a rig.
- **`.if` files across repos:** how a component's build script finds the `.if` files of the
  interfaces it imports. Options: (a) each interface crate exports its `.if` directory to dependents
  through `links` and `cargo::metadata`, read as a `DEP_*` variable; (b) `libmeddle` finds them from
  `cargo metadata` of the component's dependencies; (c) `alruna` passes a search path.
- **Profiles naming files:** a profile's `target` and `linker-script` name a file in a source
  (`source="vesper-rig" path="userspace/runtime/user.ld"`), or `alruna` looks them up in the
  sources' directories.
- **The generated root as the repo's copy:** whether `alruna` writes it into the tree at the split
  (step 8), so the repo starts with the copy it was tested with.
- **`git` rehearsal:** whether to also build once with `file://` git sources before step 8.
- **The Justfile:** whether `just test` calls `alruna` for the virtual builds, so step 4's "`just
  test` must still pass" covers them.

## Not covered

How the shell and Wood should stop depending on `compositor-core`; which items move out of
`libs/device-driver` (open point 7); building the test kernels outside the nucleus (open point 4).
