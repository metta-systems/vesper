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
port exists). The physical split starts after the boundaries hold inside this repo.

## What is left

Steps 0 (`build/` and `alruna`) and 1 (untangle, `interfaces/`) are done. All of this happens in
this repo until step 7.

**Step 2, describe.** The ELF description, the archive and Kickstart reading it are done. Left:

- The image still links its archive through a generated `components.rs`; a separate boot file
  comes with step 6.
- Assembly does not yet check an SDK version: none is recorded until there is an SDK repo.

**Step 3, free the components of the build.** The build variants are done (decisions 11–13, hard
float in the component, no component cargo features). Left:

- **Kickstart's Broadcom knowledge:** the pin settings (`brcm_pins`) and the DMA channel mask
  (`brcm_dma_channel_mask`), which Kickstart decodes into `DriverInit` (`drivers.rs`). The
  drivers that use them (`sdhost-bcm2835`, `spi-bcm2835`, `audio-pwm-bcm2835`, `dma-bcm2835`)
  read them from their own device tree copy (`device-tree #true`) instead.
- **Board names inside generic components.** Eleven `imports.if` files name `brcm,…` or
  `raspberrypi,…` nodes as providers, among them those of `sdhci`, xHCI, the USB core and HID,
  the panel and the shell. A generic component needs a provider named by role, bound by the
  device tree or the platform list. Since the imports are recorded in the binary (decision 9),
  an image cannot change a component's providers
  ([N-COMPONENTS-8](agentic/components-decisions.md#future-work)).
- Kickstart and the nucleus record no target yet ([Build configuration](#build-configuration)).

**Step 4, prove the boundary:** build interfaces, drivers and userspace as separate workspaces
without `kernel/`, and `just test` still passes.

**Step 5, assembly in `alruna`:** `source`, lock, check and pack, with directories of this tree
as sources ([Assembly](#assembly)).

**Step 6, boot set and volume:** read-only filesystem server, the wiring library at EL0, the
component loader, a namespace for late components, dispatcher and exporter tables that take
newcomers. First exit: the shell started from the card by an image that does not contain it.
Step 6 can run beside steps 3 to 5.

**Steps 7 and 8, split:** `vesper-bsp-bcm` first, with the SDK and interfaces repos it needs,
then the rest. Two things must change before then:

- **Test kernels.** Every one uses kicktest, which links Kickstart and nucleus internals.
  Kernel tests stay with the nucleus. Driver and end-to-end tests become a platform image plus a
  test program that reports its result, assembled from packages; what they check from the EL1t
  boot Thread (init records, wiring) moves into the program or stays a kernel test.
- **The Justfile** (131 KB) assumes one workspace and one `target/`.

### Effort left (focused days, agent-assisted, rough)

| Step | Effort |
|---|---|
| 2–3 What remains of describe and of the board knowledge | 3–5 d |
| 4 Prove the boundary | 2–3 d |
| 5 Assembly tool and lock | 5–8 d |
| 6 Boot set and volume (filesystem, loader, late wiring) | 4–7 weeks |
| 7–8 Move repos, per-repo Justfiles, package CI, cross-repo rebuild | 2–3 weeks |

## Decisions

2026-12-01:

1. **Lockstep versions.** A `vesper.lock` in the assembly repo names one exact set of parts that
   belong together. There is no stable SDK ABI; interfaces are still edited in place.
2. **About ten repos, split by what changes together**, not one per component. A component gets a
   repo of its own when it has a life of its own (Doom, the synthesiser).
3. **A separate interfaces repo.** The `.if` files and the crates generated from them leave their
   drivers.
4. **Assembly takes prebuilt ELFs.**
5. **Fetching is a compdl tool of our own**, in Rust, and not Google `repo`, which selects what
   is checked out but knows nothing of boards, options or what goes into an image.
6. **Images are generic per platform**: a small boot set reaches the filesystem and the rest is
   loaded from it.
7. **The target CPU is build configuration** of the kernel and all components. A BSP sets the
   baseline, no higher than its boards have, and whoever starts the build or assembly sets the
   target features. A component at most says whether it needs hard float. A prebuilt ELF
   records its architecture and features, and assembly fails when these are incompatible with the
   request. An image for several targets accepts the union of their features.
8. **A `vesper-build` repo holds build configs and tooling**, for a single component (from defined
   profiles) or a whole image. Its command is `alruna` (Ölrún, the valkyrie of magical arts). The
   assembly and packing tool and the component metadata format belong to it too. It lives as
   `build/` in this repo until the split.

2026-12-07:

9. **A component describes its interfaces in its ELF.**
   - The description is postcard behind a header of a magic value and a format version; a reader
     refuses a version it does not know.
   - The Meddle-generated `<interface>_export!` macro records each exported interface's name and
     type code beside the `.exports` records. A component build script runs Meddle on its
     `imports.if` and records the imports.
   - Whether a component uses FP/SIMD follows from its target record (`neon` among its features)
     and fp-scan.
   - A component that needs hard float says so in its `Cargo.toml`
     (`[package.metadata.vesper] hard-float = true`); `alruna` builds it with the hard-float
     profile and tells image-build which binaries are hard-float.
   - No SDK version is recorded until there is an SDK repo to version.
10. **An archive replaces the generated statics.**
   - Assembly decomposes each component's ELF into its loadable pages, page-aligned so the
     read-only ones still map in place, and fixed-layout records written from the ELF's
     description and the image list's settings. Kickstart (and later the EL0 loader) reads them
     in place, with no allocator, no postcard decoder and no ELF parser.
   - Everything an image bundles is in its one archive: the nucleus, the privileged and the
     cpu-start components, the EL0 components and resources. Every image list includes
     `kernel/kickstart/boot.compdl`.
   - A test kernel names a component by its list name, looked up in the archive at boot.

2026-12-08:

11. **QEMU is a build variant of its own** (`--cfg qemu`, not a cargo feature): the kernel and
    every component of a QEMU image are built for QEMU only.
   - A component's operational output goes only through `log_v1`. The log server writes it to
     the PL011 on hardware and to semihosting under `qemu` (later also to log files), at a higher
     priority than the components under `qemu`. An image that wants component output bundles the
     log server.
   - QEMU images still load the PL011 driver, but only the shell's interactive console and the
     PL011 tests use it.
   - What stays on semihosting: debug output of drivers below the log server (uart-pl011),
     QEMU-only test checks inside components, panic and exit, the kernel's early console copy,
     and the test kernels' own output.
12. **`debug_kernel` is a build variant of its own** (`--cfg debug_kernel`): it enables the
    `DebugConsole` capability and handing it to components. A production build holds none of it.
13. **Test images are a build variant of their own** (`--cfg test_image`, every test kernel's
    whole build): it enables the report key a test kernel grants a component
    (`DriverInit::report`). A production build holds none of it.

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
cannot be read, the boot set must still say so on the UART ([Open decisions](#open-decisions)).

A component has one format in both places: the same ELF, carrying its own description, is packed
into the boot archive or stored on the volume.

### What presumes a one-function image today

| Today | Generic platform image |
|---|---|
| The archive is compiled into the Kickstart image | Kickstart reads a separate archive; the loader reads packages |
| Kickstart loads and wires everything at EL1, once, before anything runs | The same wiring, as a library, also runs in an EL0 loader at any later time |
| An import is linked at boot or never | An import can be linked when its exporter arrives |
| `via component <name>` names a manifest entry | A namespace that also knows components loaded later |
| `MAX_DRIVER_INSTANCES` is 32, and exporters and the dispatcher are handed fixed tables at start | Tables that grow or are replenished at run time |
| The root dispatcher gets its managed Threads from Kickstart | Threads are added and removed while it runs |
| The boot Untyped's remainder stays with the parked boot Thread, and other free RAM has no capability (MEMORY-1 plans Untypeds for it) | The loader holds RAM Untypeds to give to what it loads |
| A resource is a file bundled in the image | A resource is a file on the volume |
| The manifest grants authority (`serial`, `layout`, `pci-host`, `video-memory`, `dispatcher`, `shares-kernel-page`) | Policy on the volume must not let a package grant itself authority |
| No filesystem server exists; the plan has a read-only one over `block_v1` | Needed first, with a file-finding interface |
| Nothing is unloaded; `KeyTable.Revoke` is not implemented | Loading works without it; replacing or removing a component needs it |
| Each test kernel is an image of its own | A test is a program in a platform image |

## Repos

| Repo | Holds | Depends on |
|---|---|---|
| `vesper-build` | `alruna` (builds, fetches, checks and packs), build profiles, target specs, toolchain and `build-std` settings, lint settings, shared CI recipes, the component metadata format (a small `no_std` crate) | — |
| `vesper-sdk` | object and syscall ABI, device-driver, userspace runtime and `user.ld`, Meddle (library, `meddler`, runtime), io-channel, print, heap, mmio, device tree, component-loader | build (the metadata format) |
| `vesper-interfaces` | every shared `.if` with its generated client and server crates, and the protocol crates that go with them (block-channel, serial-channel, input-event, USB protocol, log-client) | sdk |
| `vesper-nucleus` | nucleus, kickstart, kernel-side libs, the `irqchip` and `cpu-start` ABIs, kickstart-loader and component wiring, kicktest, kernel tests | sdk |
| `vesper-drivers` | generic drivers: `uart-pl011`, `sdhci`, USB core, HID, DWC2, xHCI, panels, `irqchip-gicv2`, `cpu-start-psci` | sdk, interfaces; nucleus for the privileged ABIs |
| `vesper-bsp-bcm` | Raspberry Pi: mailbox, power, fb, cprman, dma, gpio, spi, audio-pwm, pcie-brcmstb, sdhost, `irqchip-bcm2836`, `cpu-start-spin-table`, device trees, firmware, board settings, chips and their baseline flags (CPU and features) | as `vesper-drivers` |
| `vesper-system` | root dispatcher, log server, shell, and the filesystem server and component loader to come | sdk, interfaces |
| `vesper-gui` | compositor, compositor-core, framebuffer, graphics | sdk, interfaces |
| `vesper-synth`, `vesper-doom` | synthesiser and midi-synth; Wood | sdk, interfaces; doom also synth |
| `vesper` | platform and image lists, `vesper.lock`, whole-image tests, makesd, chainboot and chainofcommand | packages only |

Every repo that builds something uses `vesper-build` as a tool; the table lists source
dependencies. Further platform families get a `vesper-bsp-*` of their own (stm32mp1, a RISC-V
board). An interface private to one component's own parts can stay with it.

### Why these lines

- **No driver depends on the kernel.** Drivers use the SDK libraries, the userspace runtime and
  each other's interface crates.
- **Interfaces are what ties drivers together.** The shared ones live in `interfaces/<name>/`,
  each with its generated crates. What both sides of a channel agree on is in a library.
- **Changes cross the lines often.** Of 120 recent code commits, 70 touched more than one of
  kernel, kernel libs, SDK, drivers and userspace. A repo per component would make most of those
  span several repos.
- **`wood` shows what a half-split costs**: `vesper/Cargo.toml` there has 27 `workspace = true`
  lines and cannot build outside this tree.

## Lockstep with prebuilt ELFs

- `vesper.lock` records for each repo its commit, and for each package a content hash, the SDK and
  interfaces commits and the toolchain it was built with. Assembly refuses a mix.
- A change to the SDK or an interface rebuilds everything above it, in dependency order: sdk,
  interfaces, then nucleus, drivers, BSPs, system, gui, programs; then the lock moves once. The tool
  must drive this, locally and in CI.
- `DriverInit`, the io-channels and the syscalls carry no version. The SDK version stamp covers
  them while versions move in lockstep, and `DriverInit` should also carry it.
- Each target multiplies the packages. Packages are keyed by their resolved settings, and
  `vesper.lock` records the hash of these, so changing one profile rebuilds only what uses it.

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
builder passes. `alruna` prints the result. A profile is a named set of cargo profile, features,
cfgs and tuning.

**A baseline is a full set of rustc flags**, the CPU and the features that match the real chip:

| Board | Baseline |
|---|---|
| rpi3 | `-C target-cpu=cortex-a53 -C target-feature=-aes,-sha2` |
| rpi4 | `-C target-cpu=cortex-a72 -C target-feature=-aes,-sha2` (by the same reasoning) |

- rustc's `cortex-a53` and `cortex-a72` imply `aes` and `sha2` on the hard-float target, and these
  chips lack them. Sources: for the Pi 3 a [Debian thread](https://lists.debian.org/debian-arm/2016/08/msg00014.html),
  for the Pi 4 [sbc-bench](https://github.imc.re/SoCXin/sbc-bench/blob/main/results/ARMv8-Crypto-Extensions.md).
  No vendor statement was found; `/proc/cpuinfo` on a 64-bit system would settle it.
- **Assembly compares architecture and features.** An ELF is accepted when its architecture is
  the requested one and each of its features is among those of the requested targets; several
  targets accept the union of their features. The CPU and the flags are recorded for display only.
- **The loader compares again at run time**, with the features of the running chip, and refuses a
  component that needs more (not implemented yet).
- **Kickstart, the nucleus and the boot set are built for what the builder chooses**, also in a
  system for several targets.
- **Where the features come from:** `rustc --print cfg` with the build's target spec and flags.
  Only features rustc reports are compared, and not those that code turns on for itself.
- **In this tree** the baselines are in `build/bsp/raspberry-pi.kdl` and the profiles in
  `build/profiles.kdl`. `alruna` hands the build its target record (`VESPER_TARGET`), which
  `libimage::target_record!` puts in `.vesper_target` of every EL0 and privileged component, and
  what the image accepts (`VESPER_ACCEPTED_TARGET`), against which image-build checks each
  component.

## Assembly

`alruna` does four separate jobs with the `.compdl` lists: **fetch** (which sources, at which
commits), **select** (what an image holds), **check** (imports, versions) and **pack**. A sketch of
the lists, not a settled syntax:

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
- Image-build already refuses an image where a bundled component exports an imported interface
  under another type code, or a `via component` provider names a bundled component that does not
  export it. The same checks run in the EL0 loader, where they are a trust boundary: a package's
  description is untrusted input.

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
- **Platform image (step 6):** one image boots the Raspberry Pi 3, 4 and 5 (QEMU and boards), mounts
  the card and starts a component that the image does not contain; a corrupt package is refused and
  the system stays up.
- **Lock (steps 5, 7):** a clean checkout of `vesper` at a commit produces the same image bytes.
