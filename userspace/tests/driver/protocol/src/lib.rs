#![no_std]

//! What driver-test and its probe driver agree on.
//!
//! Kickstart loads one `driver-probe` instance per enabled node that names
//! one of its compatible strings. Before each instance starts, driver-test
//! grants it a report Notification key (`DriverInit::report`), badged with a
//! bit for that instance; the probe signals it (`libdevice_driver::report`)
//! once every check passed.

/// The probe's compatible strings, by index (`DriverInit::compatible_index`).
pub const PL011: u64 = 0;
pub const AUX: u64 = 1;
pub const AUX_UART: u64 = 2;
