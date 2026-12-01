// Include generated types
include!(concat!(env!("OUT_DIR"), "/kernel_sections.rs"));

/// Privileged components bundled from `image.compdl` (`PRIVILEGED`).
pub mod privileged {
    include!(concat!(env!("OUT_DIR"), "/privileged.rs"));
}

/// Start-method components bundled from `image.compdl` (`CPU_START`).
pub mod cpu_start {
    include!(concat!(env!("OUT_DIR"), "/cpu_start.rs"));
}
