//! Record the component's imports in its ELF: `echo_v1` is every-test's own.

fn main() {
    libmeddle::build::component_imports(
        "interfaces/imports.if",
        &["interfaces", "../interfaces", "../../../../interfaces"],
    );
}
