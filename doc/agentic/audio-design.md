# Audio design (Raspberry Pi 3, PWM jack output with DMA)

The numbered sections under Decisions are the maintainer's decisions; the sections
after them are the hardware facts, the architecture and the music research behind
them. Sound effects and music are built and checked in QEMU; the maintainer reported
on 2026-10-28 that sound output on the board worked, and the detailed board checks
are pending. No audio decision is open. Open tasks are in
[audio-implementation-plan.md](audio-implementation-plan.md), finished ones in
[audio-completed.md](audio-completed.md). Interfaces named here are drafts until
written; once written they are prototypes and are edited in place.

## Decisions

AUDIO-1 to AUDIO-8 were answered by the maintainer on 2026-10-27, each with the
option the decisions file recommended; AUDIO-9 on 2026-10-28, partly against the
recommendations. The options that were weighed are summarised after each answer.

### AUDIO-1: a separate `dma` driver programs the DMA controller

2026-10-27. A `dma` driver for the `brcm,bcm2835-dma` node exports `dma_v1`, the
sole holder of the DMA register page and the channel interrupts. The audio driver
names its ring by bus address for now; lending Frames checked with
`Frame.GetAddress` comes when an untrusted client needs DMA. Not chosen: the audio
driver owning the DMA page itself; a `dma` driver handing out one channel's
registers (impossible, the channels share one page).

### AUDIO-2: a `cprman` driver sets the PWM clock

2026-10-27. A `cprman` driver for `brcm,bcm2835-cprman` exports `clock_v1`, linked
from the PWM node's `clocks` property. Not chosen: a typed
`mailbox_v1.set_clock_rate` (undocumented whether the firmware programs the PWM
clock); the audio driver mapping the CPRMAN pages (every clock generator and PLL).

### AUDIO-3: the audio driver binds to the PWM node

2026-10-27. The audio driver binds to `brcm,bcm2835-pwm`. On the board the node is
enabled with `dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4` in `config.txt`;
QEMU uses a test device tree with the node enabled. Not chosen: the firmware audio
node (no `reg`); a program with fixed addresses.

### AUDIO-4: 44.1 kHz nominal from 100 MHz

2026-10-27. PLLD per / 5, integer divider, `RNG` 2268 (44 092 Hz, about 11 bits),
`MSEN=0`. If 11 bits sound noisy on hardware, 250 MHz (PLLD per / 2, `RNG` 5669) is
the next thing to try. Not chosen: 22.05 kHz (audible carrier); exact 44 100 Hz with
a MASH divider (jitter).

### AUDIO-5: mixing in Wood's playback Thread

2026-10-27. A no_std mixer in Room, run by a second Wood Thread; the driver is a
plain PCM sink. A mixing service component stays future work.

### AUDIO-6: an io-channel of signed 16-bit interleaved stereo

2026-10-27. Declared in `audio_v1`; the driver copies and converts into its DMA
ring. Not chosen: zero copy into the ring.

### AUDIO-7: underrun plays mid-scale silence and counts

2026-10-27. The DMA ring keeps running. Not chosen: repeating the last period;
stopping the DMA.

### AUDIO-8: no special scheduling at first

2026-10-27. A ring of 4 periods and an ordinary Time budget, underruns measured on
hardware; the isochronous scheduler only if they show. The follow-ups AUDIO-11 to
AUDIO-15 (2026-10-29) came after the board showed 20–31 ms stalls of the playback
Thread ([audio-profiling.md](audio-profiling.md)), each with the maintainer's words.

### AUDIO-11: Thread priority in the root dispatcher

2026-10-29. "declare priority with the thread, two levels should be enough for now,
keep room for extending in the future, no starvation guard for this round". Wood's
playback Thread is declared high priority
(`driver_threads!(playback => Priority::HIGH)`); the rule is in the
[scheduling design](scheduling-design.md#decisions). Still no isochronous scheduler
and no special Time budget.

### AUDIO-12: input between the program and audio

2026-10-29, after keys felt sluggish and some were lost on the board: "the usb is
probably in need of priority between the main app and the audio?". The input path's
Threads (the DWC2 component's, `usb-hid`'s, the compositor's input Thread) run at
`Priority::INPUT`, below the playback Thread's `Priority::HIGH`, which stays the
highest.

### AUDIO-13: a starvation guard

2026-10-29, after `boot-wood-test` froze the board: a spinning input Thread starved
the audio driver, and the DMA ring replayed its last buffers. "delay_ms(1) should just
park the thread until 1ms passes, not busy wait / add starvation guard too". This
reverses AUDIO-11's "no starvation guard for this round": a raised Thread that runs a
whole slice without blocking is dispatched as a normal one until it blocks, so the
playback Thread keeps its precedence only while it blocks every period.

### AUDIO-14: Wood queues its first buffers before it opens the output

2026-10-29: "yep".

### AUDIO-15: queue depth of 8 buffers

2026-10-29: "8 buffers might be good". Wood and midi-test's player keep 8 buffers
(93 ms) queued, the four data pages of `audio_v1`'s channel; effects reach the jack
within about 150 ms instead of 100 ms.

### AUDIO-9: music from an integer SoundFont wavetable synthesiser

2026-10-28; the research is section Music below. New `no_std` code with no floating
point, rendering General MIDI from the Standard MIDI Files Room's `mus2midi` makes.
Not chosen: OPL emulation with the IWAD's `GENMIDI` (the recommendation), music
pre-rendered on the host, hardware floating point for Wood, no music. Its
sub-decisions are AUDIO-16 to AUDIO-20; the OPL engine and chip mode do not apply,
since no OPL engine is built.

### AUDIO-16: a separate music component

2026-10-28. Not Wood's playback Thread (against the recommendation). How its output
reaches the jack is AUDIO-10.

### AUDIO-17: the SC-55 v1.2b bank trimmed by a host tool

2026-10-28. Trimmed to the programs and drum notes the bundled IWAD's MUS tracks
use; a build artifact under `target/`, rebuilt per IWAD. Not chosen: the whole file,
GeneralUser GS.

### AUDIO-18: rendered at the full output rate

2026-10-28. 44 091.71 Hz. Not chosen: half rate interpolated up.

### AUDIO-19: the renderer is per platform

2026-10-28. The host keeps `rustysynth` (with the SC-55) as its production
renderer, the new synthesiser is for Vesper only. So the synthesiser is not part of
Room's engine: it is its own `no_std` crate on the Vesper side (`userspace/synth`,
`vesper-synth`), used by the music component; Room's `mus2midi` stays the source of
the MIDI. Clarified the same day: the new synthesiser may be plugged into Room's host
build for testing (listening checks, comparison with `rustysynth`) behind an opt-in
switch, `rustysynth` staying the default (Room's `vesper-synth` feature).

### AUDIO-20: an f64 engine in a crate and a component of its own

2026-11-21, as the representative FP workload for the FP/SIMD plan's P-SIMD-5.
`vesper-synth` stays integer-only, as Doom was, and `clippy::float_arithmetic`
stays denied with the `_synth-no-float` check. The f64 engine is the crate
`vesper-synth-float`, which plugs into the synthesiser as its second engine
(`vesper_synth::ExtraSound`; 2026-12-10, `doc/split.md` step 3: a second package, no
cargo feature). The component `midi-synth-fp`, a package of its own built hard-float,
is `midi-synth`'s component with it; a runtime switch (the `midi_synth_v1` engine
command) picks the integer or the f64 engine, and `midi-synth-fp` starts in f64.
- The f64 engine is a whole voice in f64: sample position and pitch step, the
  envelope, the attenuation and pan curves, computed with `libm` (the `no_std` port
  of musl's maths library) instead of the integer tables.
- It is plain f64 code, left to the compiler's vectorizer; the loop and the flags are
  tuned until the mixing loop is shown to be vectorized.
- Correctness: a host test renders the test song with both engines and bounds their
  difference; a midi-test variant boots `midi-synth-fp`. Its output hash is
  used only once repeated runs show it stable; the integer hashes stay as they are.

### AUDIO-10: Wood pulls `midi_synth_v1` and mixes locally

2026-10-28, with the interface renamed. The maintainer's words: "rename music_v1 to
midi_synth_v1; the bidirectional xbufs would send midi data in one direction and
rendered audio in another; for now wood pulls the midi_synth_v1 from the play music
scaffolding, mixing locally and sending a single audio stream to audio_v1". So the
synthesiser component exports `midi_synth_v1`; its io-channel carries the MIDI from
Wood to the synthesiser and the rendered s16 stereo back; Wood's playback Thread asks
for each period, adds the effect voices on top and stays the one `audio_v1` client.
Not chosen: a mixing service; the audio driver mixing several clients. Built in
P-AUDIO-5 (section "`midi_synth_v1` and the synthesiser component" below).

Goal: sound effects (and later music) for Wood, the Room Doom port
(`userspace/wood/README.md`, Phase 3: PWM DMA audio, SoundFont MIDI player, mixer,
isochronous playback thread), through the 3.5 mm jack of a Raspberry Pi 3.

## Sources

Hardware documents first. Secondary sources are used only where the primary ones are
silent, and are marked as secondary where they are cited.

Primary:

- **[BCM2835-PERIPHERALS]** Broadcom, *BCM2835 ARM Peripherals*, 6 February 2012,
  <https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf> (now redirects to
  `pip.raspberrypi.com/documents/RP-008249-DS-bcm2835-peripherals.pdf`). Sections used:
  §1.2.3 and §1.2.4 (ARM physical and bus addresses, footnote 1 on the L2 cache), §4.1,
  §4.2, §4.2.1.1 (control blocks), §4.2.1.2 (register map, TI fields, `INT_STATUS`
  `0xfe0`, `ENABLE` `0xff0`), §4.2.1.3 (DREQ table), §4.5 (DMA Lite engines), §6.2
  (alternate functions), §6.3 (general purpose clocks, tables 6-32 to 6-35), chapter 9
  (PWM, §9.1 to §9.6).
- **[RPI3B-SCHEMATIC]** Raspberry Pi 3 Model B reduced schematic, rev 1.2,
  <https://datasheets.raspberrypi.com/rpi3/raspberry-pi-3-b-reduced-schematics.pdf>,
  audio block (U11, R16 to R19, C58 to C62, R60, R61).
- **[RPI3-DEVICE-TREE]** The device tree in the repository, `targets/bcm2710-rpi-3-b-plus.dtb`
  (decompiled with `dtc`): nodes `pwm@7e20c000`, `dma@7e007000`, `cprman@7e101000`,
  `audio_pins`, `bcm2835_audio`. And, for the Pi 3 B, `bcm2710-rpi-3-b.dts` in
  <https://github.com/raspberrypi/linux> (branch `rpi-6.6.y`), node `audio_pins`.
- **[RPI-BCM2837-DOCS]** Raspberry Pi documentation on the BCM2837: the peripherals are those of the
  BCM2835 with the ARM physical base at `0x3F00_0000` instead of `0x2000_0000`
  (<https://www.raspberrypi.com/documentation/computers/processors.html>).

Secondary (implementations, not specifications):

- **[LINUX-CLK-BCM2835]** Linux `drivers/clk/bcm/clk-bcm2835.c`: `CM_PWMCTL` `0x0a0`, `CM_PWMDIV`
  `0x0a4`, 12 fractional divider bits. NetBSD `sys/arch/arm/broadcom/bcm2835_cm.h`: the
  same offsets, PLLD per as 500 MHz.
- **[QEMU-BCM2835]** QEMU 11.1.2 (installed) and its sources: `hw/dma/bcm2835_dma.c`,
  `hw/arm/bcm2835_peripherals.c`, `include/hw/misc/bcm2835_cprman_internals.h`.
- **[CIRCLE-PWM-SOUND]** Circle (<https://github.com/rsta2/circle>), `lib/sound/pwmsoundbasedevice.cpp`
  and `lib/machineinfo.cpp`: a working bare-metal PWM DMA sound driver.
- The Broadcom note *BCM2835 Audio & PWM clocks* (G.J. van Loo, 2013) is the vendor's
  description of the PCM and PWM clock registers. It is referenced by the community
  datasheet errata page (elinux.org, which refused automated access); it was not
  retrieved for this design. The register layout below rests on [BCM2835-PERIPHERALS] §6.3 plus [LINUX-CLK-BCM2835] and
  [QEMU-BCM2835], which agree with each other.

## Hardware summary

### The jack

- Pins. GPIO40 ALT0 is PWM0 and GPIO41 ALT0 is PWM1 ([BCM2835-PERIPHERALS] §9.5 and §6.2). The Pi 3 B
  and the Pi 3 B+ both route the jack from GPIO40 and GPIO41 (`audio_pins`:
  `brcm,pins = <40 41>`, `brcm,function = <4>`, which is ALT0 in the pin controller's
  numbering; [RPI3-DEVICE-TREE] for both boards). GPIO45 (also PWM1 on ALT0) was the right channel on
  the earlier B+ and Pi 2 boards, not on the Pi 3.
- Left and right are swapped relative to the channel numbers. On the Pi 3 B schematic
  ([RPI3B-SCHEMATIC]) `AUD_PWM1` drives buffer input A1, whose output goes to `AUDIO_L`, and
  `AUD_PWM0` drives A2, whose output goes to `AUDIO_R`. So **PWM channel 2 (GPIO41) is
  left and PWM channel 1 (GPIO40) is right**. Circle agrees: its `ArePWMChannelsSwapped()`
  is true for the 3 B and 3 B+ ([CIRCLE-PWM-SOUND], secondary). The Pi 3 B+ schematic was not checked.
  The first hardware test plays one side at a time to confirm.
- Output stage ([RPI3B-SCHEMATIC]). U11 is an NC7WZ16 dual buffer powered from a separate `AUD_3V3`
  rail. Each side then has 220 Ω in series, 100 nF and 100 Ω to ground, a 47 µF coupling
  capacitor and 1.8 kΩ to ground at the jack. Worked out from those values (not
  measured): the low-pass corner is about 23 kHz (220 Ω ∥ 100 Ω = 68.75 Ω with 100 nF),
  and a full-scale signal is about 1 V peak-to-peak unloaded (3.3 V × 100/320), roughly a
  third of that into 32 Ω headphones. The filter is first order, so a PWM carrier at
  44.1 kHz is only about 6 dB down at the jack. That is out of hearing range, but a
  carrier at 11 or 22 kHz would be audible or close to it.

### The PWM block ([BCM2835-PERIPHERALS] chapter 9)

- Base: bus address `0x7E20_C000` (ARM physical `0x3F20_C000` on the BCM2837, [RPI-BCM2837-DOCS]);
  the datasheet gives only offsets, and the base comes from the device tree node
  `pwm@7e20c000` ([RPI3-DEVICE-TREE]).
- Registers (§9.6): `CTL` `0x00`, `STA` `0x04`, `DMAC` `0x08`, `RNG1` `0x10`, `DAT1`
  `0x14`, `FIF1` `0x18`, `RNG2` `0x20`, `DAT2` `0x24`.
- `CTL` bits: `PWEN1` 0, `MODE1` 1, `RPTL1` 2, `SBIT1` 3, `POLA1` 4, `USEF1` 5, `CLRF1` 6,
  `MSEN1` 7, and the same for channel 2 at 8 to 13 and `MSEN2` at 15.
- `STA` bits: `FULL1` 0, `EMPT1` 1, `WERR1` 2, `RERR1` 3, `GAPO1..4` 4 to 7, `BERR` 8,
  `STA1..4` 9 to 12. The error and gap flags are cleared by writing 1.
- `DMAC`: `ENAB` 31, `PANIC` 15:8 (default 7), `DREQ` 7:0 (default 7), both FIFO-level thresholds.
- One FIFO of eight 32-bit words (§9.1) feeds both channels. With `USEF` set on both, the
  words written to `FIF1` alternate between the channels: channel 1 takes words 0, 2, 4…
  and channel 2 words 1, 3, 5… Both channels must then use the same range, and
  `RPTL` must be 0 on both (§9.6, `FIF1`). After the set of channels sharing the FIFO
  changes, clear it (`CLRF1`).
- Modes (§9.4). PWM mode with `MSEN=0` (the default) spreads N high cycles evenly over a
  period of M = `RNG` cycles (the algorithm of §9.3), which pushes the carrier energy
  up towards the clock rate. `MSEN=1` sends one pulse of N cycles per period
  (classic mark/space). The serialiser mode (`MODE=1`) shifts out the word's bits and is
  not useful here. Circle uses `MSEN=0` ([CIRCLE-PWM-SOUND]).
- DMA pacing. "PWM DMA is mapped to DMA channel 5" (§9.5) means DREQ 5 in the DMA
  controller's peripheral map (§4.2.1.3), the `PERMAP` value of the control block.
- Datasheet slips seen while reading (not in the errata page because it was not
  retrieved): in the `CTL` table bits 8 to 13 are labelled "Channel 1" but belong to
  channel 2; `CLRF1` is typed `RO` but is a write-one action; §9.4 refers to "section
  1.3" for the algorithm, which is §9.3.

### Sample rate and resolution

In PWM mode a channel takes one FIFO word per `RNG` clock cycles. So the sample rate is
`fs = f_pwm / RNG`, and a sample is a value from 0 to `RNG`, about `log2(RNG)` bits. A
stereo frame is two FIFO words: right (channel 1) first, then left (channel 2).

The PWM clock is "nominally 100 MHz, but can be varied by the clock manager" (§9.1).
Candidate setups, all with an integer divider (no MASH jitter):

| Clock | Source / divider | 44.1 kHz | 22.05 kHz | 11.025 kHz |
|---|---|---|---|---|
| 19.2 MHz | oscillator / 1 | `RNG` 435 → 44 138 Hz, 8.8 bits | 871 → 22 044 Hz, 9.8 bits | 1741 → 11 028 Hz, 10.8 bits |
| 100 MHz | PLLD per (500 MHz) / 5 | 2268 → 44 092 Hz, 11.1 bits | 4535 → 22 051 Hz, 12.1 bits | 9070 → 11 025.4 Hz, 13.1 bits |
| 250 MHz | PLLD per / 2 (Circle's choice on Pi ≤ 3, [CIRCLE-PWM-SOUND]) | 5669 → 44 100.2 Hz, 12.5 bits | 11338 → 22 049.7 Hz | 22676 → 11 024.9 Hz |

The carrier is at the sample rate, so 11.025 kHz and 22.05 kHz outputs put it in or at
the edge of the audible band, above the jack filter's 23 kHz corner only at 44.1 kHz.
Doom's 11 025 Hz effects are therefore upsampled by the mixer (×4 to 44.1 kHz), not
played at their native rate. An exact 44 100 Hz is possible with a fractional (MASH)
divider, at the cost of the divider jitter §6.3 describes; a 0.02 % rate error is
inaudible, and the mixer resamples to whatever rate the driver reports. Clock and rate
are AUDIO-4: 100 MHz and `RNG` 2268.

PLLD per = 500 MHz on the Pi 3 is from [LINUX-CLK-BCM2835] and Circle; the datasheet does not give PLL
frequencies. P-AUDIO-2 measures the real rate (period interrupts against the generic
timer), so a wrong assumption shows up as a rate error.

### The PWM clock ([BCM2835-PERIPHERALS] §6.3, [LINUX-CLK-BCM2835], [QEMU-BCM2835])

- The PWM clock generator is in the clock manager ("CPRMAN", `cprman@7e101000`, two
  pages, [RPI3-DEVICE-TREE]), at `CM_PWMCTL` `0x7E10_10A0` and `CM_PWMDIV` `0x7E10_10A4`. §6.3 documents
  only the general purpose clocks `CM_GP0..2`; the PWM registers have the same format
  according to [LINUX-CLK-BCM2835] and [QEMU-BCM2835]:
  - `CTL`: `PASSWD` 31:24 (must be `0x5a` on every write), `MASH` 10:9, `FLIP` 8, `BUSY` 7,
    `KILL` 5, `ENAB` 4, `SRC` 3:0 (0 GND, 1 oscillator 19.2 MHz, 2 and 3 test, 4 PLLA per,
    5 PLLC per, 6 PLLD per, 7 HDMI auxiliary, 8 to 15 GND; Table 6-34).
  - `DIV`: `PASSWD` 31:24, `DIVI` 23:12, `DIVF` 11:0 (Table 6-35). Table 6-32 divides
    `DIVF` by 1024 although the field is 12 bits; Linux uses 4096 ([LINUX-CLK-BCM2835]).
  - Sequence (Table 6-34's rules): clear `ENAB`, wait for `BUSY` to clear, write `DIV`,
    write `SRC` and `MASH` with `ENAB` clear, then set `ENAB`. Never change source, divider
    or MASH while `BUSY` is set.
- The same pages hold every other clock generator (UART, EMMC, PCM, the GP clocks) and,
  at `0x7E10_2000`, the PLL controls. Whoever maps them can stop the UART or the SD
  card. That is why the clock is not simply given to the audio driver (AUDIO-2).
- The firmware alternative. `mailbox_v1` already names a `pwm` clock (firmware clock id
  10) and has `get_clock_rate`. Setting it would need `SET_CLOCK_RATE` (`0x0003_8002`),
  which `drivers/mailbox` refuses on purpose ("tags that change clocks or power, which
  have typed functions or wait for per-client policy"), so it would be a new typed
  function. Whether the firmware actually programs the PWM clock on that request is not
  documented: Linux drives the PWM clock through CPRMAN directly ([LINUX-CLK-BCM2835]), not through the
  firmware. It would have to be tried on hardware, and QEMU cannot show it.
- The capability contract already expects a `cprman` component as a firmware-service
  component (contract, device memory section: "later `cprman`, `axiperf` and `vcsm`").

### The DMA controller ([BCM2835-PERIPHERALS] chapter 4)

- 16 channels. Channels 0 to 14 are at bus `0x7E00_7000 + 0x100 × n`, all in one 4 KiB
  page together with the global `INT_STATUS` (`0xfe0`) and `ENABLE` (`0xff0`); channel 15
  is at `0x7EE0_5000` (§4.2). One page holding every channel means a component that
  maps it can program every channel (AUDIO-1).
- Which channels the ARM may use: the device tree's `brcm,dma-channel-mask = <0x7f35>`
  ([RPI3-DEVICE-TREE]): channels 0, 2, 4, 5, 8 to 14. The firmware uses the others. The firmware
  may edit the mask at boot, so it is read from the tree, not hard-coded. Circle uses
  `0x1f35` on Pi 1 to 3 (it leaves 13 and 14 alone; [CIRCLE-PWM-SOUND]).
- Lite channels (§4.5): half the bandwidth, no 2D mode, a 16-bit length (65 536 bytes
  per control block). Which channels are Lite is not listed in §4.5; the `DEBUG`
  register's `LITE` bit (28) says so per channel at run time (Linux and Circle treat 7 to
  14 as Lite). A Lite channel is plenty for 353 KB/s of PWM words.
- Interrupts ([RPI3-DEVICE-TREE]): channels 0 to 10 have their own lines (GPU interrupts 16 to 26);
  channels 11 to 14 share line 27; line 28 is "dma-shared-all". The node lists line 27
  four times; Kickstart issues a line the node repeats once, at its first position, so
  the `dma` driver receives 13 interrupts: channels 0 to 10 at their own number, the
  line of 11 to 14 at 11, `dma-shared-all` at 12 (never enabled: it would also fire for
  the firmware's channels).
- Control block (§4.2.1.1): eight words, 32-byte aligned: `TI`, `SOURCE_AD`, `DEST_AD`,
  `TXFR_LEN`, `STRIDE`, `NEXTCONBK`, two reserved. The channel is started by writing the
  block's bus address to `CONBLK_AD` and setting `CS.ACTIVE`. When a block finishes the
  channel loads `NEXTCONBK`; a zero there stops it. `NEXTCONBK` may be changed only
  while the channel is paused.
- `TI` fields for memory-to-PWM (§4.2.1.2): `INTEN` 0, `WAIT_RESP` 3, `DEST_INC` 4 (clear:
  the FIFO address is fixed), `DEST_DREQ` 6, `SRC_INC` 8, `PERMAP` 20:16 = 5,
  `NO_WIDE_BURSTS` 26. §4.2.1.3: writes to a peripheral must be paced by DREQ, and
  several writes can be in flight before the peripheral drops DREQ; `WAIT_RESP` keeps one
  write in flight, which is the safe setting for an eight-word FIFO with DREQ threshold 7.
  Circle uses `DMAC = ENAB | PANIC 7 | DREQ 7` ([CIRCLE-PWM-SOUND]).
- Bus addresses (§1.2.3, §1.2.4): DMA uses bus addresses. Peripherals are at
  `0x7Ennnnnn`; RAM is seen at the `0xC000_0000` alias, which bypasses the VideoCore L2
  cache (footnote 1: "accesses to memory are routed either via or around the L2 cache
  depending on senior two bits of the bus address"). The repo's device tree says the same
  in `/soc`'s `dma-ranges = <0xc0000000 0x0 0x3f000000>`, and Kickstart already passes a
  driver the bus address of its memory (`DriverInit::memory_bus`).
- Coherency: the DMA controller does not snoop the Cortex-A53 caches. Samples and control
  blocks written through a cacheable mapping must be cleaned to the point of coherency
  before the DMA reads them. In Vesper that is `Frame.CleanData` (contract: Frame cache
  maintenance, 2026-10-12), as the USB host controller does. RAM Frames map `Cacheable`
  only (contract: Frame memory attributes), so the non-cacheable route is closed; one
  `CleanData` per period (about 86 a second at 512 frames per period) costs little.

### Completion: how the player learns a period finished

Each period's control block has `INTEN`, so the channel raises its interrupt as it moves
to the next block. The `dma` driver's interrupt Thread clears `CS.INT` (write 1), reads
`CONBLK_AD` to see which block is now playing and advances the client's `dma_v1`
EventCount by the periods finished; the client (the audio driver) waits on it, refills
the periods behind the playing one and cleans them. `INT_STATUS` gives all channels at
once, for the shared line. `dma_v1.position` reads the same position from `CONBLK_AD`
without an interrupt.

## Doom's sound data and what the mixer must produce

- DMX effects (`DSxxxx` lumps): format 3, rate (almost always 11 025 Hz, some 22 050 Hz in
  PWADs), sample count, unsigned 8-bit mono samples centred on 128
  (`userspace/wood/room/src/platform/host/audio/sfx.rs`, `decode_doom_sfx`). Chocolate
  Doom also skips 16 padding bytes at each end of the sample data (secondary, not
  checked here).
- Eight logical channels (`Platform::sound_start(lump, channel 0..8, vol 0..=127, sep 0..=254)`,
  `sound_stop`, `sound_update`, `sound_is_playing` in
  `userspace/wood/room/src/engine/platform.rs`). Pan law from `gains_from`:
  `left = vol·(254 − sep)/(127·254)`, `right = vol·sep/(127·254)`. Settled in P-AUDIO-4: the
  engine centres a sound at 128 (`NORM_SEP` of `s_sound.c`, `128 − swing·sin`, 32 to
  224); the law, Chocolate Doom's `i_sdlsound.c` one, is symmetric about 127, so a
  centred sound plays at 126 : 128 (0.14 dB). Vanilla's own mixer (linuxdoom
  `i_sound.c`, `sep + 1` against `257 − sep`, squared) is symmetric about 127.5 and
  also plays 128 a little right (0.746 : 0.75). The mixer keeps the law unshifted, so
  host and Vesper pan alike (`mixer::CENTRE_SEPARATION`).
- Music: the host renders the MIDI the engine converts from MUS with `rustysynth` and an
  SF2 SoundFont (`platform/host/audio/music.rs`). That crate uses `std`; Room itself is
  `no_std` with `alloc` now. On Vesper, music is P-AUDIO-5: Vesper's own integer
  synthesiser in a music component (AUDIO-9; section Music below).
- What reaches the hardware: interleaved stereo FIFO words, each a value 0..`RNG`,
  right first. The mixer should not know that. The proposal: clients send signed 16-bit
  interleaved stereo at the rate the driver reports, and the driver converts while
  copying into its DMA ring (`word = ((s + 32768) · RNG) >> 16`, swapping the pair so
  right goes first). Silence is the mid value `RNG/2`.

## Proposed architecture

```
 Wood (program)                    audio (driver, pwm node)          dma (driver, dma node)
 ┌──────────────────────┐  audio_v1 ┌──────────────────────┐ dma_v1 ┌────────────────────┐
 │ game Thread:         │ io-channel│ PWM regs, pins       │ calls  │ DMA page, channel  │
 │  sound_start/update  │──────────▶│ ring of periods      │───────▶│ IRQs, CB building  │
 │ playback Thread:     │◀──────────│ s16 → FIFO words     │◀───────│ per-period events  │
 │  mixer, 8 voices     │ EventCount│ underrun → silence   │EventCnt└────────────────────┘
 └──────────────────────┘           └──────────┬───────────┘
                                               │ clock_v1 (via the node's `clocks` link)
                                    cprman (driver, cprman node): CM_PWMCTL/DIV
                                               │ gpio_v1 (pins 40/41 ALT0 from pinctrl-0)
                                    gpio (existing)
```

The decided options are drawn; each box below names the decision it rests on.

- **`audio` driver** (`drivers/audio-pwm-bcm2835`, written in P-AUDIO-3). Binds to the PWM node
  (`brcm,bcm2835-pwm`, AUDIO-3). Owns the PWM register page. Sets its pins through
  `gpio_v1` from the node's `pinctrl-0` (as `sdhost-bcm2835` does), read from its copy of
  the device tree (`device-tree #true`). Gets the PWM clock through `clock_v1` (AUDIO-2). Owns the ring
  memory, carved from its own `DriverInit.memory`, so it knows each period's bus address
  (`memory_bus` plus offset) without asking the kernel. Configures `RNG1 = RNG2`,
  `CTL = PWEN1|USEF1|PWEN2|USEF2` with `MSEN` per AUDIO-4, `CLRF1` first, `DMAC = ENAB | PANIC 7 |
  DREQ 7`. Exports `audio_v1` (section `audio_v1` below: its threading, refill path and
  open/close behaviour as written).
- **`dma` driver** (`drivers/dma-bcm2835`, AUDIO-1, written in P-AUDIO-2). Binds to
  `brcm,bcm2835-dma`, the only holder of the DMA page and of the channel interrupts.
  Because the BCM2837 has no IOMMU, any DMA programmer can write all of RAM: the `dma`
  driver is in the trusted base like the USB host controller; clients name memory by
  bus address for now (AUDIO-1). As written:
  - *Channels.* The driver reads the node's `brcm,dma-channel-mask` from its copy of the
    device tree (`device-tree #true`); `claim` hands out the lowest granted, unclaimed
    channel whose interrupt the driver holds, resets it (`CS.RESET`), clears its `DEBUG`
    error flags, sets its `ENABLE` bit and reads `DEBUG.LITE`, which caps a block at
    65 532 bytes (16-bit length, whole words) instead of 30 bits.
  - *Control blocks* live in one page of the driver's own memory, eight 32-byte slots per
    channel at 256 bytes × the channel's number. The driver writes a chain there,
    cleans the slots (`Frame.CleanData`) and starts the channel by writing the first
    slot's bus address (`memory_bus` plus its offset) to `CONBLK_AD` and `CS = ACTIVE |
    WAIT_FOR_OUTSTANDING_WRITES`, priority 1, panic priority 15 (Circle's values,
    secondary; the datasheet recommends none). A copy block is `INTEN | WAIT_RESP |
    SRC_INC | DEST_INC`, unpaced (PERMAP 0); a ring period is `INTEN | WAIT_RESP |
    DEST_DREQ | SRC_INC | NO_WIDE_BURSTS | PERMAP(dreq)` with the peripheral's fixed
    FIFO address, and the last period links back to the first. Building and checking
    the chains is the pure library (`src/lib.rs`, host tests `tests/dma.rs`).
  - *Peripheral addresses* come from a table in the driver keyed by DREQ (5: PWM `FIF1`,
    bus `0x7E20_C018`); a client never names one. DREQ 0 is memory. A client may claim
    any DREQ of the table: the PWM node names no `dmas`, so limiting a client to the
    DREQs its node names is a follow-up.
  - *Interrupts and completions.* The driver's first Thread waits on its Notification,
    takes a turn of the component's turnstile (calls take turns with it), reads
    `INT_STATUS` and, for each channel it handed out with `INT` set, reads `CS` and
    `CONBLK_AD`, clears `INT` and `END` (keeping `ACTIVE` while a ring runs), works out
    from `CONBLK_AD` how many blocks finished since the last time, and advances the
    owner's io-channel `EventCount` by that many. Counting from `CONBLK_AD` rather than
    per interrupt survives a late interrupt and QEMU, which raises one interrupt for a
    whole chain. It then acknowledges the handlers that delivered. A handler is first
    enabled when a channel on its line is claimed, so the lines of the firmware's
    channels stay masked. `INT_STATUS` tells channels 11 to 14 apart on their shared
    line.
  - *Stopping* pauses the channel (`ACTIVE` clear), waits up to 1 ms for its writes to be
    answered, and resets it.
- **`cprman` driver** (new, AUDIO-2). Binds to `brcm,bcm2835-cprman`, exports `clock_v1`
  (`set_rate(clock, hz)`, `enable`, `disable`) for the clocks its clients' nodes name in
  `clocks` (`pwm` is `<&clocks 30>`), refusing others. Linked from the PWM node with
  `uses clock_v1 via device clocks { … }`, the same `via` form `fb` uses for `firmware,
  mboxes`.
- **Client transport** (AUDIO-6). An io-channel in transmit mode (`libs/io-channel`): Wood
  submits packets of full PCM buffers from the channel's data pages and gets each back
  when the driver has copied it into the ring. The driver is paced by the DMA, not by
  the client: at each period interrupt it takes as many queued bytes as the period needs
  and completes the packets it emptied, advancing the channel EventCount the client
  waits on. The interface declares the channel (`channel 4;`), and Kickstart provisions
  it per client, as for `input_v1`. As written in P-AUDIO-3: section `audio_v1`.
- **Underrun** (AUDIO-7). A period with too few client frames is filled up with mid-scale
  silence and an underrun counter goes up; the ring never stops while the output is open.
  Opening ramps from 0 to `RNG/2` over one period, closing from the last frame to 0 over
  one period, against the turn-on pop.
- **Mixing** (AUDIO-5). In Wood, in a second Thread (the README's "isochronous playback
  thread"): eight voices of 8-bit DMX data, a fixed-point step resampler (11 025 Hz to the
  reported rate), `gains_from` panning, 32-bit accumulation, clipping to 16 bits. The game
  Thread only changes voice state (start, stop, volume, separation) through a small
  lock-free table; the playback Thread waits on the channel EventCount and keeps two or
  three buffers queued. The mixer is pure `no_std` code in Room, shared with nothing
  platform-specific, so it is host-testable and could also replace the rodio voice path
  on the host later. As written in P-AUDIO-4:
  - *Mixer* (`room::engine::sound::mixer`). `Mixer` holds eight voices, each a sound,
    a 32.32 position and step (`step = rate·2³²·1000 / output mHz`, 0.250 04 for
    11 025 Hz at 44 091.71 Hz) and two 16.16 gains (`gains`, the law above); a frame is
    each voice's sample interpolated linearly between its two neighbours, times its
    gains, summed in 32 bits and clipped to 16. A voice ends when its position leaves
    the last sample. Lumps are read as the host reads them (`dmx_samples`: no format
    check, the 16 padding bytes at each end played).
  - *Sharing* (`SharedVoices`). The engine's lump lives in its zone cache and may be
    purged, so `start` copies each distinct sound once into a `SoundBank` (atomic
    pointers, never freed; 55 lumps, 535 kB in the shareware IWAD) and stores the
    channel's levels, then its command word (a sequence number and the sound's bank
    index), with release. `Mixer::mix_shared` loads each command with acquire, starts
    or stops voices whose sequence changed, applies the current levels to the rest,
    mixes, and stores the sequence of every idle voice as "finished".
    `is_playing` is a command with a sound whose sequence is not finished, so it is
    true from `start` on, false from `stop` on, and false one buffer after the sound
    ran out. No lock, no wait on the game Thread.
  - *Playback Thread* (Wood's `sound.rs`). A further Thread of the program
    (`driver_threads!`, high priority), on the 32 KiB stack Kickstart gives it; the
    mixer writes straight into the io-channel's data pages. It waits on Wood's
    `EventCount` for `sound_init`, then calls `rate`, takes the MIDI synthesiser at that rate,
    queues its first 8 buffers and only then calls `open` (it is the only Thread calling
    `audio_v1`, whose import area serves one Thread at a time), and answers; on a
    missing driver or `busy` it logs once and the engine runs silent. It keeps 8 buffers
    of 512 frames (93 ms) queued: each packet back is mixed into and put again. On
    `sound_shutdown` it stops refilling, calls `close` right after the last packet, takes
    the rest back and answers again.
- **Scheduling** (AUDIO-8 and its follow-ups AUDIO-11 to AUDIO-15). The driver's ring of 4 periods (46 ms) and
  Wood's queue of 8 buffers (93 ms) cover scheduling jitter. The root dispatcher runs the
  playback Thread at high priority, so a buffer coming back wakes it ahead of the
  engine, the compositor and the lava lamp instead of after their 10 ms slices. The
  isochronous scheduler in the Future work of
  [scheduling-decisions.md](scheduling-decisions.md) is still not needed.

### `audio_v1` (written in P-AUDIO-3)

`interfaces/audio/audio_v1.if`, a prototype edited in place: `local`,
`badged;` (the driver tells clients and their io-channels apart by the badge of their
keys) and `channel 4;` (a control page and four data pages, 4096 frames, per client).

- `rate() returns (card32 numerator, card32 denominator)`: the exact rate in Hz, the PWM
  clock over the range, 100 000 000 / 2268 on the Pi 3.
- `open() raises (busy)`: the caller gets the output; `busy` while another client has
  it, or it is still closing. Resets the underrun count.
- `close() raises (not_open)`: plays out what the caller queued, ramps down, stops;
  returns once the output is off and every packet is back. `not_open` for a caller that
  does not have the output open.
- `underruns() returns (card32 periods)`: periods since the last `open` that were filled
  up with silence, counted from the first packet after `open` until `close`.

Channel semantics (transmit mode). A packet names 1 to 8 buffers of the data pages, each
a whole number of 4-byte frames (left then right, signed 16-bit little-endian) at a
4-byte aligned address; the driver refuses anything else by handing the packet back at
once with every record cut to 0 bytes. The client puts packets and never rings the
driver: the refill Thread looks at the submit FIFO once per period. A packet comes back
on the completion FIFO, with the channel's EventCount advanced, once the driver copied
its last frame into the ring, so a packet back is a buffer free to refill; records are
cut to the bytes taken (whole, except what `close` cuts off). Latency from a packet's
completion to its sound is at most the ring, four periods (46 ms). The control page's
FIFOs have 64 slots each (`CHANNEL_SLOTS` of `libaudio-channel`, which holds the channel's layout and the client frame): 32 single-buffer packets in flight.

Threading. One Thread, the driver's first, is the refill Thread; it alone touches the
PWM block, the ring and `dma_v1`. The `audio_v1` calls run on their callers' Threads (PPC)
and only hand requests over through atomics and two driver-private EventCounts: `open`
claims the output (compare-and-swap of the owner) and advances a doorbell the refill
Thread sleeps on while the output is closed; `close` sets a closing flag and waits on a
"closed" EventCount the refill Thread advances once the output is off. While the output
is open the refill Thread sleeps on `dma_v1`'s EventCount only (one advance per finished
period), and sees `close` at the next period, within 12 ms. No Turnstile is needed:
nothing the calls touch is shared beyond those atomics.

Refill path (`src/stream.rs`, host tests `tests/stream.rs`). The ring is 4 periods of 512
frames, one page each. At `open` every slot is filled: period 0 ramps from 0 up to
`RNG/2`, periods 1 to 3 come from the client's queue; then the PWM is set up and
`dma_v1.start_ring` started (§9.6: channels stopped, `RNG1 = RNG2`, `CLRF1`, `DMAC`, then
`PWEN`/`USEF`). When the EventCount says `n` periods finished in all, `stream::Ring`
names the periods to write: the slots the DMA left take the periods after the ones
already written, never the slot playing; if the DMA came round to a slot first, the
periods it replayed are counted late. Each period is filled by `Stream::fill`: packets in
order, records in order, each frame converted to `[word(right), word(left)]` with
`word = ((s + 32768) · RNG) >> 16` (0 for -32768, `RNG/2` for 0, `RNG - 1` for 32767),
then `CleanData` on the slot. Too few frames: the rest of the period is silence (`RNG/2`)
and, once a packet has come since `open`, it counts as an underrun (AUDIO-7).

Open and close. `close` does not cut the stream: the refill Thread keeps taking the
queued packets (`Stream::drain`, the end of the stream is no underrun), at most 8 periods
(the frames the data pages hold, so a client that keeps sending cannot hold `close`
forever; packets after that come back cut). The first period that finds nothing queued
gets the ramp from the last frame's words down to 0, the periods after it zeros; once
the DMA has finished the ramp the driver stops the channel (`dma_v1.stop`), the PWM
channels and `DMAC`, hands back anything put meanwhile, and traces the stream (frames,
underruns, late periods, packets back; on the board the rate measured from the period
completions against `CNTVCT_EL0`, the `STA` flags and `dma_v1.errors`). A client that
wants its tail played closes right after its last packet; one that waits for every
packet first leaves a silent period behind it, which counts as an underrun.

### `dma_v1` (written in P-AUDIO-2, AUDIO-1)

`interfaces/dma/dma_v1.if`, a prototype edited in place. It is `local`
and `badged;` (the driver tells clients apart by the badge of their keys) and declares
`channel 1;`: Kickstart provisions an io-channel per client, and the driver advances its
`EventCount` by one for every finished control block on the client's channels (a period
of a ring, a block of a copy); the io-channel's FIFOs carry nothing yet. The functions
(`dma_channel` is the channel's number; `channel` is a Meddle keyword):

- `claim(dreq) returns (dma_channel)`: a channel for the peripheral of `dreq` (5 is
  PWM) or for memory (0); raises `no_channel` or `unknown_request`.
- `copy(dma_channel, source, destination, block_bytes, blocks)`: a finite chain of up to
  eight linked blocks, unpaced, each with its interrupt (QEMU tests, and the capture
  mode of P-AUDIO-3).
- `start_ring(dma_channel, ring, period_bytes, periods)`: a circular chain of up to
  eight periods into the channel's peripheral FIFO, paced by its DREQ; raises
  `unknown_request` on a memory channel.
- `position(dma_channel) returns (block)`: the block the channel is on, or the chain's
  length once it has ended or was stopped.
- `stop(dma_channel)`, `release(dma_channel)`, and `errors(dma_channel) returns (bits)`:
  the `DEBUG` error flags (bits 0 to 2) and `CS.ERROR` (bit 3) since the chain started.
- `status(dma_channel) returns (control_status)`: the channel's `CS` as it reads now, for
  diagnostics (a stalled ring paused on its DREQ waits on its peripheral).
- Every function raises `not_owner` for a channel the caller did not claim; `copy` and
  `start_ring` raise `busy` while a chain runs and `bad_transfer` for a length that is
  zero, not whole words or over the channel's limit, an unaligned or wrapping address,
  or more than eight blocks.

Coherency rules for clients (the controller does not snoop the CPU caches): clean what
the DMA reads (`Frame.CleanData`) before starting the chain or, for a ring, before the
period comes round again; clean and invalidate (`Frame.CleanInvalidateData`) what the
DMA writes before starting, so no dirty line is written back over its bytes, and
invalidate it again before reading it. Memory is named by its bus address,
`DriverInit::memory_bus` plus the offset into the client's memory.

Checking that a client's ranges are RAM it owns (lent Frames with `GRANT` and
`Frame.GetAddress`, AUDIO-1) waits for an untrusted client.

## Music (P-AUDIO-5, research for AUDIO-9)

Research for AUDIO-9, written 2026-10-28 before it was answered (the answer, option 2 as a
separate component, is in section Decisions; what was built is subsection "The
synthesiser as built" below). Sources for this section are listed at its end
(Music sources); sizes and counts marked "measured" were taken from the files in the
repository with throwaway scripts (`/tmp/music-prep/`), not from documentation.

### What there is to play

- **The engine side** (`room/src/engine/interface/sound.rs`). `I_RegisterSong` converts
  the MUS lump to a Standard MIDI File (`room::engine::sound::mus2midi`: one track, 70
  ticks per quarter at 500 000 µs, so one MIDI tick is one MUS tick, 1/140 s; MUS channel
  15 becomes MIDI channel 9). `I_PlaySong` hands the bytes to `Platform::music_play(midi,
  looping)`, borrowed for the call ("the platform copies what it needs"). The other
  hooks are `music_init`, `music_stop`, `music_pause`, `music_resume`,
  `music_set_volume(0..=127)` and `music_is_playing`; on Vesper they are the silent
  defaults of `room/src/engine/platform.rs`.
- **The host** renders the MIDI with `rustysynth` 1 (MIT, `std`, `f32`) and the Roland
  SC-55 SoundFont v1.2b at 44 100 Hz in blocks of 512 frames
  (`room/src/platform/host/audio/music.rs`), through rodio.
- **The shareware IWAD's music** (measured, `userspace/wood/wad/doom1.wad`): 13 MUS
  lumps, 262 429 bytes. Played once through, they last 1 789 s (29.8 min): `D_E1M1` 96 s,
  `D_E1M2` 155 s, `D_E1M3` 272 s, `D_E1M4` 171 s, `D_E1M5` 164 s, `D_E1M6` 84 s,
  `D_E1M7` 151 s, `D_E1M8` 152 s, `D_E1M9` 137 s, `D_INTER` 201 s, `D_VICTOR` 192 s,
  `D_INTRO` and `D_INTROA` 7 s each. At most 15 notes sound at once (key-on without
  key-off, `D_INTRO`; 6 to 12 in the level tracks). Together the tracks use 37 melodic
  programs and 23 percussion notes (the MUS headers' instrument lists: 0, 6, 7, 10, 11,
  15, 18, 29 to 34, 37, 38, 40 to 42, 44 to 48, 51, 52, 62, 63, 81, 82, 92, 94, 102,
  108, 117 to 120; drums 35, 36, 38, 40 to 53, 55, 57, 59, 75, 80, 81).
- **The instrument data the original game used**: the IWAD's `GENMIDI` lump (11 908
  bytes, header `#OPL_II#`, 128 melodic and 47 percussion OPL2 instruments with names,
  some two-voice) and `DMXGUS` (5 342 bytes, the Gravis Ultrasound patch map). Vanilla
  Doom played music through the DMX library on an OPL2/OPL3 (AdLib, Sound Blaster),
  a GUS or a General MIDI device; the OPL path with GENMIDI is the sound most players
  know.
- **Looping and tempo.** A MUS song has one fixed tempo (140 ticks/s) and loops from
  its start, so a song is a flat, fixed timeline: any sequencer only needs "events at
  tick N" and a restart. At the output rate a tick is 44 091.71 / 140 = 314.94 frames.

### Constraints that shape the options

- **Integer-only execution** ([FP/SIMD design, SIMD-18](simd-design.md#simd-18-fpsimd-per-addressspace)): components
  build soft-float, `CPACR_EL1` traps FP/SIMD at EL0 and EL1, no FP state is saved. An
  `f32` operation compiles to a `compiler-builtins` call (tens of cycles each). FP/SIMD
  per AddressSpace is designed but not implemented ([simd-design.md](simd-design.md)).
  Until it is, this holds for every component, and it stays true for the synthesiser.
- **CPU.** The Pi 3 B's Cortex-A53 runs at 600 to 1 200 MHz (`arm_freq` 1 200,
  `arm_freq_min` 600 in the `config.txt` defaults [RPI-CONFIG-TXT]; Vesper does not set the ARM clock
  through the mailbox, so which of the two the board runs at under Vesper is unmeasured
  and must be checked before any budget is trusted). The kernel is single-core: the
  engine Thread (35 tics/s, plus rendering), Wood's playback Thread, the compositor and
  the drivers share one core.
- **Image size and boot time.** The per-component archive limit of 2 047 pages is
  lifted (Kickstart gives archive tables their own 14-bit guards, archives up to 2^18
  pages, about 1 GiB), so a large resource is possible. What a resource still costs: the
  boot image grows by its size; on the board chainboot sends the image over the PL011
  at 115 200 baud, 11 520 bytes/s (8N1), so every MiB adds about 91 s to each boot
  (the 9.9 MiB SC-55 file adds about 15 minutes; the image is about 5 MB today, about 7
  minutes); and the image is loaded into RAM beside the boot Untyped (128 MiB).
  Resources reach a component as mapped pages of the image (`ResourceRecord`
  base and length in Kickstart's `DriverInit`), not as copies in its memory, so they do
  not use Wood's 16 MiB (12 MiB heap, 2 MiB engine stack); state parsed from them does.
- **The playback Thread** (P-AUDIO-4) already mixes 8 buffers of 512 frames (11.6 ms each)
  ahead; a music renderer that fills the same buffers has 11.6 ms of wall time per
  buffer, shared with everything else on the core.

### Option 1: OPL emulation with GENMIDI (what vanilla Doom did)

- **How Chocolate Doom does it.** `src/i_oplmusic.c` [CHOCOLATE-DOOM-OPLMUSIC] (GPL-2.0-or-later) loads the
  `GENMIDI` lump, reads a MIDI file (`src/midifile.c`, Chocolate Doom also converts MUS
  to MIDI first) and drives an OPL chip: 9 voices in OPL2 mode, 18 in OPL3 mode
  (`num_opl_voices`), DMX's voice allocation and its quirks per driver version
  (`opl_drv_ver`, default `opl_doom_1_9`), fixed-pitch and two-voice instruments
  (`GENMIDI_FLAG_FIXED`, `GENMIDI_FLAG_2VOICE`), percussion from the 47 GENMIDI drum
  instruments. Timing goes through OPL timer callbacks in microseconds (`OPL_SetCallback`,
  `us = nticks · us_per_beat / ticks_per_beat`) that the SDL backend (`opl/opl_sdl.c`)
  advances by the samples it renders, so the music clock is the audio clock. Its only
  floating point is `OPL_AdjustCallbacks((float) us_per_beat / tempo)` on a tempo
  change, which MUS songs never have (one tempo meta event at the start).
- **The emulator.** Chocolate Doom now vendors **Nuked-OPL3 1.8 in the "fast" fork**
  (`opl/opl3.c`, `opl3.h`, `wf_rom.h`; LGPL-2.1-or-later; "bit-exact
  performance-optimized fork", [CHOCOLATE-DOOM-OPL3], [NUKED-OPL3-FAST]); earlier releases used DOSBox's DBOPL
  (GPL-2.0). Nuked-OPL3 is a cycle-accurate integer emulation (log-sine and exponent
  ROM tables, integer envelope and phase generators); its only floating point is the
  `OPL_SIN` table of the optional stereo extension (`OPL_ENABLE_STEREOEXT`, off by
  default). The chip runs at its native rate, 49 716 Hz; `OPL3_GenerateResampled`
  turns that into any output rate with an integer linear interpolation (`rateratio`,
  `RSM_FRAC` 10). The chip state is one `opl3_chip` (18 channels, 36 slots, a 1 024-entry
  write buffer), a few tens of KiB; the tables 16 KiB.
- **Rust ports** (crates.io, checked 2026-10-28; none of their code was built or run):
  - `nuked-opl3` 0.1.0 [NUKED-OPL3-CRATE] (LGPL-2.1-or-later): a pure-Rust port of Nuked-OPL3 with the
    fast fork's optimisations, "bit-identical output to the C reference". The chip core
    (`src/core.rs`) is integer (its one `f64` is the stereo-extension sine); the crate
    uses `std` paths (`std::mem`, `std::marker`) and its `Opl3Device` wrapper keeps
    timers in `f64`, so a `no_std` use needs the core with `std::` changed to `core::`
    (a small patch or a vendored copy) and without the wrapper.
  - `oplon` 1.0.0 [OPLON-CRATE] (MIT): "no_std, integer-only" clean-room OPL2/OPL3 core, no heap,
    `forbid(unsafe_code)`, ROM tables generated at compile time, 4-point cubic
    resampling to the output rate. Not bit-exact: its author reports a median spectral
    cosine of about 0.99 against Nuked-OPL3 and DBOPL driven with Doom VGM register
    streams, levels within a few tenths of a dB.
  - `opl-emu` 0.4.2 (GPL-3.0, incompatible with Room's GPL-2.0-only licence, uses
    `libm`), `opl-audio` 0.1.0 (MIT/Apache, its own MIDI-to-OPL renderer and OPL2 core,
    `f32` in places), `opl3-rs` (LGPL, C bindings): not suitable as they are.
  - No Rust port of `i_oplmusic.c` was found; the GENMIDI voice allocator (1 906 lines
    of C, plus 838 in `midifile.c`, much of it reusable as a simple single-track SMF
    reader since `mus2midi` writes one track) is the part to port, into Room (GPL-2.0;
    the source is GPL-2.0-or-later).
- **CPU (estimate).** The fast fork's README [NUKED-OPL3-FAST] reports, on an unnamed x86-64 at
  GCC `-O2`, 2.7 s to render a dense 3.5-minute VGM (upstream 4.3 s): about 260 ns per
  native sample, 1.3 % of that core in real time. A Cortex-A53 (in-order, dual issue)
  at 1.2 GHz is assumed 5 to 10 times slower per sample on this branchy integer code
  than a current desktop core: about 6 % to 13 % of the core for an OPL3 at 49 716 Hz,
  twice that at 600 MHz. Doom's tracks are lighter than a dense VGM (at most 15 notes,
  9 voices in OPL2 mode) and the fork skips silent slots, so the real figure should sit
  at the low end; it is the first thing P-AUDIO-9 measures on the board. Resampling to
  44 091.71 Hz adds one interpolation per frame. (A host benchmark of the vendored
  C was not run for this research.)
- **Size.** `GENMIDI` is already in the IWAD (no new resource, no boot time); the code
  is the emulator (`opl3.c` 1 938 lines of C; the Rust `core.rs` of `nuked-opl3` 1 518
  lines) and the allocator. Licences: Nuked-OPL3 LGPL-2.1-or-later may be used under
  the GPL-2.0 (LGPL 2.1 section 3), `oplon` MIT.
- **Fidelity.** Authentic: this is the music of a DOS Doom on a Sound Blaster
  (OPL2, or OPL3 with `opl3` mode as in Chocolate Doom's `-opl3`). It is a different
  sound from the host build's SC-55 rendering.

### Option 2: integer SoundFont wavetable synthesiser

- **Existing crates.** No integer or `no_std` SoundFont synthesiser was found.
  `rustysynth` 1.3.8 [RUSTYSYNTH-CRATE] (MIT, the host's) is `f32` with `std` (`io::Read`, `Arc`)
  and has per-voice biquad filters, LFOs, modulation envelopes, chorus and reverb;
  `rustysynth-ext`, `magnetite_midi` (MIT, 503 `f32`/`f64` uses), `xsynth-core`
  (LGPL-3.0), `oxisynth` (FluidSynth port), `tsf` (TinySoundFont bindings, C, float),
  `fluidlite` (C, float) are all floating point. The `soundfont` crate (MIT) only
  parses SF2.
- **rustysynth on soft-float** (estimate): about 20 float operations per voice per
  frame (interpolation, filter, envelope, panning) plus about 50 per frame for reverb and
  chorus; at 16 voices about 370 soft-float calls per frame, at an assumed 15 to 40
  cycles each 5 500 to 15 000 cycles per frame, 240 M to 650 M cycles per second at
  44 091.71 Hz: 20 % to over 50 % of the core at 1.2 GHz, and it still needs a `no_std`
  port. Not viable.
- **An integer synthesiser written for Room** (`no_std`, beside the P-AUDIO-4 mixer): per voice
  a 32.32 sample position and step (from key, root key, tuning and pitch bend through a
  cent-to-ratio table), linear interpolation of 16-bit samples with the SF2 loop
  points, the volume envelope (delay, attack, hold, decay, sustain, release) stepped in
  integer per block of frames, velocity and channel volume/expression as integer
  attenuation (centibel table), panning with the P-AUDIO-4 gain law; a General MIDI
  sequencer for the SMF that `mus2midi` produces. Left out at first: the low-pass
  filter (or a cheap one-pole integer filter), modulation envelope, vibrato/tremolo
  LFOs, chorus and reverb. Estimated 25 to 40 cycles per voice per frame: at 24 voices
  (notes plus release tails) about 26 M to 42 M cycles per second, 2 % to 4 % of the core
  at 1.2 GHz; half that rendering at 22 045.85 Hz (half the output rate) and
  interpolating up. The work is a new synthesiser of about 1 500 to 2 500 lines and its
  host tests; its sound is close to but not the same as the host's (no filter, no
  effects), and comparable against `rustysynth` on the host.
- **The SoundFont** (measured with a throwaway SF2 walker over `pdta`/`shdr`):
  - SC-55 v1.2b: 10 386 170 bytes, 10 234 772 of them sample data, 137 presets, 682
    samples. Bank 0 with the standard drum kit uses 8.6 MB of samples. The 37 programs
    and 23 drum notes of the shareware tracks use 223 samples, 4.26 MB: a trimmed SF2
    built on the host (a build-time tool) would be about 4.3 MB, about 6.5 minutes of
    chainboot; the full file about 15 minutes. Licence: **none declared** upstream; the
    samples are Roland's ("use and redistribution ... may be subject to Roland's terms",
    `room/soundfonts/SC55Soundfont-1.2b/README.md`). Bundling it into a Vesper image that
    is published is a redistribution question for the maintainer.
  - GeneralUser GS 2.0.3 [GENERALUSER-GS]: 32 319 396 bytes, licence allows bundling and
    modification in software ("Please feel free to use it in your software projects, and
    to modify the SoundFont bank"); trimmed to Doom's programs it would be far smaller
    (not measured).
  - Samples could be stored as 8-bit (half the size, audible noise floor) or kept
    16-bit; a trimmed bank also needs re-trimming for a registered or Doom II IWAD,
    whose tracks use other programs (only the full bank avoids that).
- **Memory.** Samples are read in place from the mapped resource; parsed presets,
  instruments and zones are well under 1 MiB of Wood's heap.

### Option 3: pre-rendered music

Render every track once on the host (rustysynth and the SC-55, the host's exact sound)
into a resource and play it back as one more mixer voice. Playback is trivial integer
code (an ADPCM decoder is about 100 lines), the CPU cost is negligible, and pause,
resume, volume and looping are a position and a gain. The cost is size, for the 1 789 s
of the shareware tracks (computed):

| Format | Bytes/s | Shareware total | Chainboot time added |
|---|---|---|---|
| s16 stereo, 22 050 Hz | 88 200 | 158 MB | over 3.8 h |
| IMA ADPCM stereo, 22 050 Hz | 22 050 | 39.5 MB | 57 min |
| IMA ADPCM mono, 22 050 Hz | 11 025 | 19.7 MB | 29 min |
| IMA ADPCM mono, 11 025 Hz | 5 513 | 9.9 MB | 14 min |

Better codecs (Vorbis through the integer Tremor decoder, C) would reach about 7 MB at
32 kbit/s, at the cost of a C dependency. Every IWAD needs its own rendering, made on
the host from that IWAD at build time; the SC-55 licence question applies to the
rendered audio as well. Fidelity is the host's, minus the codec.

### Option 4: allow floating point in this component

Run `rustysynth` (after a `no_std` port) with hardware FP. The kernel side is now
designed: FP/SIMD per AddressSpace, with per-Thread state switched eagerly
([simd-design.md](simd-design.md), not implemented yet). Wood (with Room) would be built
for the hard-float target and listed among the FP components. The float cost would still
be about 10 % to 25 % of the core by the operation counts above at native speed. Listed
for completeness. The synthesiser stays integer-only.

### Option 5: placement and timing (applies to options 1 to 3)

- **Where the synthesiser runs.** (a) In Wood's playback Thread, rendering music into
  the same 512-frame buffer before the effect voices are added: no new component, one
  clock, one `audio_v1` client. (b) A separate `music` component: `audio_v1` takes one
  client (`busy`), so it would need either a mixing service or to hand rendered buffers
  to Wood, adding a hop for no gain while Wood is the only player. (a) fits AUDIO-5.
- **Hand-over from the engine.** As `SharedVoices` does for effects: `music_play` copies
  the MIDI bytes (largest shareware song: `D_E1M8`, 59 535 bytes of MUS) into a buffer
  of Wood's heap and publishes it with a sequence number; stop, pause, resume and volume
  are atomic words; `music_is_playing` reads a "finished" word. The engine Thread never
  waits.
- **Timing from the audio clock.** The sequencer advances by frames rendered (314.94
  frames per tick, a fixed-point accumulator), as Chocolate Doom's OPL callbacks
  advance by samples rendered: no drift against the output, no dependence on the
  engine's 35 tics/s, and a deterministic render that host tests can hash.
- **Output rate.** Option 1 runs the chip at 49 716 Hz and interpolates to 44 091.71 Hz
  (or, cheaper, renders at the output rate directly with `oplon`, which resamples
  internally). Option 2 can render at the output rate or at half of it and interpolate.

### The synthesiser as built

Built 2026-10-28 after AUDIO-9 (option 2; AUDIO-17, AUDIO-18, AUDIO-19) in
P-AUDIO-5, host-tested; it runs on Vesper in the component below, and on the board
in P-AUDIO-9 and P-AUDIO-10.

- **Where.** `userspace/synth`, crate `vesper-synth` in the Vesper workspace
  (`no_std` + `alloc`, no dependencies), for the music component (AUDIO-16). Not in Room: the
  host keeps `rustysynth` (AUDIO-19). Room's `mus2midi` (now `pub`) stays the MIDI source.
- **Modules.** `sf2` reads the SoundFont in place (RIFF `sfbk`, `INFO`, `sdta/smpl`, the
  nine `pdta` arrays, index checks; records decoded on access, sample points read from
  the file's bytes, so on Vesper from the mapped resource). `bank` resolves presets and
  instruments into zones at load: the global zone under each local zone (a local
  generator replaces it), key and velocity ranges, and at note-on the voice value of a
  generator is the instrument zone's (or the default) plus the preset zone's offset for
  the generators presets may offset (SoundFont 2.04 sections 8.5, 9.4). `channel` holds
  the MIDI state: program and bank select (applied at program change; channel 10 plays
  bank 128), volume (CC 7), expression (CC 11), pan (CC 10), pitch bend with its range
  (registered parameter 0 through CC 101/100/6/38), sustain (CC 64), reset all
  controllers (CC 121), all sound off (CC 120), all notes off (CC 123, and 124 to 127).
  `voice` plays one sample; `envelope` is the volume envelope; `synth` holds 16 channels
  and the voices; `smf` and `sequencer` play a MIDI file; `trim` is AUDIO-17's trimming.
- **Fixed point.** Sample positions and steps are 32.32 (absolute sample-point indices),
  interpolation is linear with 15 bits of fraction. The output rate is an exact fraction
  `numerator / denominator` Hz (`Rate`, the one the client opens at: 100 000 000 / 2268 on
  the Pi 3), so the step is `sample_rate * denominator / numerator * 2^(cents/1200)` in
  integer arithmetic. Pitch in cents is `(key - root) * scaleTuning +
  coarseTune * 100 + fineTune + the sample's correction + the channel's bend`; the step
  is recomputed only when the bend changes. Levels are attenuations in centibels (Q16 in
  the envelope); gains are Q16, pan gains Q15. The envelope and the gains move on a grid
  of 64-frame blocks counted from the synthesiser's reset: at each grid point (or at a
  voice's first frame) a voice advances its envelope to the next point and ramps its
  left and right gains linearly to the level there (no zipper noise). Because the grid,
  not the render calls, sets the ramps, the output is the same however the frames are
  split into calls (one frame at a time, 512, or as the sequencer splits them at
  events). Voices sum in 32 bits, then a master gain (volume 0 to 127, and the half of
  `rustysynth`'s default master volume) and one clip to s16. `render` writes interleaved
  s16; `mix` adds into an i32 buffer unclipped.
- **Tables** (generated by `build.rs` on the build host; the library only indexes and
  interpolates them, about 11 KiB of read-only data): `2^(c/1200)` for one octave of cents
  in Q2.30 (1 200 entries, used for pitch steps and timecents), linear gain of 0 to 960
  centibels in Q16 (961), the concave curve `400 log10(127/v)` centibels for velocity,
  volume and expression (128, the SoundFont default modulators' curve), constant-power
  pan in Q15 (1 001).
- **Levels and envelope.** `initialAttenuation` counts 0.4 of its value (as in EMU
  hardware, FluidSynth and `rustysynth`). Delay, attack (linear in amplitude), hold
  (scaled by `keynumToVolEnvHold`), decay (scaled by `keynumToVolEnvDecay`) to the
  sustain level, release; decay and release fall linearly in centibels, 800 cB over the
  stage's time, the slope `rustysynth` uses (`exp(-9.226 t / time)`). Times are clamped
  to -12 000 to 8 000 timecents. A voice ends when its release reaches 96 dB, when a
  non-looping sample runs out, or when it decays to a sustain level of 96 dB.
- **Loops.** `sampleModes` 0 plays once, 1 loops for as long as the voice sounds, 3
  loops until release and then plays on to the sample's end; the address offset
  generators (fine and coarse) move start, end and loop points.
- **Voices.** 32 (`POLYPHONY`; the shareware tracks hold at most 15 notes). A note-on
  starts one voice per matching (preset zone, instrument zone) pair; when all are busy it
  takes, in order, a released voice before a held one, then the quietest, then the
  oldest. A new voice with an exclusive class cuts the channel's voices of that class
  over 64 frames (the hi-hats).
- **Sequencer.** Standard MIDI Files of format 0 and 1 with ticks-per-quarter division
  (SMPTE refused), running status, tempo meta events, the tracks merged by tick (ties in
  track order), sysex and other meta events skipped. Time is 32.32 frames from the song's
  start: an event at tick `t` falls at `segment_start + (t - segment_tick) *
  frames_per_tick`, with `frames_per_tick = rate * tempo / (division * 10^6)` (314.94 for
  `mus2midi`'s 70 ticks per quarter at 500 000 µs and the output rate), and is handled
  before the first frame at or after it. At the end tick a looping song restarts with
  the fraction past the end kept (no drift), the notes released; a non-looping one stops
  and its notes ring out. `pause` renders silence and holds everything; `stop` releases.
- **Left out** (documented in the crate): the low-pass filter (`initialFilterFc` and `Q`
  are ignored, so some instruments sound brighter than on the host), the modulation
  envelope, the vibrato and modulation LFOs, the files' modulator lists (only the default
  velocity, volume, expression, pan and pitch-wheel behaviour is built in, CC 1
  modulation is ignored), chorus and reverb (CC 91/93 ignored), 24-bit `sm24` data, ROM
  samples.
- **No floating point.** `#![deny(clippy::float_arithmetic)]` in the crate; the host
  test `library_source_has_no_floating_point` fails on any `f32`/`f64` or float literal
  in `src/`; `just _synth-no-float` builds the crate for the Vesper target and fails if
  its object code references a soft-float routine (`__addsf3`, `__divdf3`, `__floatsisf`,
  comparisons and conversions), checking the pattern against the core library, which
  references 14 of them. The check is on the library's own code; the music component's
  ELF (the component below) should be checked the same way.
- **The trimmed bank** (AUDIO-17): `just _wood-soundfont` runs the host tool
  `userspace/wood/tools/sf2-trim` (`sf2-trim`): it reads the IWAD's 13 MUS lumps,
  converts them with `mus2midi`, collects the melodic programs and percussion notes the
  note-ons sound (37 programs and 23 drum notes, the lists of section "What there is to
  play"), keeps the presets those resolve to (as the synthesiser resolves them), the
  percussion preset cut to the zones of the notes used, and the instruments, samples
  and sample data that remain, and writes `target/wood/sc55-doom1.sf2` (a build
  artifact, not committed): 4 299 638 bytes (4 262 322 of sample data), 38 of 137
  presets, 51 of 188 instruments, 223 of 682 samples, 88 preset and 422 instrument
  zones. At 11 520 bytes/s that is about 6.2 minutes of chainboot. The file is a valid
  SoundFont 2 (`INFO` copied, terminal records, 46 zero points after each sample);
  `rustysynth` loads it. Parsed, its zones take about 70 KiB of heap.
- **Compared with `rustysynth`** (host test, same trimmed bank, 44 100 Hz, 20 s, loudness
  of each 100 ms window in dB): correlation 0.94 (`D_E1M1`), 0.96 (`D_E1M2`), 0.88
  (`D_INTER`); overall level 1.4 to 2.5 dB below `rustysynth`. The first 10 s of
  `D_E1M1` peak at 7 600 (about -12.7 dBFS), so there is headroom for the effects on top.
- **On the host, opt-in** (AUDIO-19's clarification): Room's feature `vesper-synth`
  (`cd userspace/wood/room && cargo run --release --features vesper-synth -- -iwad
  ../wad/doom1.wad`) renders the host's music with this synthesiser instead of
  `rustysynth`, from the same SoundFont the host loads, for listening checks; the
  default build is unchanged.
- **Not measured yet:** the CPU cost on the Cortex-A53 (P-AUDIO-9).

### `midi_synth_v1` and the synthesiser component

Built 2026-10-28 after AUDIO-10, in P-AUDIO-5; checked in QEMU, not on the board.

- **The component** `userspace/midi-synth` (binary `midi-synth`, instance
  `midi_synth` in wood-test): a program with no imports, a 4 MiB RAM Untyped (one 2 MiB
  Frame of heap, a TLSF as Wood's) and the trimmed SC-55 as its `resource`
  (`target/wood/sc55-doom1.sf2`, written by `just _wood-soundfont`, which `build-wood`
  runs first). At start it parses the bank from the resource mapping (zones on the heap,
  samples read in place), then says the exports can be served; its Thread then sleeps.
  The work runs in the exports, on the caller's Thread and Time.
- **The interface** (`interfaces/midi_synth_v1.if`, a prototype): `badged;` and
  `channel 16;` (a control page and 16 data pages), `open(numerator, denominator)` at the
  audio output's exact rate (`busy` if another client holds it or the bank did not load,
  `unsupported_rate` outside 8 kHz to 192 kHz), `close`, `service`
  (handle every packet the caller put, in order; returns how many) and `playing`.
- **Both directions on one io-channel** (AUDIO-10's "bidirectional xbufs"). The client owns
  the buffers in its data pages and submits packets; every packet comes back on the
  completion FIFO. The packet's value word says what it is (its low byte the command):
  *song* packets carry MIDI bytes from the client (flags: first, last, looping; a song
  larger than the song area travels in several), *render* packets name empty buffers
  that come back holding the next frames (s16 stereo, cut to whole frames), and *stop*,
  *pause*, *resume* and *volume* carry no data (one empty record). Bits 16 and up are
  the client's tag. One FIFO keeps commands and audio in order: a song sent before a
  render request is heard in it. A packet with a record outside the data pages, or of an
  unknown command, comes back with its records emptied. Layout (constants in the crate):
  the first 8 KiB of the data pages hold four 512-frame render buffers, the remaining
  56 KiB the song area (the largest shareware song, `D_E1M8`, is 72 474 bytes of MIDI:
  two packets).
- **Why `service`** rather than a Thread of the synthesiser's own: the io-channel's one
  `EventCount` is the completion side's (the exporter advances it, the client waits), so
  the exporter cannot sleep on submissions without a Kickstart or Meddle change; and a
  call that renders on the caller's Thread charges the work to Wood's playback Thread,
  whose period it belongs to, with no hand-off between Threads. The synthesiser still
  advances the completion `EventCount` after each `service`.
- **Wood's side** (`userspace/wood/vesper/src/music.rs`): the engine Thread's `music_*`
  methods queue commands (a spin-locked queue; `music_play` copies the MIDI bytes); the
  playback Thread, for each audio buffer that comes back from the driver, sends the
  queued commands (song chunks with a `service` each), puts a render packet for 512
  frames, calls `service`, copies the rendered frames into the audio buffer and mixes
  the effect voices on top (`Mixer::mix_shared_onto`, one clip), then queues the buffer
  on `audio_v1` as in P-AUDIO-4. `music_is_playing` follows `playing`, asked every 32 periods.
  Wood is still the one `audio_v1` client.
- **Determinism.** The synthesiser's output depends only on the song, the commands and
  the frame they arrive at, not on how frames are split into calls (the block grid,
  section "The synthesiser as built"). The component logs the FNV-1a hash of each
  song's first 64 rendered periods with the song's size, looping flag and volume; its
  host test computes the same from the IWAD and the trimmed bank, and `just _test-wood`
  compares: the title's `D_INTROA` (878 bytes, once, volume 64) `0x40f16e7eae7a5f45`,
  the first demo's `D_E1M5` (13 101 bytes, looping) `0x4f0a9ddf3a4a14be`.
- **No floating point** in the linked component: `just _synth-no-float` finds no
  soft-float routine in its ELF (Wood's own ELF links four, from the engine).

### Testing (all options)

- Host tests in Room: render the first seconds of `D_E1M1` (and a percussion-heavy
  track) and compare against a golden hash; for option 1 with `nuked-opl3`, against the
  C reference register by register (bit-exact) or, for `oplon`, by envelope correlation;
  for option 2, level and spectrum checks against `rustysynth` on the host; the
  sequencer's event timing against the MUS ticks.
- QEMU: the audio driver's capture mode already counts audible stream periods
  (`stream::is_audible`); with music, the title screen (`D_INTRO`) and the demos make
  nearly every period audible, which `just _test-wood` can assert (for example "audible
  stream periods" close to the periods played), and Wood can log a hash of the first
  rendered seconds to compare with the host test's golden value.
- Hardware: the render time per buffer against the generic timer (`CNTVCT_EL0`),
  logged as a share of the buffer's 11.6 ms, and the underrun count, at the ARM clock the
  board actually runs.

### Music sources

- **[CHOCOLATE-DOOM-OPLMUSIC]** Chocolate Doom, `src/i_oplmusic.c` and `src/midifile.c` (GPL-2.0-or-later),
  <https://github.com/chocolate-doom/chocolate-doom/blob/master/src/i_oplmusic.c>.
- **[CHOCOLATE-DOOM-OPL3]** Chocolate Doom, `opl/opl3.c`, `opl/opl3.h`, `opl/opl_sdl.c`,
  `opl/Makefile.am` (Nuked-OPL3 1.8-fast.3, upstream commit `cfedb09`),
  <https://github.com/chocolate-doom/chocolate-doom/tree/master/opl>.
- **[NUKED-OPL3-FAST]** Nuked-OPL3-fast README (benchmarks against upstream),
  <https://github.com/tgies/Nuked-OPL3-fast>; upstream Nuked-OPL3,
  <https://github.com/nukeykt/Nuked-OPL3>.
- **[NUKED-OPL3-CRATE]** `nuked-opl3` 0.1.0, <https://crates.io/crates/nuked-opl3>,
  <https://github.com/tgies/nuked-opl3-rs>.
- **[OPLON-CRATE]** `oplon` 1.0.0, <https://crates.io/crates/oplon>,
  <https://codeberg.org/sbechet/oplon>.
- **[RUSTYSYNTH-CRATE]** `rustysynth` 1.3.8, <https://crates.io/crates/rustysynth>; other crates
  checked: `opl-emu` (<https://github.com/Ragnaroek/opl-emu>), `opl-audio`, `opl3-rs`,
  `xsynth-core`, `magnetite_midi`, `soundfont`, `tsf`, `fluidlite` (crates.io search,
  2026-10-28).
- **[GENERALUSER-GS]** GeneralUser GS 2.0.3, <https://github.com/mrbumpy409/GeneralUser-GS>
  (`documentation/LICENSE.txt`).
- **[SC55-SOUNDFONT]** SC-55 SoundFont v1.2b, <https://github.com/GuihongWang/SC55Soundfont>, and
  `userspace/wood/room/soundfonts/SC55Soundfont-1.2b/README.md`.
- **[SF2-SPEC]** The SoundFont 2.04 specification (sections 7 and 8: `pdta` records,
  generators, the volume envelope), E-mu Systems / Creative Technology, 1996.
- **[MUS2MIDI]** The MUS format as `room/src/engine/sound/mus2midi.rs` reads it; the
  header's instrument list (melodic 0 to 127, percussion 135 to 181 for notes 35 to 81)
  is what the program and drum counts above were taken from.
- **[RPI-CONFIG-TXT]** Raspberry Pi documentation, `config.txt`, overclocking options (defaults
  table: Pi 3 `arm_freq` 1 200, `arm_freq_min` 600),
  <https://www.raspberrypi.com/documentation/computers/config_txt.html>.
- **[REPO-MEASUREMENTS]** Measurements on files in the repository (2026-10-28): `doom1.wad` lumps and
  song lengths, SC-55 sample use per program, Wood's segments (about 765 KiB loaded).

## What QEMU can and cannot test

Checked against QEMU 11.1.2 (`info mtree` on `-M raspi3b`) and its sources ([QEMU-BCM2835]):

- **PWM: not emulated.** Nothing is mapped at `0x3F20_C000`, not even an unimplemented
  stub (`bcm2835_peripherals.c` has nine `create_unimp` stubs, none for PWM). An access
  falls into a hole of the peripheral container, which QEMU treats as an unassigned
  access; on Arm that is expected to raise a synchronous external abort (not run). No
  audio backend is wired to any raspi device (`-audio` drivers exist, `none`, `dbus`,
  `oss`, `wav`, but only PCI, HDA, USB and virtio sound devices use them).
- **CPRMAN: emulated**, including the PWM clock mux (`CM_PWMCTL` `0x0a0`, `CM_PWMDIV`
  `0x0a4`, sources as in Table 6-34, 12 integer and 12 fractional divider bits,
  password `0x5a`). A clock driver can be tested there, without any consumer of the
  clock.
- **DMA: emulated, unpaced.** `bcm2835_dma.c` runs a whole chain at once inside the
  register write that starts it: `PERMAP`, `SRC_DREQ`, `DEST_DREQ` and `WAIT_RESP` are
  ignored, abort is a no-op ("we always run to completion"). It does follow
  `NEXTCONBK`, does 2D mode, sets `INT` and raises the channel interrupt when `INTEN` is
  set, and keeps `INT_STATUS` and `ENABLE`. Consequences: a **circular chain never ends
  and hangs the emulator**, so QEMU tests use finite chains; and a write to the PWM FIFO
  address goes nowhere. Seen while writing P-AUDIO-2: QEMU stores a `DEBUG` write as it is
  (the hardware clears the error flags written with 1), so the `dma` driver writes back
  only the flags it read as set; and `DEBUG.LITE` reads 0 there, so every channel looks
  like a full one. One interrupt covers a whole chain, which the driver's counting from
  `CONBLK_AD` turns into one EventCount advance per block.
- So in QEMU: memory-to-memory DMA tests (chains, interrupts, `INT_STATUS`, `CS.END`,
  error bits), clock register tests, all of the interface and io-channel path, and the
  mixer. As written in P-AUDIO-3, the `audio` driver under `qemu` replaces the ring by a
  capture: each period is played by a one-block `dma_v1.copy` from its ring slot into
  the same slot of a 4-page capture buffer, started at the period's nominal time (11.6 ms
  apart, so the stream runs at about the real pace), and the copy's completion is the
  EventCount advance a ring period makes on the board; the same refill code then runs.
  After each copy the driver invalidates the capture slot and compares it word by word
  with what the period was filled with: the ramps, and for stream periods the capture
  test's pattern (`stream::test_pattern`, which the test client sends) converted, from the
  stream position the period started at, then silence. The pattern check is the
  client's to ask for (P-AUDIO-4): a stream whose first period starts with 16 frames of the
  pattern (`stream::starts_with_test_pattern`) is checked against it; any other stream,
  such as Wood's mixed effects, is checked against the ring slot each period was copied
  from, then silence, and its periods that are not silent are counted and traced at
  powers of two (`stream::is_audible`; `just _test-wood` asserts them). So the end-to-end test
  (`just _test-audio`) checks that the client's samples reach "the FIFO" converted, right
  first, in order, through the DMA and the cache maintenance. Everything about pacing,
  the real rate, pops, levels and left/right needs the board.

## Hardware testing

The board is a Pi 3 B (memory: chainboot on hardware). The device tree on hardware is
the firmware's, edited by `config.txt`, and chainboot passes it on to the kernel
unchanged; the PWM node is `status = "disabled"` by default and is enabled (AUDIO-3) with

```
dtoverlay=pwm-2chan,pin=40,func=4,pin2=41,func2=4
```

in `config.txt`, which also gives the node a pin group of GPIO40 and GPIO41 on function 4
(ALT0) and a 100 MHz assigned clock rate. QEMU tests use the same change made by
`targets/overlays/audio-test-pwm.dts` (`just _test-audio`). Order of tests:

1. `just _boot-audio-test` (since P-AUDIO-3; the polled tone of P-AUDIO-1 and the driver's own ring
   tone of P-AUDIO-2 were replaced by it): the test client (`userspace/tests/audio/tone`)
   streams a 440 Hz sine at a quarter of full scale through `audio_v1`: 3 s on the left
   only, 3 s on the right only, 3 s on both, then 60 s on both, each its own
   `open`/`close`, 0.7 s apart. Confirms pins, clock, range and the swap (by ear: the
   order is fixed), and the DMA ring: at each close the driver traces the rate measured
   from the period completions against the generic timer (`CNTVCT_EL0`) and its distance
   from 44 091.710 Hz in ppm ("within 0.1 %"), the underruns and late periods, the `STA`
   flags (`WERR1`, `RERR1`, `GAPO1`, `GAPO2`, `BERR`) and `dma_v1.errors`.
2. Underrun behaviour: stop feeding and listen for clicks; check the ramps.
3. Wood effects (since P-AUDIO-4): `just boot-wood-test` with the same overlay line in
   `config.txt` and headphones in the jack. The demos fire weapons and open doors:
   each effect should be heard, panned with its source (a sound on the player's left
   in the left ear), without clicks at starts and ends. Without the overlay the image boots and Wood runs
   silent. The underrun count is not visible on the board yet (Wood logs on
   semihosting only, and the compositor holds the UART).

## Risks

- **Interrupts of the DMA node** (resolved in P-AUDIO-2). It lists 16 interrupts with line 27
  four times ([RPI3-DEVICE-TREE]). Kickstart used to issue one `IRQHandler` per listed interrupt; the
  second issue of a line failed with `IrqLineActive` and was skipped with a misleading
  "taken" message. It now issues each line once, at its first position
  (`libdevicetree::interrupts::distinct_interrupts`), and the `dma` driver maps channels
  to interrupts by that order.
- **Kickstart loads only enabled nodes.** The PWM node is disabled in both the repo's
  tree and the firmware's default. QEMU tests that load the driver need a tree with the
  node enabled (and must not touch the registers), AUDIO-3.
- **The firmware's clock id for PWM** might also be changed by the firmware itself if
  its own audio service ran; Vesper never starts VCHIQ, so it should not.
- **PLLD frequency** is from secondary sources; measured in P-AUDIO-2 (on the board, P-AUDIO-8).
- **Bandwidth and arbitration.** The PANIC threshold raises the DMA's AXI priority when
  the FIFO runs low (§4.1); with the framebuffer and USB DMA active, gaps (`GAPO`) are
  possible. Checked on hardware.
- **Cache maintenance on the period being written.** The driver writes only periods the
  DMA has left (behind `CONBLK_AD`), cleans each before it comes round again. A ring of
  fewer than three periods leaves no margin for the interrupt latency.
- **Turn-on pop.** Enabling PWM steps the output from 0 to the mid level. The ramp
  reduces it; whether the coupling capacitor still thumps is checked by ear.
- **Music cost.** Execution is integer-only, so a floating-point SoundFont synthesiser
  (`rustysynth`) runs on soft-float at an estimated 20 % to over 50 % of the core and is
  ruled out; the integer options are estimated at 2 % to 4 % (wavetable) and 6 % to 13 %
  (OPL3 emulation) of the core at 1.2 GHz, twice that at 600 MHz (section Music). The
  ARM clock under Vesper is unmeasured; both are measured on the board in P-AUDIO-9.
