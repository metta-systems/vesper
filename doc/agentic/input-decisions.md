# Input event decisions

Open input event questions only. Each stays open until the maintainer answers
it; recommendations are marked as such and are not decisions. An answered
question becomes a numbered section of [input-design.md](input-design.md) and
leaves this file.

Scope: the event record, its transport and its consumers. USB HID producer
decisions (report decoding, descriptor synthesis, output reports, device-tree
links) are in [usb-decisions.md](usb-decisions.md).

## Q-INPUT-3: touch representation

Options:

- evdev-style slots.
- Explicit `Touch` records with contact ids (leaning this way, but unanswered).

Status: open, deferred until a touch device exists (P-INPUT-4).
