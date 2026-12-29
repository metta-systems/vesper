//! Host tests of laying out an archive's position-independent components:
//! extent, zeroing and relocation.

#[cfg(test)]
mod tests {
    use vesper_image::{
        LoadError, PAGE_BYTES,
        archive::{Archive, ComponentEntry, Kind, SegmentEntry, write},
        extent, kind_of, load_into,
    };

    const TEXT: [u8; 4] = [0xAA, 0xBB, 0xCC, 0xDD];
    /// File-backed part of `.data`: an 8-byte word the relocation rewrites,
    /// then a marker byte.
    const DATA: [u8; 9] = [0x11; 9];

    fn segment(offset: u64, size: u64, writable: bool, data: &[u8]) -> SegmentEntry {
        SegmentEntry {
            name: "segment".to_owned(),
            virt_addr: offset,
            size,
            alignment: 4096,
            writable,
            executable: !writable,
            data: data.to_vec(),
        }
    }

    /// An archive holding one interrupt controller with `relocations`.
    fn archive(relocations: &[(u64, u64)]) -> Vec<u8> {
        write(&[entry(relocations)], &[], &[], None, &[])
    }

    /// One interrupt controller with `relocations`.
    fn entry(relocations: &[(u64, u64)]) -> ComponentEntry {
        ComponentEntry {
            name: "test".to_owned(),
            kind: Kind::InterruptController,
            segments: vec![
                segment(0, TEXT.len() as u64, false, &TEXT),
                // 0x40 bytes in memory, 9 from the file: the rest is `.bss`.
                segment(0x1000, 0x40, true, &DATA),
            ],
            entry: None,
            fp_simd: false,
            exports: vec![("IRQCHIP_OPS".to_owned(), 0x1000)],
            interfaces: Vec::new(),
            imports: Vec::new(),
            mappings: Vec::new(),
            compatible: vec!["vendor,root".to_owned(), "vendor,cascade".to_owned()],
            relocations: relocations.to_vec(),
            settings: None,
        }
    }

    #[test]
    fn extent_covers_every_segment_in_whole_pages() {
        let bytes = archive(&[]);
        let component = Archive::open(&bytes).unwrap().component("test").unwrap();
        assert_eq!(extent(component), (0, 2 * PAGE_BYTES));
    }

    #[test]
    fn load_copies_zeroes_and_relocates() {
        const LOAD_BASE: u64 = 0xFFFF_8080_0000_0000;
        let bytes = archive(&[(0x1000, 0x24)]);
        let component = Archive::open(&bytes).unwrap().component("test").unwrap();
        let mut memory = vec![0xEE_u8; extent(component).1];
        load_into(component, &mut memory, LOAD_BASE).expect("fits");

        assert_eq!(memory[..4], TEXT);
        // Stale bytes after the file-backed part of a segment are zeroed.
        assert!(memory[4..0x1000].iter().all(|&byte| byte == 0));
        let word = u64::from_le_bytes(memory[0x1000..0x1008].try_into().expect("8 bytes"));
        assert_eq!(word, LOAD_BASE + 0x24);
        assert_eq!(memory[0x1008], 0x11);
        assert!(memory[0x1009..].iter().all(|&byte| byte == 0));
    }

    /// A page no segment covers is never mapped, so it is not written.
    #[test]
    fn load_leaves_pages_between_segments_alone() {
        let component = ComponentEntry {
            segments: vec![
                segment(0, TEXT.len() as u64, false, &TEXT),
                segment(0x2000, 0x40, true, &DATA),
            ],
            ..entry(&[])
        };
        let bytes = write(&[component], &[], &[], None, &[]);
        let component = Archive::open(&bytes).unwrap().component("test").unwrap();
        let mut memory = vec![0xEE_u8; extent(component).1];
        load_into(component, &mut memory, 0).expect("fits");
        assert!(memory[0x1000..0x2000].iter().all(|&byte| byte == 0xEE));
        assert!(memory[0x2009..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn load_rejects_a_small_destination_and_stray_relocations() {
        let bytes = archive(&[]);
        let component = Archive::open(&bytes).unwrap().component("test").unwrap();
        let mut small = vec![0_u8; PAGE_BYTES];
        assert_eq!(
            load_into(component, &mut small, 0),
            Err(LoadError::TooSmall)
        );

        let stray_bytes = archive(&[(0x1FFC, 0)]);
        let stray = Archive::open(&stray_bytes)
            .unwrap()
            .component("test")
            .unwrap();
        let mut memory = vec![0_u8; extent(stray).1];
        assert_eq!(
            load_into(stray, &mut memory, 0),
            Err(LoadError::BadRelocation)
        );
    }

    #[test]
    fn kind_is_the_position_in_the_compatible_list() {
        let bytes = archive(&[]);
        let component = Archive::open(&bytes).unwrap().component("test").unwrap();
        assert_eq!(kind_of(component, "vendor,root"), Some(0));
        assert_eq!(kind_of(component, "vendor,cascade"), Some(1));
        assert_eq!(kind_of(component, "vendor,other"), None);
    }
}
