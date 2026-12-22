//! With the `image` feature (the kickstart binary), bundle Kickstart's boot set
//! (`boot.compdl`) with the image list handed to the build, which names the
//! init process and what else Kickstart starts, into the image's archive (see
//! `vesper-image-build`). The test kernels link the library without it and
//! bundle their own lists.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_IMAGE").is_some() {
        libimage_build::bundle_handed_image("boot.compdl", &["../.."]);
    }
}
