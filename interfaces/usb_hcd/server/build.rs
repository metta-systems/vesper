fn main() {
    // `usb_hcd_v1` installs `pipe_v1`, found like the others in the include
    // directories.
    libmeddle::build::interface_crate("usb_hcd_v1.if", &[]);
    libmeddle::build::interface_crate("pipe_v1.if", &[]);
}
