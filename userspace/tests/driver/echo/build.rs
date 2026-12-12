// `echo_v1.if` links to the probe's `../probe/interfaces/echo_v1.if`.
fn main() {
    libmeddle::build::interface_crate("echo_v1.if", &[]);
}
