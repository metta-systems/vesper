# Repos

| Repo | What it holds | Depends on |
|---|---|---|
| `vesper-build` | `alruna` (builds, fetches, checks and packs), build profiles, target specs, toolchain and `build-std` settings, lint settings, shared CI recipes, the component metadata format (a small `no_std` crate), Meddle (library, `meddler`, the `.if` language server), makesd | nothing |
| `vesper-rig` | what every component builds against: the object and syscall ABI, the component start record (from device-driver), the userspace runtime and `user.ld`, the Meddle runtime, io-channel, print, qemu, stacktrace, heap, image, device tree, component-loader | build (for the metadata format) |
| `vesper-driver-rig` | what drivers add: mmio, address, cpu, the driver half of device-driver (`driver_compatible!`, device memory, `NodeBadge`) | rig |
| `vesper-privileged-rig` | the ABIs of privileged components: `irqchip` (nucleus and interrupt controllers), `cpu-start` (Kickstart and start methods) | driver-rig |
| `vesper-interfaces` | every shared `.if` with its generated client and server crates, and the protocol crates that go with them (block-channel, serial-channel, input-event, USB protocol, log-client) | rig |
| `vesper-nucleus` | the nucleus, Kickstart with its boot set (`boot.compdl`), the kernel-side libraries, kickstart-loader and component wiring, kicktest | rig, driver-rig, privileged-rig |
| `vesper-drivers` | generic drivers: `uart-pl011`, `sdhci`, the USB core, HID, DWC2, xHCI, panels, `irqchip-gicv2`, `cpu-start-psci` | rig, driver-rig, interfaces; privileged-rig for the privileged components |
| `vesper-bsp-bcm` | the Raspberry Pi: mailbox, power, fb, cprman, dma, gpio, spi, audio-pwm, pcie-brcmstb, sdhost, `irqchip-bcm2836`, `cpu-start-spin-table`, device trees, firmware, board settings, the roles its devices fill (`roles.compdl`), the lists of its drivers an image includes (`card.compdl`, what brings the card up, and `platform.compdl`, the rest), the chips and their baseline flags (CPU and features) | as `vesper-drivers` |
| `metta-system` | the root dispatcher, the component loader, the log server, the shell, the filesystem server | rig, interfaces |
| `metta-gui` | the compositor, compositor-core, framebuffer, graphics | rig, interfaces |
| `metta-synth` | the synthesiser and midi-synth | rig, interfaces |
| `metta-doom` | Wood | rig, interfaces, synth |
| `vesper` | the assembly repo: image lists (Vesper's image: `images/kickstart.compdl`, which Kickstart bundles after its boot set, and `images/vesper.compdl`, the card's `boot.archive`), the card the shell test boots with (`images/shell-card.makesd.config`), `vesper.lock`, chainboot and chainofcommand | built packages |

Each arrow is a source dependency. Every repo that builds something also uses `vesper-build` as its build tool; those arrows are left out.

A repo's tests that also need the nucleus's source (the test kernels, until
[7a](split.md#steps-7-and-8-the-split)) are its **test set** (`<repo>-tests`). It depends on the
repo, on `vesper-nucleus`, and on the repos whose lists and resources its images include
([open point 4](#open-points)). The kernel tests are the nucleus's test set, `vesper-nucleus-tests`.

Only core packages:

```mermaid
flowchart BT
    build[vesper-build]
    interfaces[vesper-interfaces]
    subgraph rigs [" "]
        rig[vesper-rig]
        driverrig[vesper-driver-rig]
        privrig[vesper-privileged-rig]
    end
    nucleus[vesper-nucleus]
    drivers[vesper-drivers]
    bsp[vesper-bsp-bcm]

    rig --> build
    driverrig --> rig
    privrig --> driverrig
    interfaces --> rig
    nucleus --> rig
    nucleus --> driverrig
    nucleus --> privrig
    drivers --> rig
    drivers --> driverrig
    drivers --> privrig
    drivers --> interfaces
    bsp --> rig
    bsp --> driverrig
    bsp --> privrig
    bsp --> interfaces

    classDef shared fill:#d8f0dc,stroke:#3c8c50,color:#1b3d23
    class build,rig,interfaces shared
```

With metta packages:

```mermaid
flowchart BT
    build[vesper-build]
    rig[vesper-rig]
    interfaces[vesper-interfaces]
    system[metta-system]
    gui[metta-gui]
    synth[metta-synth]
    doom[metta-doom]

    rig --> build
    interfaces --> rig
    system --> rig
    system --> interfaces
    gui --> rig
    gui --> interfaces
    synth --> rig
    synth --> interfaces
    doom --> rig
    doom --> interfaces
    doom --> synth

    classDef shared fill:#d8f0dc,stroke:#3c8c50,color:#1b3d23
    class build,rig,interfaces shared
```

# Which repo each crate goes to

A proposal for review: every crate in this tree, what it provides, and the repo it lands in, following the repo table in [split.md](split.md#repos). Step 4 makes each repo below a cargo workspace of its own inside this tree first.

**Kind:** *lib* a library; *component* an EL0 component or program; *privileged* an EL1 or EL2 component Kickstart lays out itself; *kernel* the nucleus or Kickstart; *test kernel* an image built on kicktest; *test program* a component only a test image loads; *host* a tool that runs on the build machine.

Rows marked **?** are guesses where the repo table says nothing or the code does not fit it yet; they are listed again under [Open points](#open-points).

## `vesper-build`

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `build/alruna` | `alruna` | host | The build tool: resolves BSP and profile settings and runs cargo with them |
| `build/metadata` | `vesper-component-metadata` | lib | The description a component carries in its ELF, and the boot archive format |
| `libs/image-build` | `vesper-image-build` | lib (host) | Assembly: reads the image list and the components' ELFs, binds roles, checks targets, writes the archive |
| `tools/fp-scan` | `fp-scan` | lib, host | Finds FP/SIMD instructions in an ELF, for assembly's FP flag |
| `tools/makesd` | `makesd` | host | Builds the SD card image from a directory |
| `libs/mbr` | `vesper-mbr` | lib | The master boot record, read and written: makesd writes the card's table, the filesystem server reads it |
| `libs/meddle` | `metta-meddle` | lib (host) | Meddle: parser, checks and the Rust generator for interface crates; build scripts record imports with it |
| `bin/meddler` | `meddler` | host | The Meddle compiler on the command line |
| `tools/if_lsp` | `if_lsp` (own workspace today) | host | The language server for `.if` files |

## `vesper-rig`

What every component, driver or not, builds against. The `metta-*` repos see only this and the
interfaces.

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `libs/object` | `vesper-objects` | lib | The object kinds, keys, rights and invocation ABI |
| `libs/syscall` | `vesper-syscalls` | lib | The syscall interface |
| `libs/print` | `vesper-print` | lib | Buffered `no_std` output |
| `libs/qemu` | `vesper-qemu` | lib | QEMU semihosting |
| `libs/stacktrace` | `vesper-stacktrace` | lib | Frame-pointer stack traces for panics and faults |
| `libs/heap` | `vesper-heap` | lib | A program's heap over its RAM Untyped |
| `libs/io-channel` | `vesper-io-channel` | lib | IO channels (IO_Rec FIFOs) between a server and its client |
| `libs/device-driver` **?** | `vesper-device-driver` | lib | Its component-start half: `DriverInit`, `driver_init`, `driver_threads`, `Priority`, `FAULT_HANDLER_EXPORT`, `MAX_AREAS`, `LAYOUT_BADGE` (see [open point 7](#open-points)) |
| `libs/image` | `vesper-image` | lib | The archive reader for the boot loader, `target_record!`, the resource base |
| `libs/devicetree` | `vesper-devicetree` | lib | Device tree reading: the indexed and flat readers, `reg`, `ranges`, pins, interrupts; the component loader's plan reads the tree too |
| `libs/component-loader` | `vesper-component-loader` | lib | Loading and wiring components through capability invocations only |
| `libs/meddle-runtime` | `metta-meddle-runtime` | lib | Support code for Meddle-generated crates: marshalling, outcomes, Invocation bindings |
| `userspace/runtime` | `vesper-user-runtime` | lib | The EL0 runtime: entry glue, panic handler, Return-fault handler, the target record; `user.ld` |

## `vesper-driver-rig`

What drivers add on top of the rig: device memory and registers.

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `libs/mmio` | `vesper-mmio` | lib | Register access over mapped device memory |
| `libs/address` | `vesper-address` | lib | Physical and virtual address types |
| `libs/cpu` | `vesper-cpu` | lib | CPU support: cache maintenance, barriers, core identity |
| `libs/device-driver` **?** | `vesper-device-driver` | lib | Its driver half: `driver_compatible!`, device memory, `NodeBadge`, bus masters (see [open point 7](#open-points)) |

## `vesper-privileged-rig`

The ABIs between the kernel and the components Kickstart lays out at EL1 or EL2. Only the nucleus,
Kickstart and the privileged components use them.

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `libs/irqchip` | `vesper-irqchip` | lib | The ABI between the nucleus and interrupt-controller components |
| `libs/cpu-start` | `vesper-cpu-start` | lib | The ABI between Kickstart and start-method components |

## `vesper-interfaces`

Every `interfaces/<name>/server` crate is the interface crate of `<name>_v1` (types, the trait its
exporter implements, the export macro); every `interfaces/<name>/client` crate holds the typed calls
to it. Both are generated by meddler.

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `interfaces/audio/{server,client}` | `audio`, `audio-client` | lib | `audio_v1`: PCM output |
| `interfaces/block/{server,client}` | `block`, `block-client` | lib | `block_v1`: block devices |
| `interfaces/clock/{server,client}` | `clock`, `clock-client` | lib | `clock_v1`: clock generators |
| `interfaces/compositor/{server,client}` | `compositor-server`, `compositor-client` | lib | `compositor_v1`, `window_placement_v1`, `window_activation_v1`, `display_layout_v1` |
| `interfaces/dispatcher/{server,client}` | `dispatcher`, `dispatcher-client` | lib | `dispatcher_v1`: the root dispatcher takes in Threads that start after boot |
| `interfaces/display/{server,client}` | `display`, `display-client` | lib | `display_v1`: display outputs |
| `interfaces/dma/{server,client}` | `dma`, `dma-client` | lib | `dma_v1`: DMA channels |
| `interfaces/fb/{server,client}` | `fb`, `fb-client` | lib | `fb_v1`: the firmware framebuffer |
| `interfaces/fs/{server,client}` | `fs`, `fs-client` | lib | `fs_v1`: a read-only filesystem |
| `interfaces/gpio/{server,client}` | `gpio`, `gpio-client` | lib | `gpio_v1`: pin functions, pulls, levels, `route_pins` |
| `interfaces/input/{server,client}` | `input`, `input-client` | lib | `input_v1`: input devices and events |
| `interfaces/log/{server,client}` | `log-interface`, `log-interface-client` | lib | `log_v1`, `log_server_v1` |
| `interfaces/mailbox/{server,client}` | `mailbox`, `mailbox-client` | lib | `mailbox_v1`: the VideoCore property mailbox |
| `interfaces/midi_synth/{server,client}` | `midi-synth-server`, `midi-synth-client` | lib | `midi_synth_v1` |
| `interfaces/pci/{server,client}` | `pci`, `pci-client` | lib | `pci_v1`: functions behind a PCI host bridge |
| `interfaces/power/{server,client}` | `power`, `power-client` | lib | `power_v1`: device power, halt, reset |
| `interfaces/spi/{server,client}` | `spi`, `spi-client` | lib | `spi_v1`: SPI transactions |
| `interfaces/usb/{server,client}` | `usb`, `usb-client` | lib | `usb_v1`: the USB core |
| `interfaces/usb_hcd/{server,client}` | `usb-hcd`, `usb-hcd-client` | lib | `usb_hcd_v1`, `pipe_v1`: USB host controllers |
| `libs/audio-channel` | `vesper-audio-channel` | lib | The `audio_v1` io-channel layout and frame encoding |
| `libs/block-channel` | `vesper-block-channel` | lib | The `block_v1` request queue and its checks |
| `libs/fs-channel` | `vesper-fs-channel` | lib | The `fs_v1` request queue, its listing entries and its checks |
| `libs/input-event` | `vesper-input-event` | lib | The input event record, HID usages, device descriptors, a state tracker |
| `libs/log-protocol` | `vesper-log-protocol` | lib | The `log_v1` channel layout and line header |
| `libs/log-client` | `vesper-log-client` | lib | Logging to the log server without waiting: a `log::Log` and a println macro |
| `drivers/usb/protocol` | `vesper-usb-protocol` | lib | USB protocol logic: setup packets, descriptors, enumeration, HID boot reports |
| `drivers/usb/host` | `vesper-usb-host` | lib | Pipes over `usb_hcd_v1`, for USB host-side components |
| `libs/sd-card` | `vesper-sd-card` | lib | **?** The SD card protocol over any controller, shared by `sdhci` and `sdhost-bcm2835` |
| `libs/pci` | `vesper-pci` | lib | **?** PCI configuration space and enumeration over any host bridge |

## `vesper-nucleus`

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `kernel/nucleus` | `nucleus` | kernel | The nucleus |
| `kernel/kickstart` | `kickstart` | kernel | Kickstart: boot, the component wiring, the boot set |
| `libs/alloc` | `vesper-alloc` | lib | Kernel allocator types |
| `libs/boot` | `vesper-boot` | lib | The boot entry and EL2-to-EL1 transition |
| `libs/boot-uart` | `vesper-boot-uart` | lib | The boot console PL011 before any driver runs |
| `libs/console` | `vesper-console` | lib | Kernel console |
| `libs/exception` | `vesper-exceptions` | lib | CPU exception handling |
| `libs/kernel-state` | `vesper-kernel-state` | lib | The kernel's init-phase flag |
| `libs/kickstart-loader` | `vesper-kickstart-loader` | lib | Kickstart's layer over the component loader: boot keys, carving, Frames |
| `libs/kicktest` | `vesper-kicktest` | lib | Scaffolding for test kernels: the Bounce fixture, device checks |
| `libs/local-irq` | `vesper-local-irq` | lib | Local interrupt masking |
| `libs/locking` | `vesper-locking` | lib | Kernel locks |
| `libs/log` | `vesper-log` | lib | The kernel logger |
| `libs/machine` | `vesper-machine` | lib | Shared kernel code, also used by chainboot |
| `libs/mapping` | `vesper-mapping` | lib | Memory mapping abstractions |
| `libs/memory` | `vesper-memory` | lib | Translation tables |
| `libs/primitives` | `vesper-primitives` | lib | Kernel primitives |
| `libs/time` | `vesper-time` | lib | Kernel time |
| `libs/test` | `vesper-tests` | lib | The kernel test runner |
| `libs/chainboot-protocol` | `vesper-chainboot-protocol` | lib | **?** The chainboot wire protocol; Kickstart's early console uses it too |
| `bin/chainboot` | `chainboot` | kernel | **?** The chain boot loader |
| `bin/chainofcommand` | `chainofcommand` | host | **?** The host side of chainboot |
| `kernel/tests/fp-trap-protocol` | `fp-trap-protocol` | lib | What fp-trap-test and its probe share; the nucleus's `fp_trap_test` hook uses it too |

Test set (`vesper-nucleus-tests`, [open point 4](#open-points)): the kernel tests
([7a](split.md#steps-7-and-8-the-split)) and their programs.

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `kernel/tests/capability-test` | `capability-test` | test kernel | Boot table, debug console key, Retype and Untyped split |
| `kernel/tests/memory-test` | `memory-test` | test kernel | PageTable and Frame mapping, ASIDs, activation |
| `kernel/tests/sync-test` | `sync-test` | test kernel | Notification, EventCount, blocking waits, Thread.Retire |
| `kernel/tests/ppc-test` | `ppc-test` | test kernel | Invocations and PPC Call/Return |
| `kernel/tests/fault-test` | `fault-test` | test kernel | Fault delivery to EL0 handlers |
| `kernel/tests/fp-test` | `fp-test` | test kernel | FP/SIMD state per AddressSpace |
| `kernel/tests/fp-bench` | `fp-bench` | test kernel | FP benchmark with kernel entries and Calls |
| `kernel/tests/fp-trap-test` | `fp-trap-test` | test kernel | FP/SIMD traps under the integer-only policy |
| `kernel/tests/irq-test` | `irq-test` | test kernel | IRQControl, IRQHandler, delivery to an EL0 receiver |
| `kernel/tests/preempt-test` | `preempt-test` | test kernel | Interrupt-controller component, timer tick, preemption |
| `kernel/tests/smp-test` | `smp-test` | test kernel | Secondary cores through the start-method component |
| `kernel/tests/dispatch-test` | `dispatch-test` | test kernel | A userspace root dispatcher on the Scheduler |
| `kernel/tests/placement-test` | `placement-test` | test kernel | Idle cores pulling Threads from the boot core |
| `kernel/tests/endpoint-test` | `endpoint-test` | test kernel | A rendezvous endpoint component over PPC |
| `kernel/tests/driver-test` | `driver-test` | test kernel | Kickstart's driver matching and init page |
| `kernel/tests/every-test` | `every-test` | test kernel | `via every` linking |
| `userspace/tests/hello` | `hello` | test program | Smoke test: prints from EL0 |
| `userspace/tests/dispatch/{actor,child,dispatcher}` | `dispatch-actor`, `dispatch-child`, `dispatch-dispatcher` | test program | dispatch-test's components |
| `userspace/tests/endpoint/{client,endpoint,server,protocol}` | `endpoint-client`, `endpoint-component`, `endpoint-server`, `endpoint-protocol` | test program, lib | endpoint-test's components and their shared layout |
| `userspace/tests/fault/{bare,faulter,protocol}` | `fault-bare`, `fault-faulter`, `fault-protocol` | test program, lib | fault-test's components and their shared layout |
| `userspace/tests/fp/{bench,worker,protocol}` | `fp-bench-worker`, `fp-worker`, `fp-test-protocol` | test program, lib | fp-test's and fp-bench's FP components |
| `userspace/tests/fp-trap/probe` | `fp-probe` | test program | fp-trap-test's EL0 probe |
| `userspace/tests/irq/{receiver,protocol}` | `irq-receiver`, `irq-protocol` | test program, lib | irq-test's receiver |
| `userspace/tests/preempt/{reader,spinner}` | `preempt-reader`, `preempt-spinner` | test program | preempt-test's components |
| `userspace/tests/placement/spinner` | `placement-spinner` | test program | placement-test's spinner |
| `userspace/tests/driver/{probe,protocol,echo,echo-client}` | `driver-probe`, `driver-protocol`, `driver-echo`, `driver-echo-client` | test program, lib | driver-test's probe driver and its `echo_v1` crates |
| `userspace/tests/every/{client,echo-server,echo,echo-client}` | `every-client`, `every-echo`, `echo`, `echo-client` | test program, lib | every-test's components and their `echo_v1` crates |

## `vesper-drivers`

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `drivers/uart-pl011` | `uart-pl011` | component | Arm PL011 UART and its front: `console_v1` and `serial_output_v1` |
| `drivers/sdhci` | `sdhci` | component | Standard SD host controllers (Pi 4 EMMC2, Pi 5): `block_v1` |
| `drivers/usb` | `usb-core` | component | The USB core: enumeration, hubs, `usb_v1` |
| `drivers/usb-hid` | `usb-hid` | component | USB boot keyboard and mouse: `input_v1` |
| `drivers/usb-hcd-dwc2` | `usb-hcd-dwc2` | component | DesignWare DWC2 host controller: `usb_hcd_v1` |
| `drivers/usb-hcd-xhci` | `usb-hcd-xhci` | component | xHCI host controller behind PCIe: `usb_hcd_v1` |
| `drivers/panel-ili9341` | `panel-ili9341` | component | ILI9341 SPI panel: `display_v1` |
| `drivers/irqchip-gicv2` | `irqchip-gicv2` | privileged | Arm GICv2 interrupt controller |
| `drivers/cpu-start-psci` | `cpu-start-psci` | privileged | Starting cores with PSCI (`enable-method = "psci"`) |
| `drivers/cpu-start-spin-table` | `cpu-start-spin-table` | privileged | Starting cores through a spin table (`enable-method = "spin-table"`) |

Test set (`vesper-drivers-tests`, [open point 4](#open-points)):

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `kernel/tests/uart-test` | `uart-test` | test kernel | The PL011 driver in loopback |
| `kernel/tests/usb-test` | `usb-test` | test kernel | The DWC2 host controller |
| `kernel/tests/usb-core-test` | `usb-core-test` | test kernel | The USB core enumerating |
| `kernel/tests/usb-hid-test` | `usb-hid-test` | test kernel | The USB HID component |
| `kernel/tests/sdhci-test` | `sdhci-test` | test kernel | SDHCI serving `block_v1` |
| `kernel/tests/panel-test` | `panel-test` | test kernel | The SPI panel chain on a board |
| `userspace/tests/usb/client` | `usb-test-client` | test program | Enumerates through `usb_hcd_v1` |
| `userspace/tests/input/trace` | `input-trace` | test program | Traces `input_v1` devices and events (board-test bundles it too) |
| `userspace/tests/panel/probe` | `panel-test-probe` | test program | The panel through `display_v1` on a board |
| `userspace/tests/sd/client` | `sd-test-client` | test program | Reads and writes the SD card (sd-test bundles it too) |

## `vesper-bsp-bcm`

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `drivers/mailbox` | `mailbox-impl` | component | The VideoCore property mailbox: `mailbox_v1` |
| `drivers/power` | `power-impl` | component | Device power, halt and reset: `power_v1` |
| `drivers/fb` | `fb-impl` | component | The firmware framebuffer: `fb_v1`, `display_v1` |
| `drivers/cprman-bcm2835` | `cprman-bcm2835` | component | The clock manager: `clock_v1` |
| `drivers/dma-bcm2835` | `dma-bcm2835` | component | The DMA controller: `dma_v1` |
| `drivers/gpio-bcm2835` | `gpio-bcm2835` | component | The GPIO block and its pin groups: `gpio_v1` |
| `drivers/spi-bcm2835` | `spi-bcm2835` | component | SPI0: `spi_v1` |
| `drivers/audio-pwm-bcm2835` | `audio-pwm-bcm2835` | component | The PWM headphone jack: `audio_v1` |
| `drivers/pcie-brcmstb` | `pcie-brcmstb` | component | The Broadcom STB PCIe root complex: `pci_v1` |
| `drivers/rpi-board-trees` | `rpi-board-trees` | host tests | The board trees in `targets/` against what the boot programs assume of them |
| `drivers/sdhost-bcm2835` | `sdhost-bcm2835` | component | The SDHOST controller: `block_v1` |
| `drivers/irqchip-bcm2836` | `irqchip-bcm2836` | privileged | The BCM2836/7 local and BCM2835 ARM-control interrupt controllers |

Test set (`vesper-bsp-bcm-tests`, [open point 4](#open-points)):

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `kernel/tests/audio-test` | `audio-test` | test kernel | cprman, dma and the PWM audio driver with a tone program |
| `kernel/tests/board-test` | `board-test` | test kernel | Drivers being brought up on a board |
| `kernel/tests/display-test` | `display-test` | test kernel | fb as a `display_v1` output |
| `kernel/tests/mailbox-test` | `mailbox-test` | test kernel | The mailbox, power and fb components |
| `kernel/tests/sd-test` | `sd-test` | test kernel | SDHOST serving `block_v1` |
| `kernel/tests/spi-test` | `spi-test` | test kernel | The spi component and a probe on the bus |
| `userspace/tests/audio/tone` | `audio-test-client` | test program | Streams PCM to the audio driver, with its test pattern and tone helpers |
| `userspace/tests/display/probe` | `display-test-probe` | test program | Checks fb as a `display_v1` output |
| `userspace/tests/mailbox/client` | `mailbox-test-client` | test program | Calls the mailbox, power and fb components, with the mailbox's tag constants |
| `userspace/tests/mailbox/protocol` | `mailbox-test-protocol` | lib | What mailbox-test and its client agree on: the table slots |
| `userspace/tests/pci/probe` | `pci-probe` | test program | Claims the RP1 function through `pci_v1` |
| `userspace/tests/spi/probe` | `spi-test-probe` | test program | The panel node on SPI0 |

## `metta-system`

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `userspace/dispatcher` | `root-dispatcher` | component | The root dispatcher |
| `userspace/component-loader` | `component-loader` | component | The component loader: loads the card's `boot.archive` beside what Kickstart started |
| `userspace/log-server` | `log-server` | component | The log server: writes its clients' lines to the PL011's `serial_output_v1` |
| `userspace/shell` | `shell` | component | The shell |
| `userspace/fat-fs` | `fat-fs` | component | The read-only filesystem server: the card's first FAT32 partition on `fs_v1` |
| `libs/fat` | `vesper-fat` | lib | A read-only FAT32 reader, for the filesystem server |

Test set (`metta-system-tests`, [open point 4](#open-points)):

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `kernel/tests/log-test` | `log-test` | test kernel | Faults and panics reaching the UART through the log server |
| `userspace/tests/log/probe` | `log-probe` | test program | Overflows its stack and panics (board-test bundles it too) |
| `kernel/tests/fs-test` | `fs-test` | test kernel | The filesystem server reading a makesd card through SDHCI, for a client of `fs_v1` |
| `userspace/tests/fs/client` | `fs-test-client` | test program | Finds, reads and lists the card's files and checks the refusals |

## `metta-gui`

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `userspace/gui/compositor` | `compositor` | component | The compositor |
| `userspace/libs/compositor-core` | `metta-compositor-core` | lib | The compositor's logic: windows, stacking, hit-testing, routing |
| `userspace/libs/framebuffer` | `vesper-framebuffer` | lib | Mapping a scanout output's memory |
| `libs/graphics` | `vesper-graphics` | lib | Drawing: colors, rectangles, bitmap-font text; the 8x8 console font (`fonts/font8x8.bin`) |

Test set (`metta-gui-tests`, [open point 4](#open-points)):

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `kernel/tests/compositor-test` | `compositor-test` | test kernel | The USB stack and the compositor |
| `kernel/tests/window-events-test` | `window-events-test` | test kernel | Window events through the compositor |
| `kernel/tests/layout-test` | `layout-test` | test kernel | `display_layout_v1` through the compositor |
| `userspace/tests/compositor/events` | `window-events` | test program | Two windows receiving scripted events |
| `userspace/tests/layout/client` | `layout-client` | test program | Reads and arranges the compositor's outputs |
| `userspace/tests/compositor/draw-demo` | `draw-demo` | test program | A window with a static scene and the lava lamp (wood-test bundles it too) |

## `metta-synth`

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `userspace/synth` | `vesper-synth` | lib | SoundFont 2 synthesiser and MIDI sequencer, integer engine |
| `userspace/synth/float` | `vesper-synth-float` | lib | The f64 engine |
| `userspace/midi-synth` | `midi-synth` | component | The MIDI synthesiser component: `midi_synth_v1` |
| `userspace/midi-synth/fp` | `midi-synth-fp` | component | The same with the f64 engine |
| `userspace/synth/tools/sf2-trim` | `sf2-trim` | host | Trims a SoundFont to what a set of songs plays |
| `userspace/tests/audio/midi-player` | `midi-player` | test program | Plays a song through the synthesiser (bundled by the midi-test kernel) |

Test set (`metta-synth-tests`, [open point 4](#open-points)):

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `kernel/tests/midi-test` | `midi-test` | test kernel | The MIDI synthesiser playing a song |

## `metta-doom`

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `userspace/wood/vesper` | `wood` | component | Wood: the Room engine as a Vesper program |
| `userspace/wood/room` | `room` (own workspace today) | lib | The Room engine |
| `userspace/wood/tools/wad-music` | `wad-music` | host | Exports a WAD's music as MIDI files |

Test set (`metta-doom-tests`, [open point 4](#open-points)), in this tree today:

| Crate | Package | Kind | What it provides |
|---|---|---|---|
| `kernel/tests/wood-test` | `wood-test` | test kernel | The platform, the compositor, the shell and Wood |
| `userspace/tests/wood/driver` | `wood-test-driver` | test program | Activates Wood's window for scripted keys |

## Open points

1. **`libs/sd-card` and `libs/pci`.** Each is a generic library that both `vesper-drivers` and
   `vesper-bsp-bcm` use (`sd-card`: `sdhci` and `sdhost-bcm2835`; `pci`: `pcie-brcmstb`, and the PCI
   children through `pci_v1`). The repo table lets a BSP depend only on the rigs and the interfaces, so
   they cannot live in `vesper-drivers`. Proposed: `vesper-interfaces`, as protocols, like the USB
   protocol crate. `vesper-driver-rig` would also work, since only drivers use them.
2. **Chainboot.** `bin/chainboot` is built from kernel libraries (`boot-uart`, `console`, `cpu`,
   `locking`, `log`, `machine`, `print`, `qemu`, `time`, `devicetree`), and Kickstart's early console
   uses `chainboot-protocol`. The repo table puts chainboot and chainofcommand in `vesper`, which
   depends only on built packages. Proposed: chainboot, chainofcommand and `chainboot-protocol` in
   `vesper-nucleus`.
3. **Test programs that depend on driver crates.** `audio/tone` uses `audio-pwm-bcm2835`'s test
   pattern and tone helpers, and `mailbox/client` uses `mailbox-impl`'s tag constants. Decided
   2026-12-22: they are in the BSP's test set, which depends on `vesper-bsp-bcm`.
4. **Kernel tests.** Every test kernel is built on kicktest and so needs the nucleus's source.
   `kernel/tests/fp-trap-protocol` stays with the nucleus, which uses it. Apps test themselves:
   each app repo will have an `alruna` config of its own that pulls in what it builds against (Wood:
   `vesper-rig`, `vesper-interfaces`, `metta-synth`). `midi-player` belongs to `metta-synth`
   (2026-12-20). Decided 2026-12-22: the tests are in test sets, one per repo they test, in place of
   `vesper`: the kernel tests and their programs in `vesper-nucleus-tests`, which depends on
   `vesper-nucleus`; the whole-image tests with their programs in `vesper-drivers-tests`,
   `vesper-bsp-bcm-tests`, `metta-system-tests`, `metta-gui-tests` and `metta-synth-tests`, each
   depending on its repo and on the nucleus. A test kernel's list finds what it includes
   and its resources in its own repo, then in those it depends on (`VESPER_LIST_DIRECTORIES`, which
   `alruna` sets), so `kernel/kickstart/boot.compdl` is found in the nucleus. Decided 2026-12-23:
   Wood's test and its driver are in `metta-doom-tests`, which depends on the nucleus, the BSP,
   `metta-gui` and `metta-synth`; the virtual check builds Wood in its checkout, patched onto the
   copies of the crates that set may use. Decided 2026-12-23 too: no test set depends on
   `vesper-nucleus-tests`; a test program reports through `libdevice_driver::report`, and
   mailbox-test's table slots are in `mailbox-test-protocol`, in the BSP's set. wood-test names its
   IWAD relative to Wood's checkout, which `alruna` lists after the repos, and the virtual check
   trims the SoundFont from the bank in that checkout. Open: where a test set lives after the
   split.
5. **`libs/image-build` and `libs/image`.** Assembly (image-build) goes with `alruna` in
   `vesper-build`. The archive reader and `target_record!` (image) stay in the Rig because the
   runtime and Kickstart use them; the archive format itself is `build/metadata`.
6. **`libs/qemu` and `libs/stacktrace` in the Rig, `libs/cpu` in the driver rig.** The kernel uses
   them too, but components use them as well, and the nucleus depends on all three rigs.
7. **`libs/device-driver` splits in two.** Apps (the dispatcher, the log server, the shell, the
   compositor, midi-synth, Wood) and `heap`, `log-client` use only the component start record, which
   belongs in `vesper-rig`; drivers also use `driver_compatible!`, device memory and `NodeBadge`,
   which belong in `vesper-driver-rig`. The split is a code change of its own, and the two crates
   need names. The start record does not depend on the core count: the root dispatcher's
   per-core record is mapped into the dispatcher alone, sized at run time
   ([SMP-40](agentic/smp-design.md#smp-40-the-bsp-sets-the-core-limit)).
