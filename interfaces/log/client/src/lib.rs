#![no_std]

//! Calls to the log server component, generated from `interfaces/log/`:
//! `log_v1`, which components log through (`liblog-client` uses it for the
//! channel and `flush`), and `log_server_v1`, the server's settings.

include!(concat!(env!("OUT_DIR"), "/log_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/log_server_v1.rs"));
