//! Record the component's imports in its ELF: `echo_v1` is every-test's own
//! (`interfaces/echo_v1.if` links to `../interfaces/echo_v1.if`).

fn main() {
    libmeddle::build::component_imports("interfaces/imports.if", &["interfaces"]);
}
