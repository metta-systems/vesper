#![no_std]

//! Calls to the compositor, generated from `interfaces/compositor/`: a
//! [`compositor_v1::Client`] makes windows and says what changed in them; a
//! [`display_layout_v1::Client`], built from the keys
//! `compositor_v1.display_layout` installs, reads and arranges the outputs; a
//! [`window_activation_v1::Client`] raises and focuses any window, and a
//! [`window_placement_v1::Client`] moves it.

include!(concat!(env!("OUT_DIR"), "/compositor_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/display_layout_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/window_activation_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/window_placement_v1.rs"));
