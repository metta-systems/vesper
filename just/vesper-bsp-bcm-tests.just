# vesper-bsp-bcm-tests (doc/split-repos.md): the whole-image tests of the Raspberry Pi drivers and their programs

# Sort components alphabetically!
# vesper-bsp-bcm-tests' EL0 programs (in `user_components`)
vesper_bsp_bcm_tests_components := 'audio-test-client mailbox-test-client pci-probe spi-test-probe'

# === E2E test kernels (Kickstart images with test programs) ===

# Build the mailbox-test e2e kernel (the mailbox component and a client wired through the firmware node)
_build-mailbox-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'mailbox-test' board)

# Build the sd-test e2e kernel (the SDHOST component and a program reading and writing the card through block_v1)
_build-sd-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'sd-test' board)

# Build the spi-test e2e kernel (the spi component on SPI0 and a probe driver for the panel node on it)
_build-spi-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'spi-test' board)

# Build display-test's programs: its display_v1 probe and the log server, for the image configuration `board` + `image_features`; only display-test bundles the probe, so it is not in `user_components`
_build-display-probe board=boards features='qemu' image_features=features: (_alruna-build 'display-test-probe log-server' board 'user' features image_features)

# Build the display-test e2e kernel (the PL011, the log server, the mailbox and fb components, and a probe program calling fb through display_v1)
_build-display-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-display-probe board 'qemu' test_kernel_features) (_build-test-kernel 'display-test' board)

# Build the board-test e2e kernel (the PL011, the log server, the mailbox, the SDHCI and the PCIe components), for `just _test-board`
_build-board-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-log-probe board 'qemu' test_kernel_features) (_build-test-kernel 'board-test' board)

# Build the audio-test e2e kernel (the clock manager component, the DMA controller component, the PWM audio driver, the gpio component and the PL011 driver)
_build-audio-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'audio-test' board)

# === Hardware test images (booted on a Raspberry Pi via chainofcommand) ===

# Build audio-test for the Raspberry Pi 3 hardware (no QEMU, no semihosting): the test client streams a tone through audio_v1 to the audio driver's DMA ring, which traces each stream on the UART
_build-audio-test-hw board=boards: (_build-components board '' 'test_image') (_build-test-kernel 'audio-test' board 'test_image')

# Build audio-test for the Raspberry Pi 3 and boot it via chainofcommand: with `dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4` in config.txt, the test client plays a 440 Hz tone through audio_v1 on the left side of the headphone jack for 3 s, the right for 3 s, both for 3 s, then both for a minute, 0.7 s apart; the audio driver traces on the UART, at each close, the measured sample rate, the underruns, late periods, the PWM's STA flags and the DMA errors
_boot-audio-test: _build-audio-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'audio-test-' + boards_hw_test + '.bin' }}"

# Build board-test for the boards (no QEMU, no semihosting): the SD card controller logs its bring-up and what block 0 holds, and the PCIe root complex its link, the functions behind it and an MSI self-test, on the UART through the log server
_build-board-test-hw board=boards features='' image=trim_start_match(features + ',test_image', ','): (_build-components board '' image) (_build-log-probe board '' image) (_build-test-kernel 'board-test' board image)

# Build board-test and boot it via chainofcommand on a Raspberry Pi 4 or 5 (e.g. `just chainboot_serial=/dev/ttyUSB0 boot-board-test`), or put it on a card image as kernel8.img (`just sdimage board-test-<boards>-test_image.bin`); `just boot-board-test debug_kernel` builds a debug kernel, where a component's panic message shows on the UART too (`board-test-<boards>-debug_kernel+test_image.bin` for `sdimage`): the UART (GPIO 14 and 15 on the Raspberry Pi 4, the debug connector on the Raspberry Pi 5) shows `sdhci:` lines with the controller's base clock, ADMA2 or the data port, the card's size and what block 0 holds (nothing is written to the card), and `pcie:` lines with the link's speed and width, each function behind the root complex with its BARs, and whether a software-raised MSI arrived; on the Raspberry Pi 4 `xhci:` lines with the VL805's firmware load, its bring-up, a No Op command completing on its MSI and the USB 2 ports a device is on, reset
[group("hw")]
boot-board-test features='' image=trim_start_match(features + ',test_image', ','): (_build-board-test-hw boards features) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'board-test-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# Build display-test for the boards (no QEMU, no semihosting): the mailbox and fb components and the display_v1 probe, its lines on the UART through the log server
_build-display-test-hw board=boards features='' image=trim_start_match(features + ',test_image', ','): (_build-components board '' image) (_build-display-probe board '' image) (_build-test-kernel 'display-test' board image)

# Build display-test and boot it via chainofcommand on a Raspberry Pi with an HDMI display attached; `just boot-display-test debug_kernel` builds a debug kernel. The UART shows `display-probe:` lines: the display's size in millimetres and every mode its EDID names (the fb component configures mode 0 at start), then the checks; a display with no usable EDID shows the one fallback mode, 1024x768, at 0x0 mm
[group("hw")]
boot-display-test features='' image=trim_start_match(features + ',test_image', ','): (_build-display-test-hw boards features) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'display-test-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# === Testing ===

_test-vesper-bsp-bcm-tests: _test-mailbox _test-mailbox-rpi4 _test-display _test-sd _test-spi _test-board _test-audio _test-dma

# Boot mailbox-test: Kickstart loads the mailbox component (through the kernel-owned page on the Raspberry Pi 3) and a client on the firmware power node that calls it
_test-mailbox: (_run-test-kernel 'mailbox-test' '_build-mailbox-test')

# Boot mailbox-test on the Raspberry Pi 4 machine: the mailbox page is an ordinary device page there
_test-mailbox-rpi4: (_run-test-kernel 'mailbox-test' '_build-mailbox-test' 'rpi4')

# Boot display-test: the fb component reads the display's EDID (QEMU gives none: its one fallback mode), configures its first mode at start and serves display_v1 as a scanout output to a probe that checks its description, modes and refusals
_test-display: (_run-test-kernel 'display-test' '_build-display-test')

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
