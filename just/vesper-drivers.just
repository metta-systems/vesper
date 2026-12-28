# vesper-drivers (doc/split-repos.md): the generic drivers

# Sort components alphabetically!
# vesper-drivers' EL0 components (in `user_components`)
vesper_drivers_components := 'panel-ili9341 sdhci uart-pl011 usb-core usb-hcd-dwc2 usb-hcd-xhci usb-hid'

# vesper-drivers' host tests
_test-host-vesper-drivers: (_host-test 'irqchip-gicv2' 'gicv2') (_host-test 'uart-pl011' 'pl011') (_host-test 'sdhci' 'sdhci') (_host-test 'panel-ili9341' 'panel') (_host-test 'cpu-start-spin-table' 'spin_table') (_host-test 'cpu-start-psci' 'psci') (_host-test 'usb-hcd-dwc2' 'dwc2') (_host-test 'usb-hcd-xhci' 'xhci') (_host-test 'usb-core' 'usb_core') (_host-test 'usb-hid' 'hid')

_test-vesper-drivers: _test-host-vesper-drivers

# vesper-drivers' host lints
_clippy-host-vesper-drivers: (_host-clippy 'irqchip-gicv2' 'gicv2') (_host-clippy 'uart-pl011' 'pl011') (_host-clippy 'sdhci' 'sdhci') (_host-clippy 'panel-ili9341' 'panel') (_host-clippy 'cpu-start-spin-table' 'spin_table') (_host-clippy 'cpu-start-psci' 'psci') (_host-clippy 'usb-hcd-dwc2' 'dwc2') (_host-clippy 'usb-hcd-xhci' 'xhci') (_host-clippy 'usb-core' 'usb_core') (_host-clippy 'usb-hid' 'hid')
