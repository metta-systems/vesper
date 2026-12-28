# metta-gui-tests (doc/split-repos.md): the whole-image tests of the compositor and their programs

# Sort components alphabetically!
# metta-gui-tests' EL0 programs (in `user_components`)
metta_gui_tests_components := 'draw-demo window-events'

# === E2E test kernels (Kickstart images with test programs) ===

# Build layout-test's program: the display_layout_v1 client, for the image configuration `board` + `image_features`; only layout-test bundles it, so it is not in `user_components`
_build-layout-programs board=boards features='qemu' image_features=features: (_alruna-build 'layout-client' board 'user' features image_features)

# Build the layout-test e2e kernel (the compositor on the framebuffer, and the layout client as an arranger and as a reader)
_build-layout-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-layout-programs board 'qemu' test_kernel_features) (_build-test-kernel 'layout-test' board)

# Build the compositor-test e2e kernel (the DWC2 component, the PL011 driver, the USB core, the HID component and the compositor)
_build-compositor-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'compositor-test' board)

# Build the window-events-test e2e kernel: compositor-test's components plus window-events, a client checking the events of its two windows
_build-window-events-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'window-events-test' board)

# === Hardware test images (booted on a Raspberry Pi via chainofcommand) ===

# Build compositor-test for the Raspberry Pi 3 hardware (no QEMU, no semihosting): the compositor traces the routed input on the UART
_build-compositor-test-hw board=boards: (_build-components board '' 'test_image') (_build-test-kernel 'compositor-test' board 'test_image')

# Build compositor-test for the Raspberry Pi 3 and boot it via chainofcommand: plug in a mouse and a keyboard, the compositor traces the routed input on the UART
_boot-compositor-test: _build-compositor-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'compositor-test-' + boards_hw_test + '.bin' }}"

# === Testing ===

_test-metta-gui-tests: _test-layout _test-compositor

# Boot layout-test: the compositor's display_layout_v1, read by a client and turned and moved by one with layout #true; the framebuffer turns in software
_test-layout: (_run-test-kernel 'layout-test' '_build-layout-test')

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
