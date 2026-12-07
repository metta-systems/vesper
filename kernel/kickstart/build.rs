//! Bundle what `image.compdl` names, the nucleus and the privileged
//! components included, into the image's archive (see `vesper-image-build`).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    libimage_build::bundle_components("image.compdl", &["../.."]);
}
