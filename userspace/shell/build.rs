//! Record the imports of the shell and of the draw demo in their ELFs.

fn main() {
    let include = ["interfaces", "../../interfaces"];
    libmeddle::build::component_imports("interfaces/imports.if", &include);
    libmeddle::build::component_imports_as(
        "demo-interfaces/imports.if",
        &include,
        "demo-imports.rs",
    );
}
