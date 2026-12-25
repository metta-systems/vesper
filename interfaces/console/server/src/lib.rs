#![no_std]

//! The `console_v1` and `serial_output_v1` interfaces, generated from
//! `interfaces/console/`: their types, the [`console_v1::ConsoleV1`] and
//! [`serial_output_v1::SerialOutputV1`] traits the PL011 driver implements,
//! and [`console_v1_export!`] and [`serial_output_v1_export!`], which export
//! an implementation's functions as PPC entries.

include!(concat!(env!("OUT_DIR"), "/console_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/serial_output_v1.rs"));
