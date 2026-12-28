# vesper-interfaces (doc/split-repos.md): the Meddle interfaces, their crates and the protocols

# vesper-interfaces' host tests
_test-host-vesper-interfaces: (_host-test 'vesper-block-channel' 'block_channel') (_host-test 'vesper-fs-channel' 'fs_channel') (_host-test 'vesper-sd-card' 'sd_card') (_host-test 'vesper-pci' 'pci') (_host-test 'vesper-usb-protocol' 'protocol') _test-input-host _test-log-host

_test-vesper-interfaces: _test-host-vesper-interfaces

# Run the input event library tests natively: record layout, descriptor, state tracker
_test-input-host: (_host-test 'vesper-input-event' 'input_event')

# Run the log server's host tests: the line header, the client's buffer set, line cutting and the server's output line
_test-log-host: (_host-test 'vesper-log-protocol' 'protocol')

# vesper-interfaces' host lints
_clippy-host-vesper-interfaces: (_host-clippy 'vesper-block-channel' 'block_channel') (_host-clippy 'vesper-fs-channel' 'fs_channel') (_host-clippy 'vesper-sd-card' 'sd_card') (_host-clippy 'vesper-pci' 'pci') (_host-clippy 'vesper-usb-protocol' 'protocol') _clippy-input-host _clippy-log-host

# Lint the input event library tests with their native host harness
_clippy-input-host: (_host-clippy 'vesper-input-event' 'input_event')

# Lint the log server's host tests with their native host harness
_clippy-log-host: (_host-clippy 'vesper-log-protocol' 'protocol')
