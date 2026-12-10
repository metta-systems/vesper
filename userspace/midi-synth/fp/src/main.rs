// Host builds only check that the crate builds; the component itself runs on
// Vesper.
#![cfg_attr(target_os = "vesper", no_std, no_main)]

//! The MIDI synthesiser component with the f64 engine (AUDIO-20):
//! `midi-synth`'s component, with `vesper-synth-float`'s [`FloatSound`] as
//! the synthesiser's second engine, built hard-float as an FP component. It
//! starts on the f64 engine; an engine packet switches it.
//!
//! [`FloatSound`]: vesper_synth_float::FloatSound

#[cfg(target_os = "vesper")]
extern crate alloc;

// `midi-synth`'s component and heap: the same component.
#[cfg(target_os = "vesper")]
#[path = "../../src/component.rs"]
mod component;

#[cfg(target_os = "vesper")]
#[path = "../../src/heap.rs"]
mod heap;

/// The synthesiser's second engine: the f64 one.
#[cfg(target_os = "vesper")]
type Extra = vesper_synth_float::FloatSound;

/// The engine new notes start on.
#[cfg(target_os = "vesper")]
const START_ENGINE: vesper_synth::Engine = vesper_synth::Engine::Float;

// The imports this component records in its ELF (`interfaces/imports.if` of
// `midi-synth`), as `midi-synth` does: the same component.
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

#[cfg(not(target_os = "vesper"))]
fn main() {}
