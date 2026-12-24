//! Host tests of the MBR layout, written and read back.

#[cfg(test)]
mod tests {
    use vesper_mbr::{
        Entry, Inconsistent, NoSignature, SECTOR_SIZE, WriteError, boot_sector, chs, partitions,
    };

    /// A bootable FAT32 partition of 128 MiB at 1 MiB, as on the card.
    const CARD: Entry = Entry {
        bootable: true,
        kind: 0x0c,
        first_sector: 2048,
        sectors: 262_144,
    };

    fn entry(first_sector: u32, sectors: u32) -> Entry {
        Entry {
            bootable: false,
            kind: 0x83,
            first_sector,
            sectors,
        }
    }

    #[test]
    fn chs_of_the_usual_geometry() {
        // LBA 0 is cylinder 0, head 0, sector 1.
        assert_eq!(chs(0), [0, 1, 0]);
        // 1 MiB in: LBA 2048 is cylinder 0, head 32, sector 33.
        assert_eq!(chs(2048), [32, 33, 0]);
        // The first sector of cylinder 1.
        assert_eq!(chs(255 * 63), [0, 1, 1]);
        // Cylinder 256 sets the high bits in the sector byte.
        assert_eq!(chs(256 * 255 * 63), [0, 0x41, 0]);
        assert_eq!(chs(u32::MAX), [0xfe, 0xff, 0xff]);
    }

    #[test]
    fn the_card_boot_sector() {
        let sector = boot_sector(&[CARD], 0x1234_5678).unwrap();
        assert_eq!(&sector[440..444], &[0x78, 0x56, 0x34, 0x12]);
        assert_eq!(
            &sector[446..462],
            &[
                0x80, 32, 33, 0, // bootable, CHS of LBA 2048
                0x0c, 113, 33, 16, // type, CHS of LBA 264191
                0x00, 0x08, 0, 0, // first sector 2048
                0x00, 0x00, 0x04, 0, // 262144 sectors
            ]
        );
        assert!(sector[462..510].iter().all(|byte| *byte == 0));
        assert_eq!(&sector[510..], &[0x55, 0xaa]);
    }

    #[test]
    fn bad_tables_are_not_written() {
        assert_eq!(boot_sector(&[entry(2048, 0)], 0), Err(WriteError::Empty(1)));
        assert_eq!(boot_sector(&[entry(0, 10)], 0), Err(WriteError::Empty(1)));
        assert_eq!(
            boot_sector(&[entry(2048, 100), entry(2100, 100)], 0),
            Err(WriteError::Overlap(2))
        );
        assert_eq!(
            boot_sector(&[entry(1, 1); 5], 0),
            Err(WriteError::TooMany(5))
        );
        assert_eq!(
            boot_sector(&[entry(u32::MAX, 2)], 0),
            Err(WriteError::BeyondLba(1))
        );
        boot_sector(&[entry(2048, 100), entry(2148, 100)], 0).unwrap();
    }

    /// What the writer makes, the reader reads back: each partition in its
    /// slot, the unused slots empty.
    #[test]
    fn a_written_table_reads_back() {
        let second = entry(264_192, 1000);
        let sector = boot_sector(&[CARD, second], 7).unwrap();
        assert_eq!(
            partitions(&sector).unwrap(),
            [Ok(Some(CARD)), Ok(Some(second)), Ok(None), Ok(None)]
        );
        assert!(CARD.is_fat32());
        assert!(!second.is_fat32());
        let chs_fat32 = Entry { kind: 0x0b, ..CARD };
        assert!(chs_fat32.is_fat32());
    }

    /// A sector without the signature holds no table; an inconsistent entry
    /// spoils only its own slot, and the partitions beside it still read.
    #[test]
    fn an_inconsistent_entry_is_skipped() {
        assert_eq!(partitions(&[0; SECTOR_SIZE]), Err(NoSignature));
        let second = entry(264_192, 1000);
        let good = boot_sector(&[CARD, second], 0).unwrap();

        let mut status = good;
        status[446] = 0x81;
        assert_eq!(
            partitions(&status),
            Ok([Err(Inconsistent), Ok(Some(second)), Ok(None), Ok(None)])
        );

        let mut empty = good;
        empty[446 + 12..446 + 16].fill(0);
        assert_eq!(partitions(&empty).unwrap()[0], Err(Inconsistent));

        let mut at_boot_sector = good;
        at_boot_sector[446 + 16 + 8..446 + 16 + 12].fill(0);
        assert_eq!(
            partitions(&at_boot_sector),
            Ok([Ok(Some(CARD)), Err(Inconsistent), Ok(None), Ok(None)])
        );

        // An entry whose type byte is 0 is unused, whatever else it holds.
        let mut unused = good;
        unused[446 + 4] = 0;
        assert_eq!(partitions(&unused).unwrap()[0], Ok(None));
    }
}
