// `echo_v1.if` links to every-test's `../interfaces/echo_v1.if`.
fn main() {
    libmeddle::build::interface_crate("echo_v1.if", &[]);
}
