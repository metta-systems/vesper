// Host builds only check that the crate builds; the component itself runs on
// Vesper.
#![cfg_attr(target_os = "vesper", no_std, no_main)]

//! The MIDI synthesiser component with the f64 engine (`fp-mode`,
//! AUDIO-20): `src/main.rs`'s component, built hard-float as an FP
//! component. It starts on the f64 engine; an engine packet switches it.

#[cfg(target_os = "vesper")]
extern crate alloc;

#[cfg(target_os = "vesper")]
mod component;

// The imports this component records in its ELF (`interfaces/imports.if`), as
// `src/main.rs` does: the same component.
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

#[cfg(target_os = "vesper")]
mod heap;

#[cfg(not(target_os = "vesper"))]
fn main() {}
