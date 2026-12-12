fn main() {
    // `compositor_v1.display_layout` installs `display_layout_v1`, found like
    // the others in the include directories.
    libmeddle::build::interface_crate("compositor_v1.if", &[]);
    libmeddle::build::interface_crate("display_layout_v1.if", &[]);
    libmeddle::build::interface_crate("window_activation_v1.if", &[]);
    libmeddle::build::interface_crate("window_placement_v1.if", &[]);
}
