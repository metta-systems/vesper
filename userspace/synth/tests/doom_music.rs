//! Host tests on real data: the shareware IWAD's music, as the Standard MIDI
//! Files `wad-music` exports (converted by Room's `mus2midi`, as the game
//! does), and the SC-55 bank trimmed to it. They check what the trim keeps,
//! golden hashes of rendered music and the start hashes `just _test-wood`
//! compares against.
//!
//! The recipe passes the data in: `WAD_MUSIC` is the directory of `D_*.mid`
//! files and `SC55_SOUNDFONT` the untrimmed bank, both from `just
//! _wood-soundfont`. `just _test-vesper-synth` runs these tests and `just
//! _profile-synth` the benchmark.

#[cfg(test)]
mod tests {
    use {
        std::{collections::BTreeSet, env, fs, path::PathBuf, sync::OnceLock},
        vesper_synth::{
            Bank, Rate, Sequencer, Song, Synth,
            sf2::SoundFont,
            trim::{Usage, trim},
        },
    };

    /// The Raspberry Pi 3's audio rate, 100 MHz over 2268 (44 091.71 Hz): the
    /// rate `just _test-wood` renders at in QEMU's raspi3b.
    const PI3_RATE: Rate = Rate {
        numerator: 100_000_000,
        denominator: 2268,
    };

    /// The Raspberry Pi 4's audio rate, its 54 MHz oscillator divided by 2
    /// over 612 (44 117.65 Hz), as `audio_v1.rate` reports it there.
    const PI4_RATE: Rate = Rate {
        numerator: 27_000_000,
        denominator: 612,
    };

    struct Data {
        songs: Vec<(String, Vec<u8>)>,
        source: Vec<u8>,
        trimmed: Vec<u8>,
        usage: Usage,
    }

    /// The path in the environment variable `name`, which the recipe sets.
    fn given(name: &str) -> PathBuf {
        env::var_os(name)
            .unwrap_or_else(|| {
                panic!("{name} is not set: run these tests with `just _test-vesper-synth`")
            })
            .into()
    }

    /// The IWAD's songs as MIDI, the SC-55 bank and its trimmed copy (built
    /// once, in memory: the same as `just _wood-soundfont` writes).
    fn data() -> &'static Data {
        static DATA: OnceLock<Data> = OnceLock::new();
        DATA.get_or_init(|| {
            let source = fs::read(given("SC55_SOUNDFONT")).unwrap();
            let mut songs: Vec<(String, Vec<u8>)> = fs::read_dir(given("WAD_MUSIC"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|extension| extension == "mid"))
                .map(|path| {
                    let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
                    (name, fs::read(&path).unwrap())
                })
                .collect();
            songs.sort();
            let mut usage = Usage::default();
            for (_, midi) in &songs {
                usage.add_song(&Song::parse(midi).unwrap());
            }
            let trimmed = trim(&SoundFont::parse(&source).unwrap(), &usage).bytes;
            Data {
                songs,
                source,
                trimmed,
                usage,
            }
        })
    }

    fn song(name: &str) -> &'static [u8] {
        &data()
            .songs
            .iter()
            .find(|(song, _)| song == name)
            .unwrap_or_else(|| panic!("no song {name}"))
            .1
    }

    #[test]
    fn sc55_parses() {
        let font = SoundFont::parse(&data().source).unwrap();
        assert_eq!(font.preset_count(), 137);
        assert_eq!(font.sample_count(), 682);
        let bank = Bank::from_font(font);
        assert!(bank.exact_preset(0, 0).is_some());
        assert!(bank.exact_preset(128, 0).is_some());
    }

    #[test]
    fn songs_use_the_measured_programs_and_drums() {
        let data = data();
        assert_eq!(data.songs.len(), 13);
        let programs: BTreeSet<(u16, u16)> = [
            0, 6, 7, 10, 11, 15, 18, 29, 30, 31, 32, 33, 34, 37, 38, 40, 41, 42, 44, 45, 46, 47,
            48, 51, 52, 62, 63, 81, 82, 92, 94, 102, 108, 117, 118, 119, 120,
        ]
        .into_iter()
        .map(|program| (0, program))
        .collect();
        let drums: BTreeSet<(u16, u8)> = [
            35, 36, 38, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 55, 57, 59, 75, 80,
            81,
        ]
        .into_iter()
        .map(|key| (0, key))
        .collect();
        assert_eq!(data.usage.melodic, programs);
        assert_eq!(data.usage.percussion, drums);
    }

    #[test]
    fn trimmed_bank_is_a_valid_soundfont() {
        let data = data();
        let font = SoundFont::parse(&data.trimmed).unwrap();
        println!(
            "trimmed: {} bytes, {} of sample data, {} presets, {} instruments, {} samples",
            data.trimmed.len(),
            font.sample_data.len(),
            font.preset_count(),
            font.instrument_count(),
            font.sample_count()
        );
        assert!((4_000_000..4_600_000).contains(&data.trimmed.len()));
        assert_eq!(&font.preset_header(font.preset_count()).name[..3], b"EOP");
        assert_eq!(
            &font.instrument_header(font.instrument_count()).name[..3],
            b"EOI"
        );
        assert_eq!(&font.sample_header(font.sample_count()).name[..3], b"EOS");
        // Every sample lies in the data with 46 zero points after it.
        for index in 0..font.sample_count() {
            let header = font.sample_header(index);
            assert!(header.start < header.end);
            assert!(header.start <= header.loop_start && header.loop_end <= header.end);
            for point in header.end..header.end + 46 {
                assert_eq!(font.sample_point(point), 0);
            }
        }
        assert_eq!(
            font.sample_header(font.sample_count() - 1).end as usize + 46,
            font.sample_points()
        );
        // Every program the songs use has its own preset, with zones that
        // reach samples.
        let bank = Bank::from_font(font);
        for &(bank_number, program) in &data.usage.melodic {
            let preset = bank.exact_preset(bank_number, program).unwrap();
            let mut regions = 0;
            bank.regions(preset, 60, 100, &mut |_, _, _| regions += 1);
            assert!(regions > 0, "program {program}");
        }
        let kit = bank.exact_preset(128, 0).unwrap();
        for &(_, key) in &data.usage.percussion {
            let mut regions = 0;
            bank.regions(kit, key, 100, &mut |_, _, _| regions += 1);
            assert!(regions > 0, "drum {key}");
        }
        // A drum the songs never play was trimmed away.
        let mut regions = 0;
        bank.regions(kit, 56, 100, &mut |_, _, _| regions += 1);
        assert_eq!(regions, 0);
    }

    fn render(midi: &[u8], rate: Rate, seconds: u32) -> Vec<i16> {
        render_with(&data().trimmed, midi, rate, seconds)
    }

    fn render_with(font: &[u8], midi: &[u8], rate: Rate, seconds: u32) -> Vec<i16> {
        let bank = Bank::new(font).unwrap();
        let mut sequencer = Sequencer::new(Synth::new(bank, rate));
        sequencer.play(Song::parse(midi).unwrap(), true);
        let frames = u64::from(rate.numerator) * u64::from(seconds) / u64::from(rate.denominator);
        let mut out = vec![0; usize::try_from(frames).unwrap() * 2];
        // In the playback Thread's 512-frame periods.
        for period in out.chunks_mut(1024) {
            sequencer.render(period);
        }
        out
    }

    fn hash(frames: &[i16]) -> u64 {
        let bytes: Vec<u8> = frames
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        seahash::hash(&bytes)
    }

    /// The start hash of the IWAD's song `name` at `volume` and `rate`, as
    /// Vesper's MIDI synthesiser component hashes it: FNV-1a over the
    /// little-endian frames of its first 64 periods of 512 frames, and how
    /// many were not silent.
    fn start_hash(name: &str, looping: bool, volume: u8, rate: Rate) -> (u64, u32) {
        const PERIOD_FRAMES: usize = 512;
        let mut sequencer = Sequencer::new(Synth::new(Bank::new(&data().trimmed).unwrap(), rate));
        sequencer.play(Song::parse(song(name)).unwrap(), looping);
        sequencer.set_volume(volume);
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut audible = 0;
        let mut period = vec![0_i16; 2 * PERIOD_FRAMES];
        for _ in 0..64 {
            sequencer.render(&mut period);
            for byte in period.iter().flat_map(|sample| sample.to_le_bytes()) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
            audible += u32::from(period.iter().any(|&sample| sample != 0));
        }
        (hash, audible)
    }

    /// The start hashes of the first two songs of `just _test-wood`, as the
    /// MIDI synthesiser logs them there ("first 64 periods hash"): the title's
    /// `D_INTROA` once, then the first demo's level song (`D_E1M5`) looping,
    /// both at the volume the engine sets, 64. At the Pi 3 rate, `just
    /// _test-wood` checks its log against the same values (`wood_music_hashes`
    /// in `just/metta-doom-tests.just`); change both together, and only for an intended
    /// change of the output. The Pi 4 values are for a board's log.
    #[test]
    fn start_hashes_of_the_first_songs() {
        // The QEMU log names the songs by size: 878 and 13 101 bytes.
        assert_eq!(song("D_INTROA").len(), 878);
        assert_eq!(song("D_E1M5").len(), 13_101);
        for (rate, expected) in [
            (
                PI3_RATE,
                [
                    ("D_INTROA", 0x40f1_6e7e_ae7a_5f45, 64),
                    ("D_E1M5", 0x4f0a_9ddf_3a4a_14be, 64),
                ],
            ),
            (
                PI4_RATE,
                [
                    ("D_INTROA", 0xdf45_5618_cb8e_c18e, 64),
                    ("D_E1M5", 0x698d_2ca6_2782_ceb0, 64),
                ],
            ),
        ] {
            let hashes: Vec<(&str, u64, u32)> = [("D_INTROA", false), ("D_E1M5", true)]
                .into_iter()
                .map(|(name, looping)| {
                    let (hash, audible) = start_hash(name, looping, 64, rate);
                    println!(
                        "{} mHz {name} looping {looping} volume 64: {hash:#018x}, {audible} audible",
                        rate.millihertz()
                    );
                    (name, hash, audible)
                })
                .collect();
            assert_eq!(hashes, expected, "{rate:?}");
        }
    }

    /// Golden hashes of the first 10 s of two songs at the Pi 3 and the Pi 4
    /// rates, with the trimmed bank: any change to the synthesiser's output
    /// shows here (update the values only for an intended change).
    #[test]
    fn golden_renders() {
        for (rate, frames, golden) in [
            (
                PI3_RATE,
                440_917,
                [
                    // Recorded 2026-10-28, with the block grid kept from the reset.
                    ("D_E1M1", 0xcdda_6c33_f05c_3732_u64, 853),
                    // Seven seconds long: the loop restarts within the ten.
                    ("D_INTRO", 0x7406_7a95_8e5d_d608_u64, 862),
                ],
            ),
            (
                PI4_RATE,
                441_176,
                [
                    // Recorded 2026-11-24, the same synthesiser at 27 MHz / 612.
                    ("D_E1M1", 0x8a04_c64d_4937_271c_u64, 853),
                    ("D_INTRO", 0x40a0_f215_5373_3209_u64, 862),
                ],
            ),
        ] {
            golden_renders_at(rate, frames, golden);
        }
    }

    fn golden_renders_at(rate: Rate, frames: usize, golden: [(&str, u64, usize); 2]) {
        let rendered: Vec<(&str, u64, usize)> = golden
            .iter()
            .map(|&(name, _, _)| {
                let out = render(song(name), rate, 10);
                assert_eq!(out.len(), frames * 2);
                let audible = out
                    .chunks(1024)
                    .filter(|period| period.iter().any(|&sample| sample != 0))
                    .count();
                let peak = out
                    .iter()
                    .map(|&sample| i32::from(sample).abs())
                    .max()
                    .unwrap();
                println!("{name}: {audible} audible periods of 512 frames, peak {peak}");
                (name, hash(&out), audible)
            })
            .collect();
        for (name, hash, _) in &rendered {
            println!("{} mHz {name}: {hash:#018x}", rate.millihertz());
        }
        assert_eq!(rendered, golden, "{rate:?}");
    }

    /// The voices read an aligned bank's points as `i16` in runs, and a bank
    /// at an odd address byte by byte, one frame at a time: both render the
    /// same, bit for bit.
    #[test]
    fn unaligned_bank_renders_the_same() {
        let trimmed = &data().trimmed;
        assert!(SoundFont::parse(trimmed).unwrap().points.is_some());
        let mut shifted = vec![0_u8; trimmed.len() + 2];
        let offset = usize::from(shifted.as_ptr().addr().is_multiple_of(2));
        shifted[offset..offset + trimmed.len()].copy_from_slice(trimmed);
        let unaligned = &shifted[offset..offset + trimmed.len()];
        assert!(SoundFont::parse(unaligned).unwrap().points.is_none());
        for name in ["D_E1M1", "D_INTRO"] {
            let fast = render_with(trimmed, song(name), PI3_RATE, 4);
            let slow = render_with(unaligned, song(name), PI3_RATE, 4);
            assert!(fast == slow, "{name}: the fast path differs");
        }
    }

    /// Render timing for the audio profile (doc/agentic/audio-profiling.md):
    /// every song for 60 s at the output rate in 512-frame periods, with the
    /// voices sounding at each period. Run it in release mode with `just
    /// _profile-synth`; it asserts nothing.
    #[test]
    #[ignore = "a benchmark: run with `just _profile-synth`"]
    #[expect(
        clippy::cast_precision_loss,
        reason = "frame and voice counts are far below 2^52"
    )]
    fn profile_render() {
        const PERIOD_FRAMES: usize = 512;
        const SECONDS: u64 = 60;
        let bank = Bank::new(&data().trimmed).unwrap();
        let frames = u64::from(PI3_RATE.numerator) * SECONDS / u64::from(PI3_RATE.denominator);
        let periods = usize::try_from(frames).unwrap() / PERIOD_FRAMES;
        let mut period_buffer = vec![0_i16; PERIOD_FRAMES * 2];
        let mut all_voice_frames = 0_u64;
        let mut all_nanoseconds = 0_u128;
        println!(
            "song      periods  ns/frame  ns/voice-frame  mean voices  max voices  worst period us"
        );
        for (name, midi) in &data().songs {
            let mut sequencer = Sequencer::new(Synth::new(bank.clone(), PI3_RATE));
            sequencer.play(Song::parse(midi).unwrap(), true);
            let mut voice_frames = 0_u64;
            let mut max_voices = 0;
            let mut worst_period = std::time::Duration::ZERO;
            let started = std::time::Instant::now();
            for _ in 0..periods {
                let voices = sequencer.synth().active_voices();
                max_voices = max_voices.max(voices);
                voice_frames += u64::try_from(voices * PERIOD_FRAMES).unwrap();
                let period_started = std::time::Instant::now();
                sequencer.render(&mut period_buffer);
                worst_period = worst_period.max(period_started.elapsed());
                std::hint::black_box(&period_buffer);
            }
            let elapsed = started.elapsed().as_nanos();
            all_voice_frames += voice_frames;
            all_nanoseconds += elapsed;
            let rendered_frames = (periods * PERIOD_FRAMES) as f64;
            println!(
                "{name:9} {periods:7}  {:8.1}  {:14.2}  {:11.2}  {max_voices:10}  {:15}",
                elapsed as f64 / rendered_frames,
                elapsed as f64 / voice_frames.max(1) as f64,
                voice_frames as f64 / rendered_frames,
                worst_period.as_micros(),
            );
        }
        println!(
            "all songs: {:.2} ns per voice-frame (voices counted at each period's start)",
            all_nanoseconds as f64 / all_voice_frames.max(1) as f64
        );
    }
}
