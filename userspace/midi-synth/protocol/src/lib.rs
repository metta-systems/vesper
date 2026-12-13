#![no_std]

//! What the MIDI synthesiser (`midi-synth`) and its clients agree on, beside
//! `midi_synth_v1.if`: the packets' value words, the io-channel's control
//! page and the layout of its data pages; and the service summary clients
//! log.

use libio_channel::Channel;

/// Slots of each of the channel's FIFOs.
pub const CHANNEL_SLOTS: usize = 64;

/// The control page of a `midi_synth_v1` io-channel.
pub type SynthChannel = Channel<CHANNEL_SLOTS>;

const _: () = assert!(size_of::<SynthChannel>() <= 4096, "one control page");

/// The channel whose control page is at `address`.
///
/// # Safety
///
/// `address` must be the start of a channel control page mapped read/write
/// for `'page`.
pub unsafe fn channel_at<'page>(address: u64) -> &'page SynthChannel {
    let address = usize::try_from(address).unwrap_or(usize::MAX);
    // SAFETY: forwarded caller contract; every field is atomic, so the peer's
    // concurrent access is sound.
    unsafe { &*core::ptr::with_exposed_provenance::<SynthChannel>(address) }
}

/// The rates a client may open the synthesiser at, in Hz.
pub const SUPPORTED_HZ: core::ops::RangeInclusive<u64> = 8_000..=192_000;

/// Bytes of a rendered frame: two signed 16-bit samples.
pub const FRAME_BYTES: u64 = 4;

/// Frames of one period, as the audio driver's and Wood's buffers.
pub const PERIOD_FRAMES: usize = 512;

/// Bytes of one period.
pub const PERIOD_BYTES: u64 = PERIOD_FRAMES as u64 * FRAME_BYTES;

/// Periods the start of the data pages holds for render buffers.
pub const RENDER_BUFFERS: u64 = 4;

/// Bytes at the start of the data pages for render buffers; song bytes go
/// after them.
pub const RENDER_AREA_BYTES: u64 = RENDER_BUFFERS * PERIOD_BYTES;

/// A packet's command, the low byte of its value word.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    /// Bytes of a song: bit 8 starts one, bit 9 ends it, bit 10 loops it.
    Song,
    /// Buffers to fill with rendered frames.
    Render,
    /// End the song.
    Stop,
    /// Hold the song, render silence.
    Pause,
    /// Go on after a pause.
    Resume,
    /// Bits 8 to 15: the volume.
    Volume,
    /// Bits 8 to 15: the voice engine new notes start on ([`ENGINE_INTEGER`],
    /// [`ENGINE_FLOAT`]).
    Engine,
}

const COMMAND_SONG: u64 = 1;
const COMMAND_RENDER: u64 = 2;
const COMMAND_STOP: u64 = 3;
const COMMAND_PAUSE: u64 = 4;
const COMMAND_RESUME: u64 = 5;
const COMMAND_VOLUME: u64 = 6;
const COMMAND_ENGINE: u64 = 7;

/// Engine packet value: the integer engine.
pub const ENGINE_INTEGER: u8 = 0;
/// Engine packet value: the f64 engine, only in the `midi-synth-fp` component.
pub const ENGINE_FLOAT: u8 = 1;

/// Song packet flag: the first bytes of a new song.
pub const SONG_FIRST: u64 = 1 << 8;
/// Song packet flag: the last bytes; the song plays.
pub const SONG_LAST: u64 = 1 << 9;
/// Song packet flag: the song loops.
pub const SONG_LOOPING: u64 = 1 << 10;

/// Where the client's own bits of a value word start.
pub const CLIENT_SHIFT: u32 = 16;

impl Command {
    /// The command of value word `value`.
    #[must_use]
    pub const fn of(value: u64) -> Option<Self> {
        match value & 0xff {
            COMMAND_SONG => Some(Self::Song),
            COMMAND_RENDER => Some(Self::Render),
            COMMAND_STOP => Some(Self::Stop),
            COMMAND_PAUSE => Some(Self::Pause),
            COMMAND_RESUME => Some(Self::Resume),
            COMMAND_VOLUME => Some(Self::Volume),
            COMMAND_ENGINE => Some(Self::Engine),
            _ => None,
        }
    }

    /// The value word of this command with `flags` (bits 8 to 15) and the
    /// client's `tag` (bits 16 and up).
    #[must_use]
    pub const fn value(self, flags: u64, tag: u64) -> u64 {
        let code = match self {
            Self::Song => COMMAND_SONG,
            Self::Render => COMMAND_RENDER,
            Self::Stop => COMMAND_STOP,
            Self::Pause => COMMAND_PAUSE,
            Self::Resume => COMMAND_RESUME,
            Self::Volume => COMMAND_VOLUME,
            Self::Engine => COMMAND_ENGINE,
        };
        code | (flags & 0xff00) | (tag << CLIENT_SHIFT)
    }
}

/// The value word of a volume packet.
#[must_use]
pub const fn volume_value(volume: u8, tag: u64) -> u64 {
    let volume = if volume > 127 { 127 } else { volume }; // TODO: min()?
    Command::Volume.value((volume as u64) << 8, tag)
}

/// The value word of an engine packet choosing `engine` ([`ENGINE_INTEGER`]
/// or [`ENGINE_FLOAT`]).
#[must_use]
pub const fn engine_value(engine: u8, tag: u64) -> u64 {
    Command::Engine.value((engine as u64) << 8, tag)
}

/// What a client's `service` calls over a stretch of periods took and did,
/// for its periodic summary line (Wood's playback Thread, the MIDI test's
/// player).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ServiceWindow {
    pub calls: u64,
    pub total_ns: u64,
    pub min_ns: u64,
    pub max_ns: u64,
    /// Packets the synthesiser handled
    pub handled: u64,
    /// Calls that failed
    pub failed: u64,
    /// Periods pulled, and those with sound
    pub periods: u64,
    pub audible: u64,
}

impl ServiceWindow {
    /// No calls yet.
    pub const EMPTY: Self = Self {
        calls: 0,
        total_ns: 0,
        min_ns: u64::MAX,
        max_ns: 0,
        handled: 0,
        failed: 0,
        periods: 0,
        audible: 0,
    };

    /// Count a `service` call that took `elapsed_ns` and handled `handled`
    /// packets (`None`: it failed).
    pub fn record_call(&mut self, elapsed_ns: u64, handled: Option<u32>) {
        match handled {
            Some(handled) => self.handled += u64::from(handled),
            None => self.failed += 1,
        }
        self.calls += 1;
        self.total_ns += elapsed_ns;
        self.min_ns = self.min_ns.min(elapsed_ns);
        self.max_ns = self.max_ns.max(elapsed_ns);
    }

    /// Count a period pulled, `audible` if it had sound.
    pub fn record_period(&mut self, audible: bool) {
        self.periods += 1;
        self.audible += u64::from(audible);
    }

    /// Average nanoseconds per call.
    #[must_use]
    pub const fn average_ns(&self) -> u64 {
        match self.total_ns.checked_div(self.calls) {
            Some(average) => average,
            None => 0,
        }
    }

    /// The shortest call, 0 without calls.
    #[must_use]
    pub const fn shortest_ns(&self) -> u64 {
        if self.calls == 0 { 0 } else { self.min_ns }
    }
}
