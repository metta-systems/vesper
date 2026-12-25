//! The io-channel interrupt-IN reports travel on: the control page and data
//! page the host controller shares with each of its clients
//! (`usb_hcd_v1`'s `channel 1`).
//!
//! It runs in receive mode (see `libio-channel`): the client submits empty
//! buffers of the data page, and the controller returns each one holding the
//! report of one poll, its record's `len` cut to the report's bytes and its
//! value word set to the handle of the pipe the report came from. The
//! controller polls a pipe only while a buffer waits, so a client that stops
//! submitting stops the polls and no report is dropped.

use {
    libio_channel::DataArea,
    usb_hcd::usb_hcd_v1::{CHANNEL_CONTROL_PAGES, CHANNEL_PAGES},
};

/// Slots of the channel's FIFOs, as `usb_hcd_v1` declares them.
pub const SLOTS: usize = usb_hcd::usb_hcd_v1::REPORTS_SLOTS;

/// The channel in its control pages, as `usb_hcd_v1` generates it: `reports`,
/// empty buffers from the client and reports back from the controller.
pub type ReportChannel = usb_hcd::usb_hcd_v1::ChannelQueues;

/// The data area behind the control pages at `control`.
#[must_use]
pub const fn data_area(control: u64) -> DataArea {
    DataArea {
        base: control + CHANNEL_CONTROL_PAGES * 4096,
        len: CHANNEL_PAGES * 4096,
    }
}
