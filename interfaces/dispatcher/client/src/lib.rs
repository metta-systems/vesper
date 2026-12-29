#![no_std]

//! Calls to the `dispatcher_v1` interface, generated from
//! `interfaces/dispatcher/dispatcher_v1.if`: a `dispatcher_v1::Client` holds
//! the Invocations its component was granted and makes typed calls through
//! them.

include!(concat!(env!("OUT_DIR"), "/dispatcher_v1.rs"));
