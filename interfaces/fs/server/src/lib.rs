#![no_std]

//! The `fs_v1` interface, generated from `interfaces/fs/fs_v1.if`: its types,
//! the [`fs_v1::FsV1`] trait a filesystem server implements, and
//! `fs_v1_export!`, which exports an implementation's functions as PPC entries.

include!(concat!(env!("OUT_DIR"), "/fs_v1.rs"));
