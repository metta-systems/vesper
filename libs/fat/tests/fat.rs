//! Host tests of the FAT32 reader, on volumes the `fatfs` crate writes, as
//! makesd writes the card.

#[cfg(test)]
mod tests {
    use {
        fatfs::{FatType, FileSystem, FormatVolumeOptions, FsOptions, StdIoWrapper},
        std::{
            io::{Cursor, Seek, SeekFrom, Write},
            ops::ControlFlow,
            vec::Vec,
        },
        vesper_fat::{Error, ROOT, SECTOR_SIZE, Sectors, Volume},
    };

    /// Where the volume lies on the disk: 1 MiB in, as on the card.
    const FIRST_SECTOR: u64 = 2048;

    /// The smallest FAT32 volume with 512-byte clusters, and some room.
    const VOLUME_BYTES: usize = 40 << 20;

    /// A disk in memory.
    struct Disk(Vec<u8>);

    impl Sectors for &Disk {
        type Error = ();

        fn read(&mut self, first: u64, buffer: &mut [u8]) -> Result<(), ()> {
            assert_eq!(buffer.len() % SECTOR_SIZE, 0, "a read of whole sectors");
            let start = usize::try_from(first).unwrap() * SECTOR_SIZE;
            let source = self.0.get(start..start + buffer.len()).ok_or(())?;
            buffer.copy_from_slice(source);
            Ok(())
        }
    }

    /// The bytes of a file `length` long that no two places share.
    fn pattern(seed: u8, length: usize) -> Vec<u8> {
        let low_byte = |value: usize| value.to_le_bytes()[0];
        (0..length)
            .map(|index| {
                low_byte(index)
                    .wrapping_mul(31)
                    .wrapping_add(seed ^ low_byte(index >> 9))
            })
            .collect()
    }

    /// A FAT32 volume of 512-byte clusters holding the test tree, on a disk
    /// at [`FIRST_SECTOR`]; the volume's sectors, and the 8.3 alias of the
    /// long name `A Long File Name.text`.
    fn card() -> (Disk, u64, String) {
        let mut volume = Cursor::new(vec![0_u8; VOLUME_BYTES]);
        fatfs::format_volume(
            &mut StdIoWrapper::new(&mut volume),
            FormatVolumeOptions::new()
                .fat_type(FatType::Fat32)
                .bytes_per_cluster(512)
                .volume_label(*b"TESTCARD   "),
        )
        .unwrap();
        let alias;
        {
            let filesystem: FileSystem<StdIoWrapper<_>> =
                FileSystem::new(&mut volume, FsOptions::new()).unwrap();
            let root = filesystem.root_dir();
            let write = |directory: &fatfs::Dir<'_, _, _, _>, name: &str, contents: &[u8]| {
                directory
                    .create_file(name)
                    .unwrap()
                    .write_all(contents)
                    .unwrap();
            };
            write(&root, "hello.txt", b"hello, card\n");
            write(&root, "README.TXT", b"short name only");
            write(&root, "A Long File Name.text", b"long");
            write(&root, "Ünïcödé 文件.txt", b"unicode");
            write(&root, "empty", b"");
            // Fragmented: `b` takes the clusters right after `a`'s first ones.
            write(&root, "a.bin", &pattern(1, 3000));
            write(&root, "b.bin", &pattern(2, 2000));
            let mut appended = root.open_file("a.bin").unwrap();
            appended.seek(SeekFrom::End(0)).unwrap();
            appended.write_all(&pattern(3, 5000)).unwrap();
            let sub = root.create_dir("sub").unwrap();
            let deeper = sub.create_dir("deeper").unwrap();
            write(&deeper, "file.bin", &pattern(4, 300 * 1024));
            // More entries than one 512-byte cluster holds.
            let many = root.create_dir("many").unwrap();
            for index in 0..40 {
                write(&many, &format!("file-{index:02}.txt"), &[index]);
            }
            alias = root
                .iter()
                .map(Result::unwrap)
                .find(|entry| entry.file_name() == "A Long File Name.text")
                .unwrap()
                .short_file_name();
        }
        let mut disk = vec![0_u8; usize::try_from(FIRST_SECTOR).unwrap() * SECTOR_SIZE];
        disk.extend_from_slice(volume.get_ref());
        (Disk(disk), (VOLUME_BYTES / SECTOR_SIZE) as u64, alias)
    }

    /// The names of `directory`'s entries from `from` on.
    fn names(volume: &mut Volume<&Disk>, path: &str, from: u32) -> Vec<String> {
        let directory = volume.find(path.as_bytes()).unwrap();
        let mut names = Vec::new();
        volume
            .list(&directory, from, |listed| {
                names.push(String::from_utf8(listed.name().to_vec()).unwrap());
                ControlFlow::Continue(())
            })
            .unwrap();
        names
    }

    /// The whole of the file at `path`.
    fn contents(volume: &mut Volume<&Disk>, path: &str) -> Vec<u8> {
        let file = volume.find(path.as_bytes()).unwrap();
        let mut out = vec![0; file.size() as usize + 100];
        let read = volume.read(&file, 0, &mut out).unwrap();
        out.truncate(read);
        out
    }

    #[test]
    fn files_are_found_by_their_names_without_regard_to_case() {
        let (disk, sectors, alias) = card();
        let mut volume = Volume::open(&disk, FIRST_SECTOR, sectors).unwrap();
        assert_eq!(contents(&mut volume, "hello.txt"), b"hello, card\n");
        assert_eq!(contents(&mut volume, "/HELLO.TXT"), b"hello, card\n");
        assert_eq!(contents(&mut volume, "readme.txt"), b"short name only");
        assert_eq!(contents(&mut volume, "a long file name.TEXT"), b"long");
        assert_eq!(contents(&mut volume, &alias), b"long");
        assert_eq!(contents(&mut volume, "Ünïcödé 文件.txt"), b"unicode");
        assert_eq!(contents(&mut volume, "empty"), b"");
        assert_eq!(
            contents(&mut volume, "sub//deeper/file.bin"),
            pattern(4, 300 * 1024)
        );
        assert_eq!(volume.find(b"").unwrap(), volume.root());
        assert_eq!(volume.find(b"/").unwrap().id(), ROOT);
        assert_eq!(volume.find(b"nothing"), Err(Error::NotFound));
        assert_eq!(volume.find(b"sub/nothing"), Err(Error::NotFound));
        assert_eq!(volume.find(b"hello.txt/x"), Err(Error::NotADirectory));
    }

    #[test]
    fn a_file_reads_across_its_clusters_from_any_offset() {
        let (disk, sectors, _) = card();
        let mut volume = Volume::open(&disk, FIRST_SECTOR, sectors).unwrap();
        let mut expected = pattern(1, 3000);
        expected.extend(pattern(3, 5000));
        assert_eq!(contents(&mut volume, "a.bin"), expected);
        assert_eq!(contents(&mut volume, "b.bin"), pattern(2, 2000));

        let file = volume.find(b"sub/deeper/file.bin").unwrap();
        let whole = pattern(4, 300 * 1024);
        // Odd pieces, forward and then back, each from its own offset.
        for (offset, length) in [
            (0, 1),
            (1, 511),
            (511, 2),
            (1000, 7000),
            (4096, 4096),
            (200_000, 100_000),
            (100, 50),
        ] {
            let mut out = vec![0; length];
            assert_eq!(volume.read(&file, offset as u64, &mut out).unwrap(), length);
            assert_eq!(out, whole[offset..offset + length], "at {offset}");
        }
        // At the end, less; past it, nothing.
        let mut out = vec![0; 1000];
        let end = whole.len() - 10;
        assert_eq!(volume.read(&file, end as u64, &mut out).unwrap(), 10);
        assert_eq!(out[..10], whole[end..]);
        assert_eq!(volume.read(&file, whole.len() as u64, &mut out).unwrap(), 0);
        assert_eq!(
            volume.read(&volume.root(), 0, &mut out),
            Err(Error::IsADirectory)
        );
    }

    #[test]
    fn a_directory_lists_its_entries_from_an_index() {
        let (disk, sectors, _) = card();
        let mut volume = Volume::open(&disk, FIRST_SECTOR, sectors).unwrap();
        let root = names(&mut volume, "", 0);
        assert_eq!(
            root,
            [
                "hello.txt",
                "README.TXT",
                "A Long File Name.text",
                "Ünïcödé 文件.txt",
                "empty",
                "a.bin",
                "b.bin",
                "sub",
                "many"
            ]
        );
        assert_eq!(names(&mut volume, "", 7), ["sub", "many"]);
        assert!(names(&mut volume, "", 9).is_empty());
        // `.` and `..` are not listed, and `..` leads back up.
        assert_eq!(names(&mut volume, "sub", 0), ["deeper"]);
        assert_eq!(names(&mut volume, "sub/..", 0), root);
        assert_eq!(names(&mut volume, "sub/deeper/..", 0), ["deeper"]);
        let many: Vec<String> = (0..40)
            .map(|index| format!("file-{index:02}.txt"))
            .collect();
        assert_eq!(names(&mut volume, "many", 0), many);
        assert_eq!(names(&mut volume, "many", 33), many[33..]);

        // A visitor that breaks stops the listing.
        let directory = volume.find(b"many").unwrap();
        let handed = volume
            .list(&directory, 5, |_| ControlFlow::Break(()))
            .unwrap();
        assert_eq!(handed, 1);
        let file = volume.find(b"hello.txt").unwrap();
        assert_eq!(
            volume.list(&file, 0, |_| ControlFlow::Continue(())),
            Err(Error::NotADirectory)
        );
    }

    #[test]
    fn a_node_is_read_again_from_its_id() {
        let (disk, sectors, _) = card();
        let mut volume = Volume::open(&disk, FIRST_SECTOR, sectors).unwrap();
        for path in [
            "hello.txt",
            "sub/deeper/file.bin",
            "sub",
            "many/file-39.txt",
        ] {
            let node = volume.find(path.as_bytes()).unwrap();
            assert_eq!(volume.node(node.id()).unwrap(), node, "{path}");
        }
        assert_eq!(volume.node(ROOT).unwrap(), volume.root());
        let file = volume.find(b"hello.txt").unwrap();
        // Not on an entry's start, in the reserved sectors, or past the volume.
        assert_eq!(volume.node(file.id() + 1), Err(Error::BadId));
        assert_eq!(volume.node(32), Err(Error::BadId));
        assert_eq!(volume.node(u64::MAX - 31), Err(Error::BadId));
    }

    #[test]
    fn only_a_fat32_volume_that_fits_its_place_opens() {
        let (disk, sectors, _) = card();
        assert!(matches!(
            Volume::open(&disk, FIRST_SECTOR, sectors - 1),
            Err(Error::Corrupt(_))
        ));
        // The disk's own first sector holds no boot sector.
        assert!(matches!(
            Volume::open(&disk, 0, sectors),
            Err(Error::NotFat32(_))
        ));

        let mut small = Cursor::new(vec![0_u8; 16 << 20]);
        fatfs::format_volume(
            &mut StdIoWrapper::new(&mut small),
            FormatVolumeOptions::new(),
        )
        .unwrap();
        let fat16 = Disk(small.into_inner());
        assert!(matches!(
            Volume::open(&fat16, 0, (16 << 20) / SECTOR_SIZE as u64),
            Err(Error::NotFat32(_))
        ));
    }
}
