fn main() {
    libmeddle::build::interface_crate("console_v1.if", &[]);
    libmeddle::build::interface_crate("serial_output_v1.if", &[]);
}
