fn main() {
    // `compositor_v1.display_layout` installs `display_layout_v1`, which lives
    // beside it.
    let include = [".."];
    libmeddle::build::interface_crate("../compositor_v1.if", &include);
    libmeddle::build::interface_crate("../display_layout_v1.if", &include);
    libmeddle::build::interface_crate("../window_activation_v1.if", &include);
    libmeddle::build::interface_crate("../window_placement_v1.if", &include);
}
