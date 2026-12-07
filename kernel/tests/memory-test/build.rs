//! Bundle the boot set `image.compdl` includes (see `vesper-image-build`).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    libimage_build::bundle_components("image.compdl", &["../../.."]);
}
