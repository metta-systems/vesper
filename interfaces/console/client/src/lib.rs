#![no_std]

//! Calls to a console and to a serial output, generated from
//! `interfaces/console/`: `console_v1`, which the shell reads and writes
//! through, and `serial_output_v1`, which the log server writes through.

include!(concat!(env!("OUT_DIR"), "/console_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/serial_output_v1.rs"));
