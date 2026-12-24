# Logging implementation plan

Design: [logging-design.md](logging-design.md), with the decisions LOGGING-1 to
LOGGING-18; open questions are in [logging-decisions.md](logging-decisions.md)
(Q-LOGGING-1, the DebugConsole byte transport; Q-LOGGING-2, the kernel log ring).
This file holds only open work;
mark an item `- [x]` only after its exit check has passed, and move it to
[logging-completed.md](logging-completed.md). Done: P-LOGGING-1, P-LOGGING-2,
P-LOGGING-4, P-LOGGING-5 and P-LOGGING-7; P-LOGGING-1, P-LOGGING-4 and P-LOGGING-5
have an open rest below.

## Dependencies

- LOGGING-1 to LOGGING-10 are answered (2026-10-28); the maintainer reviews them
  afterwards, so a change there may reopen built items. "Needs review" item: the
  `(N dropped)` prefix (LOGGING-3).
- LOGGING-11 and LOGGING-17 (console input): received bytes become the shell's
  `console_v1` input records in the driver (INPUT-8, INPUT-10).
- Board: P-LOGGING-6's hardware exit is pending.

## P-LOGGING-6: the log server in wood-test, on the board

The rest of P-LOGGING-1.

- [ ] Hardware exit: `just chainboot_serial=/dev/ttyUSB0 chainboot_load_baud=1500000
  boot-wood-test` on the Pi 3 B (the overlay line in `config.txt`, headphones in):
  the terminal shows `log-server: 4 clients, serial output attached`, then the
  compositor's, Wood's, the synthesiser's and the audio driver's lines with the
  timestamp prefix. What to read for the music:
  - `wood: music: ARM clock N MHz, core clock N MHz`: the clocks the render runs at
    (the P-AUDIO-9 measurement this gives directly);
  - `wood: music: summary of 256 periods: service min/avg/max …`: the synthesiser's
    render time per period against the 11 612 µs period; an average above a few
    thousand µs, or maxima near the period, explain bad music;
  - `refill max R us of a 11612 us period` and `underruns U (+D)`: a growing `+D`
    means periods were filled with silence;
  - `packets handled`, `F failed`, `playing`: whether the synthesiser takes the
    packets and thinks a song plays;
  - `midi-synth: a song of B bytes plays` / `does not parse` / `packet … refused` and
    `wood: music: song N of B bytes sent`: whether the songs load;
  - `(N dropped)` before a line: the UART did not keep up (try a lower log volume or
    a higher rate).
- [ ] Measure the PL011's transmit interrupt rate at 1.5 Mbaud while the log is busy
  (design doc, Interactions and limits); raise the FIFO interrupt level if it costs the
  playback Thread time.

## LOGGING-16 to LOGGING-18: the PL011's front

- [ ] The console decoding library (LOGGING-17): received bytes to `Text` records and
  control bytes and ANSI escape sequences to `Key` downs and ups (INPUT-10), a lone
  ESC held briefly for the rest of a sequence. Host exit: tests feed byte streams,
  split at every point, and compare the records.
- [ ] `uart-pl011` exports the front: a transmit channel per log client, and
  `console_v1` (COMPONENTS-53) for the shell, with the library above, writing whole
  packets in the order they came (LOGGING-18); Kickstart attaches the clients that
  import them, in place of the one `serial #true` holder.
- [ ] The log server and the shell are its clients in Vesper's image: `just _test-shell`
  still passes, and a log line reaches the UART beside the shell's prompt.

## P-LOGGING-3: production image and hardware

- [ ] Production image (`images/vesper.compdl`) with a log server: through the
  front (LOGGING-16 above), in Kickstart's archive (COMPONENTS-51).
- [ ] Hardware exits of the P-LOGGING-2 and P-LOGGING-7 images on the Pi 3 B.

## P-LOGGING-8: panics and faults, the rest

The rest of P-LOGGING-4. Design: section Panics and faults.

- [ ] Board: a `FAULT:` or `PANICKED:` line on the Pi 3 B's UART (the next boot of
  wood-test that hits one; nothing forces one there).
- [ ] A line from the log server when a client's channel shows a malformed packet or
  a large drop count, so a misbehaving client is named.

## P-LOGGING-9: serial console at boot, on the board

The rest of P-LOGGING-5 (LOGGING-12).

- [ ] Board: wood-test from the SD card with `just console`, and through
  `just boot-wood-test` (handoff), on the Pi 3 B.

## P-LOGGING-10: DebugConsole general availability

**Parked** (maintainer decision): DebugConsole stays a debug-only prototype ([LOGGING-13](logging-design.md#logging-13-debugconsole-is-a-debug-only-exception)). Every item below is console general-availability work. It waits on the byte-transport question [Q-LOGGING-1](logging-decisions.md#q-logging-1-debugconsole-byte-transport) and the console authority decision under CAPABILITIES-4, and does not block other work.

- [ ] Route user-copy fault recovery through the correct exception path, without recursive capability dispatch. Lands with the console's checked user-memory access below.
- [ ] Define the console operation's authority, byte/string/NUL behavior, maximum length or chunking policy, and pointer semantics.
- [ ] Introduce checked user-memory access for the console path, including caller-context authorization, range/length/overflow validation, input stability, and fault behavior. Do not relabel caller virtual addresses as trusted physical addresses.
- [ ] Bound console copying and terminator handling; return specified errors for malformed inputs rather than panicking.
- [ ] Test console success, kernel error propagation, invalid/empty slots, excessive raw slot/op values, boundary lengths, invalid/unauthorized pointers, non-SVC faults, and fault recovery without recursive capability dispatch.

## P-LOGGING-11: the kernel log ring

The last item of the maintainer's hardware bring-up queue (2026-11-17); the items before
it (the xHCI slices, FP/SIMD save and restore) are done. The nucleus's board lines reach
the UART through the log server, in order between its own lines. Waits for
[Q-LOGGING-2](logging-decisions.md#q-logging-2-the-kernel-log-rings-choices).

- [ ] The ring's format in a shared crate: header, write cursor, read cursor, lines.
- [ ] The nucleus appends its board lines to the ring, and falls back to printing
  directly as Q-LOGGING-2 decides.
- [ ] Kickstart allocates the ring and maps it into the log server.
- [ ] The log server prints the ring's lines as `K` lines between its own.
- [ ] Board: a wood-test boot on the Pi 3 B whose kernel lines no longer land inside
  other lines.

## Verification commands

| Command | What it checks |
|---|---|
| `just _test-log-host` | the log protocol library |
| `just _test-wood` | the log server in QEMU, its clients' lines on the console, Wood's music |
| `just _test-log` | a probe's stack overflow and panic reach the UART as `FAULT:` and `PANICKED:` lines |
| `just _build-wood-test-hw` | the board image builds |
| `just _clippy-log` | the log crates' lint, allowing the known `libmeddle` breakage |
