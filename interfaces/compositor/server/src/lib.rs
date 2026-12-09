#![no_std]

//! The `compositor_v1`, `display_layout_v1`, `window_activation_v1` and
//! `window_placement_v1` interfaces, generated from `interfaces/compositor/`:
//! their types, the traits the compositor implements
//! ([`compositor_v1::CompositorV1`], [`display_layout_v1::DisplayLayoutV1`],
//! [`window_activation_v1::WindowActivationV1`],
//! [`window_placement_v1::WindowPlacementV1`]), and the macros that export an
//! implementation's functions as PPC entries.

include!(concat!(env!("OUT_DIR"), "/compositor_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/display_layout_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/window_activation_v1.rs"));
include!(concat!(env!("OUT_DIR"), "/window_placement_v1.rs"));
