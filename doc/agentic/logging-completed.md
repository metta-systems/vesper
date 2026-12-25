# Logging completed

Short markers of what is done. Open work stays in
[logging-implementation-plan.md](logging-implementation-plan.md); the design, with each
decision and the alternatives weighed, is in [logging-design.md](logging-design.md).

## P-LOGGING-1: the log server in wood-test, first clients, music diagnostics

- [x] Built (2026-10-28): `interfaces/log/log_v1.if` (`channel 2;`, `flush()`) with the generated crates `interfaces/log/server` (`log-interface`) and `client` (`log-interface-client`); `userspace/log-server`, library (channel layout, `Header`, `FreeBuffers`, `LineWriter`, `format_line`) and component (one Thread, round robin, serial buffers of 1 KiB, `flush` advancing its `EventCount`); `libs/log-client` (`liblog_client`: `send`, `Logger` (`log::Log`), `log_println!`); `libs/serial-trace`'s `Trace::line` and `note` sending on the log channel first; the compositor, Wood (`logger.rs`), `midi_synth` and the audio driver import `log_v1`, Wood also `mailbox_v1.get_clock_rate`; `kernel/tests/wood-test` with `log_server` holding `serial = true` (moved from the compositor), checking its 3 + PWM-node clients, the compositor without a serial channel and the new imports; `libs/image-build`'s top-level `interfaces` key, set in kernel/kickstart, compositor-test, window-events-test and audio-test, whose clients' imports stay unlinked; Wood's music summary every 256 periods and the clocks at music start; the Justfile's `build-wood` building `log-server`, `test-wood` writing the UART to `target/wood-test-serial.log` and checking it, `test-log-host`, `clippy-log`.
- [x] `just _test-log-host`: 12 host tests of the header, buffer set, line cutting and output line pass.
- [x] `just _test-wood`: passes as before, and the UART file holds the server's start line, the compositor's display and device lines, `wood: the engine started`, Wood's music summary, `midi-synth: ready` and the audio driver's `open for client 0`, each with the `[seconds] I ` prefix (0 lines dropped in the runs so far).
- [x] Unchanged behaviour where the import stays unlinked: `just _test-compositor`, `just _test-window-events`, `just _test-audio`, `just _test-shell`, `just _test-usb-core`, `just _test-usb-hid` pass.
- [x] `just _build-wood-test-hw` builds.
- [x] Lint: `just _clippy-log` (the log crates and `libserial-trace`, with and without `qemu`, and the host tests); the target build of Wood, `midi-synth`, the compositor, the audio driver and the USB components with and without `qemu`, and `vesper-image-build`, all with `--allow clippy::map_unwrap_or --allow clippy::doc_markdown` for the known `libmeddle` breakage (`clippy-log` passes them too); `just fmt-check`.

## P-LOGGING-2: every component a client

- [x] The USB components are clients (2026-10-29): `usb-hcd-dwc2`, `usb_core` and `usb_hid` import `log_v1` (`interfaces/imports.if`); usb-core-test, usb-hid-test and usb-test list the log server's interface directory (top-level `interfaces`) so the imports stay unlinked there, as in kernel/kickstart, compositor-test and window-events-test. The volume policy is in the design doc (section USB log volume). Kickstart's driver Thread stacks went from 16 to 32 KiB (`STACK_PAGES`): `usb-core` overflowed 16 KiB under QEMU once its trace went to the log channel; the maintainer approved the 32 KiB stacks on 2026-10-29 ("keep 32k stacks"). Checked: `just _test-wood` (the UART file holds the controller's bring-up and port reset, a device the core enumerated and `usb-hid: serving a Keyboard`; 38 USB lines in a 12.5 s run, 33 of them in the first 0.76 s, 0 dropped); test-usb, test-usb-core, test-usb-hid, test-compositor, test-shell (all run by hand, logs in `target/usbclient-*.log`), test-window-events, test-audio, test-midi, test-dispatch, test-driver, test-mailbox, test-uart; `just _build-wood-test-hw`; clippy of the USB crates, `libserial-trace`, Kickstart and the wood-test kernel with and without `qemu`; `just _clippy-log`, `just _clippy-usb-host`.

## P-LOGGING-3: production image

- [x] Vesper's image (`images/vesper.compdl`) bundles the log server, a client of the front beside the shell; 11 components log through it. It is in Kickstart's archive, the image's only archive until `boot.archive` exists (COMPONENTS-51). Exercised by `just _test-shell` (`log-server: N clients, semihosting output`) and `just build`.

## P-LOGGING-4: panics, faults and early output

- [x] The EL0 panic handler (`userspace/runtime`) puts `PANICKED: <component>: <message> at <file>:<line>` on the component's log channel through the reporter `liblog_client` registers (`libuser::set_panic_reporter`), best effort and bounded (retries, then up to 100 ms for the server and 50 ms for the UART), with a re-entrancy flag; components without a channel behave as before. Checked by `just _test-log` (log-test: `log_probe`'s first Thread panics; the UART file holds the line with the `E` level).
- [x] Faults: `liblog_client` exports the fault handler (`vesper_fault_entry`); Kickstart installs it at `FAULT_HANDLER` with a stack of its own for every image that exports it; the init record names the component and its Threads' stacks (`MAX_IMPORTS` 32 to 28 to fit); the handler logs `FAULT: <component> thread <n>: <cause> …`, naming a guard-page hit `stack overflow (guard page)`, and terminates the Thread. Checked by `just _test-log` (`log_probe`'s second Thread overflows its stack: `FAULT: log_probe thread 1: stack overflow (guard page)` on the UART) and `just _test-log-host` (`FaultReport`: 3 tests). Regressions: test-wood, test-midi, test-audio, test-window-events, test-usb, test-usb-core, test-usb-hid (by hand, logs in `target/panic-*.log`); `just _build-wood-test-hw`; clippy of the log crates (`just _clippy-log`, now with `log-probe`), `vesper-device-driver`, `vesper-user-runtime`, Kickstart, log-test and wood-test with and without `qemu`.

## P-LOGGING-5: serial console at boot (LOGGING-12)

- [x] Protocol (`libs/chainboot-protocol`): the console beacon `^B^B^B`, the ACK `^F^F^F`, `CONSOLE_WAIT` (a beacon every 250 ms for 1.5 s), `CONSOLE_CONFIRM_WAIT`, `HOST_CONSOLE_CONFIRM_TIMEOUT`, `CONSOLE_REQUEST_GAP`, the chainboot handoff (`HANDOFF_MAGIC`, `handoff_registers`, `kept_rate`) and `Run`; host tests in `tests/chainboot_protocol/console.rs` (encoding, an older host ignoring the beacon, timing).
- [x] `libs/boot-uart` (`vesper-boot-uart`): chainboot's GPIO, mailbox and PL011 code, shared by chainboot and Kickstart. `libboot` keeps `x1` and `x2` at entry (`loader_registers`); chainboot passes its handoff there at the jump.
- [x] Kickstart's early console (`kernel/kickstart/src/early_console.rs`): bring-up, the handoff check, the negotiation, early lines on UART and semihosting, handed over before the MMU goes on.
- [x] chainofcommand answers the console beacon with `--load-baud`; `--console` sends no kernel (`just console`). What arrives after a protocol exchange's last read is printed (it was dropped, which lost Kickstart's first lines after a load). Host tests: `cargo test -p chainofcommand`.
- [x] QEMU, by hand (logs in `target/kserial-*.log`): the production image with chainofcommand over TCP negotiates 187 500 baud (QEMU's UART clock is 3 MHz, so 1 500 000 is refused, which checks the refusal); chainboot loading it at 187 500 hands over and Kickstart keeps the rate; with no host Kickstart stays at 115 200. `just _test-wood` passes with the early lines ahead of the log server's.

## P-LOGGING-6: the log server in wood-test, on the board

- [x] Hardware exit (2026-12-27): `just boot-wood-test` on the Pi 3 B+ at 2 000 000 baud, the overlay line in `config.txt`, headphones in: `log-server: 15 clients, serial output attached`, every component's lines with the timestamp prefix and none `(N dropped)`, also under the compositor's per-report pointer trace; the music render at ARM 600 MHz and core 250 MHz takes 284 to 656 µs on average (at most 993 µs) of the 11 612 µs period, refill at most 1.1 ms, underruns `0 (+0)`, 0 failed, both songs load and play; music, effects and keyboard control sound and feel right.

## LOGGING-15: the log level

- [x] Meddle names a type of another interface by its qualified name (COMPONENTS-41; enums only, host tests in `libs/meddle/tests/meddle.rs`), and an enum value may be called `error`; `log_v1` has `enum level`, which `liblog-protocol`'s header uses; `interfaces/log/log_server_v1.if` (`set_level(log_v1.level level)`) is generated into the `log-interface` crates, and the log server exports it and writes only lines at the level set or more severe (`trace` at start); `libserial-trace` is gone, components log with `liblog_client`. Checked: `just _test-log` (the probe sets `warn`: its info line is dropped, its warn line written), `just _test-meddle`, `just _test-log-host`, `just test`, `just lint`.

## P-LOGGING-7: relays removed

- [x] `libserial-trace` sends only on the log channel (no backlog or `drain`); `trace(octet&)` is gone from `input_v1`, `usb_v1` and `usb_hcd_v1`, with its servers in dwc2, xhci, `usb_core` and `usb_hid`, `usb_core`'s relay and `input_trace`'s pulls (and its `usb_v1` import); `libs/image-build` refuses an image with two `serial #true` components (`one_serial_holder_per_image`). Checked: `just test`, `just lint`, `just _test-log-host`, `_test-wood`, `_test-window-events`, `_test-shell`.

## LOGGING-9: one output path, semihosting under QEMU

- [x] Under `qemu` the log server writes each line to semihosting at once, leaves its serial channel alone and runs at `Priority::HIGH`; `libserial-trace` (log channel, else backlog), `liblog-client` and Wood's logger no longer copy lines to semihosting; sdhost, mailbox, cprman and dma import `log_v1` (dma's per-interrupt line only under `qemu`, at Debug); the log server holds the serial channel in audio-, compositor-, window-events-, usb-core- and usb-hid-test; recipes read the log server's lines from the console. Checked: `just test`, `just lint`, `_test-midi`, `_test-wood`, `_test-window-events`, `_test-shell`, `_build-wood-test-hw`, `_build-audio-test-hw`.

## DebugConsole (LOGGING-13, LOGGING-14)

- [x] DebugConsole gated behind `debug_kernel` (handler, grant, boot use); its results are propagated and its wrapper no longer prints.
- [x] Hardware debugging aid: in a `debug_kernel` kernel every component Kickstart loads gets a `WRITE` console key (`DriverInit::debug_console`, slot 15) its panic handler prints on, and Write reads caller-virtual memory checked by `AT` at the caller's level and prints on the board UART outside QEMU (`kernel/nucleus/src/objects/debug_console.rs`, `kernel/nucleus/src/board_console.rs`, `userspace/runtime`); exercised by the nucleus `debug_console` suite, `capability-test` and `ppc-test`, and on the Raspberry Pi 5 by board-test's log probe (`just boot-board-test debug_kernel`); EL0 bytes are read with `LDTRB` because the Pi 5's Cortex-A76 sets PAN on exception entry.

## LOGGING-16 to LOGGING-21: the PL011's front

- [x] The console decoder (LOGGING-17): `vesper_input_event::console::ConsoleDecoder` turns received bytes into `Text` records (UTF-8, U+FFFD where malformed) and control bytes and ANSI sequences into `Key` downs and ups with their modifiers (INPUT-10), holding a lone ESC until the next byte or its owner's `flush`. Exercised by `just _test-input-host` (`tests/input_event/console.rs`, every stream split at every point).
- [x] The front (LOGGING-16, LOGGING-18 to LOGGING-20): `uart-pl011` exports `console_v1` and `serial_output_v1` (`interfaces/console`) to any number of clients each, told apart by `ExportedArea::type_code`; it gives every decoded frame to every console client (`Dropped` to one with no buffer posted), answers `snapshot` with a `Sync` (INPUT-13) and writes the clients' output packets whole in the order found. Kickstart's serial channel, `serial #true` and `libs/serial-channel` are gone. Exercised by the `pl011` host tests and `just _test-uart` (two writers, every line back to both, in order).
- [x] The log server on the front (LOGGING-21): `serial_output_v1 via role console` in place of the serial channel, under QEMU still on semihosting. Exercised by `just _test-log` and the other log server images in `just test`, `_test-midi`, `_test-wood` and `_test-window-events`.
- [x] Hardware exit of the front (2026-12-27): on the Pi 3 B+ (`just boot`, the production image) the log server (`12 clients, serial output attached`) and the shell share the UART, each packet whole; `help` typed through chainofcommand echoes once and is answered in full, Backspace erases, and Cyrillic text echoes and reaches the shell whole. The nucleus's own lines still cut into packets (P-LOGGING-11), and a log line lands after an open prompt (LOGGING-18).

## P-LOGGING-12: hardware exits of the production and test images

- [x] On the Pi 3 B+ (2026-12-27): the production image (the front's hardware exit above) and wood-test (P-LOGGING-6), the images the P-LOGGING-2 and P-LOGGING-7 checks ran under QEMU: the USB components' lines reach the UART through the log server only, with none dropped.
