//! Host tests of the synthesiser component's session: the packet protocol of
//! `midi_synth_v1` over memory of the test's own, with the test song and the
//! bank trimmed to it (`fixtures/`), as the component plays them.

#[cfg(test)]
mod tests {
    use {
        libio_channel::{DataArea, IoRec, Packet},
        midi_synth::{Fnv, HASH_FRAMES, Handled, Memory, Session},
        midi_synth_protocol::{
            Command, ENGINE_FLOAT, ENGINE_INTEGER, PERIOD_BYTES, PERIOD_FRAMES, RENDER_AREA_BYTES,
            SONG_FIRST, SONG_LAST, SONG_LOOPING, engine_value, volume_value,
        },
        std::{fs, path::Path, sync::OnceLock},
        vesper_synth::{Bank, Engine, ExtraSound, NoExtra, Rate, Sequencer, Song, Synth},
        vesper_synth_float::FloatSound,
    };

    /// The Raspberry Pi 3's audio rate, 100 MHz over 2268: the rate the
    /// hashes below were taken at.
    const PI3_RATE: Rate = Rate {
        numerator: 100_000_000,
        denominator: 2268,
    };

    /// The test song, Bach's Prelude in C (BWV 846, from the Mutopia
    /// Project): `fixtures/README.md`.
    const PRELUDE: &[u8] = include_bytes!("../fixtures/wtk1-prelude1.mid");

    /// `GeneralUser GS` trimmed to the test song, read once.
    fn bank() -> &'static [u8] {
        static BANK: OnceLock<Vec<u8>> = OnceLock::new();
        BANK.get_or_init(|| {
            fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/wtk1-prelude1.sf2"))
                .unwrap()
        })
    }

    /// Where the test's data pages start, and their size: sixteen pages.
    const BASE: u64 = 0x4000_1000;
    const AREA: DataArea = DataArea {
        base: BASE,
        len: 16 * 4096,
    };

    /// The data pages, in a vector.
    struct Pages(Vec<u8>);

    impl Pages {
        fn new() -> Self {
            Self(vec![0; 16 * 4096])
        }

        fn offset(address: u64) -> usize {
            usize::try_from(address - BASE).unwrap()
        }

        fn frames(&self, record: IoRec) -> Vec<i16> {
            let start = Self::offset(record.base);
            self.0[start..start + usize::try_from(record.len).unwrap()]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| i16::from_le_bytes(pair))
                .collect()
        }
    }

    impl Memory for Pages {
        fn read(&self, record: IoRec, out: &mut Vec<u8>) {
            let start = Self::offset(record.base);
            out.extend_from_slice(&self.0[start..start + usize::try_from(record.len).unwrap()]);
        }

        fn write(&mut self, address: u64, bytes: &[u8]) {
            let start = Self::offset(address);
            self.0[start..start + bytes.len()].copy_from_slice(bytes);
        }
    }

    fn session() -> Session<'static> {
        Session::new(Bank::new(bank()).unwrap(), PI3_RATE)
    }

    #[test]
    fn open_checks_the_rate_and_renders_at_it() {
        assert_eq!(
            midi_synth::supported_rate(100_000_000, 2268),
            Some(PI3_RATE)
        );
        assert_eq!(
            midi_synth::supported_rate(27_000_000, 612).map(Rate::millihertz),
            Some(44_117_647)
        );
        for (numerator, denominator) in [(0, 1), (48_000, 0), (7_999, 1), (192_001, 1)] {
            assert_eq!(
                midi_synth::supported_rate(numerator, denominator),
                None,
                "{numerator}/{denominator}"
            );
        }
        assert!(midi_synth::supported_rate(192_000, 1).is_some());
        let mut session = Session::new(Bank::new(bank()).unwrap(), Rate::hz(48_000));
        session.open(PI3_RATE);
        assert_eq!(session.rate(), PI3_RATE);
        session.open(Rate::hz(22_050));
        assert_eq!(session.rate(), Rate::hz(22_050));
    }

    /// Send `midi` as song packets of at most `chunk` bytes, through the song
    /// area after the render buffers, as Wood does.
    fn send_song(
        session: &mut Session<'static>,
        pages: &mut Pages,
        midi: &[u8],
        looping: bool,
        chunk: usize,
    ) -> Vec<Handled> {
        let count = midi.len().div_ceil(chunk);
        midi.chunks(chunk)
            .enumerate()
            .map(|(index, bytes)| {
                let base = BASE + RENDER_AREA_BYTES;
                pages.write(base, bytes);
                let mut flags = 0;
                if index == 0 {
                    flags |= SONG_FIRST;
                }
                if index + 1 == count {
                    flags |= SONG_LAST;
                    if looping {
                        flags |= SONG_LOOPING;
                    }
                }
                let record = IoRec {
                    base,
                    len: bytes.len() as u64,
                };
                let mut packet = Packet::new(Command::Song.value(flags, 7), &[record]).unwrap();
                session.handle(&mut packet, AREA, pages)
            })
            .collect()
    }

    /// One control packet, its record empty.
    fn control<E: ExtraSound>(
        session: &mut Session<'static, E>,
        pages: &mut Pages,
        value: u64,
    ) -> Handled {
        let record = IoRec { base: BASE, len: 0 };
        let mut packet = Packet::new(value, &[record]).unwrap();
        session.handle(&mut packet, AREA, pages)
    }

    /// Render one period into buffer `index`; its frames.
    fn render(session: &mut Session<'static>, pages: &mut Pages, index: u64) -> Vec<i16> {
        let record = IoRec {
            base: BASE + index * PERIOD_BYTES,
            len: PERIOD_BYTES,
        };
        let mut packet = Packet::new(Command::Render.value(0, index), &[record]).unwrap();
        assert_eq!(
            session.handle(&mut packet, AREA, pages),
            Handled::Rendered(PERIOD_FRAMES as u64)
        );
        assert_eq!(packet.recs()[0].len, PERIOD_BYTES);
        assert_eq!(packet.value() >> 16, index);
        pages.frames(packet.recs()[0])
    }

    /// The start hash of the test song at `volume`, rendered straight by the
    /// sequencer in periods on the integer engine, as the component hashes it.
    fn reference_hash(looping: bool, volume: u8) -> (u64, u32) {
        reference_hash_on::<NoExtra>(Engine::Integer, looping, volume)
    }

    /// A sequencer playing the test song on `engine`, with `E` as its second
    /// engine.
    fn prelude_on<E: ExtraSound>(
        engine: Engine,
        looping: bool,
        volume: u8,
    ) -> Sequencer<'static, E> {
        let mut synth = Synth::<E>::with_extra(Bank::new(bank()).unwrap(), PI3_RATE);
        assert!(synth.set_engine(engine), "{engine:?} is there");
        let mut sequencer = Sequencer::new(synth);
        sequencer.play(Song::parse(PRELUDE).unwrap(), looping);
        sequencer.set_volume(volume);
        sequencer
    }

    /// [`reference_hash`] on `engine`.
    fn reference_hash_on<E: ExtraSound>(engine: Engine, looping: bool, volume: u8) -> (u64, u32) {
        let mut sequencer = prelude_on::<E>(engine, looping, volume);
        let mut hash = Fnv::NEW;
        let mut audible = 0;
        let mut period = vec![0_i16; 2 * PERIOD_FRAMES];
        for _ in 0..HASH_FRAMES / PERIOD_FRAMES as u64 {
            sequencer.render(&mut period);
            let bytes: Vec<u8> = period
                .iter()
                .flat_map(|sample| sample.to_le_bytes())
                .collect();
            hash.add(&bytes);
            audible += u32::from(period.iter().any(|&sample| sample != 0));
        }
        (hash.value(), audible)
    }

    #[test]
    fn commands_encode_and_decode() {
        for command in [
            Command::Song,
            Command::Render,
            Command::Stop,
            Command::Pause,
            Command::Resume,
            Command::Volume,
            Command::Engine,
        ] {
            let value = command.value(SONG_LAST, 0x1234);
            assert_eq!(Command::of(value), Some(command));
            assert_eq!(value >> 16, 0x1234);
            assert_eq!(value & SONG_LAST, SONG_LAST);
        }
        assert_eq!(Command::of(0), None);
        assert_eq!(Command::of(8), None);
        assert_eq!(volume_value(200, 0) >> 8 & 0xff, 127);
        assert_eq!(volume_value(64, 3), 6 | 64 << 8 | 3 << 16);
        assert_eq!(engine_value(ENGINE_FLOAT, 3), 7 | 1 << 8 | 3 << 16);
    }

    /// The engine packet: integer is always there; f64 only where the
    /// session has it (`midi-synth-fp`); an unknown engine is refused, and
    /// the engine stays.
    #[test]
    fn the_engine_packet_picks_the_engine() {
        let mut session = session();
        let mut pages = Pages::new();
        assert_eq!(session.engine_in_use(), Engine::Integer);
        let float = control(&mut session, &mut pages, engine_value(ENGINE_FLOAT, 0));
        assert_eq!(float, Handled::Refused);
        assert_eq!(session.engine_in_use(), Engine::Integer);
        // With the f64 engine.
        let mut float_session = Session::<FloatSound>::with_engine(
            Bank::new(bank()).unwrap(),
            Engine::Integer,
            PI3_RATE,
        );
        let float = control(
            &mut float_session,
            &mut pages,
            engine_value(ENGINE_FLOAT, 0),
        );
        assert_eq!(float, Handled::Control);
        assert_eq!(float_session.engine_in_use(), Engine::Float);
        // A new client finds the session's own engine again.
        float_session.reset();
        assert_eq!(float_session.engine_in_use(), Engine::Integer);
        let mut float_first =
            Session::<FloatSound>::with_engine(Bank::new(bank()).unwrap(), Engine::Float, PI3_RATE);
        float_first.reset();
        assert_eq!(float_first.engine_in_use(), Engine::Float);
        assert_eq!(
            control(&mut session, &mut pages, engine_value(9, 0)),
            Handled::Refused
        );
        assert_eq!(
            control(&mut session, &mut pages, engine_value(ENGINE_INTEGER, 0)),
            Handled::Control
        );
        assert_eq!(session.engine_in_use(), Engine::Integer);
    }

    #[test]
    fn a_song_in_chunks_plays_as_the_sequencer_renders_it() {
        let midi = PRELUDE;
        let mut session = session();
        let mut pages = Pages::new();
        assert!(!session.playing());
        // A period before any song is silent.
        assert!(render(&mut session, &mut pages, 0).iter().all(|&s| s == 0));
        let song_area = usize::try_from(16 * 4096 - RENDER_AREA_BYTES).unwrap();
        let handled = send_song(&mut session, &mut pages, midi, true, song_area);
        assert_eq!(handled.last(), Some(&Handled::Song(Some(midi.len()))));
        assert!(session.playing());
        let mut hash = Fnv::NEW;
        for period in 0..HASH_FRAMES / PERIOD_FRAMES as u64 {
            let frames = render(&mut session, &mut pages, period % 4);
            let bytes: Vec<u8> = frames
                .iter()
                .flat_map(|sample| sample.to_le_bytes())
                .collect();
            hash.add(&bytes);
        }
        let start = session.take_start_hash().unwrap();
        assert_eq!(start.hash, hash.value());
        assert_eq!(
            (start.hash, start.audible_periods),
            reference_hash(true, 127)
        );
        assert_eq!(
            (start.song_bytes, start.looping, start.volume),
            (midi.len(), true, 127)
        );
        assert_eq!(session.take_start_hash(), None);

        // The same song in 1000-byte chunks hashes the same.
        let mut session = self::session();
        let handled = send_song(&mut session, &mut pages, midi, true, 1000);
        assert!(
            handled[..handled.len() - 1]
                .iter()
                .all(|&h| h == Handled::Song(None))
        );
        for period in 0..HASH_FRAMES / PERIOD_FRAMES as u64 {
            render(&mut session, &mut pages, period % 4);
        }
        assert_eq!(session.take_start_hash().unwrap().hash, start.hash);
    }

    /// The start hash of the song `just _test-midi` plays: the test song
    /// (4 676 bytes), looping, at the MIDI test player's volume, 64
    /// (`MUSIC_VOLUME` in `userspace/tests/audio/midi-player`). `just _test-midi`
    /// checks the synthesiser's log line against it (`midi_test_hash` in
    /// `just/metta-synth-tests.just`); change both together, and only for an intended change of
    /// the output. Wood's songs' start hashes are checked in
    /// `userspace/synth/tests/doom_music.rs`.
    #[test]
    fn start_hash_of_the_midi_test_song() {
        assert_eq!(PRELUDE.len(), 4_676);
        let (hash, audible) = reference_hash(true, 64);
        println!("prelude looping true volume 64: {hash:#018x}, {audible} audible");
        assert_eq!((hash, audible), (0x9d66_dc5d_f8b1_a3f9, 64));
    }

    /// The peak voice count `voices` reports: none before a song, some while
    /// it plays, and the count starts over at each question.
    #[test]
    fn peak_voices_follow_the_song() {
        let mut session = session();
        let mut pages = Pages::new();
        render(&mut session, &mut pages, 0);
        assert_eq!(session.take_peak_voices(), 0);
        send_song(&mut session, &mut pages, PRELUDE, true, 60_000);
        for index in 0..64 {
            render(&mut session, &mut pages, index % 4);
        }
        let peak = session.take_peak_voices();
        assert!((1..=32).contains(&peak), "{peak} voices");
        assert_eq!(session.take_peak_voices(), 0);
    }

    #[test]
    fn controls_pause_volume_and_stop() {
        let mut session = session();
        let mut pages = Pages::new();
        send_song(&mut session, &mut pages, PRELUDE, true, 60_000);
        for index in 0..20 {
            render(&mut session, &mut pages, index % 4);
        }
        assert!(render(&mut session, &mut pages, 0).iter().any(|&s| s != 0));
        assert_eq!(
            control(&mut session, &mut pages, Command::Pause.value(0, 0)),
            Handled::Control
        );
        assert!(render(&mut session, &mut pages, 1).iter().all(|&s| s == 0));
        control(&mut session, &mut pages, Command::Resume.value(0, 0));
        assert!(render(&mut session, &mut pages, 2).iter().any(|&s| s != 0));
        control(&mut session, &mut pages, volume_value(0, 0));
        assert!(render(&mut session, &mut pages, 3).iter().all(|&s| s == 0));
        control(&mut session, &mut pages, volume_value(127, 0));
        assert_eq!(
            control(&mut session, &mut pages, Command::Stop.value(0, 0)),
            Handled::Control
        );
        assert!(!session.playing());
        // The notes fade with their release, then silence.
        for index in 0..400 {
            render(&mut session, &mut pages, index % 4);
        }
        assert!(render(&mut session, &mut pages, 0).iter().all(|&s| s == 0));
        session.reset();
        assert!(!session.playing());
    }

    #[test]
    fn bad_packets_are_refused() {
        let mut session = session();
        let mut pages = Pages::new();
        // A record past the data pages comes back empty.
        let outside = IoRec {
            base: BASE + 16 * 4096 - 4,
            len: 8,
        };
        let mut packet = Packet::new(Command::Render.value(0, 0), &[outside]).unwrap();
        assert_eq!(
            session.handle(&mut packet, AREA, &mut pages),
            Handled::Refused
        );
        assert_eq!(packet.recs()[0].len, 0);
        // So does an unknown command.
        let inside = IoRec { base: BASE, len: 8 };
        let mut packet = Packet::new(0x99, &[inside]).unwrap();
        assert_eq!(
            session.handle(&mut packet, AREA, &mut pages),
            Handled::Refused
        );
        assert_eq!(packet.recs()[0].len, 0);
        // A render record is cut to whole frames.
        let ragged = IoRec {
            base: BASE,
            len: 10,
        };
        let mut packet = Packet::new(Command::Render.value(0, 0), &[ragged]).unwrap();
        assert_eq!(
            session.handle(&mut packet, AREA, &mut pages),
            Handled::Rendered(2)
        );
        assert_eq!(packet.recs()[0].len, 8);
        // Bytes that are no MIDI file play nothing.
        let handled = send_song(&mut session, &mut pages, b"not a MIDI file", false, 100);
        assert_eq!(handled, [Handled::BadSong]);
        assert!(!session.playing());
    }

    /// Seconds of the test song the engine comparison renders.
    const COMPARED_SECONDS: usize = 30;

    /// `frames` frames of the test song on `engine`, with `E` as the second
    /// engine.
    fn render_song<E: ExtraSound>(engine: Engine, frames: usize) -> Vec<i16> {
        let mut sequencer = prelude_on::<E>(engine, false, 127);
        let mut out = vec![0_i16; 2 * frames];
        for period in out.chunks_mut(2 * PERIOD_FRAMES) {
            sequencer.render(period);
        }
        out
    }

    /// The f64 engine plays the test song as the integer engine does: the
    /// same notes, envelopes, gains and pan, so the two renders differ only
    /// by the integer engine's rounding (its Q16 gains, 15-bit interpolation,
    /// whole-centibel tables and whole-frame stage times).
    #[test]
    fn the_f64_engine_renders_the_song_as_the_integer_engine_does() {
        let frames = COMPARED_SECONDS * 44_092;
        let (signal_rms, ratio_db, largest) = difference(
            &render_song::<NoExtra>(Engine::Integer, frames),
            &render_song::<FloatSound>(Engine::Float, frames),
        );
        println!(
            "integer vs f64 over {COMPARED_SECONDS} s: signal rms {signal_rms:.1}, \
             {ratio_db:.1} dB apart, largest difference {largest}"
        );
        assert!(signal_rms > 500.0, "the song must be audible");
        // Measured: 43.5 dB and 27, dominated by the integer engine's
        // whole-centibel concave curve (half a centibel is 0.6 % of gain).
        assert!(ratio_db >= 40.0, "{ratio_db:.1} dB apart");
        assert!(largest <= 64, "largest difference {largest}");
    }

    /// Single notes across the bank's range, each held half a second and
    /// released: the two engines agree on every one. (A pitch between octaves
    /// once played at the root's pitch in the integer engine only; this
    /// shows such a difference at once.)
    #[test]
    fn single_notes_match_between_the_engines() {
        /// Key `key` held half a second and released, on `engine`.
        fn render<E: ExtraSound>(engine: Engine, key: u8) -> Vec<i16> {
            let mut synth = Synth::<E>::with_extra(Bank::new(bank()).unwrap(), PI3_RATE);
            assert!(synth.set_engine(engine));
            synth.message(0x90, key, 100);
            let mut out = vec![0_i16; 2 * 44_092];
            let (held, released) = out.split_at_mut(2 * 22_046);
            synth.render(held);
            synth.message(0x80, key, 0);
            synth.render(released);
            out
        }
        for key in [36_u8, 48, 55, 60, 64, 67, 72, 76, 79, 84] {
            let (signal_rms, ratio_db, largest) = difference(
                &render::<NoExtra>(Engine::Integer, key),
                &render::<FloatSound>(Engine::Float, key),
            );
            assert!(signal_rms > 50.0, "key {key} must sound");
            assert!(ratio_db >= 35.0, "key {key}: {ratio_db:.1} dB apart");
            assert!(largest <= 64, "key {key}: largest difference {largest}");
        }
    }

    /// How far render `other` is from `reference`: the reference's RMS level,
    /// their difference below it in dB, and the largest single difference.
    #[expect(
        clippy::cast_precision_loss,
        reason = "sums of squares of i16 values, far below 2^53"
    )]
    fn difference(reference: &[i16], other: &[i16]) -> (f64, f64, i32) {
        let mut signal = 0.0;
        let mut error = 0.0;
        let mut largest = 0;
        for (&a, &b) in reference.iter().zip(other) {
            let difference = i32::from(a) - i32::from(b);
            largest = largest.max(difference.abs());
            signal += f64::from(a) * f64::from(a);
            error += f64::from(difference) * f64::from(difference);
        }
        let samples = reference.len() as f64;
        let signal_rms = (signal / samples).sqrt();
        let error_rms = (error / samples).sqrt();
        let ratio_db = 20.0 * (signal_rms / error_rms.max(f64::MIN_POSITIVE)).log10();
        (signal_rms, ratio_db, largest)
    }

    /// The start hash of the test song on the f64 engine, as `midi-synth-fp`
    /// logs it in `_test-midi-fp`.
    #[test]
    fn start_hash_of_the_midi_test_song_on_the_f64_engine() {
        let (hash, audible) = reference_hash_on::<FloatSound>(Engine::Float, true, 64);
        println!("prelude on f64, looping true volume 64: {hash:#018x}, {audible} audible");
        assert_eq!((hash, audible), (0xeb6a_065c_743f_eb07, 64));
    }
}
