//! Record the component's imports in its ELF: `midi-synth`'s, the same
//! component's (`interfaces/imports.if` links to midi-synth's).

fn main() {
    libmeddle::build::component_imports("interfaces/imports.if", &["interfaces"]);
}
