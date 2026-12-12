fn main() {
    // `usb_hcd_v1` installs `pipe_v1`, found like the others in the include
    // directories.
    libmeddle::build::client_crate("usb_hcd_v1.if", "usb_hcd", &[]);
    libmeddle::build::client_crate("pipe_v1.if", "usb_hcd", &[]);
}
