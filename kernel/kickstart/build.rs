//! Embed the nucleus and bundle the privileged components and drivers named
//! in `image.compdl` (see `vesper-image-build`).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let include = ["../.."];
    libimage_build::generate_kernel("image.compdl", &include);
    libimage_build::bundle_privileged("image.compdl", &include);
    libimage_build::bundle_cpu_start("image.compdl", &include);
    libimage_build::bundle_components("image.compdl", &include);
}
