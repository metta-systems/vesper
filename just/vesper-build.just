# vesper-build (doc/split-repos.md): the configuration every repo's recipes build with, alruna's
# recipes, the QEMU and debugger wiring, and the tests and lints of the build tools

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

# The build tool (`_alruna` builds it): the boards' baselines and the build profiles (linker
# script, target, flags of each kind of crate) are in its configs; `--image` is boot.archive's
# list, which names the one the kickstart binary bundles after its boot set
alruna          := target_root / 'debug/alruna' + ' --bsp build/bsp/raspberry-pi.kdl --profiles build/profiles.kdl --image images/vesper.compdl'

# The host tests' and lints' rustflags; the cross-built crates' are in build/profiles.kdl
fixed_rustflags := '-D warnings -Z macro-backtrace'
# More rustflags for every cross-built crate, e.g. `just extra_rustflags='--cfg test_boot_panic' boot-board-test debug_kernel`
extra_rustflags := ''
# `on` builds stack traces into panics and faults (libs/stacktrace): `--cfg stacktrace` with frame
# pointers kept, e.g. `just stacktrace=on boot-board-test debug_kernel`
stacktrace := 'off'
stacktrace_rustflags := if stacktrace == 'on' { ' --cfg stacktrace -C force-frame-pointers=yes' } else if stacktrace == 'off' { '' } else { error('stacktrace is on or off, not ' + stacktrace) }

fp_target       := 'aarch64-metta-none-hardfloat'

qemu            := env('QEMU', 'qemu-system-aarch64')
qemu_machine    := env('QEMU_MACHINE', 'raspi3b')
# The device tree of `qemu_machine`
qemu_dtb        := if qemu_machine == 'raspi4b' { rpi4_dtb } else { rpi3_dtb }
gdb             := env('GDB', 'aarch64-elf-gdb') # An aarch64-enabled GDB (brew install aarch64-elf-gdb)
objcopy         := 'rust-objcopy'
nm              := 'rust-nm'
addr2line       := env('ADDR2LINE', 'aarch64-elf-addr2line') # brew install aarch64-elf-binutils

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
# `target/<config>/<triple>`, where a configuration's ELFs live under `<profile>/`
qemu_artifacts  := target_root / boards_qemu / target
# The QEMU test images' configuration, whose ELFs the workspace clippy's build scripts embed
qemu_test_artifacts := target_root / (boards + '-qemu+test_image' + profile_suffix) / target
hw_artifacts    := target_root / boards_hw / target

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

ok_label        := '✅'
copy_label      := '🔄'

# === Low-level: cross-compile a single crate ===

# Build the build tool, and image-build's `boot-archive`, which `alruna build-image` runs beside it
_alruna:
    @CARGO_TARGET_DIR="{{ target_root }}" cargo build -q -p alruna -p vesper-image-build --bins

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

# === Host tools ===

# Build the Meddle interface compiler (target/debug/meddler)
[group("tools")]
meddler:
    @cargo build -p meddler

# === QEMU, zellij and GDB wiring ===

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

# === Host tests ===

# Run one opt-in (`host-tests`) integration test natively (currently AArch64 hosts)
_host-test package test features='host-tests' cfgs='': _alruna
    RUSTFLAGS="{{ fixed_rustflags }} {{ cfgs }}" {{ alruna }} run -- \
    cargo test -p {{ package }} --features={{ features }} --test {{ test }}

# vesper-build's host tests
_test-host-vesper-build: _test-alruna-host _test-makesd-host _test-fp-scan-host _test-metta-meddle (_host-test 'vesper-mbr' 'mbr') (_host-test 'vesper-lz4dec' 'lz4dec')

_test-vesper-build: _test-host-vesper-build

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

# Run the Meddle interface compiler's tests natively
_test-metta-meddle:
    cargo test -p metta-meddle

# === Lints ===

# Lint one opt-in (`host-tests`) integration test with its native host harness
_host-clippy package test features='host-tests' cfgs='': _alruna
    RUSTFLAGS="{{ fixed_rustflags }} {{ cfgs }}" {{ alruna }} run -- \
    cargo clippy -p {{ package }} --features={{ features }} --test {{ test }} \
      -- --deny warnings --allow deprecated

# vesper-build's host lints
_clippy-host-vesper-build: _clippy-metta-meddle _clippy-build-tools (_host-clippy 'vesper-mbr' 'mbr') (_host-clippy 'vesper-lz4dec' 'lz4dec')

# Lint the Meddle interface compiler (library, meddler and tests)
_clippy-metta-meddle:
    cargo clippy -p metta-meddle -p meddler --tests -- --deny warnings --allow deprecated

# Clippy for the build tools (vesper-image-build, alruna, makesd, fp-scan)
_clippy-build-tools:
    cargo clippy -p vesper-image-build -- --deny warnings --allow deprecated # FIXME Shouldn't be here!
    cargo clippy -p alruna --all-targets -- --deny warnings --allow deprecated
    cargo clippy -p makesd --all-targets -- --deny warnings --allow deprecated
    cargo clippy -p fp-scan --all-targets -- --deny warnings --allow deprecated
