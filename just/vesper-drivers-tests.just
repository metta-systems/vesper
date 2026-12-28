# vesper-drivers-tests (doc/split-repos.md): the whole-image tests of the generic drivers and their programs

# Sort components alphabetically!
# vesper-drivers-tests' EL0 programs (in `user_components`)
vesper_drivers_tests_components := 'input-trace sd-test-client uart-test-writer usb-test-client'

# === E2E test kernels (Kickstart images with test programs) ===

# Build the uart-test e2e kernel (the PL011 driver's front looping two console clients' lines back)
_build-uart-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'uart-test' board)

# Build the usb-test e2e kernel (the DWC2 host controller component, loaded by Kickstart)
_build-usb-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'usb-test' board)

# Build the usb-core-test e2e kernel (the DWC2 component, the PL011 driver and the USB core, loaded by Kickstart)
_build-usb-core-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'usb-core-test' board)

# Build the usb-hid-test e2e kernel (the DWC2 component, the PL011 driver, the USB core, the HID component and the input-trace program)
_build-usb-hid-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'usb-hid-test' board)

# Build the sdhci-test e2e kernel (the SDHCI component and the same program, wired to the Arasan controller)
_build-sdhci-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'sdhci-test' board)

# === Hardware test images (booted on a Raspberry Pi via chainofcommand) ===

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

# Build panel-test's programs: its display_v1 probe and the log server, for the image configuration `board` + `image_features`; only panel-test bundles the probe, so it is not in `user_components`
_build-panel-probe board=boards features='' image_features=features: (_alruna-build 'panel-test-probe log-server' board 'user' features image_features)

# Build panel-test for the boards (no QEMU, no semihosting): only the SPI panel's chain, the spi component, the ILI9341 panel driver with what they need and a probe drawing through its display_v1, their lines on the UART through the log server
_build-panel-test-hw board=boards features='' image=trim_start_match(features + ',test_image', ','): (_build-components board '' image) (_build-panel-probe board '' image) (_build-test-kernel 'panel-test' board image)

# Build panel-test and boot it via chainofcommand on a Raspberry Pi 4 with the MSP2202 panel on SPI0 (the `[pi4]` `mipi-dbi-spi` lines of tools/makesd/boot/config.txt, on the card through `just cb-sdimage`); `just boot-panel-test debug_kernel` builds a debug kernel. The UART shows `spi:` lines (its chip selects and the core clock's fastest rate), `panel:` lines (its node, the initialization at 10 MHz, the clear and the backlight) and `panel-probe:` lines (display_v1's description, modes and refusals, then each drawing step's time); the panel shows eight colour bars, a white square moving across black, the bars turned a quarter, and the bars upright again
[group("hw")]
boot-panel-test features='' image=trim_start_match(features + ',test_image', ','): (_build-panel-test-hw boards features) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'panel-test-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# === Testing ===

_test-vesper-drivers-tests: _test-uart _test-uart-rpi4 _test-usb _test-usb-core _test-usb-hid _test-sdhci _test-sdhci-rpi4

# Boot uart-test: two console_v1 clients turn the PL011's loopback on and each gets every line of both back, in order
_test-uart: (_run-test-kernel 'uart-test' '_build-uart-test')

# Boot uart-test on the Raspberry Pi 4 machine: the same exchange through the GICv2 component
_test-uart-rpi4: (_run-test-kernel 'uart-test' '_build-uart-test' 'rpi4')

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
