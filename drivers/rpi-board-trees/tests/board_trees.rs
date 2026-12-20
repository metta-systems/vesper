//! Host tests of the Raspberry Pi board trees in `targets/` against what the
//! boot programs assume of them: they index in the fixed buffer, their device
//! regions fit Kickstart's array, and the fallback hardware is what they say.

#[cfg(test)]
mod tests {
    use libdevicetree::{DeviceTree, INDEX_BUFFER_BYTES, Soc};

    const RPI3: &[u8] = include_bytes!("../../../targets/bcm2710-rpi-3-b-plus.dtb");
    const RPI4: &[u8] = include_bytes!("../../../targets/bcm2711-rpi-4-b.dtb");
    const RPI5: &[u8] = include_bytes!("../../../targets/bcm2712-rpi-5-b.dtb");

    /// Index `bytes` in a buffer of its own size and run `check` on the tree.
    fn with_tree(bytes: &[u8], check: impl FnOnce(&DeviceTree<'_, '_>)) {
        let mut words = vec![0_u32; bytes.len().div_ceil(size_of::<u32>())];
        // SAFETY: `words` spans at least `bytes.len()` bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), words.as_mut_ptr().cast(), bytes.len());
        }
        // SAFETY: the copy is u32-aligned, complete, and outlives the tree.
        let raw = unsafe { DeviceTree::blob_from_raw(words.as_ptr().cast()) }.expect("valid DTB");
        let layout = DeviceTree::index_layout(&raw).expect("index layout");
        assert!(
            layout.size() + layout.align() <= INDEX_BUFFER_BYTES,
            "{} bytes do not fit the fixed index buffer",
            layout.size() + layout.align()
        );
        let mut buffer = vec![0_u8; layout.size() + layout.align()];
        let tree = DeviceTree::new(raw, &mut buffer).expect("index");
        check(&tree);
    }

    #[test]
    fn every_board_tree_indexes_in_the_fixed_index_buffer() {
        for dtb in [RPI3, RPI4, RPI5] {
            with_tree(dtb, |_| {});
        }
    }

    #[test]
    fn device_region_counts_per_board() {
        // kickstart sorts the device regions in a fixed array
        // (`MAX_DEVICE_REGIONS`, 256): the Raspberry Pi 4 tree has over a
        // hundred, which overflowed the 100 it once had.
        for (dtb, regions) in [(RPI3, 48), (RPI4, 101), (RPI5, 81)] {
            with_tree(dtb, |tree| assert_eq!(tree.devices().count(), regions));
        }
    }

    #[test]
    fn the_fallback_hardware_is_what_each_boards_tree_says() {
        for (dtb, soc) in [
            (RPI3, Soc::Bcm2837),
            (RPI4, Soc::Bcm2711),
            (RPI5, Soc::Bcm2712),
        ] {
            with_tree(dtb, |tree| {
                assert_eq!(tree.board().soc, Some(soc));
                assert_eq!(tree.boot_hardware(), Some(soc.fallback_boot_hardware()));
            });
        }
    }
}
