//! Host tests of the address types and alignment helpers.

#[cfg(test)]
mod tests {
    use vesper_address::{Address, PhysAddr, PhysAddrNotValid, Virtual, align::align_up};

    #[test]
    fn test_invalid_phys_addr() {
        assert_eq!(
            PhysAddr::try_new(0xfafa_0123_3210_3210).unwrap_err(),
            PhysAddrNotValid::new(0xfafa_0123_3210_3210)
        );
    }

    /// Sanity of [Address] methods.
    #[test]
    fn address_type_method_sanity() {
        const SIZE: u64 = 0x1_0000;

        let addr = Address::<Virtual>::new(SIZE + 100);

        assert_eq!(addr.as_u64(), SIZE + 100);

        assert_eq!(addr.align_down_page(&SIZE), SIZE.into());

        assert_eq!(addr.align_up_page(&SIZE), (SIZE * 2).into());

        assert!(!addr.is_page_aligned(&SIZE));

        assert_eq!(addr.offset_into_page(&SIZE), 100);
    }

    #[test]
    fn test_align_up() {
        // align 1
        assert_eq!(align_up(0, 1), 0);
        assert_eq!(align_up(1234, 1), 1234);
        assert_eq!(align_up(0xffff_ffff_ffff_ffff, 1), 0xffff_ffff_ffff_ffff);
        // align 2
        assert_eq!(align_up(0, 2), 0);
        assert_eq!(align_up(1233, 2), 1234);
        assert_eq!(align_up(0xffff_ffff_ffff_fffe, 2), 0xffff_ffff_ffff_fffe);
        // address 0
        assert_eq!(align_up(0, 128), 0);
        assert_eq!(align_up(0, 1), 0);
        assert_eq!(align_up(0, 2), 0);
        assert_eq!(align_up(0, 0x8000_0000_0000_0000), 0);
    }
}
