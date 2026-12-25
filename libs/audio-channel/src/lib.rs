#![no_std]

//! What an audio driver (`drivers/audio-pwm-bcm2835`) and its clients agree on
//! (`interfaces/audio/audio_v1.if`): the io-channel that carries a client's
//! signed 16-bit stereo frames, and how a frame lies in memory.
//!
//! A client frame is four bytes: the left sample, then the right one, each
//! signed 16-bit little-endian.

/// Slots of each FIFO of the `samples` queue, as `audio_v1` declares them:
/// 64 slots hold 32 packets of one buffer each.
pub const CHANNEL_SLOTS: usize = audio::audio_v1::SAMPLES_SLOTS;

/// The control pages of an `audio_v1` io-channel, as `audio_v1` generates
/// them: on its `samples` queue the client submits packets of sample buffers
/// and the driver hands them back.
pub type AudioChannel = audio::audio_v1::ChannelQueues;

/// The channel whose control pages start at `address`.
///
/// # Safety
///
/// `address` must be the start of a channel's control pages mapped
/// read/write for `'page`, shared with the peer only.
pub unsafe fn channel_at<'page>(address: u64) -> &'page AudioChannel {
    // SAFETY: forwarded caller contract.
    unsafe { AudioChannel::at(address) }
}

/// Bytes of one client frame: two signed 16-bit samples.
pub const FRAME_BYTES: u64 = 4;

/// The client frame `[left, right]` as it lies in memory, read as one
/// little-endian word.
#[must_use]
pub const fn encode_frame(frame: [i16; 2]) -> u32 {
    (frame[0].cast_unsigned() as u32) | ((frame[1].cast_unsigned() as u32) << 16)
}

/// The client frame `[left, right]` in the little-endian word `raw`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "each half of the word is one sample"
)]
pub const fn decode_frame(raw: u32) -> [i16; 2] {
    [
        (raw as u16).cast_signed(),
        ((raw >> 16) as u16).cast_signed(),
    ]
}
