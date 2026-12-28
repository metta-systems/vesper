# vesper-privileged-rig (doc/split-repos.md): the ABIs of privileged components

# vesper-privileged-rig's host tests
_test-host-vesper-privileged-rig: (_host-test 'vesper-cpu-start' 'cpu_start')

_test-vesper-privileged-rig: _test-host-vesper-privileged-rig

# vesper-privileged-rig's host lints
_clippy-host-vesper-privileged-rig: (_host-clippy 'vesper-cpu-start' 'cpu_start')
