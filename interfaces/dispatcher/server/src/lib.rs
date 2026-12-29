#![no_std]

//! The `dispatcher_v1` interface, generated from
//! `interfaces/dispatcher/dispatcher_v1.if`: its types, the
//! [`dispatcher_v1::DispatcherV1`] trait the root dispatcher implements, and
//! `dispatcher_v1_export!`, which exports an implementation's functions as PPC
//! entries.

include!(concat!(env!("OUT_DIR"), "/dispatcher_v1.rs"));
