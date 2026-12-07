//! Record the component's imports in its ELF.

fn main() {
    libmeddle::build::component_imports(
        "interfaces/imports.if",
        &["interfaces", "../../../../interfaces"],
    );
}
