# vesper-driver-rig (doc/split-repos.md): what drivers add to the rig

# vesper-driver-rig's host tests
_test-host-vesper-driver-rig: (_host-test 'vesper-cpu' 'cache') (_host-test 'vesper-cpu' 'smp') (_host-test 'vesper-address' 'address')

_test-vesper-driver-rig: _test-host-vesper-driver-rig

# vesper-driver-rig's host lints
_clippy-host-vesper-driver-rig: (_host-clippy 'vesper-cpu' 'cache') (_host-clippy 'vesper-cpu' 'smp') (_host-clippy 'vesper-address' 'address')
