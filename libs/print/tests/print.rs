//! Host tests of formatting into a caller's buffer.

#[cfg(test)]
mod tests {
    #[test]
    fn write_to_works() {
        let mut buf = [0_u8; 64];
        let s = vesper_print::format_str(
            &mut buf,
            format_args!("write some stuff {:?}: {}", "foo", 42),
        )
        .unwrap();
        assert_eq!(s, "write some stuff \"foo\": 42");
        assert_eq!(s.as_ptr(), buf.as_ptr());
    }

    #[test]
    fn zero_terminated_write_to_works() {
        let mut buf = [0_u8; 64];
        let s = vesper_print::format_cstr(
            &mut buf,
            format_args!("write some stuff {:?}: {}", "foo", 42),
        )
        .unwrap();
        assert_eq!(s.to_bytes_with_nul(), b"write some stuff \"foo\": 42\0");
        assert_eq!(s.to_bytes_with_nul().as_ptr(), buf.as_ptr());
    }
}
