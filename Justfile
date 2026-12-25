# === Configuration ===

target          := 'aarch64-metta-none-eabi'
# ⚠️ Target path must be 'escaped' to work on Windows
target_json     := "-Zjson-target-spec --target='" + justfile_directory() / 'targets' / target + ".json'"
rust_std        := '-Zbuild-std=compiler_builtins,core,alloc -Zbuild-std-features=compiler-builtins-mem'

# The board set an image is built for: `rpi3`, `rpi4` and `rpi5` joined by `+` (for example
# `rpi4+rpi5`). One image boots on every board of its set: the device tree the firmware passes
# says which it is on. The code is built for the baseline of the oldest board of the set
# (build/bsp/raspberry-pi.kdl).
# Recipes taking a `board` argument take a set;
# `just boards=rpi5 build` (or VESPER_BOARDS) changes the default.
boards            := env('VESPER_BOARDS', 'rpi3+rpi4+rpi5')
rpi3_dtb          := justfile_directory() / 'targets/bcm2710-rpi-3-b-plus.dtb'
rpi4_dtb          := justfile_directory() / 'targets/bcm2711-rpi-4-b.dtb'
rpi5_dtb          := justfile_directory() / 'targets/bcm2712-rpi-5-b.dtb'
# The rpi3 tree with the PWM node enabled for the headphone jack, kept in the repository so
# the tests need no dtc (`just audio-test-dtb` remakes it from targets/overlays/audio-test-pwm.dts,
# as the board's `pwm-2chan` overlay does)
audio_test_dtb    := justfile_directory() / 'targets/audio-test.dtb'
# The rpi4 tree with the MSP2202 SPI panel on SPI0 CE0, as the board's `mipi-dbi-spi` overlay
# makes it (`just spi-panel-dtb` remakes it from targets/overlays/spi-panel.dts)
spi_panel_dtb     := justfile_directory() / 'targets/spi-panel-test.dtb'
# The rpi5 tree with the framebuffer node its firmware adds at boot
# (`just firmware-framebuffer-dtb` remakes it from targets/overlays/firmware-framebuffer.dts)
firmware_fb_dtb   := justfile_directory() / 'targets/firmware-framebuffer-test.dtb'

# The build tool (`_alruna` builds it): the boards' baselines and the build profiles (linker
# script, target, flags of each kind of crate) are in its configs; `--image` is the image list
# the kickstart binary bundles after its boot set
alruna          := target_root / 'debug/alruna' + ' --bsp build/bsp/raspberry-pi.kdl --profiles build/profiles.kdl --image images/vesper.compdl'

# The host tests' and lints' rustflags; the cross-built crates' are in build/profiles.kdl
fixed_rustflags := '-D warnings -Z macro-backtrace'
# More rustflags for every cross-built crate, e.g. `just extra_rustflags='--cfg test_boot_panic' boot-board-test debug_kernel`
extra_rustflags := ''
# `on` builds stack traces into panics and faults (libs/stacktrace): `--cfg stacktrace` with frame
# pointers kept, e.g. `just stacktrace=on boot-board-test debug_kernel`
stacktrace := 'off'
stacktrace_rustflags := if stacktrace == 'on' { ' --cfg stacktrace -C force-frame-pointers=yes' } else if stacktrace == 'off' { '' } else { error('stacktrace is on or off, not ' + stacktrace) }

# Sort components alphabetically!
# EL0 userspace components, linked with the userspace runtime's user.ld. Those that need hard
# float (`[package.metadata.vesper] hard-float` in their Cargo.toml: the compositor, fp-worker,
# fp-bench-worker) alruna builds for the hard-float `fp_target`, with the user-fp profile.
user_components := 'audio-pwm-bcm2835 audio-test-client compositor cprman-bcm2835 dispatch-actor dispatch-child dispatch-dispatcher dma-bcm2835 draw-demo driver-probe endpoint-client endpoint-component endpoint-server fat-fs fault-bare fault-faulter fb-impl fp-bench-worker fp-probe fp-worker fs-test-client gpio-bcm2835 hello input-trace irq-receiver mailbox-impl mailbox-test-client panel-ili9341 pci-probe pcie-brcmstb power-impl preempt-reader preempt-spinner root-dispatcher sd-test-client sdhci sdhost-bcm2835 shell spi-bcm2835 spi-test-probe uart-pl011 uart-test-writer usb-core usb-hcd-dwc2 usb-hcd-xhci usb-hid usb-test-client window-events'
fp_target       := 'aarch64-metta-none-hardfloat'
# Privileged components every kickstart image bundles (see kernel/kickstart/boot.compdl)
privileged_components := 'irqchip-bcm2836 irqchip-gicv2'
# Start-method components Kickstart picks one of by the device tree's `enable-method` (SMP)
cpu_start_components := 'cpu-start-spin-table cpu-start-psci'
# EL0 driver and program components Vesper's image bundles (see images/vesper.compdl and the
# platform.compdl it includes)
driver_components := 'compositor cprman-bcm2835 dma-bcm2835 fb-impl gpio-bcm2835 mailbox-impl panel-ili9341 pcie-brcmstb power-impl root-dispatcher sdhci shell spi-bcm2835 uart-pl011 usb-core usb-hcd-dwc2 usb-hcd-xhci usb-hid'

qemu            := env('QEMU', 'qemu-system-aarch64')
qemu_machine    := env('QEMU_MACHINE', 'raspi3b')
# The device tree of `qemu_machine`
qemu_dtb        := if qemu_machine == 'raspi4b' { rpi4_dtb } else { rpi3_dtb }
gdb             := env('GDB', 'aarch64-elf-gdb') # An aarch64-enabled GDB (brew install aarch64-elf-gdb)
objcopy         := 'rust-objcopy'
nm              := 'rust-nm'
addr2line       := env('ADDR2LINE', 'aarch64-elf-addr2line') # brew install aarch64-elf-binutils
volume         := env('VOLUME', '/Volumes/BOOT')

# Profile of the cross-built images (`debug` or `release`); Kickstart's build script embeds the
# nucleus and components from this profile's directory (VESPER_IMAGE_PROFILE)
image_profile   := env('VESPER_IMAGE_PROFILE', 'release')
export VESPER_IMAGE_PROFILE := image_profile
# Cargo names the debug profile `dev` (`debug` is reserved); its outputs go to `debug/`
cargo_profile   := if image_profile == 'debug' { 'dev' } else { image_profile }

# Image configurations. Every board set/feature/profile combination builds in its own
# target directory, `target/<config>`, named `<boards>[-<feature>+<feature>…][-debug]`
# (for example `rpi3+rpi4+rpi5-qemu`, `rpi4+rpi5`, `rpi5-qemu+debug_kernel`), so Kickstart
# embeds the nucleus and components of its own configuration. Boot images are written to
# `target/images/<image>-<config>.bin`.
target_root     := justfile_directory() / 'target'
images_dir      := target_root / 'images'
profile_suffix  := if image_profile == 'debug' { '-debug' } else { '' }
boards_qemu     := boards + '-qemu' + profile_suffix
boards_hw       := boards + profile_suffix
# The hardware test images' configuration
boards_hw_test  := boards + '-test_image' + profile_suffix
# Features of the Kickstart-based e2e test kernels unless a test names its own
test_kernel_features := 'qemu,debug_kernel,test_image'
# Boot images and ELFs of the configurations the run, debug and SD-card recipes use
kernel_qemu_bin    := images_dir / 'kernel-' + boards_qemu + '.bin'
kernel_bin         := images_dir / 'kernel-' + boards_hw + '.bin'
kernel_elf         := hw_artifacts / image_profile / 'kickstart'
chainboot_qemu_bin := images_dir / 'chainboot-' + boards_qemu + '.bin'
chainboot_bin      := images_dir / 'chainboot-' + boards_hw + '.bin'
chainboot_elf      := hw_artifacts / image_profile / 'chainboot'
# `target/<config>/<triple>`, where a configuration's ELFs live under `<profile>/`
qemu_artifacts  := target_root / boards_qemu / target
# The QEMU test images' configuration, whose ELFs the workspace clippy's build scripts embed
qemu_test_artifacts := target_root / (boards + '-qemu+test_image' + profile_suffix) / target
hw_artifacts    := target_root / boards_hw / target
# The SC-55 bank trimmed to the shareware IWAD's music (`_wood-soundfont`, AUDIO-17)
wood_soundfont      := target_root / 'wood' / 'sc55-doom1.sf2'
# The untrimmed SC-55 bank, in Wood's checkout (sources.compdl)
sc55_soundfont      := justfile_directory() / 'userspace/wood/room/soundfonts/SC55Soundfont-1.2b/SC-55 SoundFont v1.2b.sf2'
# `bytes:looping:hash` of the songs `_test-wood` hears first (the title's D_INTROA once, the
# first demo's D_E1M5 looping, at volume 64): the hash of their first 64 rendered periods as
# the MIDI synthesiser logs it and the synthesiser's host test computes it
# (`start_hashes_of_the_first_songs` in userspace/synth/tests/doom_music.rs)
wood_music_hashes   := '878:false:0x40f16e7eae7a5f45 13101:true:0x4f0a9ddf3a4a14be'
# The IWAD's songs as Standard MIDI Files, which `_wood-soundfont` trims the SC-55 bank to
wood_music          := target_root / 'wood' / 'music'
# `bytes:looping:hash` of the song `_test-midi` plays (the test song, Bach's Prelude in C,
# looping, at volume 64), as above (`start_hash_of_the_midi_test_song` in midi-synth tests/session.rs)
midi_test_hash      := '4676:true:0x9d66dc5df8b1a3f9'
# The same on the f64 engine (`_test-midi-fp`, `start_hash_of_the_midi_test_song_on_the_f64_engine`)
midi_test_fp_hash   := '4676:true:0xeb6a065c743feb07'
# The MIDI synthesiser's test song and the bank trimmed to it (`_midi-test-soundfont`)
midi_test_fixtures  := justfile_directory() / 'userspace' / 'midi-synth' / 'fixtures'
midi_test_song      := midi_test_fixtures / 'wtk1-prelude1.mid'
midi_test_soundfont := midi_test_fixtures / 'wtk1-prelude1.sf2'
# GeneralUser GS v2.0.3, the bank the test bank is trimmed from: pinned to the commit of its
# repository that last changed it, checked by SHA-256, downloaded once into target/soundfonts
general_user_url    := 'https://raw.githubusercontent.com/mrbumpy409/GeneralUser-GS/97049183643d5fc5a9322a69c5b09efb667c6c3a/GeneralUser-GS.sf2'
general_user_sha256 := '9575028c7a1f589f5770fccc8cff2734566af40cd26ed836944e9a5152688cfe'
general_user_sf2    := target_root / 'soundfonts' / 'GeneralUser-GS.sf2'

chainboot_serial    := '/dev/ttyUSB0' # '/dev/cu.usbserial-019586E3'
chainboot_baud      := '115200'
# The rate chainofcommand asks chainboot to load the kernel at, and the console stays at
# (e.g. `just chainboot_load_baud=2000000 boot`); empty loads at `chainboot_baud`.
# It also asks Kickstart's console for it when the kernel boots from the SD card (`just console`)
chainboot_load_baud := '2000000'

chainofcommand_args := chainboot_serial + ' ' + chainboot_baud + (if chainboot_load_baud != '' { ' --load-baud ' + chainboot_load_baud } else { '' })

# QEMU option fragments
# Console, monitor and semihosting wiring shared by every QEMU run
qemu_stdio_opts   := '-chardev stdio,mux=on,id=char0,logfile=qemu.log,signal=off -mon chardev=char0,mode=readline -semihosting-config enable=on,userspace=on,chardev=char0'
qemu_io_opts      := '-serial chardev:char0 ' + qemu_stdio_opts
qemu_base_opts    := '-M ' + qemu_machine + ' ' + qemu_io_opts
qemu_disasm       := '-d in_asm,unimp,int,mmu,cpu_reset,guest_errors,nochain,plugin'
qemu_gdb_opts     := '-gdb tcp::5555 -S'
qemu_test_opts    := '-nographic'
# Guest time counted in executed instructions, not read from the host clock, for the tests
# that check timing bounds: a slow or loaded host cannot stretch what the guest measures
qemu_icount_opts  := '-icount shift=0,sleep=off'
# The root port of QEMU's raspi3b has no device unless one is given, and the DWC2 driver waits for one: a hub with a keyboard behind it
qemu_usb          := '-device usb-hub,port=1 -device usb-kbd,port=1.1'
# Real USB devices forwarded from host
qemu_usb_forward  := '-device usb-hub,id=hub0 -device usb-host,vendorid=0x04d9,productid=0x0006 -device usb-host,vendorid=0x093a,productid=0x2510'
qemu_disasm_gdb   := qemu_disasm + ' ' + qemu_gdb_opts
# Boot a test image (rpi3); in-guest assertions and the QEMU exit status are the result
qemu_test         := qemu + ' ' + qemu_base_opts + ' ' + qemu_test_opts + ' -dtb "' + rpi3_dtb + '"'

gdb_connect     := justfile_directory() / 'target' / target / 'gdb-connect'

openocd_bin     := env('OPENOCD', '/usr/local/opt/openocd/4d6519593-rtt/bin/openocd')

ok_label        := '✅'
copy_label      := '🔄'

# Only the everyday recipes are listed. The private ones (single tests, focused lints,
# hardware test images, debugging variants) still run by name, `just <recipe>`;
# the aggregate recipes (`test`, `test-host`, `clippy`, `lint`) run them all.
_default:
    @just --list

# === Low-level: cross-compile a single crate ===

# Build the build tool
_alruna:
    @CARGO_TARGET_DIR="{{ target_root }}" cargo build -q -p alruna

# Build crates (space-separated) with alruna for a board set with a profile of
# build/profiles.kdl and features, into the target directory of the image configuration
# `board` + `image_features` (the features of the image they are bundled into, which may differ
# from their own). Crates of a `debug_kernel` image get `--cfg debug_kernel`, for their own
# debug-only diagnostics and its `DebugConsole`; crates of a `test_image` image (every test
# kernel) get `--cfg test_image`, for the report key test kernels grant. `qemu`, `debug_kernel`
# and `test_image` are no cargo features: every crate of such an image gets the cfg
# (`doc/split.md`, decisions 11 to 13)
_alruna-build crates board profile features='' image_features=features source='': _alruna
    {{ alruna }} build --boards '{{ board }}' --profile '{{ profile }}' {{ if source != '' { '--source ' + source } else { '' } }} \
      --target-dir "{{ target_root / (board + (if image_features == '' { '' } else { '-' + replace(image_features, ',', '+') }) + profile_suffix) }}" \
      --cargo-profile {{ cargo_profile }} --features '{{ trim_start_match(trim_end_match(replace(replace(replace(',' + features + ',', ',qemu,', ','), ',debug_kernel,', ','), ',test_image,', ','), ','), ',') }}' \
      --rustflags '{{ if image_features =~ 'debug_kernel' { '--cfg debug_kernel ' } else { '' } }}{{ if image_features =~ 'qemu' { '--cfg qemu ' } else { '' } }}{{ if image_features =~ 'test_image' { '--cfg test_image ' } else { '' } }}{{ extra_rustflags }}{{ stacktrace_rustflags }}' \
      {{ crates }}

# === Kernel (nucleus + kickstart -> kernel-<config>.bin) ===

# Build the privileged components every kickstart image bundles (see kernel/kickstart/boot.compdl)
_build-privileged board=boards image_features='': (_alruna-build privileged_components board 'privileged' '' image_features) (_build-cpu-start board image_features)

# Build the start-method components every kickstart image bundles (position-independent,
# called by Kickstart at EL2; see kernel/kickstart/boot.compdl)
_build-cpu-start board=boards image_features='': (_alruna-build cpu_start_components board 'cpu-start' '' image_features)

# Build the EL0 driver components Vesper's image bundles (with semihosting output under 'qemu')
_build-drivers board=boards features='' image_features=features:
    "{{ just_executable() }}" _alruna-build '{{ driver_components }}' '{{ board }}' user '{{ if features =~ "qemu" { "qemu" } else { "" } }}' '{{ image_features }}'

# Build Vesper's image for a board set into target/images/kernel-<config>.bin (features: the
# build variants, '' for hw, 'qemu' for emulation, also 'debug_kernel' and 'test_image').
# `alruna build-image` builds every repo the image is made of, cuts each into its package and
# builds the image from the packages, then again from its record, vesper-output.lock
# (doc/split.md, decisions 20 and 22)
[group("build")]
build board=boards features='' config=(board + (if features == '' { '' } else { '-' + replace(features, ',', '+') }) + profile_suffix): _alruna
    {{ alruna }} build-image --boards '{{ board }}' --variants '{{ features }}' --cargo-profile {{ cargo_profile }} --rustflags '{{ extra_rustflags }}{{ stacktrace_rustflags }}'
    @mkdir -p "{{ images_dir }}"
    {{ objcopy }} --strip-all -O binary "{{ target_root / config / target / image_profile / 'kickstart' }}" "{{ images_dir / 'kernel-' + config + '.bin' }}"
    @# TODO: print final binary size!
    @echo "{{ok_label}} kernel built for {{ board }}{{ if features != '' { ' [' + features + ']' } else { '' } }}: {{ images_dir / 'kernel-' + config + '.bin' }}"

alias b := build

# Delete the packages of the package store (target/package-store) that no build's record
# (target/<config>/vesper-output.lock) names; `just build` says when the store passes 500 MiB
[group("build")]
prune-store: _alruna
    {{ alruna }} prune-store

# Build the EL0 userspace components (linked with the userspace runtime's user.ld) for the
# image configuration `board` + `image_features`
_build-components board=boards features='qemu' image_features=features: (_alruna-build user_components board 'user' features image_features)

# === E2E test kernels (Kickstart images with test programs) ===

# Build one Kickstart-based e2e test kernel: the nucleus, the privileged
# components, the drivers Kickstart bundles, then `crate` linked as the init
# image, then its raw binary. Kernels bundling further userspace components
# build them first (_build-endpoint-test …). `crate_features` are features of
# `crate` alone, for a variant of its image (midi-test's `fp-mode`): the image
# is then named `crate-crate_features-config`.
_build-test-kernel crate board=boards features=test_kernel_features crate_features='' config=(board + (if features == '' { '' } else { '-' + replace(features, ',', '+') }) + profile_suffix) all_crate_features=(if crate_features == '' { features } else { features + ',' + crate_features }): (_alruna-build 'nucleus' board 'nucleus' features) (_build-privileged board features) (_build-drivers board features) (_alruna-build crate board 'kickstart' all_crate_features features)
    @mkdir -p "{{ images_dir }}"
    {{ objcopy }} --strip-all -O binary "{{ target_root / config / target / image_profile / crate }}" "{{ images_dir / crate + (if crate_features == '' { '' } else { '-' + replace(crate_features, ',', '+') }) + '-' + config + '.bin' }}"
    @echo "{{ok_label}} {{ crate }} built for {{ board }} [{{ features }}]"

# Rebuild `crate` unconditionally with the `build` recipe line and boot it;
# in-guest assertions and the QEMU exit status are the result.
#
# The rebuild is deliberately a nested `just` invocation, not a recipe
# dependency: just deduplicates same-argument recipe dependencies within one
# invocation, so in `just ci` (clean lint build test) a plain dependency could
# be skipped as already run, leaving the kernel image stale. The nested
# invocation always runs and refreshes the image. `clock_opts` takes
# `qemu_icount_opts` for the tests that check timing bounds.
#
# `build` builds the image for the default board set, which `machine` (`rpi3` or
# `rpi4`, QEMU's raspi3b or raspi4b with that board's tree) must be in.
_run-test-kernel crate build=('_build-test-kernel ' + crate) machine='rpi3' features=test_kernel_features clock_opts='' variant='' config=(boards + (if features == '' { '' } else { '-' + replace(features, ',', '+') }) + profile_suffix):
    "{{ just_executable() }}" {{ build }}
    {{ qemu }} -M {{ if machine == 'rpi3' { 'raspi3b' } else { 'raspi4b' } }} {{ qemu_io_opts }} {{ qemu_test_opts }} {{ clock_opts }} \
      -dtb "{{ if machine == 'rpi3' { rpi3_dtb } else { rpi4_dtb } }}" \
      -kernel "{{ images_dir / crate + (if variant == '' { '' } else { '-' + variant }) + '-' + config + '.bin' }}"

# Build the endpoint-test e2e kernel (three-party rendezvous through an endpoint component)
_build-endpoint-test board=boards features='qemu,test_image':(_build-components board features) (_build-test-kernel 'endpoint-test' board features)

# Build the fp-trap-test e2e kernel (its nucleus carries the test-only `fp_trap_test` trap hook); `features` adds `fp_entry_trap`
_build-fp-trap-test board=boards features='qemu,fp_trap_test,test_image':(_build-components board 'qemu' features) (_build-test-kernel 'fp-trap-test' board features)

# Build the fp-test e2e kernel (FP/SIMD state per AddressSpace); `features`: 'qemu' for QEMU, '' for the boards, plus `fp_entry_trap` for the kernel-entry FP guard
_build-fp-test board=boards features='qemu,test_image' component_features=(if features =~ 'qemu' { 'qemu' } else { '' }): (_build-components board component_features features) (_build-test-kernel 'fp-test' board features)

# Build the fp-bench kernel (an FP workload timed with a Signal, an integer-only Call and an FP Call per loop iteration); `features`: 'qemu' for QEMU, '' for the boards, plus `fp_entry_trap` for the guarded profile
_build-fp-bench board=boards features='qemu,test_image' component_features=(if features =~ 'qemu' { 'qemu' } else { '' }): (_build-components board component_features features) (_build-test-kernel 'fp-bench' board features)

# Build the preempt-test e2e kernel (timer tick and preemption of EL1t and EL0 Threads)
_build-preempt-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'preempt-test' board)

# Build the dispatch-test e2e kernel (a userspace root dispatcher bound to the Scheduler)
_build-dispatch-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'dispatch-test' board)

# Build the driver-test e2e kernel (Kickstart driver matching and the driver init page)
_build-driver-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'driver-test' board)

# Build the mailbox-test e2e kernel (the mailbox component and a client wired through the firmware node)
_build-mailbox-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'mailbox-test' board)

# Build the irq-test e2e kernel (interrupt delivery to an EL0 receiver Thread)
_build-irq-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'irq-test' board)

# Build the uart-test e2e kernel (the PL011 driver's front looping two console clients' lines back)
_build-uart-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'uart-test' board)

# Build the fault-test e2e kernel (fault delivery to EL0 fault handlers)
_build-fault-test board=boards: (_build-components board 'qemu' 'qemu,test_image') (_build-test-kernel 'fault-test' board 'qemu,test_image')

# Build the usb-test e2e kernel (the DWC2 host controller component, loaded by Kickstart)
_build-usb-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'usb-test' board)

# Build the usb-core-test e2e kernel (the DWC2 component, the PL011 driver and the USB core, loaded by Kickstart)
_build-usb-core-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'usb-core-test' board)

# Build the usb-hid-test e2e kernel (the DWC2 component, the PL011 driver, the USB core, the HID component and the input-trace program)
_build-usb-hid-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'usb-hid-test' board)

# Build the sd-test e2e kernel (the SDHOST component and a program reading and writing the card through block_v1)
_build-sd-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'sd-test' board)

# Build the sdhci-test e2e kernel (the SDHCI component and the same program, wired to the Arasan controller)
_build-sdhci-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'sdhci-test' board)

# Build the fs-test e2e kernel (the SDHCI component, the FAT32 filesystem server reading its card and a program finding, reading and listing files through fs_v1)
_build-fs-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'fs-test' board)

# Build the spi-test e2e kernel (the spi component on SPI0 and a probe driver for the panel node on it)
_build-spi-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'spi-test' board)

# Build display-test's programs: its display_v1 probe and the log server, for the image configuration `board` + `image_features`; only display-test bundles the probe, so it is not in `user_components`
_build-display-probe board=boards features='qemu' image_features=features: (_alruna-build 'display-test-probe log-server' board 'user' features image_features)

# Build the display-test e2e kernel (the PL011, the log server, the mailbox and fb components, and a probe program calling fb through display_v1)
_build-display-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-display-probe board 'qemu' test_kernel_features) (_build-test-kernel 'display-test' board)

# Build every-test's programs: the echo_v1 exporter and the client importing it via every, for the image configuration `board` + `image_features`; only every-test bundles them, so they are not in `user_components`
_build-every-programs board=boards features='qemu' image_features=features: (_alruna-build 'every-echo every-client' board 'user' features image_features)

# Build the every-test e2e kernel (three programs exporting echo_v1 and a client importing it via every max 2)
_build-every-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-every-programs board 'qemu' test_kernel_features) (_build-test-kernel 'every-test' board)

# Build placement-test's program: an unpinned spinner, for the image configuration `board` + `image_features`; only placement-test bundles it, so it is not in `user_components`
_build-placement-programs board=boards features='qemu' image_features=features: (_alruna-build 'placement-spinner' board 'user' features image_features)

# Build the placement-test e2e kernel (five unpinned spinners the idle cores' dispatchers pull from the boot core)
_build-placement-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-placement-programs board 'qemu' test_kernel_features) (_build-test-kernel 'placement-test' board)

# Build layout-test's program: the display_layout_v1 client, for the image configuration `board` + `image_features`; only layout-test bundles it, so it is not in `user_components`
_build-layout-programs board=boards features='qemu' image_features=features: (_alruna-build 'layout-client' board 'user' features image_features)

# Build the layout-test e2e kernel (the compositor on the framebuffer, and the layout client as an arranger and as a reader)
_build-layout-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-layout-programs board 'qemu' test_kernel_features) (_build-test-kernel 'layout-test' board)

# Build the compositor-test e2e kernel (the DWC2 component, the PL011 driver, the USB core, the HID component and the compositor)
_build-compositor-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'compositor-test' board)

# Build the window-events-test e2e kernel: compositor-test's components plus window-events, a client checking the events of its two windows
_build-window-events-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'window-events-test' board)

# Build log-test's programs: the probe and the log server, for the image configuration `board` + `image_features`; only log-test bundles the probe, so it is not in `user_components`
_build-log-probe board=boards features='qemu' image_features=features: (_alruna-build 'log-probe log-server' board 'user' features image_features)

# Build the log-test e2e kernel: the PL011 driver, the log server and a probe whose Threads overflow a stack and panic
_build-log-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-log-probe board 'qemu' test_kernel_features) (_build-test-kernel 'log-test' board)

# Build the board-test e2e kernel (the PL011, the log server, the mailbox, the SDHCI and the PCIe components), for `just _test-board`
_build-board-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-log-probe board 'qemu' test_kernel_features) (_build-test-kernel 'board-test' board)

# Build the audio-test e2e kernel (the clock manager component, the DMA controller component, the PWM audio driver, the gpio component and the PL011 driver)
_build-audio-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'audio-test' board)

# Remake targets/audio-test.dtb after changing the overlay or the rpi3 tree: the rpi3 tree with targets/overlays/audio-test-pwm.dts applied, which enables the PWM node with the jack's pins as the board's `dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4` does (needs dtc and fdtoverlay)
[group("tools")]
audio-test-dtb:
    @mkdir -p "{{ target_root }}"
    dtc -q -@ -I dts -O dtb -o "{{ target_root / 'audio-test-pwm.dtbo' }}" "{{ justfile_directory() / 'targets/overlays/audio-test-pwm.dts' }}"
    fdtoverlay -i "{{ rpi3_dtb }}" -o "{{ audio_test_dtb }}" "{{ target_root / 'audio-test-pwm.dtbo' }}"

# Remake the device tree fixtures of libs/devicetree's tests (libs/devicetree/tests/fixtures/*.dtb) after changing their sources; both are kept in the repository so the tests need no dtc (needs dtc)
[group("tools")]
devicetree-fixtures:
    #!/usr/bin/env bash
    set -euo pipefail
    for source in "{{ justfile_directory() }}"/libs/devicetree/tests/fixtures/*.dts; do
      dtc -q -I dts -O dtb -o "${source%.dts}.dtb" "${source}"
    done

# Remake targets/spi-panel-test.dtb after changing the overlay or the rpi4 tree: the rpi4 tree with targets/overlays/spi-panel.dts applied, which puts the MSP2202 ILI9341 panel on SPI0 CE0 as the board's `mipi-dbi-spi` overlay does (needs dtc and fdtoverlay)
[group("tools")]
spi-panel-dtb:
    @mkdir -p "{{ target_root }}"
    dtc -q -@ -I dts -O dtb -o "{{ target_root / 'spi-panel.dtbo' }}" "{{ justfile_directory() / 'targets/overlays/spi-panel.dts' }}"
    fdtoverlay -i "{{ rpi4_dtb }}" -o "{{ spi_panel_dtb }}" "{{ target_root / 'spi-panel.dtbo' }}"

# Remake targets/firmware-framebuffer-test.dtb after changing the overlay or the rpi5 tree: the rpi5 tree with targets/overlays/firmware-framebuffer.dts applied, the `simple-framebuffer` node the board's firmware adds at boot (needs dtc and fdtoverlay)
[group("tools")]
firmware-framebuffer-dtb:
    @mkdir -p "{{ target_root }}"
    dtc -q -@ -I dts -O dtb -o "{{ target_root / 'firmware-framebuffer.dtbo' }}" "{{ justfile_directory() / 'targets/overlays/firmware-framebuffer.dts' }}"
    fdtoverlay -i "{{ rpi5_dtb }}" -o "{{ firmware_fb_dtb }}" "{{ target_root / 'firmware-framebuffer.dtbo' }}"

# Build midi-test's programs: the player, the MIDI synthesiser and the log server, with the trimmed SoundFont and the song they bundle, for the image configuration `board` + `image_features`; only midi-test bundles the player, so it is not in `user_components`
_build-midi-player board=boards features='qemu' image_features=features: (_alruna-build 'midi-player midi-synth log-server' board 'user' features image_features)

# Build the midi-test e2e kernel: the MIDI synthesiser, a player program with the test song (Bach's Prelude in C, with the bank trimmed to it, both in userspace/midi-synth/fixtures), audio-test's drivers, the mailbox, the PL011 and the log server; no Wood, compositor or USB
_build-midi-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-midi-player board 'qemu' test_kernel_features) (_build-test-kernel 'midi-test' board)

# Build the MIDI synthesiser with the f64 engine, `midi-synth-fp` (AUDIO-20): a package of its
# own (midi-synth's component with vesper-synth-float), for the hard-float target, an FP component
# (its Cargo.toml says `hard-float`). The synthesiser crates build at opt-level 3 (the `user-fp`
# profile): the workspace's 's' keeps rustc's vectorizers off, and fat LTO optimises at the linked
# crate's level, so midi-synth-fp needs it too (`_synth-fp-vectorized` checks the result)
_build-midi-synth-fp board=boards features='qemu' image_features=features: (_alruna-build 'midi-synth-fp' board 'user-fp' features image_features)

# Build midi-test with `midi-synth-fp` in place of the integer synthesiser (its `fp-mode`
# feature): target/images/midi-test-fp-mode-<config>.bin
_build-midi-fp-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-midi-player board 'qemu' test_kernel_features) (_build-midi-synth-fp board 'qemu' test_kernel_features) (_build-test-kernel 'midi-test' board test_kernel_features 'fp-mode')

# Build Wood, the Room Doom engine's Vesper program, the MIDI synthesiser component that plays
# its music, with the trimmed SoundFont it bundles, and the log server that writes their lines to
# the UART, for the image configuration `board` + `image_features`; only wood-test bundles them,
# so they are not in `user_components`. Wood builds in its own checkout (sources.compdl), brought
# to its ref first
_build-wood board=boards features='qemu' image_features=features: _wood-soundfont (_alruna-build 'midi-synth log-server wood-test-driver' board 'user' features image_features) (_alruna-build 'wood' board 'user' features image_features 'metta-doom')

# Build the wood-test e2e kernel: compositor-test's components plus Wood, the Room Doom engine in a window of its own
_build-wood-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-wood board 'qemu' test_kernel_features) (_build-test-kernel 'wood-test' board)

# === Hardware test images (booted on a Raspberry Pi 3 via chainofcommand) ===

# Build usb-core-test for the Raspberry Pi 3 hardware (no QEMU, no semihosting): `usb-core` traces on the UART
_build-usb-core-test-hw board=boards: (_build-components board '' 'test_image') (_build-test-kernel 'usb-core-test' board 'test_image')

# Build usb-core-test for the Raspberry Pi 3 and boot it via chainofcommand: `usb-core`'s trace appears on the UART
_boot-usb-core-test: _build-usb-core-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'usb-core-test-' + boards_hw_test + '.bin' }}"

# Build usb-hid-test for the Raspberry Pi 3 hardware (no QEMU, no semihosting): `input-trace` prints the keyboard's events on the UART
_build-usb-hid-test-hw board=boards: (_build-components board '' 'test_image') (_build-test-kernel 'usb-hid-test' board 'test_image')

# Build usb-hid-test for the Raspberry Pi 3 and boot it via chainofcommand: plug in a keyboard and press keys, `input-trace` prints the events on the UART
_boot-usb-hid-test: _build-usb-hid-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'usb-hid-test-' + boards_hw_test + '.bin' }}"

# Run the usb-hid-test hardware image in QEMU with the host's USB keyboard and mouse passed through (needs root)
_test-usb-hid-hw: _build-usb-hid-test-hw
    sudo {{ qemu }} -M raspi3b {{ qemu_io_opts }} {{ qemu_test_opts }} {{ qemu_usb_forward }} \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'usb-hid-test-' + boards_hw_test + '.bin' }}"

# Build compositor-test for the Raspberry Pi 3 hardware (no QEMU, no semihosting): the compositor traces the routed input on the UART
_build-compositor-test-hw board=boards: (_build-components board '' 'test_image') (_build-test-kernel 'compositor-test' board 'test_image')

# Build compositor-test for the Raspberry Pi 3 and boot it via chainofcommand: plug in a mouse and a keyboard, the compositor traces the routed input on the UART
_boot-compositor-test: _build-compositor-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'compositor-test-' + boards_hw_test + '.bin' }}"

# Build audio-test for the Raspberry Pi 3 hardware (no QEMU, no semihosting): the test client streams a tone through audio_v1 to the audio driver's DMA ring, which traces each stream on the UART
_build-audio-test-hw board=boards: (_build-components board '' 'test_image') (_build-test-kernel 'audio-test' board 'test_image')

# Build audio-test for the Raspberry Pi 3 and boot it via chainofcommand: with `dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4` in config.txt, the test client plays a 440 Hz tone through audio_v1 on the left side of the headphone jack for 3 s, the right for 3 s, both for 3 s, then both for a minute, 0.7 s apart; the audio driver traces on the UART, at each close, the measured sample rate, the underruns, late periods, the PWM's STA flags and the DMA errors
_boot-audio-test: _build-audio-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'audio-test-' + boards_hw_test + '.bin' }}"

# Build midi-test for the Raspberry Pi 3 hardware (no QEMU, no semihosting): the player plays the test song (Bach's Prelude in C) through the MIDI synthesiser and the PWM audio driver on the headphone jack, looping, for good, and the log server writes the player's, the synthesiser's and the audio driver's lines on the UART
_build-midi-test-hw board=boards: (_build-components board '' 'test_image') (_build-midi-player board '' 'test_image') (_build-test-kernel 'midi-test' board 'test_image')

# Build midi-test for the Raspberry Pi 3 and boot it via chainofcommand (e.g. `just chainboot_serial=/dev/ttyUSB0 chainboot_load_baud=1500000 _boot-midi-test`): with headphones in the jack and `dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4` in config.txt, the player plays Doom's E1M1 music, looping, at volume 64, and nothing else runs. The UART shows the song's timing and first notes, the ARM and core clocks, and every 256 periods (about 3 s) the music summary (`service` min/avg/max against the period, packets, periods with sound, playing, the longest refill, underruns), the level (peak and RMS), the synthesiser's peak voice count and the song position
_boot-midi-test: _build-midi-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'midi-test-' + boards_hw_test + '.bin' }}"

# Build board-test for the boards (no QEMU, no semihosting): the SD card controller logs its bring-up and what block 0 holds, and the PCIe root complex its link, the functions behind it and an MSI self-test, on the UART through the log server
_build-board-test-hw board=boards features='' image=trim_start_match(features + ',test_image', ','): (_build-components board '' image) (_build-log-probe board '' image) (_build-test-kernel 'board-test' board image)

# Build board-test and boot it via chainofcommand on a Raspberry Pi 4 or 5 (e.g. `just chainboot_serial=/dev/ttyUSB0 boot-board-test`), or put it on a card image as kernel8.img (`just sdimage board-test-<boards>-test_image.bin`); `just boot-board-test debug_kernel` builds a debug kernel, where a component's panic message shows on the UART too (`board-test-<boards>-debug_kernel+test_image.bin` for `sdimage`): the UART (GPIO 14 and 15 on the Raspberry Pi 4, the debug connector on the Raspberry Pi 5) shows `sdhci:` lines with the controller's base clock, ADMA2 or the data port, the card's size and what block 0 holds (nothing is written to the card), and `pcie:` lines with the link's speed and width, each function behind the root complex with its BARs, and whether a software-raised MSI arrived; on the Raspberry Pi 4 `xhci:` lines with the VL805's firmware load, its bring-up, a No Op command completing on its MSI and the USB 2 ports a device is on, reset
# Build smp-test for the boards and boot it via chainofcommand (e.g. `just chainboot_serial=/dev/ttyUSB0 boot-smp-test`), or put it on a card image as kernel8.img (`just sdimage smp-test-<boards>.bin`): the UART shows each secondary core's affinity, the coherency counter, an IPI round trip with each core and `smp-test: PASS` or `smp-test: FAIL`
[group("hw")]
boot-smp-test features='smp_test': (_build-test-kernel 'smp-test' boards features) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'smp-test-' + boards + (if features == '' { '' } else { '-' + replace(features, ',', '+') }) + profile_suffix + '.bin' }}"

[group("hw")]
boot-board-test features='' image=trim_start_match(features + ',test_image', ','): (_build-board-test-hw boards features) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'board-test-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# Build panel-test's programs: its display_v1 probe and the log server, for the image configuration `board` + `image_features`; only panel-test bundles the probe, so it is not in `user_components`
_build-panel-probe board=boards features='' image_features=features: (_alruna-build 'panel-test-probe log-server' board 'user' features image_features)

# Build panel-test for the boards (no QEMU, no semihosting): only the SPI panel's chain, the spi component, the ILI9341 panel driver with what they need and a probe drawing through its display_v1, their lines on the UART through the log server
_build-panel-test-hw board=boards features='' image=trim_start_match(features + ',test_image', ','): (_build-components board '' image) (_build-panel-probe board '' image) (_build-test-kernel 'panel-test' board image)

# Build panel-test and boot it via chainofcommand on a Raspberry Pi 4 with the MSP2202 panel on SPI0 (the `[pi4]` `mipi-dbi-spi` lines of tools/makesd/boot/config.txt, on the card through `just cb-sdimage`); `just boot-panel-test debug_kernel` builds a debug kernel. The UART shows `spi:` lines (its chip selects and the core clock's fastest rate), `panel:` lines (its node, the initialization at 10 MHz, the clear and the backlight) and `panel-probe:` lines (display_v1's description, modes and refusals, then each drawing step's time); the panel shows eight colour bars, a white square moving across black, the bars turned a quarter, and the bars upright again
[group("hw")]
boot-panel-test features='' image=trim_start_match(features + ',test_image', ','): (_build-panel-test-hw boards features) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'panel-test-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# Build display-test for the boards (no QEMU, no semihosting): the mailbox and fb components and the display_v1 probe, its lines on the UART through the log server
_build-display-test-hw board=boards features='' image=trim_start_match(features + ',test_image', ','): (_build-components board '' image) (_build-display-probe board '' image) (_build-test-kernel 'display-test' board image)

# Build display-test and boot it via chainofcommand on a Raspberry Pi with an HDMI display attached; `just boot-display-test debug_kernel` builds a debug kernel. The UART shows `display-probe:` lines: the display's size in millimetres and every mode its EDID names (the fb component configures mode 0 at start), then the checks; a display with no usable EDID shows the one fallback mode, 1024x768, at 0x0 mm
[group("hw")]
boot-display-test features='' image=trim_start_match(features + ',test_image', ','): (_build-display-test-hw boards features) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'display-test-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# Build fp-bench and boot it via chainofcommand on a Raspberry Pi 4 (e.g. `just chainboot_serial=/dev/ttyUSB0 boot-fp-bench`); `just boot-fp-bench fp_entry_trap` builds the second profile, with the nucleus's kernel-entry FP guard. The UART shows, for Doom's vertex projection over E1M1 with nothing, a Signal, a Call into an integer-only component and a Call into an FP component per 16-vertex chunk, the fastest and slowest of five runs and what one call adds, then the benchmark Thread's FP counters and the nucleus's FP totals
[group("hw")]
boot-fp-bench features='' image=trim_start_match(features + ',test_image', ','): (_build-fp-bench boards image) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --rate-reset false --kernel "{{ images_dir / 'fp-bench-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# Build fp-test and boot it via chainofcommand on a Raspberry Pi 4 (e.g. `just chainboot_serial=/dev/ttyUSB0 boot-fp-test`); `just boot-fp-test fp_entry_trap` runs it with the nucleus's kernel-entry FP guard. The UART shows each check: the FP spinners across preemption, a Call into an FP and into an integer-only component, a handled fault, then `✅` or the failed assertion's panic
[group("hw")]
boot-fp-test features='' image=trim_start_match(features + ',test_image', ','): (_build-fp-test boards image) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --rate-reset false --kernel "{{ images_dir / 'fp-test-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# Build wood-test for the Raspberry Pi 3, 4 and 5 hardware (no QEMU, no semihosting): the compositor with the lava lamp and Wood playing Doom in a window, keyboard and mouse over USB (DWC2, or PCIe and xHCI), its sound effects and music through the PWM audio driver on the headphone jack (the Raspberry Pi 3); the log server writes the lines of the compositor (the routed input), Wood (with a music summary every 256 periods), the MIDI synthesiser, the audio driver and the USB, SD and PCIe components on the UART
_build-wood-test-hw board=boards: (_build-components board '' 'test_image') (_build-wood board '' 'test_image') (_build-test-kernel 'wood-test' board 'test_image')

# Plug in a keyboard (and a mouse to move focus between windows), and headphones in the jack:
# with `dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4` (Raspberry Pi 3) or
# `dtoverlay=pwm1,pins_40_41,pull_off` (Raspberry Pi 4) in config.txt, as tools/makesd/boot/config.txt
# has them, the audio driver loads and Wood plays Doom's music and sound effects (without the
# overlay, and on the Raspberry Pi 5, Wood runs silent).
# Build wood-test for the board set and boot it via chainofcommand
[group("hw")]
boot-wood-test: _build-wood-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'wood-test-' + boards_hw_test + '.bin' }}"

# === Chainboot ===

# Build chainboot bootloader (features: '' for hw, 'qemu' for emulation) into target/images/chainboot-<config>.bin
[group("build")]
build-chainboot board=boards features='': (_build-chainboot board features)

_build-chainboot board features config=(board + (if features == '' { '' } else { '-' + replace(features, ',', '+') }) + profile_suffix): (_alruna-build 'chainboot' board 'chainboot' features)
    @mkdir -p "{{ images_dir }}"
    {{ objcopy }} --strip-all -O binary "{{ target_root / config / target / image_profile / 'chainboot' }}" "{{ images_dir / 'chainboot-' + config + '.bin' }}"
    @just _audit-chainboot-exclusives "{{ target_root / config / target / image_profile / 'chainboot' }}"
    @echo "{{ok_label}} chainboot built for {{ board }}{{ if features != '' { ' [' + features + ']' } else { '' } }}: {{ images_dir / 'chainboot-' + config + '.bin' }}"

# Fail if the chainboot ELF holds an exclusive or atomic read-modify-write instruction: chainboot runs without the data cache, where the Pi's cores never complete them and the program hangs without a sound. QEMU completes them, so only this check (and the board) can tell.
_audit-chainboot-exclusives elf:
    #!/usr/bin/env bash
    set -euo pipefail
    # Load/store-exclusive, and the LSE atomics: add, clear, xor, set, min and max loads and stores, swap, compare-and-swap.
    # The address column is padded to the widest address, so a full-width one starts at the margin.
    exclusive='^[[:space:]]*[0-9a-f]+:[[:space:]]+(ldx(r[bh]?|p)|ldaxr[bh]?|ldaxp|stx(r[bh]?|p)|stlxr[bh]?|stlxp|(ld|st)(add|clr|eor|set|smax|smin|umax|umin)(a|l|al)?[bh]?|swp(a|l|al)?[bh]?|cas(p)?(a|l|al)?[bh]?)[[:space:]]'
    found=$(rust-objdump -d --no-show-raw-insn "{{ elf }}" | sed 's/<[^>]*>//g' | grep -E "${exclusive}" || true)
    if [ -n "${found}" ]; then
        echo "❌ {{ file_name(elf) }} contains exclusive or atomic read-modify-write instructions:"
        echo "${found}"
        exit 1
    fi
    echo "{{ ok_label }} {{ file_name(elf) }}: no exclusive or atomic read-modify-write instructions"

# === Host tools ===

# Build chainofcommand serial loader
[group("build")]
chainofcommand:
    @cargo build -p chainofcommand
    @echo "Run 'just boot' to boot via coc"

alias coc := chainofcommand

# Build the Meddle interface compiler (target/debug/meddler)
[group("tools")]
meddler:
    @cargo build -p meddler

# === QEMU runners ===

# Build and run kernel in QEMU
[group("emu")]
qemu: (build boards 'qemu')
    @echo "🚜 Run QEMU {{ qemu_base_opts }} with {{ kernel_qemu_bin }}"
    @echo "🚜 .. on {{ qemu_dtb }}"
    @rm -f qemu.log
    {{ qemu }} {{ qemu_base_opts }} -dtb "{{ qemu_dtb }}" -kernel "{{ kernel_qemu_bin }}"

# The compositor's screen with the lava lamp and Wood playing Doom's demos, its sound effects
# going to the audio driver's capture buffer (QEMU has no PWM to hear them on). Wood's window has
# the keyboard focus as the newest window; clicking a window (the USB mouse behind the hub; click
# into QEMU's window to grab the pointer, Ctrl-Alt-G releases it) moves the focus. The console
# (serial and semihosting) goes to the terminal and qemu.log.
# Build wood-test and run Doom in QEMU with a display window
[group("emu")]
qemu-wood features='qemu,test_image':(_build-components boards 'qemu' features) (_build-wood boards 'qemu' features) (_build-test-kernel 'wood-test' boards features)
    @rm -f qemu.log
    {{ qemu }} {{ qemu_base_opts }} {{ qemu_usb }} -device usb-mouse,port=1.2 -dtb "{{ audio_test_dtb }}" -kernel "{{ images_dir / 'wood-test-' + boards + '-' + replace(features, ',', '+') + profile_suffix + '.bin' }}"

# Build and run kernel in QEMU with GDB port
[group("emu")]
qemu-gdb: (build boards 'qemu')
    @echo "🚜 Run QEMU {{ qemu_base_opts }} {{ qemu_disasm_gdb }} with {{ kernel_qemu_bin }}"
    @echo "🚜 .. on {{ qemu_dtb }}"
    @rm -f qemu.log
    {{ qemu }} {{ qemu_base_opts }} {{ qemu_disasm_gdb }} -dtb "{{ qemu_dtb }}" -kernel "{{ kernel_qemu_bin }}"

# Build and run chainboot in QEMU
[group("emu")]
cb-qemu: (build-chainboot boards 'qemu')
    @echo "🚜 Run QEMU {{ qemu_base_opts }} {{ qemu_disasm }} with {{ chainboot_qemu_bin }}"
    @echo "🚜 .. on {{ qemu_dtb }}"
    @rm -f qemu.log
    {{ qemu }} -serial tcp:127.0.0.1:4321,server,nowait {{ qemu_base_opts }} -dtb "{{ qemu_dtb }}" -kernel "{{ chainboot_qemu_bin }}"

# Build and run chainboot in QEMU with GDB port
[group("emu")]
cb-qemu-gdb: (build-chainboot boards 'qemu')
    @echo "🚜 Run QEMU {{ qemu_base_opts }} {{ qemu_disasm_gdb }} with {{ chainboot_qemu_bin }}"
    @echo "🚜 .. on {{ qemu_dtb }}"
    @rm -f qemu.log
    {{ qemu }} {{ qemu_base_opts }} {{ qemu_disasm_gdb }} -serial pty -dtb "{{ qemu_dtb }}" -kernel "{{ chainboot_qemu_bin }}"

# Build and boot in qemu via chainofcommand
[group("emu")]
boot-qemu: (build boards 'qemu') chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ kernel_qemu_bin }}"

# === Zellij (QEMU in split terminal) ===

# The zellij runs name their serial ports themselves (the PL011, then the mini UART, each
# on its own pane), so only the monitor and semihosting stay on stdio
_write-zellij-config bin runner_opts dtb machine=qemu_machine:
    #!/usr/bin/env bash
    cat > emulation/zellij-config.sh <<EOF
    QEMU="{{ qemu }}"
    QEMU_OPTS="-M {{ machine }} {{ qemu_stdio_opts }} {{ if machine == 'raspi3b' { qemu_usb } else { '' } }}"
    QEMU_RUNNER_OPTS="{{ runner_opts }}"
    CARGO_MAKE_WORKSPACE_WORKING_DIRECTORY="{{ justfile_directory() }}"
    TARGET_DTB="{{ dtb }}"
    KERNEL_BIN="{{ bin }}"
    EOF

# Build and run kernel in QEMU with PL011 and the mini UART each in a pane
[group("emu")]
zellij: (build boards 'qemu') (_write-zellij-config kernel_qemu_bin '' qemu_dtb)
    zellij --layout emulation/layout.zellij

alias z-qemu := zellij

# Like zellij, but QEMU waits for GDB on port 5555 and traces instructions
[group("emu")]
zellij-gdb: (build boards 'qemu') (_write-zellij-config kernel_qemu_bin qemu_disasm_gdb qemu_dtb)
    zellij --layout emulation/layout.zellij

# Like zellij, with the same kernel on QEMU's raspi4b machine
[group("emu")]
zellij-rpi4: (build boards 'qemu') (_write-zellij-config kernel_qemu_bin '' rpi4_dtb 'raspi4b')
    zellij --layout emulation/layout.zellij

# Build and run chainboot in QEMU with serial port emulation
[group("emu")]
cb-zellij: (build-chainboot boards 'qemu') (_write-zellij-config chainboot_qemu_bin qemu_disasm qemu_dtb)
    zellij --layout emulation/layout.zellij

# Run chainboot with GDB in zellij window
[group("emu")]
cb-zellij-gdb: (build-chainboot boards 'qemu') (_write-zellij-config chainboot_qemu_bin qemu_disasm_gdb qemu_dtb)
    zellij --layout emulation/layout.zellij

# === GDB and disassembly ===

_write-gdb-config:
    #!/usr/bin/env bash
    mkdir -p "$(dirname "{{ gdb_connect }}")"
    cat > "{{ gdb_connect }}" <<EOF
    target extended-remote :5555
    break *0x80000
    break main
    break kickstart_run
    break cap_invoke_handler
    EOF
    echo "🖌️ Generated GDB config file {{ gdb_connect }}"

# Build and run kernel in GDB (connect to openocd or QEMU on port 5555)
[group("debug")]
gdb: build _write-gdb-config
    @pipx run gdbgui -g "{{ gdb }} -x '{{ gdb_connect }}' '{{ kernel_elf }}'"

# Build and run chainboot in GDB
[group("debug")]
cb-gdb: build-chainboot _write-gdb-config
    {{ gdb }} -x "{{ gdb_connect }}" "{{ chainboot_elf }}"

# Build and disassemble kernel
[group("debug")]
hopper: build
    hopper --loader ELF --executable "{{ kernel_elf }}"

alias disasm := hopper

# Build and disassemble chainboot
[group("debug")]
cb-hopper: (build-chainboot boards 'qemu')
    #hopper --loader RAW --plugin arm --cpu aarch64 --variant generic --base-address 0x80000 --executable "{{ chainboot_qemu_bin }}"

alias cb-disasm := cb-hopper

# Build and print all symbols
[group("maintenance")]
nm: build
    {{ nm }} "{{ kernel_elf }}" | sort -k 1 | rustfilt

# The image configuration `symbolize` reads binaries from (e.g. `rpi3+rpi4+rpi5-debug_kernel`);
# empty for the one built last
symbolize_config := ''

# Name the functions and source lines of a `backtrace:` line (`stacktrace=on` builds): `binary` is
# the component or kernel binary the addresses are in (e.g. `uart-pl011`, `log-probe`, `nucleus`,
# `board-test`), from the hardware image configuration built last unless `symbolize_config` names
# one; each address is moved back one instruction, from a return address to its call (an
# exception's first address, its PC, then shows the instruction before it)
[group("maintenance")]
symbolize binary +addresses:
    #!/usr/bin/env bash
    set -euo pipefail
    {{ if symbolize_config != '' { 'elf="' + target_root / symbolize_config / target / image_profile / binary + '"; [ -f "$elf" ] || elf=""' } else { 'elf=$(ls -t "' + target_root + '"/*/' + target + '/' + image_profile + '/' + binary + ' 2>/dev/null | grep -v -- "-qemu" | head -1 || true)' } }}
    [ -n "$elf" ] || { echo "no {{ binary }} built{{ if symbolize_config != '' { ' for ' + symbolize_config } else { ' for the boards' } }} under {{ target_root }}"; exit 1; }
    echo "$elf"
    calls=()
    for address in {{ addresses }}; do
      calls+=("$(printf '%#x' $((address - 4)))")
    done
    {{ addr2line }} -f -C -i -p -e "$elf" "${calls[@]}"

# Run `cargo expand` on kernel
[group("maintenance")]
expand:
    cargo expand {{ target_json }} --release -- kernel

# === Hardware: SD card, serial boot, JTAG ===

# Build and write kernel to SD Card
[group("hw")]
device: build
    cp "{{ kernel_bin }}" "{{ volume }}/kernel8.img"
    @echo "{{copy_label}} copied kernel to {{ volume }}/kernel8.img"

# Build and write kernel to SD Card, then eject
[group("hw")]
device-eject: device
    diskutil ejectAll "{{ volume }}"

# Build and write chainboot to SD Card, then eject
[group("hw")]
cb-eject board=boards: (build-chainboot board)
    cp "{{ images_dir / 'chainboot-' + board + '.bin' }}" "{{ volume }}/{{ 'chainboot-' + board + '.bin' }}"
    @echo "{{copy_label}} copied chainboot to {{ volume }}/{{ 'chainboot-' + board + '.bin' }}"
    # TODO: sed proper kernel name here in config.txt
    diskutil unmountDisk "{{ volume }}"

# Build chainboot for the hardware and make target/images/sdcard.img with it as kernel8.img (see `sdimage`): the card then loads kernels over the serial line from chainofcommand
[group("hw")]
cb-sdimage board=boards: (build-chainboot board)
    "{{ just_executable() }}" sdimage "chainboot-{{ board + profile_suffix }}.bin"

# Pull the Raspberry Pi firmware into tools/makesd/boot when it lacks it: the SD card needs it
_firmware:
    #!/usr/bin/env bash
    set -euo pipefail
    makesd="{{ justfile_directory() / 'tools/makesd' }}"
    # pull-firmware fetches this overlay last and stops at the first failure,
    # so it is there only when every firmware file is.
    if [ ! -f "$makesd/boot/overlays/mipi-dbi-spi.dtbo" ]; then
        "{{ just_executable() }}" -f "$makesd/Justfile" pull-firmware
    fi

# Make target/images/sdcard.img, the card for the Raspberry Pi 3, 4 and 5 (tools/makesd): pull the firmware when tools/makesd/boot lacks it, put `image` from target/images on the card as kernel8.img (the hardware image built last when not given, e.g. `just sdimage board-test-rpi3+rpi4+rpi5.bin`), then build the card image. Write it with Balena Etcher or Raspberry Pi Imager
[group("hw")]
sdimage image='': _firmware
    #!/usr/bin/env bash
    set -euo pipefail
    makesd="{{ justfile_directory() / 'tools/makesd' }}"
    image="{{ image }}"
    if [ -z "$image" ]; then
        # The newest hardware boot image: no chainboot, no QEMU builds.
        image=$(ls -t "{{ images_dir }}" | grep '\.bin$' | grep -v -e '^chainboot-' -e '-qemu' | head -n 1 || true)
        if [ -z "$image" ]; then
            echo "No hardware boot image in {{ images_dir }}: build one first (e.g. just build)" >&2
            exit 1
        fi
    fi
    "{{ just_executable() }}" -f "$makesd/Justfile" pull-bootable "$image"
    echo "{{ copy_label }} $image is kernel8.img"
    "{{ just_executable() }}" -f "$makesd/Justfile" sdimage

# Build and boot via chainofcommand
[group("hw")]
boot: build chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --rate-reset false --kernel "{{ kernel_bin }}"

# Start this, then power the board on: Kickstart offers a faster console for 1.5 s at boot and
# chainofcommand asks for `chainboot_load_baud`; it sends no kernel when chainboot asks for one.
# Be the serial console of a kernel booted from the SD card, without chainboot
[group("hw")]
console: chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --console

# Start openocd connected via JTAG
[group("hw")]
openocd board='rpi4':
    {{ openocd_bin }} -f interface/jlink.cfg -f ../ocd/{{ board }}_target.cfg

alias ocd := openocd

# === Testing ===

# The device, nucleus and e2e kernel tests in QEMU (rpi3, some also rpi4), chainboot's, the host tests, and every
# future repo of the split built and tested on its own (virtual-check).
# Run every test
[group("test")]
test: _test-device _test-chainboot test-host _test-debug-console _test-key-table _test-untyped _test-capability _test-memory _test-smp _test-smp-rpi4 _test-sync _test-ppc _test-preempt _test-preempt-rpi4 _test-sync-core1 _test-sync-core1-rpi4 _test-ppc-core1 _test-ppc-core1-rpi4 _test-preempt-core1 _test-preempt-core1-rpi4 _test-dispatch _test-dispatch-rpi4 _test-irq _test-irq-rpi4 _test-driver _test-driver-rpi4 _test-mailbox _test-mailbox-rpi4 _test-display _test-every _test-placement _test-placement-rpi4 _test-layout _test-uart _test-uart-rpi4 _test-endpoint _test-fp-trap _test-fp-entry-trap _test-fp _test-fp-bench _test-fault _test-usb _test-usb-core _test-usb-hid _test-compositor _test-sd _test-sdhci _test-sdhci-rpi4 _test-fs _test-spi _test-board _test-audio _test-dma _test-log virtual-check

# Build and test every future repo of the split (virtual/split.compdl) as a workspace of its own, from copies of
# its crates outside the tree: coverage, the repos' dependency graph, builds, clippy, device and host tests
# (doc/virtual-manifests.md). `just virtual-check --graph-only` checks only the graph, `--keep` keeps the build
# output for the next run, and repo names after the options build and test only those repos.
[group("test")]
virtual-check *options: _alruna
    {{ alruna }} virtual --boards '{{ boards }}' {{ options }}

# Remove the virtual workspaces and their build output
[group("test")]
virtual-clean: _alruna
    {{ alruna }} virtual --boards '{{ boards }}' --clean

alias t := test

# Run device crate tests in QEMU (rpi3) --verbose
# vesper-image is left out: its tests are host tests (`_test-platform-host`), and its
# dev-dependency turns on `libcomponent-metadata/alloc`, which a workspace test run would
# give the nucleus and Kickstart, who have no allocator.
_test-device: (_alruna-build 'nucleus' boards 'nucleus' 'qemu') (_build-privileged boards 'qemu') (_build-drivers boards 'qemu')
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ boards }}' --profile test --rustflags '--cfg qemu' -- \
    cargo test --tests {{ target_json }} {{ rust_std }} \
      --workspace --exclude=chainofcommand --exclude=alruna --exclude=vesper-component-metadata --exclude=makesd --exclude=fp-scan --exclude=vesper-image-build --exclude=vesper-image --exclude=metta-meddle --exclude=meddler --exclude=chainboot --exclude=sf2-trim --exclude=vesper-synth

    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ boards }}' --profile test --rustflags '--cfg qemu' -- \
    cargo test --doc {{ target_json }} {{ rust_std }} \
    --workspace --exclude=chainofcommand --exclude=alruna --exclude=vesper-component-metadata --exclude=makesd --exclude=fp-scan --exclude=vesper-image-build --exclude=vesper-image --exclude=metta-meddle --exclude=meddler --exclude=chainboot --exclude=sf2-trim --exclude=vesper-synth --exclude=vesper-boot-uart

# Run one nucleus integration test binary in QEMU (rpi3), with `cfgs` (e.g. `--cfg debug_kernel`)
# besides `--cfg qemu`
_test-nucleus test cfgs='': _alruna
    {{ alruna }} run --boards '{{ boards }}' --profile test --rustflags '--cfg qemu {{ cfgs }}' -- \
    cargo test -p nucleus --test {{ test }} {{ target_json }} {{ rust_std }}

# Test the debug-only nucleus console handler and the scheduler/PPC suites in QEMU (rpi3)
_test-debug-console: (_test-nucleus 'debug_console' '--cfg debug_kernel')

# Test the nucleus KeyTable management handler in QEMU (rpi3)
_test-key-table: (_test-nucleus 'key_table' '--cfg debug_kernel')

# Test the nucleus Untyped Retype handler in QEMU (rpi3)
_test-untyped: (_test-nucleus 'untyped')

# Boot capability-test: boot-table invariants, debug console key, KeyTable/Frame Retype, Untyped split
_test-capability: (_run-test-kernel 'capability-test')

# Boot ppc-test: Invocation construction and same-Thread PPC Call/Return into the Bounce AddressSpace
_test-ppc: (_run-test-kernel 'ppc-test')

# Boot sync-test: Notification, EventCount, blocking waits through the Bounce Thread, Thread.Retire
_test-sync: (_run-test-kernel 'sync-test')

# Boot ppc-test and sync-test with their suites on core 1 (the crates' `on_core1`): after its provisioning the boot Thread moves to core 1, under the test dispatcher bound to core 1's root Scheduler, and the checks run there as on the boot core
_test-ppc-core1: (_run-test-kernel 'ppc-test' ('_build-test-kernel ppc-test ' + boards + ' ' + test_kernel_features + ' on_core1') 'rpi3' test_kernel_features '' 'on_core1')
_test-ppc-core1-rpi4: (_run-test-kernel 'ppc-test' ('_build-test-kernel ppc-test ' + boards + ' ' + test_kernel_features + ' on_core1') 'rpi4' test_kernel_features '' 'on_core1')
_test-sync-core1: (_run-test-kernel 'sync-test' ('_build-test-kernel sync-test ' + boards + ' ' + test_kernel_features + ' on_core1') 'rpi3' test_kernel_features '' 'on_core1')
_test-sync-core1-rpi4: (_run-test-kernel 'sync-test' ('_build-test-kernel sync-test ' + boards + ' ' + test_kernel_features + ' on_core1') 'rpi4' test_kernel_features '' 'on_core1')

# Boot memory-test: PageTable/Frame mapping, alias policy, ASIDs, activation and TLB invalidation, AddressSpace.Retire
_test-memory: (_run-test-kernel 'memory-test')

# Build the smp-test e2e kernel (its nucleus carries the test-only `smp_test` IPI ping hook)
_build-smp-test board=boards features='qemu,debug_kernel,smp_test': (_build-test-kernel 'smp-test' board features)

# Boot smp-test: the secondary cores come online through the spin table, report their affinity and logical index, pass a cross-core cacheable counter, and make an IPI round trip with the boot core
_test-smp: (_run-test-kernel 'smp-test' '_build-smp-test' 'rpi3' 'qemu,debug_kernel,smp_test')

# Boot smp-test on the Raspberry Pi 4 machine (IPIs through the GIC-400's SGIs)
_test-smp-rpi4: (_run-test-kernel 'smp-test' '_build-smp-test' 'rpi4' 'qemu,debug_kernel,smp_test')

# Boot preempt-test: interrupt-controller component, kernel timer tick and round-robin preemption of Threads that never yield
_test-preempt: (_run-test-kernel 'preempt-test' '_build-preempt-test' 'rpi3' test_kernel_features qemu_icount_opts)

# Boot preempt-test on the Raspberry Pi 4 machine: the same image, ticking through the GICv2 component
_test-preempt-rpi4: (_run-test-kernel 'preempt-test' '_build-preempt-test' 'rpi4' test_kernel_features qemu_icount_opts)

# Build preempt-test with its suite on core 1 (its `on_core1`)
_build-preempt-test-core1 board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'preempt-test' board test_kernel_features 'on_core1')

# Boot preempt-test with its suite on core 1, on both machines: core 1's timer ticks through the BCM2836 local controller and through the GIC
_test-preempt-core1: (_run-test-kernel 'preempt-test' '_build-preempt-test-core1' 'rpi3' test_kernel_features qemu_icount_opts 'on_core1')
_test-preempt-core1-rpi4: (_run-test-kernel 'preempt-test' '_build-preempt-test-core1' 'rpi4' test_kernel_features qemu_icount_opts 'on_core1')

# Boot dispatch-test: a userspace root dispatcher runs worker Threads round-robin through Scheduler.Dispatch
_test-dispatch: (_run-test-kernel 'dispatch-test' '_build-dispatch-test' 'rpi3' test_kernel_features qemu_icount_opts)

# Boot dispatch-test on the Raspberry Pi 4 machine
_test-dispatch-rpi4: (_run-test-kernel 'dispatch-test' '_build-dispatch-test' 'rpi4' test_kernel_features qemu_icount_opts)

# Boot driver-test: Kickstart loads a probe driver per matching device tree node and hands it registers, interrupts, memory and a Time; the PL011 probe's high-priority Thread must wake on time beside two spinning normal Threads (the root dispatcher's priorities), and a spinning input Thread must not keep them off the CPU (the starvation guard)
_test-driver: (_run-test-kernel 'driver-test' '_build-driver-test' 'rpi3' test_kernel_features qemu_icount_opts)

# Boot driver-test on the Raspberry Pi 4 machine: the same checks through the GICv2 component
_test-driver-rpi4: (_run-test-kernel 'driver-test' '_build-driver-test' 'rpi4' test_kernel_features qemu_icount_opts)

# Boot mailbox-test: Kickstart loads the mailbox component (through the kernel-owned page on the Raspberry Pi 3) and a client on the firmware power node that calls it
_test-mailbox: (_run-test-kernel 'mailbox-test' '_build-mailbox-test')

# Boot mailbox-test on the Raspberry Pi 4 machine: the mailbox page is an ordinary device page there
_test-mailbox-rpi4: (_run-test-kernel 'mailbox-test' '_build-mailbox-test' 'rpi4')

# Boot display-test: the fb component reads the display's EDID (QEMU gives none: its one fallback mode), configures its first mode at start and serves display_v1 as a scanout output to a probe that checks its description, modes and refusals
_test-display: (_run-test-kernel 'display-test' '_build-display-test')

# Boot every-test: a client importing echo_v1 `via every max 2` from three exporting programs is linked to the first two, each pair with a data area of its own, and calls both
_test-every: (_run-test-kernel 'every-test' '_build-every-test')

# Boot placement-test: five unpinned spinners start on the boot core, and each idle core's dispatcher pulls one onto a Time of its own core
_test-placement: (_run-test-kernel 'placement-test' '_build-placement-test')

# Boot placement-test on QEMU's raspi4b
_test-placement-rpi4: (_run-test-kernel 'placement-test' '_build-placement-test' 'rpi4')

# Boot layout-test: the compositor's display_layout_v1, read by a client and turned and moved by one with layout #true; the framebuffer turns in software
_test-layout: (_run-test-kernel 'layout-test' '_build-layout-test')

# Boot uart-test: two console_v1 clients turn the PL011's loopback on and each gets every line of both back, in order
_test-uart: (_run-test-kernel 'uart-test' '_build-uart-test')

# Boot uart-test on the Raspberry Pi 4 machine: the same exchange through the GICv2 component
_test-uart-rpi4: (_run-test-kernel 'uart-test' '_build-uart-test' 'rpi4')

# Boot irq-test: IRQControl.Issue, IRQHandler binding and Ack, repeated virtual-timer interrupts delivered to an EL0 receiver Thread
_test-irq: (_run-test-kernel 'irq-test' '_build-irq-test')

# Boot irq-test on the Raspberry Pi 4 machine: the same checks through the GICv2 component
_test-irq-rpi4: (_run-test-kernel 'irq-test' '_build-irq-test' 'rpi4')

# Boot endpoint-test: client, endpoint and server AddressSpaces rendezvous through PPC
_test-endpoint: (_run-test-kernel 'endpoint-test' '_build-endpoint-test' 'rpi3' 'qemu,test_image')

# Boot fp-trap-test: an FP/SIMD instruction must trap at EL1t and at EL0
_test-fp-trap: (_run-test-kernel 'fp-trap-test' '_build-fp-trap-test' 'rpi3' 'qemu,fp_trap_test,test_image')

# Boot fp-trap-test with the nucleus's `fp_entry_trap` guard: kernel FP/SIMD use serving an FP frame traps at EL1
_test-fp-entry-trap: (_run-test-kernel 'fp-trap-test' ('_build-fp-trap-test ' + boards + ' qemu,fp_trap_test,fp_entry_trap,test_image') 'rpi3' 'qemu,fp_trap_test,fp_entry_trap,test_image')

# Boot fp-test: FP components keep their V registers across preemption, Calls and a handled fault, and FP/SIMD traps in an integer-only callee
_test-fp: (_run-test-kernel 'fp-test' ('_build-fp-test ' + boards + ' ' + test_kernel_features) 'rpi3' test_kernel_features)

# Boot a short fp-bench on the Raspberry Pi 4 machine: every variant runs and computes the same checksum (the timings mean nothing under QEMU)
_test-fp-bench: (_run-test-kernel 'fp-bench' ('_build-fp-bench ' + boards + ' ' + test_kernel_features) 'rpi4' test_kernel_features)

# Boot fault-test: faults are delivered to EL0 fault handlers (skip, retry, terminate, Return faults) and every unhandled case parks the Thread
_test-fault: (_run-test-kernel 'fault-test' '_build-fault-test' 'rpi3' 'qemu,test_image')

# Boot usb-test on raspi3b with a hub on the root port: the DWC2 component resets the port and enumerates the hub
_test-usb board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-usb-test board)
    {{ qemu }} -M raspi3b {{ qemu_io_opts }} {{ qemu_test_opts }} {{ qemu_usb }} \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'usb-test-' + config + '.bin' }}"

# Boot usb-core-test on raspi3b with a hub on the root port and a keyboard behind it: the USB core enumerates both
_test-usb-core board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-usb-core-test board)
    {{ qemu }} -M raspi3b {{ qemu_io_opts }} {{ qemu_test_opts }} {{ qemu_usb }} \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'usb-core-test-' + config + '.bin' }}"

# Boot usb-hid-test on raspi3b with a hub on the root port and a keyboard behind it: the HID component claims the keyboard and input-trace reads it through input_v1
_test-usb-hid board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-usb-hid-test board)
    {{ qemu }} -M raspi3b {{ qemu_io_opts }} {{ qemu_test_opts }} {{ qemu_usb }} \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'usb-hid-test-' + config + '.bin' }}"

# Boot sd-test on raspi3b with a fresh 4 MiB card image whose blocks 0, 5, 6 and 8191 start with a marker: the program reads them, writes a block back and checks the request rules
_test-sd board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-sd-test board)
    #!/usr/bin/env bash
    set -euo pipefail
    image="{{ target_root / 'sd-test.img' }}"
    dd if=/dev/zero of="${image}" bs=1048576 count=4 2>/dev/null
    for block in 0 5 6 8191; do
        printf 'vesper sd block %d' "${block}" | dd of="${image}" bs=512 seek="${block}" conv=notrunc 2>/dev/null
    done
    {{ qemu }} -M raspi3b {{ qemu_io_opts }} {{ qemu_test_opts }} -drive if=sd,format=raw,file="${image}" \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'sd-test-' + config + '.bin' }}"

# Boot sdhci-test with the same card image on raspi3b (`machine='rpi3'`) or raspi4b (`machine='rpi4'`, where EMMC2 also comes up, without a card): the program reads the marked blocks, writes blocks back one and several per request and checks the request rules
_test-sdhci machine='rpi3' board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-sdhci-test board)
    #!/usr/bin/env bash
    set -euo pipefail
    image="{{ target_root / 'sdhci-test.img' }}"
    dd if=/dev/zero of="${image}" bs=1048576 count=4 2>/dev/null
    for block in 0 5 6 8191; do
        printf 'vesper sd block %d' "${block}" | dd of="${image}" bs=512 seek="${block}" conv=notrunc 2>/dev/null
    done
    {{ qemu }} -M {{ if machine == 'rpi3' { 'raspi3b' } else { 'raspi4b' } }} {{ qemu_io_opts }} {{ qemu_test_opts }} -drive if=sd,format=raw,file="${image}" \
      -dtb "{{ if machine == 'rpi3' { rpi3_dtb } else { rpi4_dtb } }}" -kernel "{{ images_dir / 'sdhci-test-' + config + '.bin' }}"

_test-sdhci-rpi4: (_test-sdhci 'rpi4')

# Boot fs-test on raspi3b with a 64 MiB card makesd builds (kernel/tests/fs-test/makesd.config): a FAT32 partition holding a short file, a long name, a nested file, a file of many clusters and a directory of 40 files; the program finds, reads and lists them through the fat-fs server and checks the request rules
_test-fs board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-fs-test board)
    #!/usr/bin/env bash
    set -euo pipefail
    root="{{ target_root / 'fs-test-card' }}"
    mkdir -p "${root}/docs" "${root}/many"
    printf 'vesper fs hello\n' > "${root}/hello.txt"
    printf 'long name\n' > "${root}/A Long File Name.txt"
    printf 'nested\n' > "${root}/docs/nested.txt"
    seq 1 5000 > "${root}/numbers.txt"
    for index in $(seq -w 0 39); do
        printf '%s\n' "${index}" > "${root}/many/f${index}.txt"
    done
    cargo run --quiet --release -p makesd -- --config kernel/tests/fs-test/makesd.config --root "${root}" --output "{{ target_root }}"
    {{ qemu }} -M raspi3b {{ qemu_io_opts }} {{ qemu_test_opts }} -drive if=sd,format=raw,file="{{ target_root / 'fs-test.img' }}" \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'fs-test-' + config + '.bin' }}"

# Boot spi-test on raspi4b with the SPI panel tree (targets/spi-panel-test.dtb, `just spi-panel-dtb`): Kickstart loads the spi component for SPI0 and the probe for the panel node on it, links the probe's spi_v1 through its parent node, and gives both a device tree copy; the spi component reads its chip selects (cs-gpios) and the core clock's fastest rate, and the probe reads its chip select and clock from its node, gets a rate for an empty write and sees a bad chip select and bytes outside its area refused (QEMU has no SPI0 block, so nothing reaches the wire)
_test-spi board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-spi-test board)
    {{ qemu }} -M raspi4b {{ qemu_io_opts }} {{ qemu_test_opts }} \
      -dtb "{{ spi_panel_dtb }}" -kernel "{{ images_dir / 'spi-test-' + config + '.bin' }}"

# Boot audio-test on raspi3b with the audio test tree: the audio driver sets the PWM clock to 100 MHz through the clock manager component and reads it back, and clock_v1 refuses an unknown clock and an unreachable rate; then the test client runs the capture test through audio_v1: QEMU has no PWM block and cannot run a DMA ring, so the driver plays each period by a DMA copy into a capture buffer and checks the captured words against the client's pattern (converted, in order, silence and underruns once the client stops), and packets come back in order (`just _boot-audio-test` plays a tone on the board). The console goes to target/audio-test.log
_test-audio board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-audio-test board)
    #!/usr/bin/env bash
    set -uo pipefail
    log="{{ target_root }}/audio-test.log"
    rm -f "$log"
    {{ qemu }} -M raspi3b -display none -monitor none \
      -chardev stdio,mux=on,id=char0,signal=off -serial chardev:char0 -semihosting-config enable=on,userspace=on,chardev=char0 \
      -dtb "{{ audio_test_dtb }}" -kernel "{{ images_dir / 'audio-test-' + config + '.bin' }}" < /dev/null > "$log"
    status=$?
    grep -a "cprman: \|audio: \|audio-test: " "$log"
    [ "$status" -eq 0 ] || { echo "audio-test: failed with status $status; see $log"; exit 1; }
    expect() { grep -q "$1" "$log" || { echo "audio-test: $2; see $log"; exit 1; }; }
    expect "audio: PWM clock set to 100000000 Hz, reads back 100000000 Hz" "the PWM clock did not read back 100 MHz"
    expect "audio: clock_v1 refused clock 31 and 48000000 Hz" "clock_v1 did not refuse"
    expect "audio-test: 7 packets back in order, 3072 frames taken, the refused one empty" "the first stream's packets did not come back in order"
    expect "audio: capture checked: 1 ramp up, [0-9]* stream periods with 3072 client frames of the pattern in order, [1-9][0-9]* of them silent at the end, 1 ramp down, [0-9]* off; DMA errors 0x0" "the captured words of the first stream are not the client's frames converted"
    expect "audio: closed after [0-9]* periods: 3072 client frames, [1-9][0-9]* underruns" "no underruns were counted after the client stopped"
    expect "audio-test: the client stopped sending: [1-9][0-9]* underruns counted, closed" "the client did not see the underruns"
    expect "audio: capture checked: 1 ramp up, 4 stream periods with 2048 client frames of the pattern in order, 0 of them silent at the end, 1 ramp down" "close did not play out the queued frames"
    expect "audio: closed after 6 periods: 2048 client frames, 0 underruns" "the end of a stream counted as an underrun"
    expect "audio-test: closed at once: 4 packets back in order, 2048 frames played out, no underruns" "the packets queued at close did not come back whole"
    echo "{{ ok_label }} the PWM clock runs at 100 MHz from PLLD through clock_v1; PCM streams through audio_v1 into the capture buffer converted and in order, with underruns counted"

# Boot audio-test on raspi3b for its DMA checks: Kickstart hands the DMA controller component each interrupt line once, the audio driver copies memory through dma_v1 with chains of linked control blocks on the first channel and on one sharing line 27, one completion per block, and dma_v1 refuses what it must. QEMU's DMA model runs a chain inside the write that starts it, so no ring runs here (`just _boot-audio-test` plays one on the board). The console goes to target/dma-test.log
_test-dma board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-audio-test board)
    #!/usr/bin/env bash
    set -uo pipefail
    log="{{ target_root }}/dma-test.log"
    rm -f "$log"
    {{ qemu }} -M raspi3b -display none -monitor none \
      -chardev stdio,mux=on,id=char0,signal=off -serial chardev:char0 -semihosting-config enable=on,userspace=on,chardev=char0 \
      -dtb "{{ audio_test_dtb }}" -kernel "{{ images_dir / 'audio-test-' + config + '.bin' }}" < /dev/null > "$log"
    status=$?
    grep -a "dma: \|audio: DMA\|audio: dma_v1\|audio-test: ✅" "$log"
    [ "$status" -eq 0 ] || { echo "dma-test: failed with status $status; see $log"; exit 1; }
    expect() { grep -q "$1" "$log" || { echo "dma-test: $2; see $log"; exit 1; }; }
    expect "dma: channels 0x7f35 granted, 13 interrupts," "the DMA controller did not get its mask and 13 interrupt lines"
    expect "dma: channel 0 interrupt: INT_STATUS 0x0001, END true, INT true, ERROR false, 4 blocks finished, chain ended" "channel 0 did not interrupt with END set after 4 blocks"
    expect "audio: DMA copied 2048 bytes in 4 linked blocks on channel 0: 4 completions, destination matches" "the 4-block copy did not arrive"
    expect "dma: channel 14 interrupt: INT_STATUS 0x4000, END true, INT true, ERROR false, 2 blocks finished, chain ended" "channel 14 did not interrupt on the shared line"
    expect "audio: DMA copied 1024 bytes in 2 blocks on channel 14, on the shared interrupt line" "the copy on the shared line did not arrive"
    expect "audio: dma_v1 refused" "dma_v1 did not refuse"
    echo "{{ ok_label }} DMA chains copy memory, one completion per control block, on own and shared interrupt lines"

# Boot compositor-test on raspi3b with a hub on the root port and a keyboard behind it: the compositor reads the keyboard through input_v1 and has drawn the background on the framebuffer
_test-compositor board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-compositor-test board)
    @rm -f target/compositor-test.log
    {{ qemu }} -M raspi3b {{ qemu_io_opts }} {{ qemu_test_opts }} -device usb-hub,port=1 -device usb-kbd,port=1.1 \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'compositor-test-' + config + '.bin' }}" > target/compositor-test.log
    @grep -q "compositor: frame 1 drew the background: true" target/compositor-test.log || { echo "compositor-test: the background did not reach the framebuffer"; exit 1; }
    @echo "{{ ok_label }} the compositor drew the background and read the keyboard"

# Boot window-events-test on raspi3b with a USB keyboard and mouse behind a hub: once window-events has made its windows (B, the newest, has the focus), click on A, drag over B, release and type `a` through the QEMU monitor; window-events checks what each window received and ends the run with the result. The console goes to target/window-events-test.log
_test-window-events board=boards seconds='120' features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-window-events-test board)
    #!/usr/bin/env bash
    set -uo pipefail
    log="{{ target_root }}/window-events-test.log"
    monitor="{{ target_root }}/window-events-test-monitor.sock"
    rm -f "$log" "$monitor"
    {{ qemu }} -M raspi3b -display none -monitor "unix:$monitor,server,nowait" \
      -chardev stdio,mux=on,id=char0,signal=off -serial chardev:char0 -semihosting-config enable=on,userspace=on,chardev=char0 \
      -device usb-hub,port=1 -device usb-kbd,port=1.1 -device usb-mouse,port=1.2 \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'window-events-test-' + config + '.bin' }}" < /dev/null > "$log" &
    qemu_pid=$!
    monitor_command() { printf '%s\n' "$1" | socat - "UNIX-CONNECT:$monitor" > /dev/null; }
    # The windows exist and the compositor has the keyboard and the mouse before the script runs.
    for _ in $(seq {{ seconds }}); do
      grep -q "window-events: windows" "$log" && grep -q "compositor: device 1:" "$log" && grep -q "compositor: device 2:" "$log" && break
      sleep 1
    done
    sleep 1
    # The pointer starts in the middle of the screen, inside A.
    monitor_command "mouse_button 1"
    sleep 1
    monitor_command "mouse_move 300 0"
    sleep 1
    monitor_command "mouse_button 0"
    sleep 1
    monitor_command "sendkey a"
    for _ in $(seq 60); do
      kill -0 "$qemu_pid" 2> /dev/null || break
      sleep 1
    done
    if kill -0 "$qemu_pid" 2> /dev/null; then
      monitor_command "quit"
      wait "$qemu_pid"
      echo "window-events-test: window-events did not finish; see $log"
      exit 1
    fi
    wait "$qemu_pid"
    status=$?
    grep -a "window-events: [✅❌]" "$log"
    [ "$status" -eq 0 ] || { echo "window-events-test: failed with status $status; see $log"; exit 1; }
    echo "{{ ok_label }} a new window took the focus, a click moved it, the drag stayed with the window pressed on and the key reached the focused window"

# Boot log-test: the probe's second Thread overflows its stack and its fault handler (liblog_client's, installed by Kickstart) logs `FAULT: log_probe thread 1: stack overflow (guard page)`; then its first Thread sets the log server's level to warn (log_server_v1), logs an info line the server must drop and a warn line it must write, and panics: the panic handler logs `PANICKED: log_probe: made to panic on purpose at …`, which ends the run. The lines must reach the log server, which writes them to the semihosting console under QEMU. The console goes to target/log-test.log
_test-log board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-log-test board)
    #!/usr/bin/env bash
    set -uo pipefail
    log="{{ target_root }}/log-test.log"
    rm -f "$log"
    # GNU timeout (`gtimeout` from Homebrew coreutils on macOS); without one the run is unbounded.
    limit=$(command -v timeout || command -v gtimeout || true)
    ${limit:+$limit 120} {{ qemu }} -M raspi3b -display none -monitor none \
      -chardev stdio,mux=on,id=char0,signal=off -serial chardev:char0 -semihosting-config enable=on,userspace=on,chardev=char0 \
      -dtb "{{ rpi3_dtb }}" -kernel "{{ images_dir / 'log-test-' + config + '.bin' }}" < /dev/null > "$log"
    status=$?
    grep -a "log-test: \|log-probe: \|FAULT: \|PANICKED" "$log" | tail -12
    # The panic ends the run with a failure exit; a timeout (124) means it never came.
    [ "$status" -ne 124 ] || { echo "log-test: timed out; see $log"; exit 1; }
    grep -a -q "log-test: ✅ the probe has its fault handler" "$log" || { echo "log-test: the probe's fault handler was not installed; see $log"; exit 1; }
    # Only the file name and line of the panic: the path before them is the host's spelling.
    grep -a -q "EL0 PANICKED: panicked at .*main\.rs:[0-9]*" "$log" || { echo "log-test: no panic on the semihosting console; see $log"; exit 1; }
    prefix='^\[ *[0-9]*\.[0-9]\{6\}\] '
    for expected in "I log-server: 1 clients, semihosting output" "I log-probe: ready" "E FAULT: log_probe thread 1: stack overflow (guard page) at pc 0x[0-9a-f]*, far 0x[0-9a-f]*, sp 0x[0-9a-f]*, esr 0x[0-9a-f]*" "W log-probe: a warn line at level warn" "E PANICKED: log_probe: made to panic on purpose at .*main\.rs:[0-9]*"; do
      grep -a -q "${prefix}${expected}" "$log" || { echo "log-test: the log server wrote no line \"$expected\"; see $log"; exit 1; }
    done
    # The level the probe set (warn) drops its info line.
    ! grep -a -q "log-probe: an info line at level warn" "$log" || { echo "log-test: the log server wrote a line below the level set; see $log"; exit 1; }
    echo "{{ ok_label }} the probe's stack overflow and panic reached the log server as FAULT: and PANICKED: lines; at level warn its info line was dropped and its warn line written"

# Boot board-test on raspi4b with a 4 MiB card image holding a master boot record (signature 0x55aa, first partition type 0x0c): the SDHCI component's bring-up and block-0 lines must reach the log server, which writes them to the semihosting console under QEMU. QEMU holds the card on the Arasan controller, by the data port; EMMC2 comes up without one. The console goes to target/board-test.log
_test-board board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-board-test board)
    #!/usr/bin/env bash
    set -uo pipefail
    log="{{ target_root }}/board-test.log"
    image="{{ target_root }}/board-test.img"
    rm -f "$log"
    dd if=/dev/zero of="${image}" bs=1048576 count=4 2>/dev/null
    printf '\x0c' | dd of="${image}" bs=1 seek=450 conv=notrunc 2>/dev/null
    printf '\x55\xaa' | dd of="${image}" bs=1 seek=510 conv=notrunc 2>/dev/null
    # The kernel waits for good once the drivers are up: the run is stopped once
    # every expected line is on the console, or after 60 s.
    {{ qemu }} -M raspi4b -display none -monitor none \
      -chardev stdio,mux=on,id=char0,signal=off -serial chardev:char0 -semihosting-config enable=on,userspace=on,chardev=char0 \
      -drive if=sd,format=raw,file="${image}" \
      -dtb "{{ rpi4_dtb }}" -kernel "{{ images_dir / 'board-test-' + config + '.bin' }}" < /dev/null > "$log" &
    qemu_pid=$!
    prefix='^\[ *[0-9]*\.[0-9]\{6\}\] '
    expected=(
      "I log-server: [0-9]* clients, semihosting output"
      "I sdhci: 0xfe300000 up, version 2, base clock 52000000 Hz, blocks by the data port: card 0x[0-9a-f]*, 8192 blocks, standard capacity"
      "I sdhci: block 0 read by the data port: a master boot record, first partition type 0x0c"
      "I sdhci: 0xfe340000 up, no card"
    )
    all_seen() {
      for line in "${expected[@]}"; do
        grep -a -q "${prefix}${line}" "$log" 2>/dev/null || return 1
      done
    }
    for _tick in $(seq 1 120); do
      all_seen && break
      kill -0 "$qemu_pid" 2>/dev/null || break
      sleep 0.5
    done
    kill "$qemu_pid" 2>/dev/null
    wait "$qemu_pid" 2>/dev/null
    grep -a "board-test: \|sdhci: \|PANICKED" "$log" | tail -12
    if grep -a -q "PANICKED" "$log"; then echo "board-test: a panic; see $log"; exit 1; fi
    for line in "${expected[@]}"; do
      grep -a -q "${prefix}${line}" "$log" || { echo "board-test: the log server wrote no line \"$line\"; see $log"; exit 1; }
    done
    echo "{{ ok_label }} the SDHCI component's bring-up and block-0 lines reached the log server"

# Boot midi-test on raspi3b with the audio test tree (targets/audio-test.dtb, the PWM node enabled): the player sends the test song (Bach's Prelude in C) to the MIDI synthesiser (looping, volume 64), pulls 512 periods with `service` and streams them through audio_v1, where the audio driver plays each into its capture buffer by DMA copies, checks it against the ring and counts the audible ones; then it closes and reports. The song must load and play, its first periods must hash as on the host (`midi_test_hash`), nearly every period must be audible, with 0 underruns, and the log server must write the player's summary. The console goes to target/midi-test.log
_test-midi board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-midi-test board) (_run-midi (images_dir / 'midi-test-' + config + '.bin') midi_test_hash 'midi-test')

# _test-midi with the f64 engine: midi-test bundling `midi-synth-fp` (AUDIO-20), an FP
# component that starts on the f64 engine; its first periods must hash as on the host
# (`midi_test_fp_hash`)
_test-midi-fp board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-midi-fp-test board) (_run-midi (images_dir / 'midi-test-fp-mode-' + config + '.bin') midi_test_fp_hash 'midi-test-fp' 'fp')

# Boot a midi-test `image` and check its run (see _test-midi): the start hash must be `hash`; the
# console goes to target/`log_stem`.log; `fp` set: the synthesiser must
# say it runs the f64 engine
_run-midi image hash log_stem fp='':
    #!/usr/bin/env bash
    set -uo pipefail
    log="{{ target_root }}/{{ log_stem }}.log"
    rm -f "$log"
    # GNU timeout (`gtimeout` from Homebrew coreutils on macOS); without one the run is unbounded.
    limit=$(command -v timeout || command -v gtimeout || true)
    ${limit:+$limit 600} {{ qemu }} -M raspi3b -display none -monitor none \
      -chardev stdio,mux=on,id=char0,signal=off -serial chardev:char0 -semihosting-config enable=on,userspace=on,chardev=char0 \
      -dtb "{{ audio_test_dtb }}" -kernel "{{ image }}" < /dev/null > "$log"
    status=$?
    grep -a "midi-test: \|midi-player: \|midi-synth: \|audio: open for\|audio: closed\|audio: capture checked" "$log" | grep -v "midi-test: .* on " | tail -40
    [ "$status" -eq 0 ] || { echo "midi-test: failed with status $status; see $log"; exit 1; }
    expect() { grep -a -q "$1" "$log" || { echo "midi-test: $2; see $log"; exit 1; }; }
    expect "midi-synth: ready" "the MIDI synthesiser did not start"
    expect "midi-synth: open at 100000000/2268 (44091.710) Hz" "the player did not open the synthesiser at the audio driver's rate"
    if [ -n "{{ fp }}" ]; then expect "midi-synth: f64 engine (midi-synth-fp)" "the synthesiser is not midi-synth-fp"; fi
    expect "midi-player: song: 4676 bytes, division 384 ticks per quarter, tempo 1000000 us per quarter (60 bpm)" "the player did not read its song"
    expect "midi-player: song: first notes: ch" "the player did not log the first notes"
    expect "midi-synth: a song of 4676 bytes plays" "the synthesiser did not take the song"
    expect "midi-player: the synthesiser handled [1-9][0-9]* song packets; playing true at volume 64" "the synthesiser does not play the song"
    expect "audio: open for client 0: a ramp up, then its packets" "the audio driver did not start the stream"
    expect "midi-player: music: summary of 256 periods: service min/avg/max" "no music summary"
    expect "midi-player: music: level peak [1-9][0-9]* rms [1-9][0-9]* of 32767; voices peak [1-9][0-9]* of 32" "no level and voices line"
    expect "midi-player: position: pass 0, tick [1-9][0-9]* of 53760" "no position line"
    # The song's first periods hash as the host test computes them
    # (`start_hash_of_the_midi_test_song` in userspace/midi-synth/tests/session.rs, and
    # `..._on_the_f64_engine` for the f64 engine).
    midi_hash="{{ hash }}"
    bytes=${midi_hash%%:*}
    rest=${midi_hash#*:}; looping=${rest%%:*}; hash=${rest#*:}
    line=$(grep -a -o "midi-synth: song of $bytes bytes (looping $looping, volume 64): first 64 periods hash 0x[0-9a-f]*, [0-9]* audible" "$log" | head -1)
    [ -n "$line" ] || { echo "midi-test: no start hash for the song"; exit 1; }
    [ "$(echo "$line" | grep -o '0x[0-9a-f]*')" = "$hash" ] || { echo "midi-test: the song rendered differently from the host: $line"; exit 1; }
    # Nearly every period has sound, every one reached the capture, none late.
    closed=$(grep -a -o "midi-player: closed after [0-9]* periods, [0-9]* with sound, [0-9]* underruns" "$log" | tail -1)
    [ -n "$closed" ] || { echo "midi-test: the player did not close"; exit 1; }
    periods=$(echo "$closed" | cut -d' ' -f4); sounding=$(echo "$closed" | cut -d' ' -f6); underruns=$(echo "$closed" | cut -d' ' -f9)
    [ $(( sounding * 10 )) -ge $(( periods * 9 )) ] || { echo "midi-test: too few periods with sound: $closed"; exit 1; }
    [ "$underruns" -eq 0 ] || { echo "midi-test: underruns: $closed"; exit 1; }
    expect "audio: closed after [0-9]* periods: [0-9]* client frames, 0 underruns" "the audio driver counted underruns"
    capture=$(grep -a -o "audio: capture checked: 1 ramp up, [0-9]* stream periods with [0-9]* client frames as filled, [0-9]* audible" "$log" | tail -1)
    [ -n "$capture" ] || { echo "midi-test: the capture was not checked"; exit 1; }
    stream=$(echo "$capture" | cut -d' ' -f7); audible=$(echo "$capture" | cut -d' ' -f16)
    [ $(( audible * 10 )) -ge $(( stream * 9 )) ] || { echo "midi-test: too few audible stream periods: $capture"; exit 1; }
    # The log server wrote every client's lines, each with its prefix.
    prefix='^\[ *[0-9]*\.[0-9]\{6\}\] I '
    for expected in "log-server: 6 clients, semihosting output" "midi-synth: ready" "midi-player: music: summary of 256 periods" "audio: open for client 0"; do
      grep -a -q "${prefix}\(([0-9]* dropped) \)\?${expected}" "$log" || { echo "midi-test: the log server wrote no line \"$expected\"; see $log"; exit 1; }
    done
    echo "{{ ok_label }} the player played the test song through the MIDI synthesiser and the audio driver: its first periods as on the host ($hash), $sounding of $periods periods with sound, $audible of $stream captured stream periods audible, 0 underruns; the log server wrote the lines"

# Boot wood-test on raspi3b with the devices of _test-compositor and the audio test tree (targets/audio-test.dtb, the PWM node enabled), wait up to `seconds` for the engine to start and for the test driver to activate Wood's window (it waits for the lava lamp's window too, then raises Wood's and gives it the focus through window_activation_v1), press Escape (Doom's menu opens) and Down through the QEMU monitor, save the screen and stop QEMU: the keys reach Wood's window. Wood's playback Thread pulls each period's music from the MIDI synthesiser (midi_synth_v1), mixes the demo's sound effects on top and streams the result through audio_v1; the songs' first periods must hash as on the host (`wood_music_hashes`); the audio driver plays each period into its capture buffer by DMA copies, checks it against the ring and counts the audible ones. The log server writes the lines of the compositor, Wood, the synthesiser, the audio driver and the USB components (the controller's bring-up and port reset, a device the core enumerated, the keyboard the HID component serves) with its timestamp and level prefix, to the semihosting console under QEMU, and Wood's music summary must appear. The console goes to target/wood-test.log, the screen to target/wood-test.ppm
_test-wood board=boards seconds='90' features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-wood-test board)
    #!/usr/bin/env bash
    set -uo pipefail
    log="{{ target_root }}/wood-test.log"
    screen="{{ target_root }}/wood-test.ppm"
    monitor="{{ target_root }}/wood-test-monitor.sock"
    rm -f "$log" "$screen" "$monitor"
    {{ qemu }} -M raspi3b -display none -monitor "unix:$monitor,server,nowait" \
      -chardev stdio,mux=on,id=char0,signal=off -serial chardev:char0 -semihosting-config enable=on,userspace=on,chardev=char0 \
      -device usb-hub,port=1 -device usb-kbd,port=1.1 \
      -dtb "{{ audio_test_dtb }}" -kernel "{{ images_dir / 'wood-test-' + config + '.bin' }}" < /dev/null > "$log" &
    qemu_pid=$!
    monitor_command() { printf '%s\n' "$1" | socat - "UNIX-CONNECT:$monitor" > /dev/null; }
    # The engine runs, the keyboard is the compositor's and the driver gave
    # Wood's window the focus before keys are pressed.
    for _ in $(seq {{ seconds }}); do
      grep -a -q "wood: the engine started" "$log" && grep -a -q "compositor: device 1:" "$log" && grep -a -q "wood-test-driver: wood activated" "$log" && break
      sleep 1
    done
    sleep 5
    monitor_command "sendkey esc"
    sleep 2
    monitor_command "sendkey down"
    sleep 3
    monitor_command "screendump $screen"
    sleep 2
    monitor_command "quit"
    wait "$qemu_pid"
    grep -q "compositor: frame 1 drew the background: true" "$log" || { echo "wood-test: the background did not reach the framebuffer"; exit 1; }
    grep -a -q "wood: frame 1 presented: true" "$log" || { echo "wood-test: Wood presented no frame"; exit 1; }
    grep -a -q "wood-test-driver: wood activated" "$log" || { echo "wood-test: the driver did not activate Wood's window"; exit 1; }
    grep -a -q "wood: focus gained" "$log" || { echo "wood-test: Wood's window did not get the focus"; exit 1; }
    grep -a -q "wood: key 0x29 down: doom key 0x1b" "$log" || { echo "wood-test: Escape did not reach Wood"; exit 1; }
    grep -a -q "wood: key 0x51 down: doom key 0xaf" "$log" || { echo "wood-test: Down did not reach Wood"; exit 1; }
    grep -a "wood: audio: \|audio: open for\|audio: capture: " "$log" | tail -4
    grep -a -q "wood: audio: open at 44091.710 Hz" "$log" || { echo "wood-test: Wood did not open the audio output"; exit 1; }
    grep -a -q "audio: open for client 0: a ramp up, then its packets" "$log" || { echo "wood-test: the audio driver did not start Wood's stream"; exit 1; }
    grep -a -q "wood: audio: [0-9]* buffers mixed, [1-9][0-9]* with sound" "$log" || { echo "wood-test: Wood mixed no sound effect"; exit 1; }
    grep -a -q "audio: capture: [1-9][0-9]* audible stream periods of" "$log" || { echo "wood-test: no sound effect reached the capture buffer"; exit 1; }
    audible=$(grep -a -o "audio: capture: [0-9]* audible stream periods of [0-9]*" "$log" | tail -1 | cut -d' ' -f3,8)
    underruns=$(grep -a -o "with sound, [0-9]* underruns" "$log" | tail -1 | cut -d' ' -f3)
    # Music: the synthesiser loaded its SoundFont, Wood took it, the title song's first
    # periods hash as the host test computes them (`start_hashes_of_the_first_songs` in
    # userspace/midi-synth/tests/session.rs), and nearly every period is audible.
    grep -a "midi-synth: \|wood: music: " "$log" | tail -4
    grep -a -q "midi-synth: ready" "$log" || { echo "wood-test: the MIDI synthesiser did not start"; exit 1; }
    grep -a -q "midi-synth: open at 100000000/2268 (44091.710) Hz" "$log" || { echo "wood-test: Wood did not open the synthesiser at the audio driver's rate"; exit 1; }
    grep -a -q "wood: music: the MIDI synthesiser plays at 100000000/2268 (44091.710) Hz" "$log" || { echo "wood-test: Wood did not take the MIDI synthesiser"; exit 1; }
    for expected in {{ wood_music_hashes }}; do
      bytes=${expected%%:*}; rest=${expected#*:}; looping=${rest%%:*}; hash=${rest#*:}
      line=$(grep -a -o "midi-synth: song of $bytes bytes (looping $looping, volume 64): first 64 periods hash 0x[0-9a-f]*, [0-9]* audible" "$log" | head -1)
      [ -n "$line" ] || { echo "wood-test: no start hash for the song of $bytes bytes"; exit 1; }
      [ "$(echo "$line" | grep -o '0x[0-9a-f]*')" = "$hash" ] || { echo "wood-test: the song of $bytes bytes rendered differently from the host: $line"; exit 1; }
    done
    music=$(grep -a -o "music: [0-9]* periods pulled, [0-9]* with sound" "$log" | tail -1 | cut -d' ' -f2,5)
    [ -n "$music" ] && [ $(( ${music#* } * 10 )) -ge $(( ${music% *} * 9 )) ] || { echo "wood-test: too few music periods with sound: $music"; exit 1; }
    [ $(( ${audible% *} * 10 )) -ge $(( ${audible#* } * 9 )) ] || { echo "wood-test: too few audible stream periods: $audible"; exit 1; }
    # The log server wrote every client's lines, each with its prefix.
    prefix='^\[ *[0-9]*\.[0-9]\{6\}\] I '
    grep -a "${prefix}wood: music: summary" "$log" | tail -2
    for expected in "log-server: [0-9]* clients, semihosting output" "sdhci: 0x[0-9a-f]* up" "compositor: output 0: instance [0-9]*, [0-9]*x[0-9]* [A-Za-z0-9]*, scanout" "compositor: device 1 added" "wood: music: summary of [0-9]* periods" "midi-synth: ready" "audio: open for client 0" "usb-hcd-dwc2: core 0x[0-9a-f]* reset, host mode" "usb-hcd-dwc2: port reset: enabled" "usb-core: hub [0-9]* port [0-9]*: [a-z]* speed device at address [0-9]*" "usb-hid: serving a Keyboard as device"; do
      grep -a -q "${prefix}\(([0-9]* dropped) \)\?${expected}" "$log" || { echo "wood-test: the log server wrote no line \"$expected\"; see $log"; exit 1; }
    done
    dropped=0
    for count in $(grep -a -o "([0-9]* dropped)" "$log" | tr -dc '0-9\n'); do dropped=$(( dropped + count )); done
    usb_lines=$(grep -a -c "${prefix}\(([0-9]* dropped) \)\?usb" "$log")
    echo "{{ ok_label }} Wood presented frames in its window and received Escape and Down; its music and sound effects reached the audio driver's capture (at least ${audible% *} of ${audible#* } stream periods audible, ${music#* } of ${music% *} music periods with sound, the songs' first periods as on the host, $underruns underruns); the log server wrote the compositor's, Wood's, the synthesiser's, the audio driver's and the USB components' lines ($usb_lines USB lines, $dropped dropped); the screen is in $screen"

# Boot the production image (rpi3, QEMU) with a 64 MiB card makesd builds (images/shell-card.makesd.config: a FAT32 partition holding a file and a nested one) and type commands at the shell on the serial console (the kernel's semihosting output goes to its own file), from a slow feeder so the UART's FIFO never overflows: the commands must answer, `ls` and `cat` must list and print the card's files, and `end` must shut QEMU down with a success status. The feeder starts once the shell's banner is on the console (at most two minutes), since a line typed before it is lost
_test-shell: (build boards 'qemu')
    @rm -f qemu.log target/shell-test.log target/shell-semihosting.log
    @rm -rf target/shell-card
    @mkdir -p target/shell-card/docs
    @printf 'vesper shell hello\n' > target/shell-card/hello.txt
    @printf 'nested line\n' > target/shell-card/docs/nested.txt
    cargo run --quiet --release -p makesd -- --config images/shell-card.makesd.config --root target/shell-card --output target
    (waited=0; until grep -q "Vesper shell, type 'help'" target/shell-test.log 2>/dev/null || [ $waited -ge 240 ]; do sleep 0.5; waited=$((waited + 1)); done; sleep 1; printf 'help\n'; sleep 2; printf 'led on\n'; sleep 2; printf 'led off\n'; sleep 2; printf 'feats\n'; sleep 2; printf 'ls\n'; sleep 2; printf 'cat hello.txt\n'; sleep 2; printf 'cat DOCS/nested.txt\n'; sleep 2; printf 'cat missing.txt\n'; sleep 2; printf 'end\n'; sleep 3) | {{ qemu }} -M raspi3b -display none -monitor none {{ qemu_usb }} -chardev stdio,id=uart,signal=off -serial chardev:uart -chardev file,id=semihosting,path=target/shell-semihosting.log -semihosting-config enable=on,userspace=on,chardev=semihosting -drive if=sd,format=raw,file=target/shell-card.img -dtb "{{ rpi3_dtb }}" -kernel "{{ kernel_qemu_bin }}" > target/shell-test.log
    @grep -q "Supported console commands" target/shell-test.log || { echo "shell-test: help printed nothing"; exit 1; }
    @grep -q "Unknown command feats, try 'help'" target/shell-test.log || { echo "shell-test: an unknown command was not reported"; exit 1; }
    @if grep -q "led on failed\|led off failed" target/shell-test.log; then echo "shell-test: the LED command failed"; exit 1; fi
    @grep -q "compositor: frame 1 drew the background: true" target/shell-semihosting.log || { echo "shell-test: the compositor drew no background"; exit 1; }
    @grep -q "log-server: [0-9]* clients, semihosting output" target/shell-semihosting.log || { echo "shell-test: the log server did not start"; exit 1; }
    @grep -q "hello.txt 19 bytes" target/shell-test.log && grep -q "^docs/" target/shell-test.log || { echo "shell-test: ls did not list the card's root"; exit 1; }
    @grep -q "^vesper shell hello" target/shell-test.log && grep -q "^nested line" target/shell-test.log || { echo "shell-test: cat did not print the card's files"; exit 1; }
    @grep -q "cat missing.txt: no such file or directory" target/shell-test.log || { echo "shell-test: cat of a missing file was not reported"; exit 1; }
    @grep -q "Bye" target/shell-test.log || { echo "shell-test: end did not say goodbye"; exit 1; }
    @echo "{{ ok_label }} shell answered help, the LED commands, an unknown command, ls, cat and end; the log server wrote $(grep -a -o 'log-server: [0-9]* clients' target/shell-semihosting.log | head -n 1 | tr -dc '0-9') clients' lines"

# Run chainboot tests in QEMU (rpi3) with its own linker script
_test-chainboot: _alruna
    {{ alruna }} run --boards '{{ boards }}' --profile chainboot --rustflags '--cfg qemu' -- \
    cargo test {{ target_json }} {{ rust_std }} \
      -p chainboot

# Test runner invoked by .cargo/config.toml runner
_test-runner binary_path:
    #!/usr/bin/env bash
    set -euo pipefail
    name=$(basename "{{ binary_path }}")
    mkdir -p "{{ images_dir }}"
    bin="{{ images_dir }}/test-${name}.bin"
    {{ objcopy }} --strip-all -O binary "{{ binary_path }}" "${bin}"
    echo "🚨 Running test: ${name}"
    {{ qemu_test }} -kernel "${bin}"

# === Host tests ===

# The capability ABI, the boot platform, drivers' logic, Meddle, USB, input, compositor, dispatcher,
# log server, Wood's music synthesiser, chainboot protocol and chainofcommand.
# Run the host-side tests natively
[group("test")]
test-host: _test-object-host _test-platform-host _test-meddle _test-usb-host _test-input-host _test-compositor-host _test-dispatcher-host _test-log-host _test-vesper-synth _test-chainboot-host _test-alruna-host _test-makesd-host _test-fp-scan-host

# Run one opt-in (`host-tests`) integration test natively (currently AArch64 hosts)
_host-test package test features='host-tests' cfgs='': _alruna
    RUSTFLAGS="{{ fixed_rustflags }} {{ cfgs }}" {{ alruna }} run -- \
    cargo test -p {{ package }} --features={{ features }} --test {{ test }}

# Run the opt-in capability ABI tests on the native host
_test-object-host: (_host-test 'vesper-objects' 'object_type') (_host-test 'vesper-objects' 'object_type' 'host-tests' '--cfg debug_kernel') (_host-test 'vesper-objects' 'scheduler_record')

# Run the boot-platform tests natively: device tree helpers against their fixtures, the
# board DTBs in targets/ against what the boot programs assume of them, privileged-image
# loading, interrupt-controller register logic
_test-platform-host: (_host-test 'vesper-devicetree' 'devicetree') (_host-test 'rpi-board-trees' 'board_trees') (_host-test 'vesper-image' 'privileged') (_host-test 'irqchip-bcm2836' 'bcm2836') (_host-test 'irqchip-gicv2' 'gicv2') (_host-test 'vesper-io-channel' 'io_channel') (_host-test 'vesper-block-channel' 'block_channel') (_host-test 'vesper-fs-channel' 'fs_channel') (_host-test 'uart-pl011' 'pl011') (_host-test 'sdhost-bcm2835' 'sdhost') (_host-test 'vesper-sd-card' 'sd_card') (_host-test 'vesper-mbr' 'mbr') (_host-test 'vesper-fat' 'fat') (_host-test 'sdhci' 'sdhci') (_host-test 'vesper-pci' 'pci') (_host-test 'pcie-brcmstb' 'pcie') (_host-test 'gpio-bcm2835' 'gpio') (_host-test 'vesper-device-driver' 'areas') (_host-test 'vesper-device-driver' 'masters') (_host-test 'vesper-device-driver' 'carving') (_host-test 'vesper-device-driver' 'node_badge') (_host-test 'vesper-device-driver' 'cores') (_host-test 'mailbox-impl' 'tags') (_host-test 'power-impl' 'pm') (_host-test 'cprman-bcm2835' 'cprman') (_host-test 'dma-bcm2835' 'dma') (_host-test 'spi-bcm2835' 'spi') (_host-test 'panel-ili9341' 'panel') (_host-test 'audio-pwm-bcm2835' 'pwm') (_host-test 'audio-pwm-bcm2835' 'stream') (_host-test 'fb-impl' 'requests') (_host-test 'fb-impl' 'edid') (_host-test 'shell' 'commands') (_host-test 'vesper-graphics' 'graphics') (_host-test 'vesper-stacktrace' 'stacktrace') (_host-test 'vesper-cpu' 'cache') (_host-test 'vesper-cpu' 'smp') (_host-test 'vesper-cpu-start' 'cpu_start') (_host-test 'cpu-start-spin-table' 'spin_table') (_host-test 'cpu-start-psci' 'psci') (_host-test 'vesper-locking' 'ticket_lock') (_host-test 'vesper-print' 'print') (_host-test 'vesper-address' 'address')

# Run the Meddle interface compiler tests and the generated code's runtime tests natively
_test-meddle: (_host-test 'metta-meddle-runtime' 'words')
    cargo test -p metta-meddle

# Run the USB protocol logic tests natively: setup packets, descriptors, enumeration, HID boot reports
_test-usb-host: (_host-test 'vesper-usb-protocol' 'protocol') (_host-test 'usb-hcd-dwc2' 'dwc2') (_host-test 'usb-hcd-xhci' 'xhci') (_host-test 'usb-core' 'usb_core') (_host-test 'usb-hid' 'hid')

# Run the input event library tests natively: record layout, descriptor, state tracker
_test-input-host: (_host-test 'vesper-input-event' 'input_event')

# Run the compositor logic tests natively: windows, hit-testing, focus, grab and input routing
_test-compositor-host: (_host-test 'metta-compositor-core' 'compositor_core')

# Run the root dispatcher's host tests: the highest runnable priority first, round-robin within a priority, the starvation guard
_test-dispatcher-host: (_host-test 'root-dispatcher' 'policy')

# Run the log server's host tests: the line header, the client's buffer set, line cutting and the server's output line
_test-log-host: (_host-test 'vesper-log-protocol' 'protocol')

# Run alruna's unit tests (the BSP and profile configs, the order of rustflags and cargo's
# arguments, the target records), the component description format's (records read back,
# foreign ones refused) and the boot archive's (read back in place, damaged ones refused)
_test-alruna-host:
    cargo test -p alruna -p vesper-component-metadata --features vesper-component-metadata/alloc

# Run makesd's unit tests: the KDL config, FAT volumes read back (long names, directories, reproducible, FAT32 by request) and the MBR's bytes
_test-makesd-host:
    cargo test -p makesd

# Run fp-scan's and image-build's unit tests: the FP/SIMD encoding classes, data in code, the FP flag rule, and every component declaration list (`*.compdl`) against schemas/component-list.schema.kdl
_test-fp-scan-host:
    cargo test -p fp-scan -p vesper-image-build

# Run the chainboot protocol's host tests and chainofcommand's unit tests
_test-chainboot-host: (_host-test 'vesper-chainboot-protocol' 'chainboot_protocol')
    cargo test -p chainofcommand

# Run the music synthesiser's host tests: tables, zones, envelope, pitch, loops, controllers, sequencer timing, render-split independence, no floating point; and the MIDI synthesiser component's midi_synth_v1 session (packets, chunked songs, controls, refusals, the start hashes _test-wood and _test-midi check, the peak voice count, and with vesper-synth-float's f64 engine the engine packet, the f64 engine against the integer one on the test song and on single notes, the start hash _test-midi-fp checks); midi-test's player library (the song's timing and first notes, the position, the level meter); sf2-trim's check of the test bank and wad-music's song export; and the synthesiser on the shareware IWAD's music with the trimmed SC-55 bank (what it keeps, golden hashes, the start hashes _test-wood checks)
_test-vesper-synth: (_host-test 'vesper-synth' 'synth') (_host-test 'midi-synth' 'session') (_host-test 'midi-player' 'song') _wood-soundfont _alruna
    cargo test -p sf2-trim
    CARGO_TARGET_DIR="{{ target_root }}" {{ alruna }} run --source metta-doom -- cargo test -p wad-music
    WAD_MUSIC="{{ wood_music }}" SC55_SOUNDFONT="{{ sc55_soundfont }}" RUSTFLAGS="{{ fixed_rustflags }}" {{ alruna }} run -- \
    cargo test -p vesper-synth --features=host-tests --test doom_music

# Time the synthesiser on the host in release mode: every shareware song for 60 s in 512-frame periods, ns per frame and per voice-frame (doc/agentic/audio-profiling.md)
_profile-synth: _wood-soundfont _alruna
    WAD_MUSIC="{{ wood_music }}" SC55_SOUNDFONT="{{ sc55_soundfont }}" RUSTFLAGS="{{ fixed_rustflags }}" {{ alruna }} run -- \
    cargo test --release -p vesper-synth --features=host-tests --test doom_music -- --ignored --nocapture --test-threads=1 profile_render

# === Lints ===

# Cross-clippy the workspace for a board with a feature set (`qemu` and `debug_kernel` as cfgs).
# Every run has `--cfg test_image`: the workspace holds the test kernels and their programs,
# which build only as test images. `kickstart/image` lints the kickstart binary, which needs it
_cross-clippy board=boards features='' cargo_features=trim_start_match(trim_end_match(replace(replace(',' + features + ',', ',qemu,', ','), ',debug_kernel,', ','), ','), ','): _alruna
    VESPER_ARTIFACT_DIR="{{ qemu_test_artifacts }}" {{ alruna }} run --boards '{{ board }}' --profile lint \
      --rustflags '--cfg test_image {{ if features =~ 'debug_kernel' { '--cfg debug_kernel ' } else { '' } }}{{ if features =~ 'qemu' { '--cfg qemu ' } else { '' } }}{{ extra_rustflags }}{{ stacktrace_rustflags }}' -- \
    cargo clippy {{ target_json }} \
      --features=kickstart/image{{ if cargo_features != '' { ',' + cargo_features } else { '' } }} \
      {{ rust_std }} \
      --workspace --exclude=chainofcommand --exclude=alruna --exclude=makesd --exclude=fp-scan --exclude=vesper-image-build --exclude=metta-meddle --exclude=meddler --exclude=sf2-trim \
      -- --deny warnings --allow deprecated

# The images the workspace clippy's build scripts embed (the kernel, the components, log-test's, panel-test's, display-test's, every-test's, placement-test's and midi-test's programs, Wood)
_clippy-artifacts: (build boards 'qemu,test_image') (_build-components boards 'qemu' 'qemu,test_image') (_build-log-probe boards 'qemu' 'qemu,test_image') (_build-panel-probe boards 'qemu' 'qemu,test_image') (_build-display-probe boards 'qemu' 'qemu,test_image') (_build-every-programs boards 'qemu' 'qemu,test_image') (_build-placement-programs boards 'qemu' 'qemu,test_image') (_build-layout-programs boards 'qemu' 'qemu,test_image') (_build-midi-player boards 'qemu' 'qemu,test_image') (_build-wood boards 'qemu' 'qemu,test_image')

# Run embedded clippy checks (all feature combos) and the host-test linting
[group("lint")]
clippy: _clippy-artifacts (_cross-clippy boards '') (_cross-clippy 'rpi5' '') (_cross-clippy boards 'noserial') (_cross-clippy boards 'qemu') (_cross-clippy boards 'noserial,qemu') (_cross-clippy boards 'jtag') (_cross-clippy boards 'noserial,jtag') (build boards 'qemu,debug_kernel') (_cross-clippy boards 'debug_kernel') (_cross-clippy boards 'qemu,debug_kernel') (_cross-clippy boards 'qemu,fp_trap_test') (_cross-clippy boards 'mmu') (_clippy-fp boards '') (_clippy-fp boards 'qemu') _clippy-wood _clippy-host

# Cross-clippy the FP/SIMD components for the hard-float target they are built for (`qemu` as
# `--cfg qemu`)
_clippy-fp board=boards features='' cargo_features=trim_start_match(trim_end_match(replace(',' + features + ',', ',qemu,', ','), ','), ','): _alruna
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ board }}' --profile lint \
      --rustflags '{{ if features =~ 'qemu' { '--cfg qemu ' } else { '' } }}' -- \
    cargo clippy -Zjson-target-spec --target='{{ justfile_directory() / 'targets' / fp_target + '.json' }}' \
      {{ if cargo_features != '' { '--features=' + cargo_features } else { '' } }} \
      {{ rust_std }} $(for package in $({{ alruna }} hard-float --packages); do printf -- '-p %s ' "$package"; done) \
      -- --deny warnings --allow deprecated

# Run shortened clippy (default features for the board set and for the Raspberry Pi 5 alone) and the host-test linting
_clippy-pre-push: _clippy-artifacts (_cross-clippy boards '') (_cross-clippy 'rpi5' '') _clippy-host

# Lint every host test and host tool
_clippy-host: _clippy-object-host _clippy-platform-host _clippy-meddle _clippy-usb-host _clippy-input-host _clippy-compositor-host _clippy-log-host _clippy-vesper-synth _clippy-coc

# Lint one opt-in (`host-tests`) integration test with its native host harness
_host-clippy package test features='host-tests' cfgs='': _alruna
    RUSTFLAGS="{{ fixed_rustflags }} {{ cfgs }}" {{ alruna }} run -- \
    cargo clippy -p {{ package }} --features={{ features }} --test {{ test }} \
      -- --deny warnings --allow deprecated

# Lint the opt-in capability ABI tests with their native host harness
_clippy-object-host: (_host-clippy 'vesper-objects' 'object_type') (_host-clippy 'vesper-objects' 'object_type' 'host-tests' '--cfg debug_kernel') (_host-clippy 'vesper-objects' 'scheduler_record')

# Lint the boot-platform host tests
_clippy-platform-host: (_host-clippy 'vesper-devicetree' 'devicetree') (_host-clippy 'rpi-board-trees' 'board_trees') (_host-clippy 'vesper-image' 'privileged') (_host-clippy 'irqchip-bcm2836' 'bcm2836') (_host-clippy 'irqchip-gicv2' 'gicv2') (_host-clippy 'vesper-io-channel' 'io_channel') (_host-clippy 'vesper-block-channel' 'block_channel') (_host-clippy 'vesper-fs-channel' 'fs_channel') (_host-clippy 'uart-pl011' 'pl011') (_host-clippy 'sdhost-bcm2835' 'sdhost') (_host-clippy 'vesper-sd-card' 'sd_card') (_host-clippy 'vesper-mbr' 'mbr') (_host-clippy 'vesper-fat' 'fat') (_host-clippy 'sdhci' 'sdhci') (_host-clippy 'vesper-pci' 'pci') (_host-clippy 'pcie-brcmstb' 'pcie') (_host-clippy 'gpio-bcm2835' 'gpio') (_host-clippy 'vesper-device-driver' 'areas') (_host-clippy 'vesper-device-driver' 'masters') (_host-clippy 'vesper-device-driver' 'carving') (_host-clippy 'vesper-device-driver' 'node_badge') (_host-clippy 'vesper-device-driver' 'cores') (_host-clippy 'mailbox-impl' 'tags') (_host-clippy 'power-impl' 'pm') (_host-clippy 'cprman-bcm2835' 'cprman') (_host-clippy 'dma-bcm2835' 'dma') (_host-clippy 'spi-bcm2835' 'spi') (_host-clippy 'panel-ili9341' 'panel') (_host-clippy 'audio-pwm-bcm2835' 'pwm') (_host-clippy 'audio-pwm-bcm2835' 'stream') (_host-clippy 'fb-impl' 'requests') (_host-clippy 'fb-impl' 'edid') (_host-clippy 'shell' 'commands') (_host-clippy 'vesper-graphics' 'graphics') (_host-clippy 'vesper-stacktrace' 'stacktrace') (_host-clippy 'vesper-cpu' 'cache') (_host-clippy 'vesper-cpu' 'smp') (_host-clippy 'vesper-cpu-start' 'cpu_start') (_host-clippy 'cpu-start-spin-table' 'spin_table') (_host-clippy 'cpu-start-psci' 'psci') (_host-clippy 'vesper-locking' 'ticket_lock') (_host-clippy 'vesper-print' 'print') (_host-clippy 'vesper-address' 'address')

# Lint the Meddle interface compiler (library, meddler and tests) and the runtime host tests
_clippy-meddle: (_host-clippy 'metta-meddle-runtime' 'words')
    cargo clippy -p metta-meddle -p meddler --tests -- --deny warnings --allow deprecated

# Lint the USB protocol host tests with their native host harness
_clippy-usb-host: (_host-clippy 'vesper-usb-protocol' 'protocol') (_host-clippy 'usb-hcd-dwc2' 'dwc2') (_host-clippy 'usb-hcd-xhci' 'xhci') (_host-clippy 'usb-core' 'usb_core') (_host-clippy 'usb-hid' 'hid')

# Lint the input event library tests with their native host harness
_clippy-input-host: (_host-clippy 'vesper-input-event' 'input_event')

# Lint the compositor logic tests with their native host harness
_clippy-compositor-host: (_host-clippy 'metta-compositor-core' 'compositor_core')

# Lint the log server's host tests with their native host harness
_clippy-log-host: (_host-clippy 'vesper-log-protocol' 'protocol')

# Clippy for the host tools (chainofcommand and its protocol crate's host tests, vesper-image-build)
_clippy-coc: (_host-clippy 'vesper-chainboot-protocol' 'chainboot_protocol')
    cargo clippy -p vesper-image-build -- --deny warnings --allow deprecated # FIXME Shouldn't be here!
    cargo clippy -p chainofcommand --all-targets -- --deny warnings --allow deprecated
    cargo clippy -p alruna --all-targets -- --deny warnings --allow deprecated
    cargo clippy -p makesd --all-targets -- --deny warnings --allow deprecated
    cargo clippy -p fp-scan --all-targets -- --deny warnings --allow deprecated

# Cross-clippy only the USB stack crates (controller, core, host library, HID) for a board with a feature set
# (`--cfg test_image` for input-trace, a test program)
_cross-clippy-usb board=boards features='': _alruna
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ board }}' --profile lint \
      --rustflags '--cfg test_image {{ if features =~ 'qemu' { '--cfg qemu' } else { '' } }}' -- \
    cargo clippy {{ target_json }} \
      {{ rust_std }} \
      -p usb-hcd-dwc2 -p usb-hcd-xhci -p usb-core -p vesper-usb-host -p vesper-usb-protocol -p usb-hid -p input-trace \
      -- --deny warnings --allow deprecated

# Lint just the USB stack: the target build with and without `qemu`, and the host tests (much shorter than `clippy`)
_clippy-usb: (_cross-clippy-usb boards '') (_cross-clippy-usb boards 'qemu') _clippy-usb-host

# Cross-clippy only the log crates (the log server component, its log_v1 interface crates, the client library and log-test's probe) for a board with a feature set
_cross-clippy-log board=boards features='': _alruna
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ board }}' --profile lint \
      --rustflags '{{ if features =~ 'qemu' { '--cfg qemu' } else { '' } }}' -- \
    cargo clippy {{ target_json }} \
      {{ rust_std }} \
      -p log-server -p vesper-log-protocol -p log-interface -p log-interface-client -p vesper-log-client -p log-probe \
      -- --deny warnings --allow deprecated --allow clippy::map_unwrap_or --allow clippy::doc_markdown

# Lint just the log crates: the target build with and without `qemu`, and their host tests (much shorter than `clippy`)
_clippy-log: (_cross-clippy-log boards '') (_cross-clippy-log boards 'qemu') _clippy-log-host

# Cross-clippy only Wood (the Room engine's Vesper program, in its own checkout) for a board with a feature set
_cross-clippy-wood board=boards features='': _alruna
    CARGO_TARGET_DIR="{{ target_root }}" VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ board }}' --profile lint --source metta-doom \
      --rustflags '{{ if features =~ 'qemu' { '--cfg qemu' } else { '' } }}' -- \
    cargo clippy {{ target_json }} \
      {{ rust_std }} \
      -p wood \
      -- --deny warnings --allow deprecated

# Lint just Wood: the target build with and without `qemu` (much shorter than `clippy`)
_clippy-wood: (_cross-clippy-wood boards '') (_cross-clippy-wood boards 'qemu')

# Cross-clippy only the audio crates (the clock manager, DMA and PWM audio components, their interface crates and the audio test client) for a board with a feature set
# (`--cfg test_image` for the test client)
_cross-clippy-audio board=boards features='': _alruna
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ board }}' --profile lint \
      --rustflags '--cfg test_image {{ if features =~ 'qemu' { '--cfg qemu' } else { '' } }}' -- \
    cargo clippy {{ target_json }} \
      {{ rust_std }} \
      -p cprman-bcm2835 -p clock -p clock-client -p dma-bcm2835 -p dma -p dma-client -p audio-pwm-bcm2835 -p audio -p audio-client -p audio-test-client \
      -- --deny warnings --allow deprecated

# Lint just the audio crates: the target build with and without `qemu`, and their host tests (much shorter than `clippy`)
_clippy-audio: (_cross-clippy-audio boards '') (_cross-clippy-audio boards 'qemu') (_host-clippy 'cprman-bcm2835' 'cprman') (_host-clippy 'dma-bcm2835' 'dma') (_host-clippy 'spi-bcm2835' 'spi') (_host-clippy 'audio-pwm-bcm2835' 'pwm') (_host-clippy 'audio-pwm-bcm2835' 'stream')

# Lint Wood's music synthesiser: the library, the MIDI synthesiser component and midi-test's player (with and without `qemu`) for the target, the f64 engine and midi-synth-fp for the hard-float target, their host tests, the bank-trimming tool (sf2-trim) and Wood's song export (wad-music)
_clippy-vesper-synth: _alruna (_host-clippy 'vesper-synth' 'synth') (_host-clippy 'vesper-synth' 'doom_music') (_host-clippy 'midi-synth' 'session') (_host-clippy 'midi-player' 'song')
    {{ alruna }} run --boards '{{ boards }}' --profile lint --rustflags '--cfg test_image' -- \
    cargo clippy {{ target_json }} {{ rust_std }} -p vesper-synth -p midi-synth -p midi-synth-protocol -p midi-synth-server -p midi-synth-client -p midi-player \
      -- --deny warnings --allow deprecated
    {{ alruna }} run --boards '{{ boards }}' --profile lint --rustflags '--cfg qemu --cfg test_image' -- \
    cargo clippy {{ target_json }} {{ rust_std }} -p midi-synth -p midi-player \
      -- --deny warnings --allow deprecated
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ boards }}' --profile lint --rustflags '--cfg qemu' -- \
    cargo clippy -Zjson-target-spec --target='{{ justfile_directory() / 'targets' / fp_target + '.json' }}' {{ rust_std }} \
      -p vesper-synth-float -p midi-synth-fp \
      -- --deny warnings --allow deprecated
    RUSTFLAGS="{{ fixed_rustflags }}" cargo clippy -p sf2-trim --all-targets -- --deny warnings --allow deprecated
    CARGO_TARGET_DIR="{{ target_root }}" RUSTFLAGS="{{ fixed_rustflags }}" {{ alruna }} run --source metta-doom -- \
    cargo clippy -p wad-music --all-targets -- --deny warnings --allow deprecated

# Check that Wood's music synthesiser calls no soft-float routine in its target build (AUDIO-9: integer only): the vesper-synth library, and the linked MIDI synthesiser component, which must hold none of them; the core library is checked too, to show the pattern finds them
_synth-no-float: (_alruna-build 'midi-synth' boards 'user')
    #!/usr/bin/env bash
    set -euo pipefail
    # A dev build of its own: its core keeps the float code that shows the
    # pattern works (a release core with LTO references none).
    export CARGO_TARGET_DIR="{{ target_root / 'synth-no-float' }}"
    {{ alruna }} run --boards '{{ boards }}' --profile lint -- \
      cargo build {{ target_json }} {{ rust_std }} -p vesper-synth
    artifacts="$CARGO_TARGET_DIR/{{ target }}/debug"
    pattern='^__(add|sub|mul|div|neg|pow)[sdt]f[23]$|^__(fix|fixuns)[sdt]f[sdt]i$|^__float(un)?[sdt]i[sdt]f$|^__(extend|trunc)[sdt]f[sdt]f2$|^__(eq|ne|lt|le|gt|ge|un|cmp)[sdt]f2$|^__powi[sdt]f2$'
    calls() { rust-nm --undefined-only "$1" 2>/dev/null | awk '{print $2}' | grep -E "$pattern" | sort -u || true; }
    core=$(ls "$artifacts"/build/core/*/out/libcore-*.rlib | head -1)
    control=$(calls "$core" | wc -l)
    echo "core (control): $control soft-float routines referenced"
    if [ "$control" -eq 0 ]; then echo "the control found none: the check is not working"; exit 1; fi
    found=$(calls "$artifacts/libvesper_synth.rlib")
    if [ -n "$found" ]; then echo "vesper-synth calls soft-float routines:"; echo "$found"; exit 1; fi
    echo "vesper-synth: no soft-float calls"
    # The linked component: LTO keeps a soft-float routine only if something calls it.
    component="{{ target_root / boards + profile_suffix / target / image_profile / 'midi-synth' }}"
    linked=$(rust-nm "$component" | awk '{print $NF}' | grep -E "$pattern" | sort -u || true)
    if [ -n "$linked" ]; then echo "the midi-synth component links soft-float routines:"; echo "$linked"; exit 1; fi
    echo "midi-synth component: no soft-float routines linked"

# Check that the f64 engine's mixing loop is vectorized in the linked midi-synth-fp
# (AUDIO-20): `vesper_synth_float::mix_run` must hold two-lane f64 multiplies and adds
# (`fmul`/`fadd` on `.2d`). Fails as well when the function is not found, so it cannot pass on
# nothing
_synth-fp-vectorized: (_build-midi-synth-fp boards 'qemu')
    #!/usr/bin/env bash
    set -euo pipefail
    binary="{{ target_root / boards + '-qemu' + profile_suffix / fp_target / image_profile / 'midi-synth-fp' }}"
    listing=$(rust-objdump -d --demangle "$binary" | awk '/vesper_synth_float::mix_run>:/{found=1;next} found&&/^$/{found=0} found')
    total=$(echo "$listing" | grep -c '^ ' || true)
    [ "$total" -gt 0 ] || { echo "vesper_synth_float::mix_run not found in $binary"; exit 1; }
    multiplies=$(echo "$listing" | grep -cE 'fmul[[:space:]]+v[0-9]+\.2d' || true)
    adds=$(echo "$listing" | grep -cE 'fadd[[:space:]]+v[0-9]+\.2d' || true)
    echo "mix_run: $total instructions, $multiplies fmul and $adds fadd on two f64 lanes"
    [ "$multiplies" -gt 0 ] && [ "$adds" -gt 0 ] || { echo "the f64 mixing loop is not vectorized"; exit 1; }

# Trim the SC-55 SoundFont to the programs and drum notes of the shareware IWAD's music (AUDIO-17), into `output` (target/wood/sc55-doom1.sf2; the virtual check gives a path in metta-doom-tests' copy), with the songs beside it in `music/`: wad-music (in Wood's checkout, brought to its ref first) exports the songs as MIDI, converted by Room's mus2midi as the game does, and sf2-trim keeps what they play
_wood-soundfont output=wood_soundfont: _alruna
    #!/usr/bin/env bash
    set -euo pipefail
    music="{{ parent_directory(output) / 'music' }}"
    rm -rf "$music"
    CARGO_TARGET_DIR="{{ target_root }}" {{ alruna }} run --source metta-doom -- \
      cargo run -q -p wad-music -- --wad "{{ justfile_directory() / 'userspace/wood/wad/doom1.wad' }}" --out-dir "$music"
    cargo run -q -p sf2-trim -- \
      --soundfont "{{ sc55_soundfont }}" \
      --output "{{ output }}" "$music"/*.mid

# Trim GeneralUser GS to the programs and drum notes of the MIDI synthesiser's test song (AUDIO-17), into the committed test bank (userspace/midi-synth/fixtures/wtk1-prelude1.sf2): run it after changing the song (a MIDI file given as `song` replaces it first, e.g. `just _midi-test-soundfont new.mid`). GeneralUser GS is downloaded once, from the pinned commit, and checked by SHA-256
_midi-test-soundfont song=midi_test_song:
    #!/usr/bin/env bash
    set -euo pipefail
    sha256() { if command -v sha256sum > /dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
    if [ ! -f "{{ general_user_sf2 }}" ] || [ "$(sha256 "{{ general_user_sf2 }}")" != "{{ general_user_sha256 }}" ]; then
      mkdir -p "$(dirname "{{ general_user_sf2 }}")"
      echo "downloading GeneralUser GS into {{ general_user_sf2 }}"
      curl -sSfL -o "{{ general_user_sf2 }}.part" "{{ general_user_url }}"
      [ "$(sha256 "{{ general_user_sf2 }}.part")" = "{{ general_user_sha256 }}" ] \
        || { echo "GeneralUser GS: unexpected SHA-256 from {{ general_user_url }}"; exit 1; }
      mv "{{ general_user_sf2 }}.part" "{{ general_user_sf2 }}"
    fi
    song="$(cd "{{ invocation_directory() }}" && realpath "{{ song }}")"
    [ "$song" = "{{ midi_test_song }}" ] || cp "$song" "{{ midi_test_song }}"
    cargo run -q -p sf2-trim -- --soundfont "{{ general_user_sf2 }}" \
      --output "{{ midi_test_soundfont }}" "{{ midi_test_song }}"
    echo "a new song or bank changes the start hash: see userspace/midi-synth/fixtures/README.md"

# Check formatting
[group("maintenance")]
fmt-check:
    cargo +nightly fmt -- --check

# Format source
[group("maintenance")]
fmt:
    cargo +nightly fmt

# Audit the integer-only FP/SIMD policy: no linked image that runs under it may contain an
# FP/SIMD instruction or register access (fp-trap-test and fp-probe execute one on purpose)
_audit-fp-simd: (build boards) (build boards 'qemu') (_build-test-kernel 'capability-test') (_build-test-kernel 'memory-test') (_build-test-kernel 'sync-test') (_build-test-kernel 'ppc-test') (_build-preempt-test boards) (_build-dispatch-test boards) (_build-irq-test boards) (_build-driver-test boards) (_build-mailbox-test boards) (_build-uart-test boards) (_build-fault-test boards) (_build-endpoint-test boards 'qemu,test_image') (_build-fp-trap-test boards) (_build-fp-test boards) (_build-fp-bench boards)
    #!/usr/bin/env bash
    set -euo pipefail
    # Release kernels run without the FP entry guard, so this audit is their only check
    # that the kernel executes no FP/SIMD outside its own routines. It must never pass
    # while checking nothing, so it finds the images by itself, and tools/fp-scan fails
    # when it sees nothing it should (no code, or no FP in the routines it allows).
    cargo build -q --release -p fp-scan
    fp_scan="{{ target_root }}/release/fp-scan"
    # Every soft-float ELF executable built for the board set, in every configuration of
    # it (`<boards>` and `<boards>-<features>`; other directories are left from other board
    # sets). The hard-float components (`alruna hard-float`) build for the hard-float target, in
    # another directory.
    images=()
    for directory in "{{ target_root }}/{{ boards }}/{{ target }}/{{ image_profile }}" "{{ target_root }}/{{ boards }}"-*/{{ target }}/{{ image_profile }}; do
        [ -d "${directory}" ] || continue
        for file in "${directory}"/*; do
            [ -f "${file}" ] && [ -x "${file}" ] || continue
            [ "$(head -c 4 "${file}" | od -An -tx1 | tr -d ' \n')" = 7f454c46 ] || continue
            images+=("${file}")
        done
    done
    failed=0
    # The configurations the release, QEMU and debug kernels build in must be among them.
    for config in "{{ boards }}{{ profile_suffix }}" "{{ boards_qemu }}" "{{ boards }}-qemu+debug_kernel{{ profile_suffix }}"; do
        for required in nucleus kickstart; do
            elf="{{ target_root }}/${config}/{{ target }}/{{ image_profile }}/${required}"
            if [ ! -f "${elf}" ]; then
                echo "❌ ${elf}: not built, so not audited"
                failed=1
            fi
        done
    done
    # Images may hold the nucleus's FP/SIMD routines (the naked `fp_unit_*` functions in
    # objects/arch/fp_unit.rs) and nothing else, and each such routine must show FP
    # instructions. The nucleus must define them. fp-probe executes an FP/SIMD
    # instruction on purpose and must show it. The test-only `fp_trap_test` feature adds
    # the kernel probe `fp_trap_protocol::probe`, which executes one too.
    probes=0
    for image in "${images[@]}"; do
        allow=(--allow fp_unit_)
        case "${image}" in
            *fp_trap_test*) allow+=(--allow fp_trap_protocol5probe) ;;
        esac
        case "$(basename "${image}")" in
            fp-probe) arguments=(--expect-hits); probes=$((probes + 1)) ;;
            nucleus) arguments=("${allow[@]}" --expect-allowed) ;;
            *) arguments=("${allow[@]}") ;;
        esac
        "${fp_scan}" "${arguments[@]}" "${image}" || failed=1
    done
    if [ "${probes}" = 0 ]; then
        echo "❌ fp-probe: not built, so the scan is not shown to find FP/SIMD"
        failed=1
    fi
    echo "${#images[@]} images audited"
    exit "${failed}"

# Run every lint: formatting, clippy for every feature set and the host tests, the FP/SIMD audit
[group("lint")]
lint: fmt-check clippy _audit-fp-simd _synth-no-float _synth-fp-vectorized

# === CI ===

# Run pre-push local checks
[group("ci")]
pre-push: fmt-check _clippy-pre-push test

# Run CI tasks
[group("ci")]
ci: clean lint build test

# === Maintenance & Tools ===

# Generate and open documentation
[group("maintenance")]
doc: _alruna
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run -- cargo doc --open --no-deps {{ target_json }} {{ rust_std }}

# Clean project
[group("maintenance")]
clean:
    cargo clean

# Update all dependencies
[group("maintenance")]
deps-up:
    cargo update --verbose

# Upgrade all dependencies compatibly
[group("maintenance")]
deps-upper: && deps-up
  cargo upgrade --verbose

# Upgrade all dependencies incompatibly
[group("maintenance")]
deps-upperer: && deps-up
  cargo upgrade --incompatible --verbose

# Prepare local dev tools and set-up git hooks
[group("maintenance")]
setup-local-dev:
    which cargo-binstall || cargo install cargo-binstall
    commit-emoji --help || cargo binstall -y commit-emoji
    commit-emoji -i
    cargo binstall -y cargo-binutils
    # todo install rustfilt, what else?
    # install pre-push git hook with `just pre-push`

# === Modules dependency visualization ===

# Render modules dependency tree
[group("modules")]
modules:
    cargo modules tree

# Render modules dependency tree with versions
[group("modules")]
tree:
    cargo tree

_gen-deps-graph mod:
    cargo modules dependencies --max-depth 5 --no-sysroot --no-externs -p {{ mod }} > target/{{ mod }}.dot \
    && dot -Tpng target/{{ mod }}.dot -o target/{{ mod }}.png

# Render modules' usage graph
[macos]
_deps-graph mod: (_gen-deps-graph mod)
    open target/{{ mod }}.png

# Render modules' usage graph
[windows]
_deps-graph mod: (_gen-deps-graph mod)
    start target/{{ mod }}.png

# Render modules' usage graph
[linux]
_deps-graph mod: (_gen-deps-graph mod)
    xdg-open target/{{ mod }}.png

# Render modules symbol visibility
_exports mod:
    cargo modules structure -p {{ mod }}

# Find orphan files
[group("modules")]
orphans mod:
    cargo modules orphans -p {{ mod }}
