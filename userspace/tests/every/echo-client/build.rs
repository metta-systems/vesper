// `echo_v1.if` links to every-test's `../interfaces/echo_v1.if`.
fn main() {
    libmeddle::build::client_crate("echo_v1.if", "echo", &[]);
}
