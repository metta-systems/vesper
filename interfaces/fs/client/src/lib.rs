#![no_std]

//! Calls to the `fs_v1` interface, generated from `interfaces/fs/fs_v1.if`: an
//! `fs_v1::Client` holds the Invocations its component was granted and makes
//! typed calls through them.

include!(concat!(env!("OUT_DIR"), "/fs_v1.rs"));
