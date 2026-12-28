# metta-synth-tests (doc/split-repos.md): the whole-image tests of the MIDI synthesiser

# `bytes:looping:hash` of the song `_test-midi` plays (the test song, Bach's Prelude in C,
# looping, at volume 64), as `wood_music_hashes` (`start_hash_of_the_midi_test_song` in midi-synth tests/session.rs)
midi_test_hash      := '4676:true:0x9d66dc5df8b1a3f9'
# The same on the f64 engine (`_test-midi-fp`, `start_hash_of_the_midi_test_song_on_the_f64_engine`)
midi_test_fp_hash   := '4676:true:0xeb6a065c743feb07'

# === E2E test kernels (Kickstart images with test programs) ===

# Build midi-test's programs: the player, the MIDI synthesiser and the log server, with the trimmed SoundFont and the song they bundle, for the image configuration `board` + `image_features`; only midi-test bundles the player, so it is not in `user_components`
_build-midi-player board=boards features='qemu' image_features=features: (_alruna-build 'midi-player midi-synth log-server' board 'user' features image_features)

# Build the midi-test e2e kernel: the MIDI synthesiser, a player program with the test song (Bach's Prelude in C, with the bank trimmed to it, both in userspace/midi-synth/fixtures), audio-test's drivers, the mailbox, the PL011 and the log server; no Wood, compositor or USB
_build-midi-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-midi-player board 'qemu' test_kernel_features) (_build-test-kernel 'midi-test' board)

# Build midi-test with `midi-synth-fp` in place of the integer synthesiser (its `fp-mode`
# feature): target/images/midi-test-fp-mode-<config>.bin
_build-midi-fp-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-midi-player board 'qemu' test_kernel_features) (_build-midi-synth-fp board 'qemu' test_kernel_features) (_build-test-kernel 'midi-test' board test_kernel_features 'fp-mode')

# === Hardware test images (booted on a Raspberry Pi via chainofcommand) ===

# Build midi-test for the Raspberry Pi 3 hardware (no QEMU, no semihosting): the player plays the test song (Bach's Prelude in C) through the MIDI synthesiser and the PWM audio driver on the headphone jack, looping, for good, and the log server writes the player's, the synthesiser's and the audio driver's lines on the UART
_build-midi-test-hw board=boards: (_build-components board '' 'test_image') (_build-midi-player board '' 'test_image') (_build-test-kernel 'midi-test' board 'test_image')

# Build midi-test for the Raspberry Pi 3 and boot it via chainofcommand (e.g. `just chainboot_serial=/dev/ttyUSB0 chainboot_load_baud=1500000 _boot-midi-test`): with headphones in the jack and `dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4` in config.txt, the player plays Doom's E1M1 music, looping, at volume 64, and nothing else runs. The UART shows the song's timing and first notes, the ARM and core clocks, and every 256 periods (about 3 s) the music summary (`service` min/avg/max against the period, packets, periods with sound, playing, the longest refill, underruns), the level (peak and RMS), the synthesiser's peak voice count and the song position
_boot-midi-test: _build-midi-test-hw chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'midi-test-' + boards_hw_test + '.bin' }}"

# === Testing ===

# Boot midi-test on raspi3b with the audio test tree (targets/audio-test.dtb, the PWM node enabled): the player sends the test song (Bach's Prelude in C) to the MIDI synthesiser (looping, volume 64), pulls 512 periods with `service` and streams them through audio_v1, where the audio driver plays each into its capture buffer by DMA copies, checks it against the ring and counts the audible ones; then it closes and reports. The song must load and play, its first periods must hash as on the host (`midi_test_hash`), nearly every period must be audible, with 0 underruns, and the log server must write the player's summary. The console goes to target/midi-test.log
_test-midi board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-midi-test board) (_run-midi (images_dir / 'midi-test-' + config + '.bin') midi_test_hash 'midi-test')

# _test-midi with the f64 engine: midi-test bundling `midi-synth-fp` (AUDIO-20), an FP
# component that starts on the f64 engine; its first periods must hash as on the host
# (`midi_test_fp_hash`)
_test-midi-fp board=boards features=test_kernel_features config=(board + '-' + replace(features, ',', '+') + profile_suffix): (_build-midi-fp-test board) (_run-midi (images_dir / 'midi-test-fp-mode-' + config + '.bin') midi_test_fp_hash 'midi-test-fp' 'fp')

# Boot a midi-test `image` and check its run (see _test-midi): the start hash must be `hash`; the
# console goes to target/`log_stem`.log; `fp` set: the synthesiser must
# say it runs the f64 engine
_run-midi image hash log_stem fp='':
    #!/usr/bin/env bash
    set -uo pipefail
    log="{{ target_root }}/{{ log_stem }}.log"
    rm -f "$log"
    # GNU timeout (`gtimeout` from Homebrew coreutils on macOS); without one the run is unbounded.
    limit=$(command -v timeout || command -v gtimeout || true)
    ${limit:+$limit 600} {{ qemu }} -M raspi3b -display none -monitor none \
      -chardev stdio,mux=on,id=char0,signal=off -serial chardev:char0 -semihosting-config enable=on,userspace=on,chardev=char0 \
      -dtb "{{ audio_test_dtb }}" -kernel "{{ image }}" < /dev/null > "$log"
    status=$?
    grep -a "midi-test: \|midi-player: \|midi-synth: \|audio: open for\|audio: closed\|audio: capture checked" "$log" | grep -v "midi-test: .* on " | tail -40
    [ "$status" -eq 0 ] || { echo "midi-test: failed with status $status; see $log"; exit 1; }
    expect() { grep -a -q "$1" "$log" || { echo "midi-test: $2; see $log"; exit 1; }; }
    expect "midi-synth: ready" "the MIDI synthesiser did not start"
    expect "midi-synth: open at 100000000/2268 (44091.710) Hz" "the player did not open the synthesiser at the audio driver's rate"
    if [ -n "{{ fp }}" ]; then expect "midi-synth: f64 engine (midi-synth-fp)" "the synthesiser is not midi-synth-fp"; fi
    expect "midi-player: song: 4676 bytes, division 384 ticks per quarter, tempo 1000000 us per quarter (60 bpm)" "the player did not read its song"
    expect "midi-player: song: first notes: ch" "the player did not log the first notes"
    expect "midi-synth: a song of 4676 bytes plays" "the synthesiser did not take the song"
    expect "midi-player: the synthesiser handled [1-9][0-9]* song packets; playing true at volume 64" "the synthesiser does not play the song"
    expect "audio: open for client 0: a ramp up, then its packets" "the audio driver did not start the stream"
    expect "midi-player: music: summary of 256 periods: service min/avg/max" "no music summary"
    expect "midi-player: music: level peak [1-9][0-9]* rms [1-9][0-9]* of 32767; voices peak [1-9][0-9]* of 32" "no level and voices line"
    expect "midi-player: position: pass 0, tick [1-9][0-9]* of 53760" "no position line"
    # The song's first periods hash as the host test computes them
    # (`start_hash_of_the_midi_test_song` in userspace/midi-synth/tests/session.rs, and
    # `..._on_the_f64_engine` for the f64 engine).
    midi_hash="{{ hash }}"
    bytes=${midi_hash%%:*}
    rest=${midi_hash#*:}; looping=${rest%%:*}; hash=${rest#*:}
    line=$(grep -a -o "midi-synth: song of $bytes bytes (looping $looping, volume 64): first 64 periods hash 0x[0-9a-f]*, [0-9]* audible" "$log" | head -1)
    [ -n "$line" ] || { echo "midi-test: no start hash for the song"; exit 1; }
    [ "$(echo "$line" | grep -o '0x[0-9a-f]*')" = "$hash" ] || { echo "midi-test: the song rendered differently from the host: $line"; exit 1; }
    # Nearly every period has sound, every one reached the capture, none late.
    closed=$(grep -a -o "midi-player: closed after [0-9]* periods, [0-9]* with sound, [0-9]* underruns" "$log" | tail -1)
    [ -n "$closed" ] || { echo "midi-test: the player did not close"; exit 1; }
    periods=$(echo "$closed" | cut -d' ' -f4); sounding=$(echo "$closed" | cut -d' ' -f6); underruns=$(echo "$closed" | cut -d' ' -f9)
    [ $(( sounding * 10 )) -ge $(( periods * 9 )) ] || { echo "midi-test: too few periods with sound: $closed"; exit 1; }
    [ "$underruns" -eq 0 ] || { echo "midi-test: underruns: $closed"; exit 1; }
    expect "audio: closed after [0-9]* periods: [0-9]* client frames, 0 underruns" "the audio driver counted underruns"
    capture=$(grep -a -o "audio: capture checked: 1 ramp up, [0-9]* stream periods with [0-9]* client frames as filled, [0-9]* audible" "$log" | tail -1)
    [ -n "$capture" ] || { echo "midi-test: the capture was not checked"; exit 1; }
    stream=$(echo "$capture" | cut -d' ' -f7); audible=$(echo "$capture" | cut -d' ' -f16)
    [ $(( audible * 10 )) -ge $(( stream * 9 )) ] || { echo "midi-test: too few audible stream periods: $capture"; exit 1; }
    # The log server wrote every client's lines, each with its prefix.
    prefix='^\[ *[0-9]*\.[0-9]\{6\}\] I '
    for expected in "log-server: 6 clients, semihosting output" "midi-synth: ready" "midi-player: music: summary of 256 periods" "audio: open for client 0"; do
      grep -a -q "${prefix}\(([0-9]* dropped) \)\?${expected}" "$log" || { echo "midi-test: the log server wrote no line \"$expected\"; see $log"; exit 1; }
    done
    echo "{{ ok_label }} the player played the test song through the MIDI synthesiser and the audio driver: its first periods as on the host ($hash), $sounding of $periods periods with sound, $audible of $stream captured stream periods audible, 0 underruns; the log server wrote the lines"
