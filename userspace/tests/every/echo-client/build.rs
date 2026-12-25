// `echo_v1.if` and `tally_v1.if` link to every-test's `../interfaces/`.
fn main() {
    libmeddle::build::client_crate("echo_v1.if", "echo", &[]);
    libmeddle::build::client_crate("tally_v1.if", "echo", &[]);
}
