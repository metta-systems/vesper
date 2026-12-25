fn main() {
    libmeddle::build::client_crate("console_v1.if", "console", &[]);
    libmeddle::build::client_crate("serial_output_v1.if", "console", &[]);
}
