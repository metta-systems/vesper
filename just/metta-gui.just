# metta-gui (doc/split-repos.md): the compositor and the graphics libraries

# metta-gui's EL0 components (in `user_components`)
metta_gui_components := 'compositor'

# metta-gui's host tests
_test-host-metta-gui: (_host-test 'vesper-graphics' 'graphics') _test-compositor-host

_test-metta-gui: _test-host-metta-gui

# Run the compositor logic tests natively: windows, hit-testing, focus, grab and input routing
_test-compositor-host: (_host-test 'metta-compositor-core' 'compositor_core')

# metta-gui's host lints
_clippy-host-metta-gui: (_host-clippy 'vesper-graphics' 'graphics') _clippy-compositor-host

# Lint the compositor logic tests with their native host harness
_clippy-compositor-host: (_host-clippy 'metta-compositor-core' 'compositor_core')
