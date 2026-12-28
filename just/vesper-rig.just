# vesper-rig (doc/split-repos.md): what every component builds against

# vesper-rig's host tests
_test-host-vesper-rig: _test-object-host (_host-test 'vesper-image' 'privileged') (_host-test 'vesper-io-channel' 'io_channel') (_host-test 'vesper-device-driver' 'areas') (_host-test 'vesper-device-driver' 'masters') (_host-test 'vesper-device-driver' 'carving') (_host-test 'vesper-device-driver' 'node_badge') (_host-test 'vesper-device-driver' 'cores') (_host-test 'vesper-stacktrace' 'stacktrace') (_host-test 'vesper-print' 'print') (_host-test 'metta-meddle-runtime' 'words')

_test-vesper-rig: _test-host-vesper-rig

# Run the opt-in capability ABI tests on the native host
_test-object-host: (_host-test 'vesper-objects' 'object_type') (_host-test 'vesper-objects' 'object_type' 'host-tests' '--cfg debug_kernel') (_host-test 'vesper-objects' 'scheduler_record')

# vesper-rig's host lints
_clippy-host-vesper-rig: _clippy-object-host (_host-clippy 'vesper-image' 'privileged') (_host-clippy 'vesper-io-channel' 'io_channel') (_host-clippy 'vesper-device-driver' 'areas') (_host-clippy 'vesper-device-driver' 'masters') (_host-clippy 'vesper-device-driver' 'carving') (_host-clippy 'vesper-device-driver' 'node_badge') (_host-clippy 'vesper-device-driver' 'cores') (_host-clippy 'vesper-stacktrace' 'stacktrace') (_host-clippy 'vesper-print' 'print') (_host-clippy 'metta-meddle-runtime' 'words')

# Lint the opt-in capability ABI tests with their native host harness
_clippy-object-host: (_host-clippy 'vesper-objects' 'object_type') (_host-clippy 'vesper-objects' 'object_type' 'host-tests' '--cfg debug_kernel') (_host-clippy 'vesper-objects' 'scheduler_record')
