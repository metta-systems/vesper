# Logging open decisions

Unanswered logging questions only. Each entry stays open until the maintainer
answers it explicitly. An answered question becomes a numbered section of
[logging-design.md](logging-design.md#decisions) and leaves this file; its tasks go into
[logging-implementation-plan.md](logging-implementation-plan.md).

## Q-LOGGING-1: DebugConsole byte transport

Parked. How does a generally available console receive its bytes?

- **(A)** Keep the pointer-based Write: the nucleus needs checked user-memory reads
  (caller-AddressSpace authorization, input snapshot, copy-fault recovery), which no other
  operation currently needs.
- **(B)** A register-inline operation, e.g. a length plus up to 40 bytes in `x3..x7` with
  client chunking, so the nucleus never reads user memory.

Until this is decided the console stays a debug-only prototype. The hardware debugging
aid's checked pointer reads ([LOGGING-14](logging-design.md#logging-14-the-hardware-debugging-aid))
are temporary and do not answer this question. Capability decisions CAPABILITIES-1, CAPABILITIES-6 and CAPABILITIES-9
touch it.

## Q-LOGGING-2: the kernel log ring's choices

The nucleus's board lines (`🧵`, `💤`, `⚠️`, `⛔` and the like) go to the UART directly
and land in the middle of the log server's lines. The maintainer queued the fix as the
last hardware bring-up item (2026-11-17): the nucleus appends its lines to a ring that
the log server reads and prints as `K` lines between its own, in order (P-LOGGING-11).
The alternatives weighed then were printing directly only until the log server attaches
(later kernel lines lost), and starting each kernel line with `\r\n`. Seven choices were
proposed and are not confirmed:

1. **Size:** one ring of 4 contiguous 4 KiB Frames (16 KiB), in a new crate
   `libs/kernel-log` that the nucleus, Kickstart and the log server share.
2. **Reader:** the ring goes to the log server that has `serial = true`.
3. **Mapping:** read-write in the log server, its read cursor a hint the nucleus may
   ignore; or read-only, the nucleus never learning how far the reader is.
4. **A reader that falls behind:** the nucleus prints the line itself, polled, when the
   ring is more than half full.
5. **DebugConsole and panics** bypass the ring and print directly.
6. **Level and time:** level `K`, with the log server's timestamp when it prints the line.
7. **QEMU:** does not use the ring (the nucleus writes to semihosting there).

Recommendation: as proposed, with choice 3 read-write.
