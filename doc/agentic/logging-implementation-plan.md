# Logging implementation plan

Design: [logging-design.md](logging-design.md), with the decisions LOGGING-1 to
LOGGING-21; open questions are in [logging-decisions.md](logging-decisions.md)
(Q-LOGGING-1, the DebugConsole byte transport; Q-LOGGING-2, the kernel log ring).
This file holds only open work;
mark an item `- [x]` only after its exit check has passed, and move it to
[logging-completed.md](logging-completed.md). Done: P-LOGGING-1 to P-LOGGING-7 and
P-LOGGING-12; P-LOGGING-4, P-LOGGING-5 and P-LOGGING-6 have an open rest below.

## Dependencies

- LOGGING-1 to LOGGING-10 are answered (2026-10-28); the maintainer reviews them
  afterwards, so a change there may reopen built items. "Needs review" item: the
  `(N dropped)` prefix (LOGGING-3).

## P-LOGGING-13: the PL011's transmit interrupt rate

The rest of P-LOGGING-6.

- [ ] Measure the PL011's transmit interrupt rate at 2 Mbaud while the log is busy
  (design doc, Interactions and limits); raise the FIFO interrupt level if it costs the
  playback Thread time.

## P-LOGGING-8: panics and faults, the rest

The rest of P-LOGGING-4. Design: section Panics and faults.

- [ ] Board: a `FAULT:` or `PANICKED:` line on the Pi 3 B+'s UART (the next boot of
  wood-test that hits one; nothing forces one there).
- [ ] A line from the log server when a client's channel shows a malformed packet or
  a large drop count, so a misbehaving client is named.

## P-LOGGING-9: serial console at boot, on the board

The rest of P-LOGGING-5 (LOGGING-12).

- [ ] Board: wood-test from the SD card with `just console`, and through
  `just boot-wood-test` (handoff), on the Pi 3 B+.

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
- [ ] Board: a wood-test boot on the Pi 3 B+ whose kernel lines no longer land inside
  other lines.

## Verification commands

| Command | What it checks |
|---|---|
| `just _test-log-host` | the log protocol library |
| `just _test-wood` | the log server in QEMU, its clients' lines on the console, Wood's music |
| `just _test-log` | a probe's stack overflow and panic reach the UART as `FAULT:` and `PANICKED:` lines |
| `just _build-wood-test-hw` | the board image builds |
| `just _clippy-log` | the log crates' lint, allowing the known `libmeddle` breakage |
