#![no_std]

//! The `log_v1` and `log_server_v1` interfaces, generated from
//! `interfaces/log/`: their types, the [`log_v1::LogV1`] and
//! [`log_server_v1::LogServerV1`] traits the log server implements, and
//! [`log_v1_export!`] and [`log_server_v1_export!`], which export an
//! implementation's functions as PPC entries.

include!(concat!(env!("OUT_DIR"), "/log_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/log_server_v1.rs"));
