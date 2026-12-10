# Vesper repo split, platform images and multi-platform effort

## Goal

Two changes that shape each other:

- **Repositories.** The kernel, the SDK, the interfaces, the drivers and the userspace
  components live in repos of their own. The `vesper` repo is the assembly point: it names the
  parts, pins them and packs them into images.
- **Generic platform images.** An image is built *for a platform* and not for one function. A
  Raspberry Pi image carries only what reaches a working SD card and filesystem, and loads
  the rest from there. The target is a general OS framework, extensible as a PC or phone OS is.

Targets beyond rpi2–5: stm32mp1, RISC-V, x86_64, and possibly armv7/x86 (a third-party armv7
port exists). Work on the physical split starts after the boundaries hold inside this repo
([Order](#order)).

## Decisions

2026-12-01:

1. **Lockstep versions.** A `vesper.lock` in the assembly repo names one exact set of parts that
   belong together. There is no stable SDK ABI; interfaces are still edited in place.
2. **About ten repos, split by what changes together**, not one per component. A component gets a
   repo of its own when it has a life of its own (Doom, the synthesiser).
3. **A separate interfaces repo.** The `.if` files and the crates generated from them leave their
   drivers.
4. **Assembly takes prebuilt ELFs.**
5. **Fetching is a compdl tool of our own**, in Rust, and not Google `repo`. `repo` selects what is checked
   out (groups, `notdefault`, local manifests), but knows nothing of boards, options or what
   goes into an image, and it is a Python tool.
6. **Images are generic per platform**: a small boot set reaches the filesystem and the rest is
   loaded from it.
7. **The target CPU is build configuration** of the kernel and all components. A BSP sets the
   baseline, no higher than its boards have, and whoever starts the build or assembly sets the
   target features. A component at most says whether it needs hard float. A prebuilt ELF
   records its architecture and features, and assembly fails when these are incompatible with the
   request. An image for several targets accepts the union of their features.
8. **A `vesper-build` repo holds build configs and tooling**, for a single component (from defined
   profiles) or a whole image. Its command is `alruna` (Ölrún, the valkyrie of magical arts). The
   assembly and packing tool and the component metadata format belong to it too. It
   starts as a `build/` directory in this repo, before the other steps.

2026-12-07:

9. **A component describes its interfaces in its ELF.**
   - The description is postcard behind a header of a magic value and a format version; a reader
     refuses a version it does not know. postcard itself has no versioning.
   - The Meddle-generated `<interface>_export!` macro records each exported interface's name and
     type code beside the `.exports` records. A component build script runs Meddle on its
     `imports.if` and records the imports.
   - The format crate starts in this tree as `build/metadata`, the start of `vesper-build`'s
     metadata format.
   - Whether a component uses FP/SIMD follows from its target record (`neon` among its features)
     and fp-scan; the Justfile's `fp_components` list goes.
   - A component that needs hard float says so in its `Cargo.toml`
     (`[package.metadata.vesper] hard-float = true`, or the names of its hard-float binaries);
     `alruna` builds it with the hard-float profile and tells image-build which binaries are
     hard-float (2026-12-07).
   - No SDK version is recorded until there is an SDK repo to version.
   - First slice: the ELF becomes the source of exports and imports, and the `interfaces` and
     `exports` lines leave `.compdl`. The archive (decision 10) follows.
10. **An archive replaces the generated statics.**
   - Assembly decomposes each component's ELF into its loadable pages, page-aligned in the
     archive so the read-only ones still map in place, and fixed-layout records it writes from
     the ELF's description and the image list's settings; the rest of the ELF is not kept. The
     ELF stays the build artifact and assembly's input. Kickstart (and later the EL0 loader)
     reads the records and pages in place, with no allocator, no postcard decoder and no ELF
     parser.
   - For this slice the archive stays inside the Kickstart image, one `include_bytes!` blob in
     place of the generated statics; a separate boot file comes with step 6.
   - Everything an image bundles is in its one archive: the nucleus, the privileged and the
     cpu-start components (each with its own kind, which only Kickstart reads) and the EL0
     components and resources. Every image list includes `kernel/kickstart/boot.compdl`,
     which names the first three; Kickstart finds the archive through the `.components`
     section's bounds.
   - A test kernel names a component by its list name, looked up in the archive at boot.

2026-12-08:
11. **QEMU is a build variant of its own.**
   - QEMU and hardware builds are separate build paths that never mix: the kernel and every
     component of a QEMU image are built for QEMU only.
   - It is a cfg (`--cfg qemu`) set for the whole QEMU variant, as `debug_kernel` is, and not a
     cargo feature.
   - Semihosting carries only debug output of QEMU builds. A component's operational output
     goes only through `log_v1`; the component never chooses where a line ends up, and no
     library copies it to semihosting.
   - The log server chooses: on hardware it writes to the PL011, under `qemu` to semihosting
     (later also to log files). QEMU images still load the PL011 driver, from the same image
     descriptions as hardware, but only the shell's interactive console and the PL011
     tests use it; the tests exercise the port directly, not through `log_v1`.
   - An image that wants component output bundles the log server; without it a component's
     lines go nowhere.
   - Under `qemu` the log server runs at a higher priority than the components, so their lines
     reach semihosting before a test exits.
   - What stays on semihosting: debug output of drivers below the log server (uart-pl011),
     QEMU-only test checks inside components (the compositor's frame read-back, the shell's
     lamp), panic and exit, the kernel's early console copy, and the test kernels' own output.
12. **`debug_kernel` is a build variant of its own, as QEMU is.**
   - It is a cfg (`--cfg debug_kernel`) set for the whole debug build, and not a cargo feature.
   - It enables creating the `DebugConsole` capability and handing it to components, for
     detailed traces while debugging. A production build holds none of it, neither in the
     kernel nor in any component.
13. **Test images are a build variant of their own (`test_image`).**
   - It is a cfg (`--cfg test_image`) set for every test kernel's whole build, QEMU and hardware
     alike, and not a cargo feature.
   - It enables the report key a test kernel grants a component (`DriverInit::report`) and the
     code that signals it. A production build holds none of it, and its components' keys start
     right after the well-known slots.

## Three layers of a running system

| Layer | Holds | Delivered as | Changes |
|---|---|---|---|
| **Kernel image** | Kickstart, nucleus, privileged components (interrupt controllers, start methods) | `kernel8.img` on the boot partition | with the kernel |
| **Boot set** | the EL0 components needed to reach the system volume, and a fallback console | a component archive packed behind the kernel image | rarely, per platform family |
| **System volume** | every other driver, service, program, font, SoundFont, WAD | component packages and data files on the card's filesystem | at any time, without a new image |

A first boot set for the Raspberry Pi 3 to 5: root dispatcher, log server, `uart-pl011`, mailbox,
gpio, `sdhci` and `sdhost-bcm2835`, the filesystem server and the component loader. Drivers for
hardware a board does not have load nothing, as today, since the device tree decides.

USB, displays, audio, the compositor, the shell and programs come from the volume. If the volume
cannot be read, the boot set must still say so on the UART; what a useful fallback offers is open
([Open decisions](#open-decisions)).

A component has one format in both places: the same ELF, carrying its own description, is packed
into the boot archive or stored on the volume.

### What presumes a one-function image today

| Today | Generic platform image |
|---|---|
| The nucleus, the privileged and the EL0 components are packed in an archive compiled into the Kickstart image | Kickstart reads a separate archive; the loader reads packages |
| Kickstart loads and wires everything at EL1, once, before anything runs | The same wiring, as a library, also runs in an EL0 loader at any later time |
| An import is linked at boot or never | An import can be linked when its exporter arrives |
| `via component <name>` names a manifest entry (the namespace until a real one replaces it, components design) | A namespace that also knows components loaded later |
| `MAX_DRIVER_INSTANCES` is 32, and exporters and the dispatcher are handed fixed tables at start | Tables that grow or are replenished at run time |
| The root dispatcher gets its managed Threads from Kickstart | Threads are added and removed while it runs |
| The boot Untyped's remainder stays with the parked boot Thread, and other free RAM has no capability (MEMORY-1 plans Untypeds for it) | The loader holds RAM Untypeds to give to what it loads |
| A resource is a file bundled in the image | A resource is a file on the volume |
| The manifest grants authority (`serial`, `layout`, `pci-host`, `video-memory`, `dispatcher`) | Policy on the volume must not let a package grant itself authority |
| No filesystem server exists; the plan has a read-only one over `block_v1` | Needed first, with a file-finding interface |
| Nothing is unloaded; `KeyTable.Revoke` is not implemented | Loading works without it; replacing or removing a component needs it |
| Each test kernel is an image of its own | A test is a program in a platform image (below) |

## Repos

| Repo | Holds | Depends on |
|---|---|---|
| `vesper-build` | `alruna` (builds, fetches, checks and packs), build profiles, target specs, toolchain and `build-std` settings, lint settings, shared CI recipes, the component metadata format (a small `no_std` crate) | — |
| `vesper-sdk` | object and syscall ABI, device-driver, userspace runtime and `user.ld`, Meddle (library, `meddler`, runtime), io-channel, print, heap, mmio, device tree, component-loader | build (the metadata format) |
| `vesper-interfaces` | every shared `.if` with its generated client and server crates (block, usb, usb_hcd, pipe, display, fb, gpio, spi, clock, dma, audio, pci, power, mailbox, input, log, compositor, midi_synth), and the protocol crates that go with them (block-channel, serial-channel, input-event, USB protocol, log-client) | sdk |
| `vesper-nucleus` | nucleus, kickstart, kernel-side libs, the `irqchip` and `cpu-start` ABIs, kickstart-loader and component wiring, kicktest, kernel tests | sdk |
| `vesper-drivers` | generic drivers: `uart-pl011`, `sdhci`, USB core, HID, DWC2, xHCI, panels, `irqchip-gicv2`, `cpu-start-psci` | sdk, interfaces; nucleus for the privileged ABIs |
| `vesper-bsp-bcm` | Raspberry Pi: mailbox, power, fb, cprman, dma, gpio, spi, audio-pwm, pcie-brcmstb, sdhost, `irqchip-bcm2836`, `cpu-start-spin-table`, device trees, firmware, board settings, chips and their baseline flags (CPU and features) | as `vesper-drivers` |
| `vesper-system` | root dispatcher, log server, shell, and the filesystem server and component loader to come | sdk, interfaces |
| `vesper-gui` | compositor, compositor-core, framebuffer, graphics | sdk, interfaces |
| `vesper-synth`, `vesper-doom` | synthesiser and midi-synth; Wood | sdk, interfaces; doom also synth |
| `vesper` | platform and image lists, `vesper.lock`, whole-image tests, makesd, chainboot and chainofcommand | packages only |

Every repo that builds something uses `vesper-build` as a tool; the table lists source dependencies.

Further platform families get a `vesper-bsp-*` of their own (stm32mp1, a RISC-V board).
An interface private to one component's own parts can stay with it.

### Why these lines

- **No driver depends on the kernel.** Drivers use the SDK libraries, the userspace runtime and
  each other's interface crates.
- **Interfaces are what ties drivers together.** The shared ones live in `interfaces/<name>/`,
  each with its generated crates. What both sides of a channel agree on is in a library: the
  input channel in `vesper-input-event`, the audio channel in `libaudio-channel`, the log in
  `liblog-protocol`.
- **Changes cross the lines often.** Of 120 recent code commits, 70 touched more than one of
  kernel, kernel libs, SDK, drivers and userspace. At least 29 touched the kernel side together
  with drivers or userspace. A repo per component would make most of those span several repos.
- **`wood` shows what a half-split costs**: `vesper/Cargo.toml` there has 27 `workspace = true`
  lines and cannot build outside this tree.

## Self-describing components

The step everything else rests on. Image-build reads each component's interfaces from its ELF
(decision 9) and packs every component and resource into an archive (decision 10).

1. **The ELF carries its description.** It already has `.exports`, `.driver_compatible`,
   `.driver_threads`, `.entry_priority` and `.entry_cores`, and now the interfaces it exports and
   imports (names, type codes, providers, placement, data and channel areas, in
   `.vesper_description`) and its architecture and features with the CPU and flags for display
   (`.vesper_target`). Still to add: whether it uses FP/SIMD, and the SDK version it was built
   with once there is an SDK repo.
2. **An archive replaces the generated statics.** Every component's pages, page-aligned so the
   read-only ones still map in place, and fixed-layout records that Kickstart,
   `component-loader` and the test kernels read in place (`libimage::archive`); the nucleus and
   the position-independent components carry their exports and relocations there, and Kickstart
   lays them out with `libimage::load_into`. Still generated: the small `components.rs` that
   links the archive into the image, until the separate boot file of step 6.
3. **Assembly only packs.** It picks ELFs, checks that imports match exports by type code, that
   every part has the locked SDK version and that its architecture and features are among the
   requested targets', and writes the archive. It compiles no Rust.

The `interfaces` and `exports` lines have left `.compdl`, the top-level ones included.
image-build already refuses an image where a bundled component exports an imported interface
under another type code, or a `via component` provider names a bundled component that does not
export it; an import nothing bundled exports stays unlinked, as before. The same
checks run in the EL0 loader, where they are a trust boundary: a package's description is
untrusted input.

## Lockstep with prebuilt ELFs

- `vesper.lock` records for each repo its commit, and for each package a content hash, the SDK and
  interfaces commits and the toolchain it was built with. Assembly refuses a mix.
- A change to the SDK or an interface rebuilds everything above it, in dependency order: sdk,
  interfaces, then nucleus, drivers, BSPs, system, gui, programs; then the lock moves once. The tool
  must drive this, locally and in CI.
- `DriverInit`, the io-channels and the syscalls carry no version. The SDK version stamp covers
  them while versions move in lockstep, and `DriverInit` should also carry it.

**Build variants must shrink first**, since every variant multiplies the packages:

| Axis today | Plan |
|---|---|
| `target-cpu` per board set | stays: set by whoever starts the build, from the BSP's baseline; recorded in the ELF, checked at assembly ([Build configuration](#build-configuration)) |
| `qemu` (semihosting output, `brcm,bcm2835-sdhci` matching) | stays a variant of the whole build (decision 11; done: `--cfg qemu`, no longer a cargo feature); operational output goes only through `log_v1`, which the log server writes to semihosting |
| `debug_kernel` cfg and features | a variant of the whole build, `--cfg debug_kernel` only (decision 12); `DebugConsole` absent from production builds, components included |
| `test_image` cfg | a variant of the whole build of every test kernel, `--cfg test_image` (decision 13); the report key absent from production builds |
| soft or hard float | a property of the component, in its own metadata (done: `[package.metadata.vesper] hard-float`) |
| `fp-mode` and similar | a second package (done: `vesper-synth-float`, a crate plugging the f64 engine into `vesper-synth`, and `midi-synth-fp`, a component package; no component has a cargo feature) |

Each component then carries what is its own: kind (EL0, privileged), hard float, linker script,
features. Today these are in the Justfile, the target specs and `.cargo/config.toml`.

## Build configuration

Cargo takes profiles only from the root of the workspace being built and `.cargo/config.toml` from
the directory it is run in, so a dependency cannot share them. `alruna` passes the flags, and builds
one component or a whole image by the same rules.

| Where | Holds |
|---|---|
| `vesper-build` | `alruna`, profiles, target specs, toolchain and `build-std` settings, the metadata format |
| BSP | boards, their chips, the baseline flags of each |
| component | its kind, whether it needs hard float, its features |
| `vesper-sdk` | `user.ld` and Meddle, which change with the runtime and the ABI |
| `vesper` | image lists, `vesper.lock` |

**Proposed resolution order:** architecture defaults, the BSP's baseline, the profile, what the
builder passes. `alruna` prints the result. A profile here is a named set of cargo profile,
features, cfgs and tuning.

**A baseline is a full set of rustc flags**, the CPU and the features that match the real chip:

| Board | Baseline |
|---|---|
| rpi3 | `-C target-cpu=cortex-a53 -C target-feature=-aes,-sha2` |
| rpi4 | `-C target-cpu=cortex-a72 -C target-feature=-aes,-sha2` (by the same reasoning) |

- rustc's `cortex-a53` and `cortex-a72` imply `aes` and `sha2` on the hard-float target, and these
  chips lack them. Sources: for the Pi 3 a [Debian thread](https://lists.debian.org/debian-arm/2016/08/msg00014.html),
  for the Pi 4 [sbc-bench](https://github.imc.re/SoCXin/sbc-bench/blob/main/results/ARMv8-Crypto-Extensions.md).
  No vendor statement was found; `/proc/cpuinfo` on a 64-bit system would settle it.
- Everything rebuilt under a baseline has the same features. ELFs built earlier for a lower
  baseline keep working unchanged.
- **Assembly compares architecture and features.** An ELF is accepted when its architecture is
  the requested one and each of its features is among those of the requested targets. The CPU
  and the flags are recorded for display only.
- **Several targets accept the union of their features.** A system for rpi3 to rpi6 takes components
  with rpi3's features, with rpi6's, and with those of the boards between. There is no range
  notation.
- **The loader compares again at run time**, with the features of the running chip, and refuses a
  component that needs more: an rpi6 component on an rpi3 is reported and not started.
- **Kickstart, the nucleus and the boot set are built for what the builder chooses**, also in a
  system for several targets. `alruna` does not limit it to the features all boards share.
- A plain hard-float `cortex-a53` ELF assembled into an rpi3 system fails the build, and so does a
  plain hard-float `cortex-a72` ELF for rpi4. The soft-float ones have neither `aes` nor `sha2` and
  are accepted. `neon` is a feature as well, so a hard-float component is compared with
  the target's hard-float features.
- **Where the features come from:** `rustc --print cfg` with the build's target spec and flags
  (`target_arch`, `target_feature`). `--print target-spec-json` ignores `-C target-cpu` and
  `-C target-feature`: it prints the spec file's own features. Only features rustc reports are
  compared, and not those that code turns on for itself (`#[target_feature(enable)]`, assembly).
- **In this tree** the baselines are in `build/bsp/raspberry-pi.kdl` and the profiles in
  `build/profiles.kdl`, both KDL. An image for several boards is built for the oldest board's
  baseline. `alruna` hands the build its target record (`VESPER_TARGET`: architecture, features,
  CPU, `target-feature` flags), and `libimage::target_record!` puts it in `.vesper_target` of
  every EL0 component (through the userspace runtime) and every privileged component. `alruna`
  also passes what the image accepts (`VESPER_ACCEPTED_TARGET`: the architecture and the union
  of the features of each board of the set on each target spec of the profiles), and image-build
  refuses to bundle a component whose record is missing or has a feature outside it. Kickstart
  and the nucleus record nothing yet, and the loader does not compare at run time.
- Each target multiplies the packages. Packages are keyed by their resolved settings, and
  `vesper.lock` records the hash of these, so changing one profile rebuilds only what uses it.

## Assembly

`alruna` does four separate jobs with the `.compdl` lists: **fetch** (which sources, at which commits), **select**
(what an image holds), **check** (imports, versions) and **pack**. A sketch of the lists, not a
settled syntax:

```kdl
source "vesper-drivers" git="git@github.com:metta-systems/vesper-drivers.git" ref="main"
source "vesper-bsp-bcm" git="git@github.com:metta-systems/vesper-bsp-bcm.git" ref="main"

platform "raspberry-pi" {
    boot {
        driver "mailbox" { from "vesper-bsp-bcm"; binary "mailbox" }
        driver "sdhci" { from "vesper-drivers"; binary "sdhci"; memory 131072 }
        program "loader" { from "vesper-system"; binary "component-loader" }
    }
    volume {
        driver "xhci" { from "vesper-drivers"; binary "usb-hcd-xhci" }
        program "compositor" when="gui" { from "vesper-gui"; binary "compositor" }
    }
}
```

- A source's `ref` is a branch, a tag or a commit id; `vesper.lock` records the commit it resolved to.
- `boot` becomes the archive behind the kernel image, `volume` the packages on the card's
  filesystem. makesd already builds the card image and would take both.
- An uncommitted `local.compdl` points a source at a working copy or its build output. That is how
  a change across several repos is developed, and it must be as quick as today's one tree.
- Cargo workspaces do not nest, so each repo is its own workspace, and source dependencies (the SDK
  and interface crates) are git dependencies. A `.cargo/config.toml` above the checkouts can
  `[patch]` them to local copies.

## What already makes this easy

- **No code is compiled per board.** A board set only chooses the baseline flags; the device tree
  tells the boards apart.
- **The nucleus has no board code.** The interrupt controller and secondary-core start are
  privileged components loaded by device tree (`kernel/nucleus/src/platform.rs`,
  `libirqchip`, `libcpu-start`). Board knowledge lives in drivers and the device tree.
- **One image already serves the Raspberry Pi 3, 4 and 5**: `kernel/kickstart/platform.compdl` is
  the beginning of a platform list.
- **Components are separate binaries**, found by name, with no Rust ABI between them. Meddle's type
  codes catch interface drift at link time.
- **Image lists are data** (`.compdl`, checked against a schema) with include paths.
- **`libmemory` is already behind one `TranslationArch` trait**, with riscv64/x86_64/powerpc
  sketches in `libs/memory/src/arch/`.

## What the split has to untangle

1. **Upward dependencies:** none left. `libs/component-loader` loads on invocations only and
   goes to `vesper-sdk`; Kickstart's bootstrap layer over it, `libs/kickstart-loader`, links
   the nucleus and stays with it ([COMPONENTS-38 to COMPONENTS-40](agentic/components-design.md#the-component-loader)).
2. **Kickstart's Broadcom knowledge:** `WITHHELD` and `SHARES_KERNEL_PAGES` (`privileged.rs`), the
   sdhci list, `brcm_pins`, the DMA channel mask and the MSI offset (`drivers.rs`). They move into
   component metadata or the platform list.
3. **Board names inside generic components.** Eleven `imports.if` files name `brcm,…` or
   `raspberrypi,…` nodes as providers, among them those of `sdhci`, xHCI, the USB core and HID, the panel and
   the shell. A generic component needs a provider named by role, bound by the device tree or the
   platform list. Since the imports are recorded in the binary (decision 9), an image cannot
   change a component's providers any more, which makes this more pressing
   ([N-COMPONENTS-8](agentic/components-decisions.md#future-work)).
4. **Symlinked interfaces** (`block_v1`, `usb_hcd_v1`, `pipe_v1`) do not survive across repos.
5. **Test kernels.** Every one uses kicktest, which links kickstart and nucleus internals. Kernel
   tests stay with the nucleus. Driver and end-to-end tests become a platform image plus a test program that
   reports its result, assembled from packages; what they check from the EL1t boot Thread (init records,
   wiring) moves into the program or stays a kernel test.
6. **The Justfile** (131 KB) assumes one workspace and one `target/`.

## Order

Everything up to step 6 happens in this repo, each step useful by itself.

0. **Build** (done): the `build/` directory, with `alruna` in place of the Justfile's `_board-flags`
   and `_cross-build`.
1. **Untangle** (done): remove the upward dependencies (`libs/kickstart-loader` over
   `libs/component-loader`); gather the interfaces in one tree and drop the symlinks
   (`interfaces/`).
2. **Describe:** component metadata in the ELF, the archive, Kickstart reading it, assembly that only packs.
3. **Free the components of the build:** variants as above, each component's own settings in the
   component, Kickstart's board tables and the board names in imports out.
4. **Prove the boundary:** build interfaces, drivers and userspace as separate workspaces without `kernel/`.
5. **Assembly in `alruna`:** `source`, lock, check and pack, with directories of this tree as sources.
6. **Boot set and volume:** read-only filesystem server, the wiring library at EL0, the component
   loader, a namespace for late components, dispatcher and exporter tables that take newcomers.
   First exit: the shell started from the card by an image that does not contain it.
7. **Split off `vesper-bsp-bcm`** alone, with the SDK and interfaces repos it needs, and live with it.
8. **Split the rest.**

Step 6 does not depend on 7 and 8. It needs steps 1 and 2, and can run beside 3 to 5.

## Effort (focused days, agent-assisted, rough)

| Step | Effort |
|---|---|
| 1 Untangle | 3–5 d |
| 2 Describe: metadata, archive, packing | 6–10 d |
| 3 Build variants and board knowledge | 5–8 d |
| 4 Prove the boundary | 2–3 d |
| 5 Assembly tool and lock | 5–8 d |
| 6 Boot set and volume (filesystem, loader, late wiring) | 4–7 weeks |
| 7–8 Move repos, per-repo Justfiles, package CI, cross-repo rebuild | 2–3 weeks |

Step 0 is not in these figures. Without step 6, about 6 to 10 weeks. It costs more
than splitting directories and building from source would, because prebuilt ELFs need steps 2 and 3
finished first; the platform image needs step 2 in any case.

## Effort per new platform (independent of the split)

| Target | What's new | Rough effort |
|---|---|---|
| **rpi2** (Cortex-A7, 32-bit) | needs the armv7 arch port below; drivers already exist | armv7 + 1 week |
| **stm32mp1** (Cortex-A7 + M4, 32-bit) | armv7 port; GICv2 and PSCI already exist; new USART, RCC clock, GPIO, SDMMC drivers; TF-A/OP-TEE boot | armv7 + 3–5 weeks |
| **armv7** arch port | page tables (short or LPAE descriptors), exception entry, SVC ABI, `ArchType` objects, FP/SIMD (VFP), kickstart HYP→SVC drop. **Risk:** the capability ABI is 64-bit throughout (`libsyscall` passes `x0..x7`, keys are `u64` wire words): needs register pairs or a 32-bit wire layout, which touches the whole SDK | 6–10 weeks |
| **RISC-V (rv64)** | arch port (Sv39/48 already sketched in `libmemory`), S-mode trap entry, PLIC irqchip component, SBI HSM cpu-start component, SBI timer; DT-driven, so kickstart fits | 6–8 weeks |
| **x86_64** | arch port (4-level tables sketched), IDT/syscall entry, LAPIC/IOAPIC irqchip, INIT-SIPI cpu-start. **Largest gap:** no device tree; kickstart's DT-driven loading needs ACPI (MADT, MCFG) or a synthesized DT; UEFI or Multiboot boot; HPET/TSC timer | 10–14 weeks |
| **x86 (32-bit)** | x86_64 work plus the 32-bit ABI problem of armv7 | after both, +4 weeks |

The armv7 third-party port could cut the armv7 estimate a lot, depending on how far it
diverges from the current kernel. RISC-V comes first (closest to the current design: device
tree, 64-bit, SBI much like PSCI), the 32-bit ABI is decided before armv7, stm32mp1 and rpi2, and
x86_64 comes last (ACPI is a design question of its own).

## Open decisions

Platform images:

- **Filesystem of the volume:** exFAT or ext4 (already on the components plan), and whether the
  boot partition's FAT serves first.
- **Who decides what loads:** a list on the volume, device tree matching as today, or a device
  manager that asks drivers (N-COMPONENTS-1).
- **Authority for what is loaded:** where the grants a manifest makes today are kept, and what a
  package may ask for.
- **Trust in packages:** none, hashes in the boot set, or signatures. The same question
  decides who may update the kernel image on the card.
- **Fallback** when the volume is missing or broken: log and stop, a shell in the boot set, or
  loading over serial or the network.
- **Unloading and replacing** a component: needs Revoke; in the first version or later.
- **Late linking:** whether a call to an import whose exporter is not there yet fails as today or waits.

Split:

- Where package builds run and where packages are stored.
- Whether chainboot, chainofcommand and makesd stay in `vesper` or move to a tools repo.

Platforms:

- 32-bit targets: register pairs vs a 32-bit wire format for keys and arguments.
- x86_64 platform description: ACPI parsing in kickstart vs ACPI→DT translation.

## Verification

- **Boundary (step 4):** interfaces, drivers and userspace build with the SDK alone, from a workspace
  without `kernel/`, and `just test` still passes.
- **Packing (step 2):** the archive's contents equal what the generated statics held, for every
  image list; imports that match no export and parts of another SDK version are refused.
- **Platform image (step 6):** one image boots the Raspberry Pi 3, 4 and 5 (QEMU and boards), mounts
  the card and starts a component that the image does not contain; a corrupt package is refused and the system
  stays up.
- **Lock (steps 5, 7):** a clean checkout of `vesper` at a commit produces the same image bytes.
