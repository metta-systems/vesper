# Input event implementation plan

Design: [input-design.md](input-design.md). Open decisions:
[input-decisions.md](input-decisions.md). Completed items:
[input-completed.md](input-completed.md). Nothing here starts until the decisions it
depends on are recorded.

USB HID producer work (boot reports, interrupt-IN, the `hid` component, `input_v1`)
is tracked in [usb-implementation-plan.md](usb-implementation-plan.md). Stages here
need a producer only for hardware checks.

## Dependencies

- Q-INPUT-3 blocks P-INPUT-4. P-INPUT-2 (INPUT-12) and P-INPUT-3 (INPUT-8,
  INPUT-10, INPUT-11, INPUT-13) are settled. See
  [input-decisions.md](input-decisions.md).
- The clock is settled in [capabilities-contract.md](capabilities-contract.md): the
  monotonic physical counter in nanoseconds.
- The io-channel (`libs/io-channel`) carries the records.
- The compositor consumes the record ([ui-compositor-implementation-plan.md](ui-compositor-implementation-plan.md),
  P-UI-COMPOSITOR-1 and P-UI-COMPOSITOR-5). P-UI-COMPOSITOR-1 can start on
  injected events. P-UI-COMPOSITOR-5 needs a producer.

## P-INPUT-2: overflow and replay

- Replay property tests: folding the emitted events into the state tracker reproduces
  the producer's state. Repeat with an injected `Dropped` and a resync from snapshot.
- Exit: the replay property holds for generated event sequences, including overflow.

## P-INPUT-3: keymap and console adapter

- New `libs/keymap`: static layouts, modifier and lock state, and LED feedback events.
- A key repeat library consumers link (INPUT-11): value 2 records for a held key,
  driven by a timer.
- The terminal's console adapter (INPUT-8): a window's `Key` records through the
  keymap into the `Text` and `Key` records of `console_v1`, and the keys its window
  holds for the console's snapshot (INPUT-13). The PL011's adapter is
  built (LOGGING-17, [logging-completed.md](logging-completed.md)).
- Host exit: tests map generated `Key` sequences to the expected records.
- Hardware exit (the shell reads keystrokes from a real keyboard) needs a working USB
  producer, so it is checked after P-USB-4 in
  [usb-implementation-plan.md](usb-implementation-plan.md).

## P-INPUT-4: extended devices

- Gamepad standard mapping by vendor and product, with raw fallback.
- Touch with contact ids and frames (Q-INPUT-3).
- Exit: deferred until a device is in hand.

## Moved or removed

- Boot-report decoding into events. `vesper-usb-protocol` already
  provides `for_each_change` and mouse parsing. Converting them to records is producer
  work, done in the `hid` component (P-USB-3 in [usb-completed.md](usb-completed.md)).
- The `input_v1` interface edit. That interface is owned by the USB plan.
- The router stage: the compositor routes input (INPUT-9).
  Pointer acceleration and focus belong to the compositor plan.

## Verification

- Host tests for each library (`libs/input-event`, `libs/keymap`).
- Replay property tests for overflow and resync (P-INPUT-2).
- Hardware check on RPi3 at P-INPUT-3, after P-USB-4.
