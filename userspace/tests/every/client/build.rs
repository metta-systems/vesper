//! Record the component's imports in its ELF: `echo_v1` and `tally_v1` are
//! every-test's own (`interfaces/*.if` link to `../interfaces/`).

fn main() {
    libmeddle::build::component_imports("interfaces/imports.if", &["interfaces"]);
}
