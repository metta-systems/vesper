# SMP implementation plan

Companion to [smp-design.md](smp-design.md), which holds the
[decisions](smp-design.md#decisions) and the mechanism; no SMP question is open. The
multicore scheduling tasks (per-core
Schedulers and Times, the cross-core Thread move, per-core deadline queues) were
done in [scheduling-implementation-plan.md](scheduling-implementation-plan.md). The
working rules, validation commands and `just` recipes of the
[main plan](capabilities-implementation-plan.md) apply unchanged.

This file holds only open work, in order. Each stage is verified before the next one
starts. Mark an item `- [x]` only after its validation has passed; a finished item
leaves a one-line marker in [smp-completed.md](smp-completed.md).

Done: P-SMP-0 (the decisions), P-SMP-1 (cores online and idle, on QEMU and the Pi 4
and Pi 5), P-SMP-2 (the kernel lock and per-core state), P-SMP-3 (inter-processor
interrupts), P-SMP-4 (Threads on secondary cores) and P-SMP-5 (userspace on several
cores); see
[smp-completed.md](smp-completed.md).

## P-SMP-6: the Pi 3 board run

- [ ] Board run of `smp-test` (`just boot-smp-test`, or `smp-test-<boards>.bin` on a card)
  on the Pi 3 (the Pi 4 and Pi 5 pass): `smp-test: PASS`, the first run of the BCM2836
  mailbox IPIs on a board, and of P-SMP-4's checks on a Cortex-A53.

## Later

Future work.

- [ ] N-SMP-2: finer kernel locking, as a measured pass.
- [ ] N-SMP-3: route each device line to the core of its receiver Thread
  (`route(line, cpu)` in `IrqChipOps`).
- [ ] N-SMP-4: asynchronous retirement of what runs on other cores, with quiescence
  detection.
- [ ] N-SMP-5: **mandatory before Vesper supports anything beyond the Raspberry Pi** (another
  BSP, x86 and the like, where core counts range widely): replace the BSP's compile-time core
  limit of the nucleus and Kickstart (SMP-40) with the core count Kickstart reads from the
  device tree or firmware tables, and size their per-core tables at boot. The nucleus's
  per-core run state moves into memory Kickstart hands it, since the kernel allocates nothing;
  Kickstart's own per-core tables, the secondary boot table its assembly indexes included, come
  from boot memory. `max-cpus` and `VESPER_MAX_CPUS` then go. The records components read are
  already sized at run time (SMP-40).
