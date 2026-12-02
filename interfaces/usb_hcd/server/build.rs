fn main() {
    // `usb_hcd_v1` installs `pipe_v1`, which lives in the same directory.
    let include = [".."];
    libmeddle::build::interface_crate("../usb_hcd_v1.if", &include);
    libmeddle::build::interface_crate("../pipe_v1.if", &include);
}
