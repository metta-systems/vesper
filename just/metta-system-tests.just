# metta-system-tests (doc/split-repos.md): the whole-image tests of the system components and their programs

# metta-system-tests' EL0 programs (in `user_components`)
metta_system_tests_components := 'fs-test-client'

# === E2E test kernels (Kickstart images with test programs) ===

# Build the fs-test e2e kernel (the SDHCI component, the FAT32 filesystem server reading its card and a program finding, reading and listing files through fs_v1)
_build-fs-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'fs-test' board)

# Build log-test's programs: the probe and the log server, for the image configuration `board` + `image_features`; only log-test bundles the probe, so it is not in `user_components`
_build-log-probe board=boards features='qemu' image_features=features: (_alruna-build 'log-probe log-server' board 'user' features image_features)

# Build the log-test e2e kernel: the PL011 driver, the log server and a probe whose Threads overflow a stack and panic
_build-log-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-log-probe board 'qemu' test_kernel_features) (_build-test-kernel 'log-test' board)

# === Testing ===

_test-metta-system-tests: _test-fs _test-log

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
