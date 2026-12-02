#![no_std]

//! What an audio driver (`drivers/audio-pwm-bcm2835`) and its clients agree on
//! (`interfaces/audio/audio_v1.if`): the io-channel that carries a client's
//! signed 16-bit stereo frames, and how a frame lies in memory.
//!
//! A client frame is four bytes: the left sample, then the right one, each
//! signed 16-bit little-endian.

use libio_channel::Channel;

/// Slots of each FIFO of the channel: 64 slots hold 32 packets of one
/// buffer each.
pub const CHANNEL_SLOTS: usize = 64;

/// The control page of an `audio_v1` io-channel: the client submits packets
/// of sample buffers on `submit` and the driver hands them back on
/// `complete`.
pub type AudioChannel = Channel<CHANNEL_SLOTS>;

const _: () = assert!(size_of::<AudioChannel>() <= 4096, "one control page");

/// The channel whose control page is at `address`.
///
/// # Safety
///
/// `address` must be the start of a channel control page mapped read/write
/// for `'page`, shared with the peer only.
pub unsafe fn channel_at<'page>(address: u64) -> &'page AudioChannel {
    let address = usize::try_from(address).unwrap_or(usize::MAX);
    // SAFETY: forwarded caller contract; every field is atomic, so the
    // peer's concurrent access is sound.
    unsafe { &*core::ptr::with_exposed_provenance::<AudioChannel>(address) }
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
