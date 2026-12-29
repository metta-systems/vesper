#![no_std]

//! Loading components through capability invocations only (COMPONENTS-38).
//!
//! A [`loader::Loader`] holds keys and nothing else: an Untyped, its own
//! table and an ASID pool. With `Untyped.Retype`, `AddressSpace.Bind`,
//! `PageTable.Map`, `Frame.Map`, `Frame.GetExtent`, `CopyDerive` and `Move` it
//! builds a component's `AddressSpace` with its own table, maps its segments
//! and gives its Threads guarded stacks. Where a segment's pages come from is
//! the caller's [`component::PageSource`]: Kickstart grants them over its
//! retained image (`libkickstart-loader`), the EL0 loader derives them from
//! the unpacked `boot.archive`'s.
//!
//! - [`keys`]: key and slot composition, and a slot cursor;
//! - [`paging`]: page and table geometry;
//! - [`loader`]: page tables, Frames and stacks;
//! - [`component`]: a component's `AddressSpace` and loading its segments;
//! - [`plan`]: which instances each archive loads and which instance each
//!   import links to;
//! - [`wiring`]: loading a plan's instances, handing them their objects,
//!   linking their imports and starting their Threads;
//! - [`handoff`]: what Kickstart hands the EL0 loader, to go on where it
//!   stopped.

pub mod component;
pub mod handoff;
pub mod keys;
pub mod loader;
pub mod paging;
pub mod plan;
pub mod wiring;
