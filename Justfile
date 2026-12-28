# The recipes live in just/, one file per future repo of the split (doc/split-repos.md, in the
# order they build, virtual/split.compdl), each with only its repo's crates, and just/workspace.just
# for what still spans the repos' one cargo workspace. This file brings them together and runs
# every repo's tests and lints.

# Only the everyday recipes are listed. The private ones (single tests, focused lints,
# hardware test images, debugging variants, each repo's `_test-<repo>`, `_test-host-<repo>` and
# `_clippy-host-<repo>`) still run by name, `just <recipe>`; the aggregate recipes (`test`,
# `test-host`, `clippy`, `lint`) run them all.
_default:
    @just --list

import 'just/vesper-build.just'
import 'just/vesper-rig.just'
import 'just/vesper-driver-rig.just'
import 'just/vesper-privileged-rig.just'
import 'just/vesper-interfaces.just'
import 'just/vesper-drivers.just'
import 'just/vesper-bsp-bcm.just'
import 'just/metta-system.just'
import 'just/metta-gui.just'
import 'just/metta-synth.just'
import 'just/vesper-nucleus.just'
import 'just/vesper-nucleus-tests.just'
import 'just/vesper-drivers-tests.just'
import 'just/vesper-bsp-bcm-tests.just'
import 'just/metta-system-tests.just'
import 'just/metta-gui-tests.just'
import 'just/metta-synth-tests.just'
import 'just/metta-doom-tests.just'
import 'just/vesper.just'
import 'just/workspace.just'

# === Testing ===

# Every repo's tests: the device crate tests, the nucleus and e2e kernel tests in QEMU (rpi3,
# some also rpi4), chainboot's, the host tests, and every future repo of the split built and
# tested on its own (virtual-check).
# Run every test
[group("test")]
test: _test-device test-host _test-vesper-build _test-vesper-rig _test-vesper-driver-rig _test-vesper-privileged-rig _test-vesper-interfaces _test-vesper-drivers _test-vesper-bsp-bcm _test-metta-system _test-metta-gui _test-metta-synth _test-vesper-nucleus _test-vesper-nucleus-tests _test-vesper-drivers-tests _test-vesper-bsp-bcm-tests _test-metta-system-tests _test-metta-gui-tests _test-metta-doom-tests virtual-check

alias t := test

# Every repo's host tests: the capability ABI, the boot platform, drivers' logic, Meddle, USB,
# input, compositor, dispatcher, log server, Wood's music synthesiser, chainboot protocol,
# chainofcommand and the build tools.
# Run the host-side tests natively
[group("test")]
test-host: _test-host-vesper-build _test-host-vesper-rig _test-host-vesper-driver-rig _test-host-vesper-privileged-rig _test-host-vesper-interfaces _test-host-vesper-drivers _test-host-vesper-bsp-bcm _test-host-metta-system _test-host-metta-gui _test-host-metta-synth _test-host-vesper-nucleus _test-host-metta-doom-tests

# === Lints ===

# Run embedded clippy checks (all feature combos) and the host-test linting
[group("lint")]
clippy: _clippy-artifacts (_cross-clippy boards '') (_cross-clippy 'rpi5' '') (_cross-clippy boards 'noserial') (_cross-clippy boards 'qemu') (_cross-clippy boards 'noserial,qemu') (_cross-clippy boards 'jtag') (_cross-clippy boards 'noserial,jtag') (build boards 'qemu,debug_kernel') (_cross-clippy boards 'debug_kernel') (_cross-clippy boards 'qemu,debug_kernel') (_cross-clippy boards 'qemu,fp_trap_test') (_cross-clippy boards 'mmu') (_clippy-fp boards '') (_clippy-fp boards 'qemu') _clippy-wood _clippy-host

# Run shortened clippy (default features for the board set and for the Raspberry Pi 5 alone) and the host-test linting
_clippy-pre-push: _clippy-artifacts (_cross-clippy boards '') (_cross-clippy 'rpi5' '') _clippy-host

# Lint every repo's host tests and host tools
_clippy-host: _clippy-host-vesper-build _clippy-host-vesper-rig _clippy-host-vesper-driver-rig _clippy-host-vesper-privileged-rig _clippy-host-vesper-interfaces _clippy-host-vesper-drivers _clippy-host-vesper-bsp-bcm _clippy-host-metta-system _clippy-host-metta-gui _clippy-host-metta-synth _clippy-host-vesper-nucleus _clippy-host-metta-doom-tests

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
