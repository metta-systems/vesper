fn main() {
    libmeddle::build::client_crate("compositor_v1.if", "compositor_server", &[]);
    libmeddle::build::client_crate("display_layout_v1.if", "compositor_server", &[]);
    libmeddle::build::client_crate("window_activation_v1.if", "compositor_server", &[]);
    libmeddle::build::client_crate("window_placement_v1.if", "compositor_server", &[]);
}
