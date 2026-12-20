//! Bundle Kickstart's boot set (`boot.compdl`) with the image list handed to
//! the build, which names the init process and what else Kickstart starts,
//! into the image's archive (see `vesper-image-build`).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    libimage_build::bundle_handed_image("boot.compdl", &["../.."]);
}
