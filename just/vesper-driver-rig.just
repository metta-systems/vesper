# vesper-driver-rig (doc/split-repos.md): what drivers add to the rig

# Remake the device tree fixtures of libs/devicetree's tests (libs/devicetree/tests/fixtures/*.dtb) after changing their sources; both are kept in the repository so the tests need no dtc (needs dtc)
[group("tools")]
devicetree-fixtures:
    #!/usr/bin/env bash
    set -euo pipefail
    for source in "{{ justfile_directory() }}"/libs/devicetree/tests/fixtures/*.dts; do
      dtc -q -I dts -O dtb -o "${source%.dts}.dtb" "${source}"
    done

# vesper-driver-rig's host tests
_test-host-vesper-driver-rig: (_host-test 'vesper-devicetree' 'devicetree') (_host-test 'vesper-cpu' 'cache') (_host-test 'vesper-cpu' 'smp') (_host-test 'vesper-address' 'address')

_test-vesper-driver-rig: _test-host-vesper-driver-rig

# vesper-driver-rig's host lints
_clippy-host-vesper-driver-rig: (_host-clippy 'vesper-devicetree' 'devicetree') (_host-clippy 'vesper-cpu' 'cache') (_host-clippy 'vesper-cpu' 'smp') (_host-clippy 'vesper-address' 'address')
