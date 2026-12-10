//! Record the component's imports in its ELF: `midi-synth`'s, the same
//! component's.

fn main() {
    libmeddle::build::component_imports(
        "../interfaces/imports.if",
        &["../interfaces", "../../../interfaces"],
    );
}
