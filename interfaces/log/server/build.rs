fn main() {
    // `log_server_v1` names `log_v1.level`, which lives beside it.
    let include = [".."];
    libmeddle::build::interface_crate("../log_v1.if", &include);
    libmeddle::build::interface_crate("../log_server_v1.if", &include);
}
