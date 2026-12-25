#![no_std]

//! Calls to every-test's `echo_v1` and `tally_v1` interfaces, generated from
//! `userspace/tests/every/interfaces/`: a `Client` of each holds the
//! Invocations its component was granted and makes typed calls through them.

include!(concat!(env!("OUT_DIR"), "/echo_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/tally_v1.rs"));
