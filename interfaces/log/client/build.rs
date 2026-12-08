fn main() {
    let include = [".."];
    libmeddle::build::client_crate("../log_v1.if", "log_interface", &include);
    libmeddle::build::client_crate("../log_server_v1.if", "log_interface", &include);
}
