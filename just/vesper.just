# vesper (doc/split-repos.md): the assembly repo, Vesper's image, its runs in QEMU and on the
# boards, and the SD card

# Sort components alphabetically!
# EL0 driver and program components Vesper's image has (see images/vesper.compdl,
# images/kickstart.compdl and the lists they include)
driver_components := 'compositor cprman-bcm2835 dma-bcm2835 fb-impl gpio-bcm2835 mailbox-impl panel-ili9341 pcie-brcmstb power-impl root-dispatcher sdhci shell spi-bcm2835 uart-pl011 usb-core usb-hcd-dwc2 usb-hcd-xhci usb-hid'

# Boot images and ELFs of the configurations the run, debug and SD-card recipes use
kernel_qemu_bin    := images_dir / 'kernel-' + boards_qemu + '.bin'
kernel_bin         := images_dir / 'kernel-' + boards_hw + '.bin'
kernel_elf         := hw_artifacts / image_profile / 'kickstart'

volume         := env('VOLUME', '/Volumes/BOOT')

openocd_bin     := env('OPENOCD', '/usr/local/opt/openocd/4d6519593-rtt/bin/openocd')

# === Build ===

# Build the EL0 driver components Vesper's image bundles (with semihosting output under 'qemu')
_build-drivers board=boards features='' image_features=features:
    "{{ just_executable() }}" _alruna-build '{{ driver_components }}' '{{ board }}' user '{{ if features =~ "qemu" { "qemu" } else { "" } }}' '{{ image_features }}'

# Build Vesper's image for a board set into target/images/kernel-<config>.bin, and the card's
# archive into target/images/kernel-<config>.archive, which `just sdimage` puts on the card as
# boot.archive (features: the build variants, '' for hw, 'qemu' for emulation, also
# 'debug_kernel' and 'test_image').
# `alruna build-image` builds every repo the image is made of, cuts each into its package and
# builds the image from the packages, then again from its record, vesper-output.lock
# (doc/split.md, decisions 20 and 22)
[group("build")]
build board=boards features='' config=(board + (if features == '' { '' } else { '-' + replace(features, ',', '+') }) + profile_suffix): _alruna
    {{ alruna }} build-image --boards '{{ board }}' --variants '{{ features }}' --cargo-profile {{ cargo_profile }} --rustflags '{{ extra_rustflags }}{{ stacktrace_rustflags }}'
    @mkdir -p "{{ images_dir }}"
    {{ objcopy }} --strip-all -O binary "{{ target_root / config / target / image_profile / 'kickstart' }}" "{{ images_dir / 'kernel-' + config + '.bin' }}"
    cp "{{ target_root / config / 'boot.archive' }}" "{{ images_dir / 'kernel-' + config + '.archive' }}"
    @# TODO: print final binary size!
    @echo "{{ok_label}} kernel built for {{ board }}{{ if features != '' { ' [' + features + ']' } else { '' } }}: {{ images_dir / 'kernel-' + config + '.bin' }}"

alias b := build

# Delete the packages of the package store (target/package-store) that no build's record
# (target/<config>/vesper-output.lock) names; `just build` says when the store passes 500 MiB
[group("build")]
prune-store: _alruna
    {{ alruna }} prune-store

# === QEMU runners ===

# QEMU's SD card with the image's boot.archive (`_qemu-card`)
qemu_card := '-drive if=sd,format=raw,file=target/shell-card.img'

# Make target/shell-card.img, the card QEMU boots Vesper's image with: the boot.archive of the image built last for QEMU, which the component loader loads, a file and a nested one
_qemu-card:
    @rm -rf target/shell-card
    @mkdir -p target/shell-card/docs
    @cp "{{ without_extension(kernel_qemu_bin) }}.archive" target/shell-card/boot.archive
    @printf 'vesper shell hello\n' > target/shell-card/hello.txt
    @printf 'nested line\n' > target/shell-card/docs/nested.txt
    cargo run --quiet --release -p makesd -- --config images/shell-card.makesd.config --root target/shell-card --output target

# Build and run kernel in QEMU
[group("emu")]
qemu: (build boards 'qemu') _qemu-card
    @echo "🚜 Run QEMU {{ qemu_base_opts }} with {{ kernel_qemu_bin }}"
    @echo "🚜 .. on {{ qemu_dtb }}"
    @rm -f qemu.log
    {{ qemu }} {{ qemu_base_opts }} {{ qemu_card }} -dtb "{{ qemu_dtb }}" -kernel "{{ kernel_qemu_bin }}"

# Build and run kernel in QEMU with GDB port
[group("emu")]
qemu-gdb: (build boards 'qemu') _qemu-card
    @echo "🚜 Run QEMU {{ qemu_base_opts }} {{ qemu_disasm_gdb }} with {{ kernel_qemu_bin }}"
    @echo "🚜 .. on {{ qemu_dtb }}"
    @rm -f qemu.log
    {{ qemu }} {{ qemu_base_opts }} {{ qemu_disasm_gdb }} {{ qemu_card }} -dtb "{{ qemu_dtb }}" -kernel "{{ kernel_qemu_bin }}"

# Build and boot in qemu via chainofcommand, which sends boot.archive after the kernel
[group("emu")]
boot-qemu: (build boards 'qemu') chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ kernel_qemu_bin }}" --archive "{{ without_extension(kernel_qemu_bin) }}.archive"

# === Zellij (QEMU in split terminal) ===

# Build and run kernel in QEMU with PL011 and the mini UART each in a pane
[group("emu")]
zellij: (build boards 'qemu') _qemu-card (_write-zellij-config kernel_qemu_bin qemu_card qemu_dtb)
    zellij --layout emulation/layout.zellij

alias z-qemu := zellij

# Like zellij, but QEMU waits for GDB on port 5555 and traces instructions
[group("emu")]
zellij-gdb: (build boards 'qemu') _qemu-card (_write-zellij-config (kernel_qemu_bin) (qemu_disasm_gdb + ' ' + qemu_card) qemu_dtb)
    zellij --layout emulation/layout.zellij

# Like zellij, with the same kernel on QEMU's raspi4b machine
[group("emu")]
zellij-rpi4: (build boards 'qemu') _qemu-card (_write-zellij-config kernel_qemu_bin qemu_card rpi4_dtb 'raspi4b')
    zellij --layout emulation/layout.zellij

# === GDB and disassembly ===

# Build and run kernel in GDB (connect to openocd or QEMU on port 5555)
[group("debug")]
gdb: build _write-gdb-config
    @pipx run gdbgui -g "{{ gdb }} -x '{{ gdb_connect }}' '{{ kernel_elf }}'"

# Build and disassemble kernel
[group("debug")]
hopper: build
    hopper --loader ELF --executable "{{ kernel_elf }}"

alias disasm := hopper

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

# === Hardware: SD card, serial boot, JTAG ===

# Build and write kernel and its boot.archive to SD Card
[group("hw")]
device: build
    cp "{{ kernel_bin }}" "{{ volume }}/kernel8.img"
    cp "{{ without_extension(kernel_bin) }}.archive" "{{ volume }}/boot.archive"
    @echo "{{copy_label}} copied kernel to {{ volume }}/kernel8.img and its archive to {{ volume }}/boot.archive"

# Build and write kernel and its boot.archive to SD Card, then eject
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

# Build chainboot for the hardware and make target/images/cb-<config>-sdcard.img with it as kernel8.img (see `sdimage`): the card then loads kernels over the serial line from chainofcommand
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

# Make target/images/<config>-sdcard.img (<test>-<config>-sdcard.img for a test kernel), the card for the Raspberry Pi 3, 4 and 5 (tools/makesd): pull the firmware when tools/makesd/boot lacks it, put `image` from target/images on the card as kernel8.img (the hardware image built last when not given, e.g. `just sdimage board-test-rpi3+rpi4+rpi5.bin`), then build the card image. Write it with Balena Etcher or Raspberry Pi Imager
[group("hw")]
sdimage image='': _firmware
    #!/usr/bin/env bash
    set -euo pipefail
    makesd="{{ justfile_directory() / 'tools/makesd' }}"
    image="{{ image }}"
    if [ -z "$image" ]; then
        # The newest hardware boot image: no chainboot, no nucleus tests, no QEMU builds.
        image=$(ls -t "{{ images_dir }}" | grep '\.bin$' | grep -v -e '^chainboot-' -e '^test-' -e '-qemu' | head -n 1 || true)
        if [ -z "$image" ]; then
            echo "No hardware boot image in {{ images_dir }}: build one first (e.g. just build)" >&2
            exit 1
        fi
    fi
    "{{ just_executable() }}" -f "$makesd/Justfile" pull-bootable "$image"
    echo "{{ copy_label }} $image is kernel8.img"
    "{{ just_executable() }}" -f "$makesd/Justfile" sdimage
    name="${image%.bin}"
    case "$name" in
        kernel-*) name="${name#kernel-}" ;;
        chainboot-*) name="cb-${name#chainboot-}" ;;
    esac
    card="{{ images_dir }}/$name-sdcard.img"
    mv -f "{{ images_dir }}/_sdcard.img" "$card"
    echo "{{ ok_label }} card image: $card"

# Build and boot via chainofcommand, which sends boot.archive after the kernel
[group("hw")]
boot: build chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --rate-reset false --kernel "{{ kernel_bin }}" --archive "{{ without_extension(kernel_bin) }}.archive"

# Start openocd connected via JTAG
[group("hw")]
openocd board='rpi4':
    {{ openocd_bin }} -f interface/jlink.cfg -f ../ocd/{{ board }}_target.cfg

alias ocd := openocd

# === Testing ===

# Boot the production image (rpi3, QEMU) with a 64 MiB card makesd builds (images/shell-card.makesd.config: a FAT32 partition holding boot.archive, a file and a nested one), from which the component loader loads the shell and the other components, and type commands at the shell on the serial console (the kernel's semihosting output goes to its own file), from a slow feeder so the UART's FIFO never overflows: the commands must answer, `ls` and `cat` must list and print the card's files, and `end` must shut QEMU down with a success status. The feeder starts once the shell's banner is on the console (at most two minutes), since a line typed before it is lost
_test-shell: (build boards 'qemu') _qemu-card
    @rm -f qemu.log target/shell-test.log target/shell-semihosting.log
    (waited=0; until grep -q "Vesper shell, type 'help'" target/shell-test.log 2>/dev/null || [ $waited -ge 240 ]; do sleep 0.5; waited=$((waited + 1)); done; sleep 1; printf 'help\n'; sleep 2; printf 'led on\n'; sleep 2; printf 'led off\n'; sleep 2; printf 'feats\n'; sleep 2; printf 'ls\n'; sleep 2; printf 'cat hello.txt\n'; sleep 2; printf 'cat DOCS/nested.txt\n'; sleep 2; printf 'cat missing.txt\n'; sleep 2; printf 'end\n'; sleep 3) | {{ qemu }} -M raspi3b -display none -monitor none {{ qemu_usb }} -chardev stdio,id=uart,signal=off -serial chardev:uart -chardev file,id=semihosting,path=target/shell-semihosting.log -semihosting-config enable=on,userspace=on,chardev=semihosting {{ qemu_card }} -dtb "{{ rpi3_dtb }}" -kernel "{{ kernel_qemu_bin }}" > target/shell-test.log
    @grep -q "boot.archive: [0-9]* bytes read from the card" target/shell-semihosting.log || { echo "shell-test: the component loader read no boot.archive"; exit 1; }
    @grep -q "Supported console commands" target/shell-test.log || { echo "shell-test: help printed nothing"; exit 1; }
    @grep -q "Unknown command feats, try 'help'" target/shell-test.log || { echo "shell-test: an unknown command was not reported"; exit 1; }
    @if grep -q "led on failed\|led off failed" target/shell-test.log; then echo "shell-test: the LED command failed"; exit 1; fi
    @grep -q "compositor: frame 1 drew the background: true" target/shell-semihosting.log || { echo "shell-test: the compositor drew no background"; exit 1; }
    @grep -q "log-server: [0-9]* clients, semihosting output" target/shell-semihosting.log || { echo "shell-test: the log server did not start"; exit 1; }
    @grep -q "hello.txt 19 bytes" target/shell-test.log && grep -q "^docs/" target/shell-test.log || { echo "shell-test: ls did not list the card's root"; exit 1; }
    @grep -q "^vesper shell hello" target/shell-test.log && grep -q "^nested line" target/shell-test.log || { echo "shell-test: cat did not print the card's files"; exit 1; }
    @grep -q "cat missing.txt: no such file or directory" target/shell-test.log || { echo "shell-test: cat of a missing file was not reported"; exit 1; }
    @grep -q "Bye" target/shell-test.log || { echo "shell-test: end did not say goodbye"; exit 1; }
    @echo "{{ ok_label }} shell answered help, the LED commands, an unknown command, ls, cat and end; $(grep -a -o 'boot.archive: [0-9]* instances started' target/shell-semihosting.log)"
