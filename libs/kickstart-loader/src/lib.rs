#![no_std]

//! Kickstart's bootstrap layer over `libcomponent-loader`, shared by
//! Kickstart and the e2e test kernels (COMPONENTS-38).
//!
//! The boot Thread loads components through `libcomponent-loader`, on
//! ordinary capability invocations on its own table. This crate adds what only
//! boot code can do: it carves kernel-private objects, grants Frames over the
//! retained boot image (the component segments bundled in it among them),
//! looks up kernel identities in the boot table, and reads and writes memory
//! through the kernel's direct map.
//!
//! - [`keys`]: the boot table's layout, over `libcomponent-loader`'s keys;
//! - [`retained`]: the retained init image and stack, granted as Frames;
//! - [`paging`]: page-table walking and retained-image geometry;
//! - [`carve`]: kernel-private object carves from the boot Untyped;
//! - [`builder`]: the boot Thread's loader, the retained image mapped into
//!   several roots, high execution stacks;
//! - [`component`]: a component with its kernel identities;
//! - [`loader`]: loading bundled EL0 components, init records, checks.

pub mod builder;
pub mod carve;
pub mod component;
pub mod keys;
pub mod loader;
pub mod paging;
pub mod retained;
