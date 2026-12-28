//! Write the card's `boot.archive` of the image list `alruna build-image`
//! hands it, to the path it names: `boot-archive <path>`. It reads the
//! settings Kickstart's build reads, from the same variables
//! (`vesper_image_build::write_boot_archive`).

use std::{env, path::PathBuf};

fn main() {
    let mut arguments = env::args_os().skip(1);
    let (Some(path), None) = (arguments.next(), arguments.next()) else {
        panic!("usage: boot-archive <path>");
    };
    vesper_image_build::write_boot_archive(&PathBuf::from(path));
}
