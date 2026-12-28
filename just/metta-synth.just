# metta-synth (doc/split-repos.md): the music synthesiser, the MIDI synthesiser component and its tools

# The MIDI synthesiser's test song and the bank trimmed to it (`_midi-test-soundfont`)
midi_test_fixtures  := justfile_directory() / 'userspace' / 'midi-synth' / 'fixtures'
midi_test_song      := midi_test_fixtures / 'wtk1-prelude1.mid'
midi_test_soundfont := midi_test_fixtures / 'wtk1-prelude1.sf2'
# GeneralUser GS v2.0.3, the bank the test bank is trimmed from: pinned to the commit of its
# repository that last changed it, checked by SHA-256, downloaded once into target/soundfonts
general_user_url    := 'https://raw.githubusercontent.com/mrbumpy409/GeneralUser-GS/97049183643d5fc5a9322a69c5b09efb667c6c3a/GeneralUser-GS.sf2'
general_user_sha256 := '9575028c7a1f589f5770fccc8cff2734566af40cd26ed836944e9a5152688cfe'
general_user_sf2    := target_root / 'soundfonts' / 'GeneralUser-GS.sf2'

# Build the MIDI synthesiser with the f64 engine, `midi-synth-fp` (AUDIO-20): a package of its
# own (midi-synth's component with vesper-synth-float), for the hard-float target, an FP component
# (its Cargo.toml says `hard-float`). The synthesiser crates build at opt-level 3 (the `user-fp`
# profile): the workspace's 's' keeps rustc's vectorizers off, and fat LTO optimises at the linked
# crate's level, so midi-synth-fp needs it too (`_synth-fp-vectorized` checks the result)
_build-midi-synth-fp board=boards features='qemu' image_features=features: (_alruna-build 'midi-synth-fp' board 'user-fp' features image_features)

# metta-synth's host tests
_test-host-metta-synth: _test-vesper-synth

_test-metta-synth: _test-host-metta-synth

# Run the music synthesiser's host tests: tables, zones, envelope, pitch, loops, controllers, sequencer timing, render-split independence, no floating point; and the MIDI synthesiser component's midi_synth_v1 session (packets, chunked songs, controls, refusals, the start hashes _test-wood and _test-midi check, the peak voice count, and with vesper-synth-float's f64 engine the engine packet, the f64 engine against the integer one on the test song and on single notes, the start hash _test-midi-fp checks); midi-test's player library (the song's timing and first notes, the position, the level meter); sf2-trim's check of the test bank; and the synthesiser on the shareware IWAD's music with the trimmed SC-55 bank (what it keeps, golden hashes, the start hashes _test-wood checks)
_test-vesper-synth: (_host-test 'vesper-synth' 'synth') (_host-test 'midi-synth' 'session') (_host-test 'midi-player' 'song') _wood-soundfont _alruna
    cargo test -p sf2-trim
    WAD_MUSIC="{{ wood_music }}" SC55_SOUNDFONT="{{ sc55_soundfont }}" RUSTFLAGS="{{ fixed_rustflags }}" {{ alruna }} run -- \
    cargo test -p vesper-synth --features=host-tests --test doom_music

# Time the synthesiser on the host in release mode: every shareware song for 60 s in 512-frame periods, ns per frame and per voice-frame (doc/agentic/audio-profiling.md)
_profile-synth: _wood-soundfont _alruna
    WAD_MUSIC="{{ wood_music }}" SC55_SOUNDFONT="{{ sc55_soundfont }}" RUSTFLAGS="{{ fixed_rustflags }}" {{ alruna }} run -- \
    cargo test --release -p vesper-synth --features=host-tests --test doom_music -- --ignored --nocapture --test-threads=1 profile_render

# metta-synth's host lints
_clippy-host-metta-synth: _clippy-vesper-synth

# Lint Wood's music synthesiser: the library, the MIDI synthesiser component and midi-test's player (with and without `qemu`) for the target, the f64 engine and midi-synth-fp for the hard-float target, their host tests and the bank-trimming tool (sf2-trim)
_clippy-vesper-synth: _alruna (_host-clippy 'vesper-synth' 'synth') (_host-clippy 'vesper-synth' 'doom_music') (_host-clippy 'midi-synth' 'session') (_host-clippy 'midi-player' 'song')
    {{ alruna }} run --boards '{{ boards }}' --profile lint --rustflags '--cfg test_image' -- \
    cargo clippy {{ target_json }} {{ rust_std }} -p vesper-synth -p midi-synth -p midi-synth-protocol -p midi-synth-server -p midi-synth-client -p midi-player \
      -- --deny warnings --allow deprecated
    {{ alruna }} run --boards '{{ boards }}' --profile lint --rustflags '--cfg qemu --cfg test_image' -- \
    cargo clippy {{ target_json }} {{ rust_std }} -p midi-synth -p midi-player \
      -- --deny warnings --allow deprecated
    VESPER_ARTIFACT_DIR="{{ qemu_artifacts }}" {{ alruna }} run --boards '{{ boards }}' --profile lint --rustflags '--cfg qemu' -- \
    cargo clippy -Zjson-target-spec --target='{{ justfile_directory() / 'targets' / fp_target + '.json' }}' {{ rust_std }} \
      -p vesper-synth-float -p midi-synth-fp \
      -- --deny warnings --allow deprecated
    RUSTFLAGS="{{ fixed_rustflags }}" cargo clippy -p sf2-trim --all-targets -- --deny warnings --allow deprecated

# Check that Wood's music synthesiser calls no soft-float routine in its target build (AUDIO-9: integer only): the vesper-synth library, and the linked MIDI synthesiser component, which must hold none of them; the core library is checked too, to show the pattern finds them
_synth-no-float: (_alruna-build 'midi-synth' boards 'user')
    #!/usr/bin/env bash
    set -euo pipefail
    # A dev build of its own: its core keeps the float code that shows the
    # pattern works (a release core with LTO references none).
    export CARGO_TARGET_DIR="{{ target_root / 'synth-no-float' }}"
    {{ alruna }} run --boards '{{ boards }}' --profile lint -- \
      cargo build {{ target_json }} {{ rust_std }} -p vesper-synth
    artifacts="$CARGO_TARGET_DIR/{{ target }}/debug"
    pattern='^__(add|sub|mul|div|neg|pow)[sdt]f[23]$|^__(fix|fixuns)[sdt]f[sdt]i$|^__float(un)?[sdt]i[sdt]f$|^__(extend|trunc)[sdt]f[sdt]f2$|^__(eq|ne|lt|le|gt|ge|un|cmp)[sdt]f2$|^__powi[sdt]f2$'
    calls() { rust-nm --undefined-only "$1" 2>/dev/null | awk '{print $2}' | grep -E "$pattern" | sort -u || true; }
    core=$(ls "$artifacts"/build/core/*/out/libcore-*.rlib | head -1)
    control=$(calls "$core" | wc -l)
    echo "core (control): $control soft-float routines referenced"
    if [ "$control" -eq 0 ]; then echo "the control found none: the check is not working"; exit 1; fi
    found=$(calls "$artifacts/libvesper_synth.rlib")
    if [ -n "$found" ]; then echo "vesper-synth calls soft-float routines:"; echo "$found"; exit 1; fi
    echo "vesper-synth: no soft-float calls"
    # The linked component: LTO keeps a soft-float routine only if something calls it.
    component="{{ target_root / boards + profile_suffix / target / image_profile / 'midi-synth' }}"
    linked=$(rust-nm "$component" | awk '{print $NF}' | grep -E "$pattern" | sort -u || true)
    if [ -n "$linked" ]; then echo "the midi-synth component links soft-float routines:"; echo "$linked"; exit 1; fi
    echo "midi-synth component: no soft-float routines linked"

# Check that the f64 engine's mixing loop is vectorized in the linked midi-synth-fp
# (AUDIO-20): `vesper_synth_float::mix_run` must hold two-lane f64 multiplies and adds
# (`fmul`/`fadd` on `.2d`). Fails as well when the function is not found, so it cannot pass on
# nothing
_synth-fp-vectorized: (_build-midi-synth-fp boards 'qemu')
    #!/usr/bin/env bash
    set -euo pipefail
    binary="{{ target_root / boards + '-qemu' + profile_suffix / fp_target / image_profile / 'midi-synth-fp' }}"
    listing=$(rust-objdump -d --demangle "$binary" | awk '/vesper_synth_float::mix_run>:/{found=1;next} found&&/^$/{found=0} found')
    total=$(echo "$listing" | grep -c '^ ' || true)
    [ "$total" -gt 0 ] || { echo "vesper_synth_float::mix_run not found in $binary"; exit 1; }
    multiplies=$(echo "$listing" | grep -cE 'fmul[[:space:]]+v[0-9]+\.2d' || true)
    adds=$(echo "$listing" | grep -cE 'fadd[[:space:]]+v[0-9]+\.2d' || true)
    echo "mix_run: $total instructions, $multiplies fmul and $adds fadd on two f64 lanes"
    [ "$multiplies" -gt 0 ] && [ "$adds" -gt 0 ] || { echo "the f64 mixing loop is not vectorized"; exit 1; }

# Trim GeneralUser GS to the programs and drum notes of the MIDI synthesiser's test song (AUDIO-17), into the committed test bank (userspace/midi-synth/fixtures/wtk1-prelude1.sf2): run it after changing the song (a MIDI file given as `song` replaces it first, e.g. `just _midi-test-soundfont new.mid`). GeneralUser GS is downloaded once, from the pinned commit, and checked by SHA-256
_midi-test-soundfont song=midi_test_song:
    #!/usr/bin/env bash
    set -euo pipefail
    sha256() { if command -v sha256sum > /dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
    if [ ! -f "{{ general_user_sf2 }}" ] || [ "$(sha256 "{{ general_user_sf2 }}")" != "{{ general_user_sha256 }}" ]; then
      mkdir -p "$(dirname "{{ general_user_sf2 }}")"
      echo "downloading GeneralUser GS into {{ general_user_sf2 }}"
      curl -sSfL -o "{{ general_user_sf2 }}.part" "{{ general_user_url }}"
      [ "$(sha256 "{{ general_user_sf2 }}.part")" = "{{ general_user_sha256 }}" ] \
        || { echo "GeneralUser GS: unexpected SHA-256 from {{ general_user_url }}"; exit 1; }
      mv "{{ general_user_sf2 }}.part" "{{ general_user_sf2 }}"
    fi
    song="$(cd "{{ invocation_directory() }}" && realpath "{{ song }}")"
    [ "$song" = "{{ midi_test_song }}" ] || cp "$song" "{{ midi_test_song }}"
    cargo run -q -p sf2-trim -- --soundfont "{{ general_user_sf2 }}" \
      --output "{{ midi_test_soundfont }}" "{{ midi_test_song }}"
    echo "a new song or bank changes the start hash: see userspace/midi-synth/fixtures/README.md"
