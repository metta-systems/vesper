# vesper-nucleus (doc/split-repos.md): the nucleus, Kickstart, the kernel libraries, chainboot and
# chainofcommand; the test kernels every test set builds on kicktest

# Privileged components every kickstart image bundles (see kernel/kickstart/boot.compdl)
privileged_components := 'irqchip-bcm2836 irqchip-gicv2'
# Start-method components Kickstart picks one of by the device tree's `enable-method` (SMP)
cpu_start_components := 'cpu-start-spin-table cpu-start-psci'

# Features of the Kickstart-based e2e test kernels unless a test names its own
test_kernel_features := 'qemu,debug_kernel,test_image'

chainboot_qemu_bin := images_dir / 'chainboot-' + boards_qemu + '.bin'
chainboot_bin      := images_dir / 'chainboot-' + boards_hw + '.bin'
chainboot_elf      := hw_artifacts / image_profile / 'chainboot'

chainboot_serial    := '/dev/ttyUSB0' # '/dev/cu.usbserial-019586E3'
chainboot_baud      := '115200'
# The rate chainofcommand asks chainboot to load the kernel at, and the console stays at
# (e.g. `just chainboot_load_baud=2000000 boot`); empty loads at `chainboot_baud`.
# It also asks Kickstart's console for it when the kernel boots from the SD card (`just console`)
chainboot_load_baud := '2000000'

chainofcommand_args := chainboot_serial + ' ' + chainboot_baud + (if chainboot_load_baud != '' { ' --load-baud ' + chainboot_load_baud } else { '' })

# === Kernel (nucleus + kickstart -> kernel-<config>.bin) ===

# Build the privileged components every kickstart image bundles (see kernel/kickstart/boot.compdl)
_build-privileged board=boards image_features='': (_alruna-build privileged_components board 'privileged' '' image_features) (_build-cpu-start board image_features)

# Build the start-method components every kickstart image bundles (position-independent,
# called by Kickstart at EL2; see kernel/kickstart/boot.compdl)
_build-cpu-start board=boards image_features='': (_alruna-build cpu_start_components board 'cpu-start' '' image_features)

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

# === QEMU runners ===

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

# === Zellij (QEMU in split terminal) ===

# Build and run chainboot in QEMU with serial port emulation
[group("emu")]
cb-zellij: (build-chainboot boards 'qemu') (_write-zellij-config chainboot_qemu_bin qemu_disasm qemu_dtb)
    zellij --layout emulation/layout.zellij

# Run chainboot with GDB in zellij window
[group("emu")]
cb-zellij-gdb: (build-chainboot boards 'qemu') (_write-zellij-config chainboot_qemu_bin qemu_disasm_gdb qemu_dtb)
    zellij --layout emulation/layout.zellij

# === GDB and disassembly ===

# Build and run chainboot in GDB
[group("debug")]
cb-gdb: build-chainboot _write-gdb-config
    {{ gdb }} -x "{{ gdb_connect }}" "{{ chainboot_elf }}"

# Build and disassemble chainboot
[group("debug")]
cb-hopper: (build-chainboot boards 'qemu')
    #hopper --loader RAW --plugin arm --cpu aarch64 --variant generic --base-address 0x80000 --executable "{{ chainboot_qemu_bin }}"

alias cb-disasm := cb-hopper

# Run `cargo expand` on kernel
[group("maintenance")]
expand:
    cargo expand {{ target_json }} --release -- kernel

# === Hardware: serial console ===

# Start this, then power the board on: Kickstart offers a faster console for 1.5 s at boot and
# chainofcommand asks for `chainboot_load_baud`; it sends no kernel when chainboot asks for one.
# Be the serial console of a kernel booted from the SD card, without chainboot
[group("hw")]
console: chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --console

# === Testing ===

_test-vesper-nucleus: _test-host-vesper-nucleus _test-chainboot _test-debug-console _test-key-table _test-untyped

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

# Run chainboot tests in QEMU (rpi3) with its own linker script
_test-chainboot: _alruna
    {{ alruna }} run --boards '{{ boards }}' --profile chainboot --rustflags '--cfg qemu' -- \
    cargo test {{ target_json }} {{ rust_std }} \
      -p chainboot

# === Host tests ===

# vesper-nucleus's host tests
_test-host-vesper-nucleus: _test-chainboot-host (_host-test 'vesper-locking' 'ticket_lock')

# Run the chainboot protocol's host tests and chainofcommand's unit tests
_test-chainboot-host: (_host-test 'vesper-chainboot-protocol' 'chainboot_protocol')
    cargo test -p chainofcommand

# === Lints ===

# vesper-nucleus's host lints
_clippy-host-vesper-nucleus: _clippy-coc (_host-clippy 'vesper-locking' 'ticket_lock')

# Clippy for chainofcommand and its protocol crate's host tests
_clippy-coc: (_host-clippy 'vesper-chainboot-protocol' 'chainboot_protocol')
    cargo clippy -p chainofcommand --all-targets -- --deny warnings --allow deprecated
