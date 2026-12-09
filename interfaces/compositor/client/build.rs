fn main() {
    let include = [".."];
    libmeddle::build::client_crate("../compositor_v1.if", "compositor_server", &include);
    libmeddle::build::client_crate("../display_layout_v1.if", "compositor_server", &include);
    libmeddle::build::client_crate("../window_activation_v1.if", "compositor_server", &include);
    libmeddle::build::client_crate("../window_placement_v1.if", "compositor_server", &include);
}
