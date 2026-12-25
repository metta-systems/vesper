// `echo_v1.if` and `tally_v1.if` link to every-test's `../interfaces/`.
fn main() {
    libmeddle::build::interface_crate("echo_v1.if", &[]);
    libmeddle::build::interface_crate("tally_v1.if", &[]);
}
