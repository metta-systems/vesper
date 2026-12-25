//! The io-channel input events travel on: the control and data pages an
//! input producer (the USB HID component) shares with each client of
//! `input_v1` (its `events` queue).
//!
//! It runs in receive mode (see `libio-channel`): the client posts empty
//! buffers of the data page, and the producer returns each holding the
//! records of one frame, its length cut to them. The records are 24 bytes each
//! ([`crate::record`]).

use {
    input::input_v1::{CHANNEL_CONTROL_PAGES, CHANNEL_PAGES},
    libio_channel::DataArea,
};

/// Slots of the channel's FIFOs, as `input_v1` declares them.
pub const SLOTS: usize = input::input_v1::EVENTS_SLOTS;

/// The channel in its control pages, as `input_v1` generates it: `events`,
/// empty buffers from the client and frames back from the producer.
pub type EventChannel = input::input_v1::ChannelQueues;

/// The data area behind the control pages at `control`.
#[must_use]
pub const fn data_area(control: u64) -> DataArea {
    DataArea {
        base: control + CHANNEL_CONTROL_PAGES * 4096,
        len: CHANNEL_PAGES * 4096,
    }
}
