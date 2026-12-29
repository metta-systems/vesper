# What spans the future repos while they share this tree's one cargo workspace: the build of every
# repo's EL0 components, the workspace-wide device tests, lints and maintenance, the lints and
# tests of an area across repos, and the virtual check of the split (doc/split.md, step 7b)

# EL0 userspace components, linked with the userspace runtime's user.ld: each repo's own, in the
# order the repos build (virtual/split.compdl). Those that need hard float (`[package.metadata.vesper]
# hard-float` in their Cargo.toml: the compositor, fp-worker, fp-bench-worker) alruna builds for
# the hard-float `fp_target`, with the user-fp profile.
user_components := vesper_drivers_components + ' ' + vesper_bsp_bcm_components + ' ' + metta_system_components + ' ' + metta_gui_components + ' ' + vesper_nucleus_tests_components + ' ' + vesper_drivers_tests_components + ' ' + vesper_bsp_bcm_tests_components + ' ' + metta_system_tests_components + ' ' + metta_gui_tests_components

# Build the EL0 userspace components (linked with the userspace runtime's user.ld) for the
# image configuration `board` + `image_features`
_build-components board=boards features='qemu' image_features=features: (_alruna-build user_components board 'user' features image_features)

# === Testing ===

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

# Run device crate tests in QEMU (rpi3) --verbose
# vesper-image and vesper-component-loader are left out: their tests are host tests
# (`_test-host-vesper-rig`, the `plan` host test), and their dev-dependency turns on
# `libcomponent-metadata/alloc`, which a workspace test run would give the nucleus and
# Kickstart, who have no allocator.
_test-device: (_alruna-build 'nucleus' boards 'nucleus' 'qemu') (_build-privileged boards 'qemu') (_build-drivers boards 'qemu')
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ boards }}' --profile test --rustflags '--cfg qemu' -- \
    cargo test --tests {{ target_json }} {{ rust_std }} \
      --workspace --exclude=chainofcommand --exclude=alruna --exclude=vesper-component-metadata --exclude=makesd --exclude=fp-scan --exclude=vesper-image-build --exclude=vesper-image --exclude=vesper-component-loader --exclude=metta-meddle --exclude=meddler --exclude=chainboot --exclude=sf2-trim --exclude=vesper-synth

    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ boards }}' --profile test --rustflags '--cfg qemu' -- \
    cargo test --doc {{ target_json }} {{ rust_std }} \
    --workspace --exclude=chainofcommand --exclude=alruna --exclude=vesper-component-metadata --exclude=makesd --exclude=fp-scan --exclude=vesper-image-build --exclude=vesper-image --exclude=vesper-component-loader --exclude=metta-meddle --exclude=meddler --exclude=chainboot --exclude=sf2-trim --exclude=vesper-synth --exclude=vesper-boot-uart

# Run the Meddle interface compiler tests and the generated code's runtime tests natively
_test-meddle: (_host-test 'metta-meddle-runtime' 'words') _test-metta-meddle

# Run the USB protocol logic tests natively: setup packets, descriptors, enumeration, HID boot reports
_test-usb-host: (_host-test 'vesper-usb-protocol' 'protocol') (_host-test 'usb-hcd-dwc2' 'dwc2') (_host-test 'usb-hcd-xhci' 'xhci') (_host-test 'usb-core' 'usb_core') (_host-test 'usb-hid' 'hid')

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

# Cross-clippy the FP/SIMD components for the hard-float target they are built for (`qemu` as
# `--cfg qemu`)
_clippy-fp board=boards features='' cargo_features=trim_start_match(trim_end_match(replace(',' + features + ',', ',qemu,', ','), ','), ','): _alruna
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ board }}' --profile lint \
      --rustflags '{{ if features =~ 'qemu' { '--cfg qemu ' } else { '' } }}' -- \
    cargo clippy -Zjson-target-spec --target='{{ justfile_directory() / 'targets' / fp_target + '.json' }}' \
      {{ if cargo_features != '' { '--features=' + cargo_features } else { '' } }} \
      {{ rust_std }} $(for package in $({{ alruna }} hard-float --packages); do printf -- '-p %s ' "$package"; done) \
      -- --deny warnings --allow deprecated

# Lint the Meddle interface compiler (library, meddler and tests) and the runtime host tests
_clippy-meddle: (_host-clippy 'metta-meddle-runtime' 'words') _clippy-metta-meddle

# Lint the USB protocol host tests with their native host harness
_clippy-usb-host: (_host-clippy 'vesper-usb-protocol' 'protocol') (_host-clippy 'usb-hcd-dwc2' 'dwc2') (_host-clippy 'usb-hcd-xhci' 'xhci') (_host-clippy 'usb-core' 'usb_core') (_host-clippy 'usb-hid' 'hid')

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

# Check formatting
[group("maintenance")]
fmt-check:
    cargo +nightly fmt -- --check

# Format source
[group("maintenance")]
fmt:
    cargo +nightly fmt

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
