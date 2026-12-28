# metta-doom-tests (doc/split-repos.md): Wood's whole-image test and its driver, and the recipes for
# Wood itself, which builds in its own checkout of metta-doom (sources.compdl)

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

# === E2E test kernels (Kickstart images with test programs) ===

# Build Wood, the Room Doom engine's Vesper program, the MIDI synthesiser component that plays
# its music, with the trimmed SoundFont it bundles, and the log server that writes their lines to
# the UART, for the image configuration `board` + `image_features`; only wood-test bundles them,
# so they are not in `user_components`. Wood builds in its own checkout (sources.compdl), brought
# to its ref first
_build-wood board=boards features='qemu' image_features=features: _wood-soundfont (_alruna-build 'midi-synth log-server wood-test-driver' board 'user' features image_features) (_alruna-build 'wood' board 'user' features image_features 'metta-doom')

# Build the wood-test e2e kernel: compositor-test's components plus Wood, the Room Doom engine in a window of its own
_build-wood-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-wood board 'qemu' test_kernel_features) (_build-test-kernel 'wood-test' board)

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

# === Hardware test images (booted on a Raspberry Pi via chainofcommand) ===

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

# === QEMU runners ===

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

# === Testing ===

# Wood's host tests
_test-host-metta-doom-tests: _test-wad-music

_test-metta-doom-tests: _test-host-metta-doom-tests

# Run wad-music's tests (in Wood's checkout, brought to its ref first)
_test-wad-music: _alruna
    CARGO_TARGET_DIR="{{ target_root }}" {{ alruna }} run --source metta-doom -- cargo test -p wad-music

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

# === Lints ===

# Wood's host lints
_clippy-host-metta-doom-tests: _clippy-wad-music

# Lint wad-music, Wood's song export (in Wood's checkout)
_clippy-wad-music: _alruna
    CARGO_TARGET_DIR="{{ target_root }}" RUSTFLAGS="{{ fixed_rustflags }}" {{ alruna }} run --source metta-doom -- \
    cargo clippy -p wad-music --all-targets -- --deny warnings --allow deprecated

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
