fn main() {
    libmeddle::build::client_crate("log_v1.if", "log_interface", &[]);
    libmeddle::build::client_crate("log_server_v1.if", "log_interface", &[]);
}
