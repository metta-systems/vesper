fn main() {
    // `log_server_v1` names `log_v1.level`, found like the others in the
    // include directories.
    libmeddle::build::interface_crate("log_v1.if", &[]);
    libmeddle::build::interface_crate("log_server_v1.if", &[]);
}
