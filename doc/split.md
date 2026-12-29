# Splitting the Vesper repo, and generic platform images

## Goal

This document plans two changes. Each one shapes the other, so they are planned together.

1. **Split the repository.** Today the kernel, the SDK, the interfaces, the drivers and the userspace components all live in this one repo. Each group moves to a repo of its own. The `vesper` repo stays as the place where images are put together: it lists the parts, pins their exact versions and packs them into images.
2. **Build one image per platform.** Today each image is built for one purpose, such as a test or a demo. Instead, an image is built for a platform, such as "Raspberry Pi". It holds only what it needs to start the SD card and read its filesystem. Everything else is loaded from the card. The aim is a general-purpose OS that can be extended the way a PC or phone OS can.

Platforms we want beyond the Raspberry Pi 2 to 5: stm32mp1, RISC-V, x86_64, and perhaps 32-bit armv7 and x86 (someone outside the project has already ported Vesper to armv7).

The repos are split only after the boundaries between the parts hold inside this repo.

## What is left

Each open item has a label (`2a`, `6a`, ...); work and prompts refer to it by that label. Everything up to step 7 happens inside this repo.

### Next steps, in order

| Order | Item | State |
|---|---|---|
| 1 | **4** Prove the boundaries | done 2026-12-23: `just virtual-check` passes every step, and `just test` passes |
| 2 | **5** Assembly in `alruna` | fetching Wood, packages, the lock file, building from a lock (decisions 14, 16–18), **5c** and **5d** are done; **5b** waits for step 6 (decision 19) |
| 3 | **6a–6e** Boot set and system volume | **6a**, **6b**, **6c** and **6e** are done (**6c** in QEMU, not yet on the boards); **6d** is not started |
| 4 | **2a** The archive as a separate boot file | done: `kernel8.img` holds what brings the card up, and the rest loads from `boot.archive` |
| 5 | **7a, 7b**, then **8** The split | **7b** is half done (the recipes are split by repo, the workspace-wide ones are not); **7a** and **8** after 5 and 6 |
| — | **2b** SDK version check at assembly | waits for an SDK repo (step 8) |

### Step 2: components describe themselves

- **2a** Done: the archive compiled into the image through a generated `components.rs` holds only the boot set and what brings the card up (`images/kickstart.compdl`), and the rest is in `boot.archive` on the card (decision 25):
  - `alruna build-image` writes `boot.archive` with image-build's `boot-archive`, without Kickstart's build: every entry of the image list (`images/vesper.compdl`), with the process the list names `primary` in its header ([the boot archives](agentic/components-design.md#the-boot-archives)).
  - Its payload is LZ4-compressed ([COMPONENTS-59](agentic/components-design.md#components-59-bootarchive-is-lz4-compressed-and-unpacked-whole)), to about 38% of its size.
  - `just build` puts it beside the kernel as `target/images/kernel-<config>.archive`, and `just sdimage` puts it on the card as `boot.archive`.
  - `just boot` sends it through chainboot, and Kickstart unpacks and checks it ([COMPONENTS-60](agentic/components-design.md#components-60-chainboot-sends-bootarchive-after-the-kernel)). The component loader loads it, or else the card's copy ([COMPONENTS-61](agentic/components-design.md#components-61-one-loading-pass-per-archive-in-kickstart-first)).
- **2b** Assembly does not check which SDK version a component was built with. There is nothing to record until the SDK has a repo and versions of its own. A package already records the version of every repo of its closure, `vesper-rig` among them, and assembly refuses packages that disagree (decision 17); until the split, that version is the tree's commit.

### Step 4: prove the boundaries

- **4** Build the interfaces, the drivers and userspace as separate cargo workspaces, without `kernel/`. `just test` must still pass. Done: every future repo builds and tests as a workspace of its own, and `just test` ends with that check. What it failed on along the way, and where each part went: [virtual-manifests.md](virtual-manifests.md).

### Step 5: assembly in `alruna`

- **5** Teach `alruna` to fetch sources, write the lock file, check images and pack them ([Assembly](#assembly)). Each component builds with the `interfaces/` of its own source and of the sources it depends on, from the fetched checkouts ([virtual-manifests.md](virtual-manifests.md#decisions)). What works:
  - Fetching, for one source, Wood (decision 14). The other sources are directories of this repo until they become repos (step 8).
  - Each repo publishes a package and `vesper` assembles from packages (decision 16). It refuses packages built with another toolchain or against another version of a repo (decision 17).
  - `alruna build-image --boards <boards> [--variants <variants>]` (decisions 20 and 22), which `just build` runs, builds the image from the tree's directories into `target/<config>`, such as `target/<boards>` or `target/<boards>-qemu`: each repo the image is made of in the tree's workspace, cut into its package and put into the store, then the image from those packages, the record of what was built (`vesper-output.lock`), and the image again from that record. The virtual check only builds, lints and tests each repo's workspace; `vesper`'s image there is still built only from the packages it takes.
  - Checking the image: image-build's import and target checks run on the packages' ELFs when `vesper`'s kickstart build bundles them.
  - **5a** An image is built from a lock (decision 18): `alruna assemble --lock vesper-output.lock --image images/vesper.compdl` fetches the record's packages from the store, checks them and builds the kickstart binary from them. `build-image` builds its image a second time from its record, byte for byte the same.
  - **5c** The BSP's roles lists reach `vesper` from the BSP's package, which publishes them.
  - **5d** A package's settings hash does not depend on where the check or the tree is: every path in the cargo commands it hashes is under one of the two, written as `<virtual>` or `<tree>`. The BSP's package hashes the same in three check directories.

  What is left:
  - **5b** Pack: write the boot set's archive and the system volume's packages, which makesd puts on the card. Waits for step 6 (decision 19). Until then, `boot.archive` reaches the card through `just sdimage` (**2a**), not an `alruna pack` command.
  - Open: whether every test set publishes a package. Each copies its test kernels on every run, and nothing takes them.

### Step 6: boot set and system volume

This step lets an image load components from the card. It needs:

- **6a** a read-only filesystem server, FAT32 first (decision 21), done: `fat-fs` and `fs_v1` ([COMPONENTS-47 to COMPONENTS-49](agentic/components-design.md#the-filesystem-server)), which Vesper's image bundles and the shell's `ls` and `cat` use;
- **6b** Kickstart's wiring code as a library that also runs in userspace: done: `libs/component-loader` loads and wires components on invocations, over an environment Kickstart and the EL0 loader each provide ([COMPONENTS-38](agentic/components-design.md#components-38-a-loading-crate-on-invocations-and-kickstarts-bootstrap-layer));
- **6c** a component loader: done in QEMU: one loading pass per archive, run by Kickstart and then by the EL0 loader, `userspace/component-loader` ([COMPONENTS-61](agentic/components-design.md#components-61-one-loading-pass-per-archive-in-kickstart-first)); the boards are left in [its plan](agentic/components-implementation-plan.md#components-61-the-component-loader-split-item-6c);
- **6d** a way to find components that were loaded after boot;
- **6e** a root dispatcher and exporter tables that accept components arriving later: done ([COMPONENTS-63](agentic/components-design.md#components-63-a-thread-that-starts-after-boot-joins-the-root-dispatcher-by-a-call), [COMPONENTS-64](agentic/components-design.md#components-64-a-client-that-loads-after-boot-is-appended-to-its-exporters-init-page)).

The first milestone is reached in QEMU: an image that does not contain the shell loads it from the card and starts it (`just _test-shell`).

### Steps 7 and 8: the split

First move out `vesper-bsp-bcm` (the Raspberry Pi drivers), together with the SDK and interfaces repos it needs (**8**). Then move the rest. Two things must change before that:

- **7a Test kernels.** Every test kernel is built on kicktest, which links internals of Kickstart and the nucleus. Kernel tests stay with the nucleus. Driver tests and end-to-end tests become a normal platform image plus a test program that reports its result. The checks they make today from the boot Thread (init records, wiring) move into that program or become kernel tests.
- **7b The Justfile.** Its recipes are in `just/`, one file per future repo (`just/<repo>.just`), each holding the recipes of that repo's crates; the Justfile imports them, keeping every recipe's name, and its `test`, `test-host` and `clippy` run each repo's `_test-<repo>`, `_test-host-<repo>` and `_clippy-host-<repo>`. Still to do:
  - `just/workspace.just` spans the repos: the workspace-wide device tests (`_test-device`), clippy (`_cross-clippy`, `_clippy-fp`, `_clippy-artifacts`), `_build-components`, the lints and tests of an area across repos (USB, log, audio, Meddle), the FP/SIMD audit, `doc` and `fmt`.
  - Some recipes use another repo's recipes against the repo table: every test kernel (vesper-nucleus) builds `vesper`'s `_build-drivers`, a test set builds another's programs (board-test builds metta-system-tests' log probe), and `_test-vesper-synth` (metta-synth) needs metta-doom-tests' `_wood-soundfont`.
  - Everything still builds in one cargo workspace and one `target/` directory.

## Decisions

Code and other documents cite these decisions by number.

2026-12-01:

1. **All parts move in lockstep.** A `vesper.lock` file in the assembly repo names one exact set of parts that work together. The SDK has no stable ABI, and interfaces are still changed in place.
2. **About ten repos, grouped by what changes together.** There is no repo per component. A component gets its own repo only when it has a life of its own, like Doom or the synthesiser.
3. **Interfaces get a repo of their own.** The `.if` files, and the crates generated from them, move out of the drivers that define them.
4. **Assembly takes prebuilt ELF files**, not sources.
5. **We write our own fetching tool**, in Rust, driven by the `.compdl` lists. Google's `repo` tool was rejected: it chooses what to check out, but knows nothing about boards, options or what goes into an image.
6. **One generic image per platform.** A small boot set reaches the filesystem, and everything else is loaded from there.
7. **The target CPU is a build setting**, for the kernel and every component alike.
   - A BSP sets the baseline: no higher than what its boards have.
   - Whoever starts the build or the assembly chooses the target features.
   - A component can only say whether it needs hard float.
   - A prebuilt ELF records its architecture and features. Assembly fails when they do not fit what was asked for. An image for several targets accepts a feature if any of those targets has it.
8. **A `vesper-build` repo holds the build settings and tools.** It builds one component (from a named profile) or a whole image. Its command is `alruna` (Ölrún, the valkyrie of magical arts). The assembly and packing tool and the component metadata format belong to it too. Until the split, it is the `build/` directory of this repo.

2026-12-07:

9. **A component describes its interfaces inside its ELF.**
   - The description is encoded with postcard, after a header with a magic value and a format
     version. A reader refuses a version it does not know.
   - **Exports:** the `<interface>_export!` macro that Meddle generates records the name and type code of each exported interface, next to the `.exports` records.
   - **Imports:** the component's build script runs Meddle on its `imports.if` and records them.
   - **FP/SIMD use** follows from the features it was built with (`neon`) and from fp-scan.
   - **Hard float:** a component that needs it says so in its `Cargo.toml`
     (`[package.metadata.vesper] hard-float = true`). `alruna` then builds it with the hard-float profile and tells image-build which binaries are hard-float.
   - **SDK version:** not recorded until there is an SDK repo to version.
10. **An archive replaces the generated statics.**
    - Assembly breaks each component's ELF into its loadable pages and a set of fixed-layout records. The pages are page-aligned, so the read-only ones can be mapped where they lie, without copying. The records come from the ELF's description and the image list's settings.
    - Kickstart (and later the userspace loader) reads the archive where it lies. It needs no memory allocator, no postcard decoder and no ELF parser.
    - An image has one archive, holding everything it bundles: the nucleus, the privileged and cpu-start components, the userspace components and the resources. Every image has Kickstart's boot set, `kernel/kickstart/boot.compdl`: Kickstart's build bundles it before the list it is handed (decision 15), and every test kernel's list includes it.
    - A test kernel names a component by its name in the image list and finds it in the archive at boot.

2026-12-08:

11. **QEMU is a build variant of its own** (`--cfg qemu`, not a cargo feature). The kernel and every component of a QEMU image are built for QEMU only.
    - Components write their normal output only through `log_v1`. The log server sends it to the PL011 UART on hardware, and to semihosting under QEMU (later also to log files). Under QEMU, the log server runs at a higher priority than the components. An image that wants to show component output must include the log server.
    - QEMU images still load the PL011 driver, but only the shell's interactive console and the PL011 tests use it.
    - These still write to semihosting directly: debug output of drivers below the log server (uart-pl011), QEMU-only test checks inside components, panic and exit, the kernel's early console copy, and the test kernels' own output.
12. **The debug kernel is a build variant of its own** (`--cfg debug_kernel`). It turns on the `DebugConsole` capability and lets it be handed to components. A production build contains none of this.
13. **Test images are a build variant of their own** (`--cfg test_image`, set for the whole build of every test kernel). It turns on the report key that a test kernel gives a component (`DriverInit::report`). A production build contains none of this.

2026-12-20:

14. **Wood leaves the tree first, as the first piece of step 5.** The `userspace/wood` submodule is replaced by a checkout that `alruna` fetches.
    - `sources.compdl` names each repo built outside the tree: its path, its git URL and a `ref` (a branch, a tag or a full commit id). There is no pinned commit.
    - Before every build of a source, `alruna` clones it (with its submodules) when it is missing. Otherwise:
      - at a branch or tag, it checks the remote. A checkout already there, or ahead of it, is built as it is. One that is behind fast-forwards. One that went another way fails.
      - at a commit, it checks that commit out.
      - It never moves a checkout with uncommitted changes. When the checkout uses jj, it prints the jj commands that would move it instead of moving it.
      - When the remote cannot be reached, it warns and builds the checkout as it is.
    - Wood is an application with a workspace of its own. It names Vesper's crates as git dependencies, and its own `Cargo.lock` is the authority. When `alruna` builds Wood from this tree, it patches those dependencies to the tree's crates and resolves them in a lock file of its own under `target/`, started over from Wood's whenever Wood's changes.
    - The patch is a bridge for as long as the SDK and the interfaces live in this tree without a stable ABI: the Wood in a test image is built against the same tree as the kernel (decision 1). After the split, Wood builds on its own, and assembly takes its prebuilt ELF (decision 4).

2026-12-22:

15. **Kickstart packages only what boot needs, and is handed the rest.**
    - The kickstart binary stays the kernel the bootloader loads (`kernel=kernel8.img`), in `vesper-nucleus`. It inits the system and starts the init process.
    - Its build bundles its boot set, `kernel/kickstart/boot.compdl`, and the image list `alruna` hands it (`--image`, which it passes in `VESPER_IMAGE`). Without a list the build fails. Built in `vesper-nucleus`, it is handed the boot set alone.
    - Only the binary bundles: the bundling is behind Kickstart's `image` feature, which the binary requires. The test kernels link Kickstart's library without it and bundle their own lists.
    - Vesper's image lists are `vesper`'s: `images/vesper.compdl`, `boot.archive`'s, with the platform's drivers, the compositor and the shell, and `images/kickstart.compdl`, which it names as Kickstart's, with what brings the card up and the root dispatcher. `kernel/kickstart/card.compdl` and `platform.compdl` are the BSP's.
    - The init process is the component loader, bundled in Kickstart's archive: it loads the rest from `boot.archive` (decision 25).

2026-12-23:

16. **Packages are the first piece of step 5 after fetching Wood.** After its builds, each repo publishes a package, and `vesper` assembles its image from packages, not from the other repos' sources.
    - A package holds the binaries the repo's builds make and the files its manifest publishes (the BSP's `kernel/kickstart/platform.compdl`). The rest of the repo stays private.
    - Until the split, a package is a directory under the build's target directory, `target/packages/<repo>/`, with a listing of its files and their hashes. Where packages are stored after the split is still open ([Open decisions](#open-decisions)).
17. **The lock file comes next, written by every build.**
    - A package records what it was built with: the version of every repo of its closure (its own and every repo it depends on, directly or not), the toolchain, and a hash of its resolved build settings. Assembly refuses packages that disagree on a repo's version or on the toolchain. The SDK and interfaces commits of [Lockstep with prebuilt ELFs](#lockstep-with-prebuilt-elfs) are two of those versions.
    - Until the split, the tree's commit stands for every repo's. Wood is a checkout of its own, so its commit is its own.
    - Every image build writes `vesper-output.lock` beside its packages, `target/<config>/vesper-output.lock`: a record of what was built, not an expectation.
    - Hashes are SHA-256, in the package listings too.
18. **An image is built from a lock.**
    - Until there is a remote store, packages are kept in a local store, keyed by the hash of their listing (`<store>/<repo>/<listing hash>/`). By default it is `target/package-store` in the tree, and it can be named.
    - `alruna assemble --lock <file>` fetches the packages a lock names from the store and builds the image from them. Every image build also builds its image again from the record it has just written, and the image must be the same, byte for byte.
    - A fetched package is checked twice: its listing must have the lock's hash, and every file must have its listing's hash. Any mismatch or missing file fails.
19. **Packing waits for the boot set archive and the system volume.**
    - Packing (5b) starts with **2a** and step 6. Until then every component is inside the kickstart binary, and nothing on a card loads anything else.
    - It will be an `alruna pack` command that runs makesd as a separate process. makesd stays a tool of its own in `vesper-build`.
20. **The virtual check only validates boundaries; a build command makes the images.**
    - Images are built from this tree's directories for a while; not everything moves out yet.
    - The virtual check builds, lints and tests each repo's workspace. Of the packages, it keeps only what is a boundary: `vesper`'s image is built only from what the repos it takes publish. The store, the lock and the rebuild from the lock leave it.
    - A separate alruna command builds for a hardware or a QEMU config. It builds in the tree's own workspace, as `just build` does, and cuts each repo's package out of the outputs, using the binaries and files its manifest lists. Both configs do the same steps; the tests are not part of it.
    - The lock alruna writes records what was built, so it is `vesper-output.lock`. The hardware and the QEMU builds are two different builds, so each config writes its own.
    - A committed `vesper.lock` that every build is checked against waits until there is a use for it. So does making the binaries independent of where they are built (`--remap-path-prefix`).

2026-12-24:

21. **The filesystem server reads FAT32 first** (**6a**): the boot partition makesd already writes, with long file names. The firmware needs that partition anyway, so makesd needs no change. exFAT and ext4 wait.
22. **`just build` is `alruna build-image`**, then the raw binary. The command builds every variant `just build` built: none (hardware), `qemu`, `debug_kernel` and `test_image`, at either cargo profile, with the extra rustflags. Every build stores its packages and builds its image a second time from its record.
23. **The local store is pruned by hand.** `alruna prune-store` (`just prune-store`) deletes every package that no configuration's record (`target/<config>/vesper-output.lock`) names. Every image build says how to run it once the store holds more than 500 MiB. The store, the packages and the fetched packages share their files as hard links where the filesystem has them, and copy them otherwise.
24. **The archive says what loads.** A short header names the primary process to load from the archive, and each component lists its dependencies, so they can be pulled from the archive when needed. The loader starts the primary process (the shell, when the archive holds it), and each dependency it lists that no loaded component resolves is looked up in the archive's index and loaded.
25. **Two files boot the system** (**2a**, step 6).
    - `kernel8.img` holds Kickstart with its archive linked in, as today: the nucleus, the privileged components (the interrupt controllers, the CPU start methods), and what brings the card up: its SD controllers' drivers and the filesystem server.
    - `boot.archive`, in the root of the card, holds the main process and the other components. It is loaded from the card through the filesystem server.
    - Under chainboot the host says whether it sends `boot.archive` over the serial line or the card's copy is used. What changes travels, and what stays the same stays on the card.
    - Loading by dependency (decision 24) comes in the same piece of work as the separate file. How the archives are packaged: [components-design.md](agentic/components-design.md#the-boot-archives).

## Three layers of a running system

| Layer | What it holds | How it is delivered | When it changes |
|---|---|---|---|
| **Kernel image** | Kickstart, the nucleus, the privileged components (interrupt controllers, CPU start methods) | `kernel8.img` on the boot partition | with the kernel |
| **Boot set** | the userspace components needed to reach the system volume, and a fallback console | the archive linked into `kernel8.img` (decision 25) | rarely, per platform family |
| **System volume** | every other driver, service and program, and data such as fonts, SoundFonts and WADs | for now `boot.archive`, an archive in the root of the card (decision 25) | at any time, without a new image |

A first boot set for the Raspberry Pi 3 to 5: the root dispatcher, `uart-pl011` and the log server ([COMPONENTS-51](agentic/components-design.md#components-51-the-log-server-is-in-kickstarts-archive)), the mailbox, gpio, `sdhci`, `sdhost-bcm2835`, the filesystem server and the component loader. As today, the device tree decides which drivers start, so a driver for hardware the board lacks does nothing ([COMPONENTS-50](agentic/components-design.md#components-50-drivers-load-by-their-nodes-programs-by-dependency)).

USB, displays, audio, the compositor, the shell and the programs are loaded from the volume. If the volume cannot be read, the boot set must still say so on the UART ([Open decisions](#open-decisions)).

A component has the same format in both places: the same ELF, carrying its own description, is either packed into the boot archive or stored on the volume.

### What still assumes a single-purpose image

| Today | What a platform image needs |
|---|---|
| The archive is compiled into the Kickstart image | Kickstart reads the archive as a separate file, and the loader reads packages from the card |
| Kickstart loads and wires every component once, at EL1, before anything runs | The same wiring code, as a library, also runs in a userspace loader, at any later time |
| An import is connected at boot, or never | An import can be connected later, when the component that exports it arrives |
| `via component <name>` refers to an entry in the image list | Names are looked up in a directory that also knows components loaded later |
| At most 32 driver instances (`MAX_DRIVER_INSTANCES`); exporters and the dispatcher get fixed-size tables at start | Tables that grow, or are refilled, at run time |
| Kickstart gives the root dispatcher all its Threads at start | Threads are added and removed while it runs |
| The boot memory left over (an Untyped) stays with the parked boot Thread, and other free RAM has no capability (MEMORY-1 plans Untypeds for it) | The loader holds RAM Untypeds to give to the components it loads |
| A resource is a file bundled into the image | A resource is a file on the card |
| The image list grants authority (`serial`, `layout`, `pci-host`, `video-memory`, `dispatcher`, `shares-kernel-page`) | Policy on the volume decides, and a package must not be able to grant itself authority |
| The read-only filesystem server (`fat-fs`) copies a file's bytes into a client's buffers through `fs_v1` | The loader takes a package's Frames from it ([COMPONENTS-38](agentic/components-design.md#components-38-a-loading-crate-on-invocations-and-kickstarts-bootstrap-layer)) |
| Nothing is ever unloaded; `KeyTable.Revoke` is not implemented | Loading works without Revoke; replacing or removing a component needs it |
| Each test kernel is an image of its own | A test is a program run in a platform image |

## Repos

[split-repos.md](split-repos.md) lists every crate and the repo it goes to. The table lists source dependencies. Every repo that builds something also uses `vesper-build` as its build tool. Other platform families get a `vesper-bsp-*` repo of their own (for example stm32mp1, or a RISC-V board). An interface used only inside one component can stay with that component.

### Why the lines are drawn here

- **No driver depends on the kernel.** Drivers use the SDK libraries, the userspace runtime and each other's interface crates.
- **Interfaces are what ties drivers together.** Each shared interface lives in `interfaces/<name>/` with its generated crates. What both ends of a channel agree on lives in a library.
- **Changes often cross these lines.** Of 120 recent code commits, 70 touched more than one of: kernel, kernel libraries, SDK, drivers, userspace. With a repo per component, most of those commits would span several repos.
- **`wood` shows what a half-done split costs.** Its `Cargo.toml` has 27 `workspace = true` lines, and it cannot be built outside this tree.

## Lockstep with prebuilt ELFs

- `vesper.lock` records the commit used from each repo. For each package it records a hash of its contents, the SDK and interfaces commits it was built with, and the toolchain. Assembly refuses packages that were built against different versions.
- When the SDK or an interface changes, everything that depends on it is rebuilt, in order: the SDK, the interfaces, then the nucleus, drivers, BSPs, system, GUI and programs. Then the lock file is updated once. The build tool has to drive this, locally and in CI.
- `DriverInit`, the io-channels and the syscalls carry no version number. While everything moves in lockstep, the SDK version covers them. `DriverInit` should carry that version too.
- Every extra target multiplies the number of packages. A package is identified by its resolved build settings, and `vesper.lock` records a hash of these, so changing one profile rebuilds only the packages that use it.

## Build configuration

**Why we need a build tool:** cargo reads profiles only from the root of the workspace it builds, and `.cargo/config.toml` only from the directory it runs in. A dependency cannot pass either of them on to the repos that use it. So `alruna` passes the compiler flags itself, and it builds one component and a whole image by the same rules.

**Each workspace keeps its own copy** of the profiles, lints and dependency versions, so its tests run on their own in CI. When `alruna` builds Vesper, it passes its own settings over those copies and warns about every setting a copy has differently, so that the person building notices and fixes the copy (maintainer decision, 2026-12-11).

| Where | What it holds |
|---|---|
| `vesper-build` | `alruna`, profiles, target specs, toolchain and `build-std` settings, the metadata format, the Meddle compiler |
| multiple BSPs | the boards, their chips, each chip's baseline flags, and the core limit |
| a component | its kind, whether it needs hard float, its features |
| `vesper-rig` | `user.ld` and the Meddle runtime, which change together with the runtime and the ABI |
| `vesper` | image lists, `vesper.lock` |

**Order in which settings apply (proposed):** the architecture's defaults, then the BSP's baseline, then the profile, then what the person building passes. `alruna` prints the result. A profile is a named set of cargo profile, features, cfgs and tuning.

**A baseline is a full set of rustc flags**: the CPU name plus the features the real chip has.

| Board | Baseline |
|---|---|
| rpi3 | `-C target-cpu=cortex-a53 -C target-feature=-aes,-sha2` |
| rpi4 | `-C target-cpu=cortex-a72 -C target-feature=-aes,-sha2` (by the same reasoning as rpi3) |

- **Why `-aes,-sha2`:** on the hard-float target, rustc's `cortex-a53` and `cortex-a72` turn on the `aes` and `sha2` crypto extensions, but the chips on these boards do not have them. Sources: a [Debian thread](https://lists.debian.org/debian-arm/2016/08/msg00014.html) for the Pi 3, and [sbc-bench](https://github.imc.re/SoCXin/sbc-bench/blob/main/results/ARMv8-Crypto-Extensions.md) for the Pi 4. We found no statement from the vendor; `/proc/cpuinfo` on a 64-bit system would settle it.
- **How assembly checks an ELF:** it accepts the ELF when its architecture is the one asked for and every feature it was built with is one the requested targets have. With several targets, a feature is accepted if any one of them has it. The CPU name and the raw flags are recorded only for display.
- **Not implemented yet:** the loader checks again at run time, against the features of the chip it runs on, and refuses a component that needs more.
- **Kickstart, the nucleus and the boot set** are built for whatever the person building chooses, also in a system meant for several targets.
- **Where the feature list comes from:** `rustc --print cfg`, run with the build's target spec and flags. Only the features rustc reports are compared, not features that code turns on for itself.
- **The core limit** is the BSP's `max-cpus`, the most cores any of its boards has. Only the nucleus and Kickstart size tables by it. Every record a component reads is sized at run time, so the same component build runs on any core count, and the target record does not carry the limit ([SMP-40](agentic/smp-design.md#smp-40-the-bsp-sets-the-core-limit)).
- **In this tree,** the baselines and the core limit are in `build/bsp/raspberry-pi.kdl` and the profiles in `build/profiles.kdl`. `alruna` passes the build three environment variables:
  - `VESPER_MAX_CPUS`, the core limit, to every build, host builds included; `libcpu::smp` fails to compile without it;
  - `VESPER_TARGET`, the target record, which `libimage::target_record!` writes into the `.vesper_target` section of every userspace and privileged component, the nucleus and Kickstart (assembly checks the nucleus as it checks components);
  - `VESPER_ACCEPTED_TARGET`, what the image accepts, which image-build checks each component against.

## Assembly

`alruna` uses the `.compdl` lists for four separate jobs:

- **fetch:** which sources, at which commit;
- **select:** what goes into an image;
- **check:** that imports and versions match;
- **pack:** write the image.

A sketch of what the lists could look like (the syntax is not settled):

```kdl
source "vesper-drivers" rel="git@github.com:metta-systems/vesper-drivers.git" ref="main"
source "vesper-bsp-bcm" rel="git@github.com:metta-systems/vesper-bsp-bcm.git" ref="main"

platform "raspberry-pi" {
    boot {
        driver "mailbox" { from "vesper-bsp-bcm"; binary "mailbox" }
        driver "sdhci" { from "vesper-drivers"; binary "sdhci"; memory 131072 }
        program "loader" { from "metta-system"; binary "component-loader" }
    }
    volume filename="kickstart.img" {
        driver "xhci" { from "vesper-drivers"; binary "usb-hcd-xhci" }
        program "compositor" when="gui" { from "metta-gui"; binary "compositor" }
    }
}
```

- A source's `rel` can point at a directory location or mimisbrunnr query determining local placed version of the source.
- A source's `ref` is a branch, a tag or a commit id. `vesper.lock` records the commit it resolved to.
- `boot` becomes the archive behind the kernel image, and `volume` becomes the packages on the card's filesystem. makesd already builds the card image and would take both.
- An uncommitted `local.compdl` points a source at a working copy or its build output. That is how a change across several repos is developed, and it must be as quick as working in one tree is today.
- Cargo workspaces cannot be nested, so each repo is its own workspace, and source dependencies (the SDK and interface crates) are git dependencies. A `.cargo/config.toml` above the checkouts can `[patch]` them to local copies.
- The userspace loader must run image-build's import checks (export type codes, `via component` providers). There they guard a trust boundary, because a package's description comes from the card and cannot be trusted.

## New platforms support (independent of the split)

| Target | What is new | Dependency |
|---|---|---|
| **rpi2** (Cortex-A7, 32-bit) | needs the armv7 port below; the drivers already exist | armv7 |
| **stm32mp1** (Cortex-A7 + M4, 32-bit) | the armv7 port; GICv2 and PSCI already exist; new USART, RCC clock, GPIO and SDMMC drivers; booting through TF-A and OP-TEE | armv7 |
| **armv7** port | page tables (short or LPAE descriptors), exception entry, the SVC ABI, `ArchType` objects, FP/SIMD (VFP), Kickstart dropping from HYP to SVC mode. **Risk:** the capability ABI is 64-bit throughout (`libsyscall` passes `x0..x7`, keys are `u64` words), so it needs register pairs or a 32-bit wire layout, which touches the whole SDK | - |
| **RISC-V (rv64)** | the architecture port (Sv39/48 is already sketched in `libmemory`), S-mode trap entry, a PLIC irqchip component, an SBI HSM cpu-start component, the SBI timer; it uses a device tree, so Kickstart fits as is | - |
| **x86_64** | the architecture port (4-level page tables are sketched), IDT and syscall entry, a LAPIC/IOAPIC irqchip, INIT-SIPI cpu-start. **Largest gap:** there is no device tree, so Kickstart's device-tree-driven loading needs ACPI (MADT, MCFG) or a device tree made from it; UEFI or Multiboot boot; an HPET or TSC timer | - |
| **x86 (32-bit)** | the x86_64 work, plus the same 32-bit ABI problem as armv7 | x86_64+armv7 |

Suggested order:

1. **RISC-V first.** It is closest to the current design: a device tree, 64 bits, and SBI works much like PSCI.
2. **Then the 32-bit targets** (armv7, stm32mp1, rpi2), once the 32-bit ABI is decided. The third-party armv7 port could cut the armv7 estimate a lot, depending on how far it has drifted from the current kernel.
3. **x86_64 last**, because ACPI is a design question of its own.

## Open decisions

Platform images:

- **What authority does a loaded component get?** Where are the grants kept that the image list makes today, and what may a package ask for? Until packages, `boot.archive`'s own records grant it ([COMPONENTS-52](agentic/components-design.md#components-52-bootarchives-grants-are-trusted-for-now)).
- **How far are packages trusted?** Not at all, by hashes kept in the boot set, or by signatures. The answer also decides who may update the kernel image on the card. Until packages, the card is trusted (COMPONENTS-52).
- **What happens when the volume is missing or broken?** Log it and stop, start a shell kept in the boot set, or load over serial or the network. The component loader says so through the log server ([COMPONENTS-51](agentic/components-design.md#components-51-the-log-server-is-in-kickstarts-archive)); for now it stops there, and what it should do next is open.
- **Unloading and replacing components:** they need Revoke. In the first version, or later?
- **Late linking:** when a component calls an import whose exporter has not arrived yet, does the call fail (as today) or wait?

The split:

- Where do package builds run, and where are packages stored? Until the split, a local store in the tree (decision 18).

Platforms:

- 32-bit targets: register pairs, or a 32-bit wire format for keys and arguments?
- x86_64: does Kickstart parse ACPI itself, or is ACPI translated into a device tree?

## Verification

- **Boundaries (step 4):** the interfaces, drivers and userspace build with the SDK alone, from a workspace without `kernel/`, and `just test` still passes.
- **Platform image (step 6):** one image boots the Raspberry Pi 3, 4 and 5 (in QEMU and on boards), mounts the card and starts a component the image does not contain. A corrupt package is refused, and the system stays up.
- **Lock file (steps 5 and 7):** a clean checkout of `vesper` at a given commit produces the same image, byte for byte.
