# vesper-bsp-bcm (doc/split-repos.md): the Raspberry Pi drivers and board trees

rpi3_dtb          := justfile_directory() / 'targets/bcm2710-rpi-3-b-plus.dtb'
rpi4_dtb          := justfile_directory() / 'targets/bcm2711-rpi-4-b.dtb'
rpi5_dtb          := justfile_directory() / 'targets/bcm2712-rpi-5-b.dtb'
# The rpi3 tree with the PWM node enabled for the headphone jack, kept in the repository so
# the tests need no dtc (`just audio-test-dtb` remakes it from targets/overlays/audio-test-pwm.dts,
# as the board's `pwm-2chan` overlay does)
audio_test_dtb    := justfile_directory() / 'targets/audio-test.dtb'
# The rpi4 tree with the MSP2202 SPI panel on SPI0 CE0, as the board's `mipi-dbi-spi` overlay
# makes it (`just spi-panel-dtb` remakes it from targets/overlays/spi-panel.dts)
spi_panel_dtb     := justfile_directory() / 'targets/spi-panel-test.dtb'
# The rpi5 tree with the framebuffer node its firmware adds at boot
# (`just firmware-framebuffer-dtb` remakes it from targets/overlays/firmware-framebuffer.dts)
firmware_fb_dtb   := justfile_directory() / 'targets/firmware-framebuffer-test.dtb'

# Sort components alphabetically!
# vesper-bsp-bcm's EL0 components (in `user_components`)
vesper_bsp_bcm_components := 'audio-pwm-bcm2835 cprman-bcm2835 dma-bcm2835 fb-impl gpio-bcm2835 mailbox-impl pcie-brcmstb power-impl sdhost-bcm2835 spi-bcm2835'

# Remake targets/audio-test.dtb after changing the overlay or the rpi3 tree: the rpi3 tree with targets/overlays/audio-test-pwm.dts applied, which enables the PWM node with the jack's pins as the board's `dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4` does (needs dtc and fdtoverlay)
[group("tools")]
audio-test-dtb:
    @mkdir -p "{{ target_root }}"
    dtc -q -@ -I dts -O dtb -o "{{ target_root / 'audio-test-pwm.dtbo' }}" "{{ justfile_directory() / 'targets/overlays/audio-test-pwm.dts' }}"
    fdtoverlay -i "{{ rpi3_dtb }}" -o "{{ audio_test_dtb }}" "{{ target_root / 'audio-test-pwm.dtbo' }}"

# Remake targets/spi-panel-test.dtb after changing the overlay or the rpi4 tree: the rpi4 tree with targets/overlays/spi-panel.dts applied, which puts the MSP2202 ILI9341 panel on SPI0 CE0 as the board's `mipi-dbi-spi` overlay does (needs dtc and fdtoverlay)
[group("tools")]
spi-panel-dtb:
    @mkdir -p "{{ target_root }}"
    dtc -q -@ -I dts -O dtb -o "{{ target_root / 'spi-panel.dtbo' }}" "{{ justfile_directory() / 'targets/overlays/spi-panel.dts' }}"
    fdtoverlay -i "{{ rpi4_dtb }}" -o "{{ spi_panel_dtb }}" "{{ target_root / 'spi-panel.dtbo' }}"

# Remake targets/firmware-framebuffer-test.dtb after changing the overlay or the rpi5 tree: the rpi5 tree with targets/overlays/firmware-framebuffer.dts applied, the `simple-framebuffer` node the board's firmware adds at boot (needs dtc and fdtoverlay)
[group("tools")]
firmware-framebuffer-dtb:
    @mkdir -p "{{ target_root }}"
    dtc -q -@ -I dts -O dtb -o "{{ target_root / 'firmware-framebuffer.dtbo' }}" "{{ justfile_directory() / 'targets/overlays/firmware-framebuffer.dts' }}"
    fdtoverlay -i "{{ rpi5_dtb }}" -o "{{ firmware_fb_dtb }}" "{{ target_root / 'firmware-framebuffer.dtbo' }}"

# vesper-bsp-bcm's host tests
_test-host-vesper-bsp-bcm: (_host-test 'rpi-board-trees' 'board_trees') (_host-test 'irqchip-bcm2836' 'bcm2836') (_host-test 'sdhost-bcm2835' 'sdhost') (_host-test 'pcie-brcmstb' 'pcie') (_host-test 'gpio-bcm2835' 'gpio') (_host-test 'mailbox-impl' 'tags') (_host-test 'power-impl' 'pm') (_host-test 'cprman-bcm2835' 'cprman') (_host-test 'dma-bcm2835' 'dma') (_host-test 'spi-bcm2835' 'spi') (_host-test 'audio-pwm-bcm2835' 'pwm') (_host-test 'audio-pwm-bcm2835' 'stream') (_host-test 'fb-impl' 'requests') (_host-test 'fb-impl' 'edid')

_test-vesper-bsp-bcm: _test-host-vesper-bsp-bcm

# vesper-bsp-bcm's host lints
_clippy-host-vesper-bsp-bcm: (_host-clippy 'rpi-board-trees' 'board_trees') (_host-clippy 'irqchip-bcm2836' 'bcm2836') (_host-clippy 'sdhost-bcm2835' 'sdhost') (_host-clippy 'pcie-brcmstb' 'pcie') (_host-clippy 'gpio-bcm2835' 'gpio') (_host-clippy 'mailbox-impl' 'tags') (_host-clippy 'power-impl' 'pm') (_host-clippy 'cprman-bcm2835' 'cprman') (_host-clippy 'dma-bcm2835' 'dma') (_host-clippy 'spi-bcm2835' 'spi') (_host-clippy 'audio-pwm-bcm2835' 'pwm') (_host-clippy 'audio-pwm-bcm2835' 'stream') (_host-clippy 'fb-impl' 'requests') (_host-clippy 'fb-impl' 'edid')
