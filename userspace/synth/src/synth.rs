//! The synthesiser: sixteen MIDI channels playing a bank's presets on up to
//! [`POLYPHONY`] voices, rendered as interleaved stereo.

use {
    crate::{
        bank::{Bank, PERCUSSION_BANK},
        channel::Channel,
        tables::Rate,
        voice::{Engine, ExtraSound, Mix, NoExtra, NoteStart, Voice},
    },
    core::{array, mem},
};

/// Voices that can sound at once. Doom's shareware tracks hold at most 15
/// notes; the rest is for release tails and layered zones.
pub const POLYPHONY: usize = 32;

/// MIDI channels.
pub const CHANNELS: usize = 16;

/// The General MIDI percussion channel (channel 10, numbered from 0).
pub const PERCUSSION_CHANNEL: u8 = 9;

/// Frames of a block: the envelope and gains step once per block, on a grid
/// counted from the synthesiser's reset, so how the frames are split into
/// render calls does not change the output.
pub const BLOCK_FRAMES: usize = 64;

/// Frames over which a voice cut by its exclusive class fades.
const CUT_FRAMES: u32 = 64;

/// Output gain before the master volume, as `rustysynth`'s default master
/// volume of 0.5: a right shift.
const MASTER_SHIFT: u32 = 1;

/// The synthesiser, with `E` as its second engine ([`NoExtra`]: the integer
/// engine only).
#[derive(Clone, Debug)]
pub struct Synth<'a, E: ExtraSound = NoExtra> {
    bank: Bank<'a>,
    rate: Rate,
    channels: [Channel; CHANNELS],
    voices: [Option<Voice<E>>; POLYPHONY],
    serial: u64,
    /// Master volume in Q16 (65 536 is full); signed, so the output scale
    /// is one `i32` by `i32` multiply.
    master_volume: i32,
    /// Frames since the last point of the block grid.
    grid_phase: usize,
    /// The engine new notes start on.
    engine: Engine,
}

impl<'a> Synth<'a> {
    /// A synthesiser playing `bank` at `rate`, channels at power-on, on the
    /// integer engine alone.
    #[must_use]
    pub fn new(bank: Bank<'a>, rate: Rate) -> Self {
        Self::with_extra(bank, rate)
    }
}

impl<'a, E: ExtraSound> Synth<'a, E> {
    /// A synthesiser playing `bank` at `rate`, channels at power-on, with `E`
    /// as its second engine: `Synth::<FloatSound>::with_extra(bank, rate)`.
    #[must_use]
    pub fn with_extra(bank: Bank<'a>, rate: Rate) -> Self {
        let mut synth = Self {
            bank,
            rate,
            channels: [Channel::new(); CHANNELS],
            voices: [None; POLYPHONY],
            serial: 0,
            master_volume: 1 << 16,
            grid_phase: 0,
            engine: Engine::Integer,
        };
        synth.reset();
        synth
    }

    /// The engine new notes start on.
    #[must_use]
    pub const fn engine(&self) -> Engine {
        self.engine
    }

    /// Start new notes on `engine`; the voices sounding keep theirs. Without
    /// a second engine (`E` is [`NoExtra`]) the integer engine is the only
    /// one, and [`Engine::Float`] is not taken: whether `engine` was.
    pub fn set_engine(&mut self, engine: Engine) -> bool {
        if engine == Engine::Float && !E::AVAILABLE {
            return false;
        }
        self.engine = engine;
        true
    }

    /// The bank.
    #[must_use]
    pub const fn bank(&self) -> &Bank<'a> {
        &self.bank
    }

    /// The output rate.
    #[must_use]
    pub const fn rate(&self) -> Rate {
        self.rate
    }

    /// Channel `channel`'s state.
    #[must_use]
    pub fn channel(&self, channel: u8) -> &Channel {
        &self.channels[usize::from(channel) % CHANNELS]
    }

    /// Voices sounding.
    #[must_use]
    pub fn active_voices(&self) -> usize {
        self.voices.iter().flatten().count()
    }

    /// Set the master volume, 0 to 127 (as Doom's music volume), linear.
    pub fn set_volume(&mut self, volume: u8) {
        self.master_volume = (i32::from(volume.min(127)) << 16) / 127;
    }

    /// Silence every voice and put every channel back to power-on.
    pub fn reset(&mut self) {
        self.voices = [None; POLYPHONY];
        self.grid_phase = 0;
        self.channels = array::from_fn(|_| Channel::new());
        for channel in 0..CHANNELS {
            self.program_change(u8::try_from(channel).unwrap_or(0), 0);
        }
    }

    /// Release every note (the sequencer's loop and stop).
    pub fn release_all(&mut self) {
        for voice in self.voices.iter_mut().flatten() {
            voice.release();
        }
    }

    /// Handle one MIDI channel message: `status` with its data bytes
    /// (`data2` is ignored by messages of one data byte).
    pub fn message(&mut self, status: u8, data1: u8, data2: u8) {
        let channel = status & 0x0f;
        let (data1, data2) = (data1 & 0x7f, data2 & 0x7f);
        match status & 0xf0 {
            0x80 => self.note_off(channel, data1),
            0x90 if data2 == 0 => self.note_off(channel, data1),
            0x90 => self.note_on(channel, data1, data2),
            0xb0 => self.controller(channel, data1, data2),
            0xc0 => self.program_change(channel, data1),
            0xe0 => {
                let bend = (i16::from(data2) << 7 | i16::from(data1)) - 8192;
                self.channels[usize::from(channel)].bend = bend;
            }
            // Aftertouch and system messages change nothing here.
            _ => {}
        }
    }

    fn program_change(&mut self, channel: u8, program: u8) {
        let state = &mut self.channels[usize::from(channel)];
        let bank = if channel == PERCUSSION_CHANNEL {
            PERCUSSION_BANK
        } else {
            u16::from(state.bank_select)
        };
        state.program = program;
        state.preset = self.bank.find_preset(bank, u16::from(program));
    }

    fn controller(&mut self, channel: u8, controller: u8, value: u8) {
        let state = &mut self.channels[usize::from(channel)];
        match controller {
            0 => state.bank_select = value,
            6 => state.data_entry(false, value),
            38 => state.data_entry(true, value),
            7 => state.volume = value,
            10 => state.pan = value,
            11 => state.expression = value,
            64 => {
                state.sustain = value >= 64;
                if !state.sustain {
                    for voice in self.voices.iter_mut().flatten() {
                        if voice.channel == channel && voice.held_by_pedal {
                            voice.release();
                        }
                    }
                }
            }
            98 | 99 => state.select_non_registered(),
            100 | 101 => state.select_parameter(controller, value),
            120 => {
                for slot in &mut self.voices {
                    if slot.is_some_and(|voice| voice.channel == channel) {
                        *slot = None;
                    }
                }
            }
            121 => state.reset_controllers(),
            // All notes off, and the mode messages that imply it.
            123..=127 => {
                let pedal = state.sustain;
                for voice in self.voices.iter_mut().flatten() {
                    if voice.channel == channel && !voice.released {
                        if pedal {
                            voice.held_by_pedal = true;
                        } else {
                            voice.release();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn note_off(&mut self, channel: u8, key: u8) {
        let pedal = self.channels[usize::from(channel)].sustain;
        for voice in self.voices.iter_mut().flatten() {
            if voice.channel == channel && voice.key == key && !voice.released {
                if pedal {
                    voice.held_by_pedal = true;
                } else {
                    voice.release();
                }
            }
        }
    }

    fn note_on(&mut self, channel: u8, key: u8, velocity: u8) {
        let Some(preset) = self.channels[usize::from(channel)].preset else {
            return;
        };
        let Self {
            bank,
            rate,
            voices,
            serial,
            engine,
            ..
        } = self;
        let points = u32::try_from(bank.font().sample_points()).unwrap_or(u32::MAX);
        bank.regions(
            preset,
            key,
            velocity,
            &mut |preset_zone, instrument_zone, sample| {
                let start = NoteStart {
                    channel,
                    key,
                    velocity,
                    preset_zone,
                    instrument_zone,
                    sample,
                };
                *serial += 1;
                let voice = Voice::new(&start, *rate, points, *serial, *engine);
                if voice.exclusive_class != 0 {
                    for other in voices.iter_mut().flatten() {
                        if other.channel == channel
                            && other.exclusive_class == voice.exclusive_class
                        {
                            other.cut(CUT_FRAMES);
                        }
                    }
                }
                let slot = free_or_stolen(voices);
                voices[slot] = Some(voice);
            },
        );
    }

    /// Render `out.len() / 2` frames and add them (interleaved stereo, master
    /// volume applied, not clipped) to `out`.
    pub fn mix(&mut self, mut out: &mut [i32]) {
        // Zeroed once: each block's samples are taken out as they are used.
        let mut block = Block::new();
        while out.len() >= 2 {
            let frames = self.frames_to_boundary().min(out.len() / 2);
            let (chunk, rest) = out.split_at_mut(2 * frames);
            let float_used = self.render_voices(&mut block, frames);
            for (frame_out, frame) in chunk.as_chunks_mut::<2>().0.iter_mut().zip(0..frames) {
                let [left, right] = self.take_frame(&mut block, frame, float_used);
                frame_out[0] += left;
                frame_out[1] += right;
            }
            out = rest;
        }
    }

    /// Render `out.len() / 2` frames into `out` (interleaved stereo s16).
    pub fn render(&mut self, mut out: &mut [i16]) {
        // Zeroed once: each block's samples are taken out as they are used.
        let mut block = Block::new();
        while out.len() >= 2 {
            let frames = self.frames_to_boundary().min(out.len() / 2);
            let (chunk, rest) = out.split_at_mut(2 * frames);
            let float_used = self.render_voices(&mut block, frames);
            // A frame at a time: one load, zeroing and loop step per pair.
            for (frame_out, frame) in chunk.as_chunks_mut::<2>().0.iter_mut().zip(0..frames) {
                let [left, right] = self.take_frame(&mut block, frame, float_used);
                *frame_out = [clip(left), clip(right)];
            }
            out = rest;
        }
    }

    /// Frame `frame` of `block`, master volume applied, leaving zeros
    /// behind; the second engine's part only when `float_used`.
    #[inline(always)]
    fn take_frame(&self, block: &mut Block<E>, frame: usize, float_used: bool) -> [i32; 2] {
        let [left, right] = mem::take(&mut block.integer[frame]);
        let scaled = [self.scale(left), self.scale(right)];
        if float_used {
            let extra = mem::replace(&mut block.float[frame], E::SILENT);
            let [left, right] = E::scale(extra, self.master_volume, MASTER_SHIFT);
            return [scaled[0] + left, scaled[1] + right];
        }
        scaled
    }

    /// Frames from now to the next point of the block grid.
    fn frames_to_boundary(&self) -> usize {
        BLOCK_FRAMES - self.grid_phase
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "a scaled-down i32 fits i32"
    )]
    fn scale(&self, rendered: i32) -> i32 {
        ((i64::from(rendered) * i64::from(self.master_volume)) >> (16 + MASTER_SHIFT)) as i32
    }

    /// Add every voice into the first `frames` frames of `block` (which the
    /// caller zeroed; at most the frames to the next grid point) and free the
    /// voices that finished. Whether a voice of the second engine added to it.
    fn render_voices(&mut self, block: &mut Block<E>, frames: usize) -> bool {
        let until_boundary = u32::try_from(self.frames_to_boundary()).unwrap_or(0);
        let count = u32::try_from(frames).unwrap_or(0);
        let mut mix = Mix {
            integer: block.integer[..frames].as_flattened_mut(),
            float: &mut block.float[..frames],
            float_used: false,
        };
        for slot in &mut self.voices {
            if let Some(voice) = slot {
                let channel = &self.channels[usize::from(voice.channel) % CHANNELS];
                voice.render(
                    self.bank.font(),
                    channel,
                    self.rate,
                    &mut mix,
                    count,
                    until_boundary,
                );
                if voice.is_finished() {
                    *slot = None;
                }
            }
        }
        self.grid_phase = (self.grid_phase + frames) % BLOCK_FRAMES;
        mix.float_used
    }
}

/// The accumulators of one block of frames: the integer engine's, and the
/// second engine's beside it (nothing for [`NoExtra`]).
struct Block<E: ExtraSound> {
    integer: [[i32; 2]; BLOCK_FRAMES],
    float: [E::Frame; BLOCK_FRAMES],
}

impl<E: ExtraSound> Block<E> {
    const fn new() -> Self {
        Self {
            integer: [[0; 2]; BLOCK_FRAMES],
            float: [E::SILENT; BLOCK_FRAMES],
        }
    }
}

/// A free voice slot, or the one to steal: released before held, then the
/// quietest, then the oldest.
fn free_or_stolen<E: ExtraSound>(voices: &[Option<Voice<E>>; POLYPHONY]) -> usize {
    voices
        .iter()
        .position(Option::is_none)
        .or_else(|| {
            voices
                .iter()
                .enumerate()
                .filter_map(|(index, slot)| slot.map(|voice| (index, voice)))
                .min_by_key(|(_, voice)| (!voice.released, voice.loudness(), voice.serial))
                .map(|(index, _)| index)
        })
        .unwrap_or(0)
}

/// Clip to s16.
#[expect(clippy::cast_possible_truncation, reason = "clamped to the i16 range")]
const fn clip(sample: i32) -> i16 {
    (if sample > i16::MAX as i32 {
        i16::MAX as i32
    } else if sample < i16::MIN as i32 {
        i16::MIN as i32
    } else {
        sample
    }) as i16
}
