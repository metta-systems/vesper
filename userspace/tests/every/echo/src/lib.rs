#![no_std]

//! every-test's `echo_v1` and `tally_v1` interfaces, generated from
//! `userspace/tests/every/interfaces/`: their types, the
//! [`echo_v1::EchoV1`] and [`tally_v1::TallyV1`] traits the echo programs
//! implement, and `echo_v1_export!` and `tally_v1_export!`, which export an
//! implementation's functions as PPC entries.

include!(concat!(env!("OUT_DIR"), "/echo_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/tally_v1.rs"));
