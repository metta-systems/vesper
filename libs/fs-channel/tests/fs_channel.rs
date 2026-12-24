//! Host tests of the filesystem channel's layout, its listing entries and the
//! server's request checks.

#[cfg(test)]
mod tests {
    use {
        libio_channel::{DataArea, IoRec, Packet},
        vesper_fs_channel::{
            Entry, FsChannel, HEADER_BYTES, Header, Op, Refusal, Status, entries, request, shape,
        },
    };

    const AREA: DataArea = DataArea {
        base: 0x10_0000,
        len: 16 * 4096,
    };

    const BUFFER: IoRec = IoRec {
        base: AREA.base + 4096,
        len: 4096,
    };

    #[test]
    fn the_header_is_forty_bytes() {
        assert_eq!(HEADER_BYTES, 40);
        assert_eq!(core::mem::offset_of!(Header, status), 4);
        assert_eq!(core::mem::offset_of!(Header, node), 8);
        assert_eq!(core::mem::offset_of!(Header, position), 16);
        assert_eq!(core::mem::offset_of!(Header, amount), 24);
        assert_eq!(core::mem::offset_of!(Header, directory), 32);
    }

    #[test]
    fn an_all_zero_page_is_an_idle_channel() {
        let page = vec![0_u64; 4096 / 8];
        // SAFETY: a zeroed, aligned page that outlives the channel's use.
        let channel = unsafe { FsChannel::at(page.as_ptr() as u64) };
        assert!(channel.requests.submit.is_empty());
        assert!(channel.requests.complete.is_empty());
    }

    #[test]
    fn ops_and_statuses_read_back_from_their_numbers() {
        for op in [Op::Find, Op::Read, Op::List] {
            assert_eq!(Op::try_from(op as u32), Ok(op));
        }
        assert_eq!(Op::try_from(0), Err(Status::Invalid));
        assert_eq!(Op::try_from(4), Err(Status::Invalid));
        for raw in 0..10 {
            assert_eq!(Status::from_raw(raw).map(|status| status as u32), Some(raw));
        }
        assert_eq!(Status::from_raw(10), None);
    }

    /// A request is a header and one buffer; anything else is refused before
    /// the server acts on it.
    #[test]
    fn a_request_is_a_header_and_one_buffer() {
        let packet = request(7, AREA.base, BUFFER).unwrap();
        assert_eq!(packet.value(), 7);
        assert_eq!(shape(&packet, &AREA), Ok((AREA.base, BUFFER)));

        let header = IoRec {
            base: AREA.base,
            len: HEADER_BYTES,
        };
        let without_buffer = Packet::new(0, &[header]).unwrap();
        assert_eq!(
            shape(&without_buffer, &AREA),
            Err(Refusal::Status(Status::Invalid))
        );
        let two_buffers = Packet::new(0, &[header, BUFFER, BUFFER]).unwrap();
        assert_eq!(
            shape(&two_buffers, &AREA),
            Err(Refusal::Status(Status::Invalid))
        );

        let misaligned = request(0, AREA.base + 4, BUFFER).unwrap();
        assert_eq!(shape(&misaligned, &AREA), Err(Refusal::Untouched));
        let short_header = Packet::new(0, &[IoRec { len: 16, ..header }, BUFFER]).unwrap();
        assert_eq!(shape(&short_header, &AREA), Err(Refusal::Untouched));
        let outside = IoRec {
            base: AREA.base + AREA.len,
            len: 1,
        };
        let buffer_outside = request(0, AREA.base, outside).unwrap();
        assert_eq!(shape(&buffer_outside, &AREA), Err(Refusal::Untouched));
    }

    /// Entries a server puts read back in order, each at an 8-byte boundary,
    /// and one that does not fit is not put.
    #[test]
    fn listed_entries_read_back() {
        let listed = [
            Entry {
                node: 0x10_0040,
                size: 12,
                directory: false,
                name: b"hello.txt",
            },
            Entry {
                node: 0x10_0080,
                size: 0,
                directory: true,
                name: "Ünïcode directory".as_bytes(),
            },
            Entry {
                node: u64::MAX,
                size: u32::MAX,
                directory: false,
                name: b"",
            },
        ];
        let mut buffer = [0_u8; 128];
        let mut at = 0;
        for entry in &listed {
            at = entry.put(&mut buffer, at).unwrap();
            assert!(at.is_multiple_of(8));
        }
        assert_eq!(at, 32 + 40 + 16);
        assert!(entries(&buffer, 3).eq(listed));
        assert!(entries(&buffer, 2).eq(listed[..2].iter().copied()));

        // 16 bytes are left: room for an empty name only.
        assert_eq!(listed[0].put(&mut buffer, 112), None);
        assert_eq!(listed[2].put(&mut buffer, 112), Some(128));

        // An entry cut short ends the reading.
        assert_eq!(entries(&buffer[..24], 3).count(), 0);
        assert_eq!(entries(&buffer[..40], 3).count(), 1);
    }
}
