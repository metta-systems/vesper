Live kernel upgrade

It's feasible, and this kernel suits it unusually well. One change to your idea: the hook should be where the kernel lock is taken, not the syscall.

I read the code but built and ran nothing. The design below is my proposal.

Why the lock is the hook

Syscalls aren't the only way in: interrupts, faults and the idle loop enter too. But every entry that touches kernel objects goes through KernelLock::take (kernel/nucleus/src/main.rs:84).

So the lock already gives you quiescence. Whoever holds it has a consistent object graph, and every other core is in userspace, spinning, or idle in wfi. No stop-the-world IPI is needed.

What the switch looks like

1. Prepare, old kernel serving: load the new image, map it at a second address, check it is compatible.
2. Publish: store one pointer to the new image in memory outside both images.
3. Switch: after taking the lock, a core checks that pointer before touching anything. If it changed, the core sets VBAR_EL1, resets SP to its trap frame and jumps into the new kernel with the lock still held.
4. First core in converts state if needed; the others follow at their next entry. Idle ones are woken by the existing IPI_RESCHEDULE.
5. Retire: once every core has entered the new image, unmap the old one.

A syscall that trapped in the old kernel is served by the new one: its arguments are in the trap frame, and ESR/FAR are intact because interrupts are masked. Clients see only latency.

What already works in our favour

- No kernel continuations. There is one trap stack per core, and a blocked Thread is only saved data, so there are no stacks to migrate.
- Objects hold no nucleus code pointers (by search). They live in the direct map, outside the image.
- The interrupt controller component is a separate blob with its own state, so it can stay loaded.
- Operations run to completion. Retry rewinds to the svc.
- The image is small: about 160 KiB.

What stands in the way

┌─────────────────────────────────────────────────┬───────────────────────────────────────────────────┐
│                    Obstacle                     │                        Fix                        │
├─────────────────────────────────────────────────┼───────────────────────────────────────────────────┤
│ Lock, anchor, platform and console state are    │ Move them to a boot-carved, versioned block       │
│ statics in the image                            │                                                   │
├─────────────────────────────────────────────────┼───────────────────────────────────────────────────┤
│ Fixed link address; trap stacks placed after    │ PIE nucleus (the irqchip relocation code exists); │
│ the image                                       │  stacks get their own region                      │
├─────────────────────────────────────────────────┼───────────────────────────────────────────────────┤
│ platform::install reruns the controller's init, │ Add an adopt path without init                    │
│  masking every line                             │                                                   │
├─────────────────────────────────────────────────┼───────────────────────────────────────────────────┤
│ Idle cores keep old return addresses on their   │ Drop them: the frame to resume is always at stack │
│ stacks                                          │  top − 288                                        │
├─────────────────────────────────────────────────┼───────────────────────────────────────────────────┤
│ An interrupt taken inside the idle wait returns │ If superseded, return with IRQs masked; the lock  │
│  into old text                                  │ retake then switches                              │
├─────────────────────────────────────────────────┼───────────────────────────────────────────────────┤
│ Nucleus, Thread, Scheduler etc. are repr(Rust)  │ repr(C), explicit enum tags, and a layout         │
│ on an unpinned nightly                          │ fingerprint                                       │
├─────────────────────────────────────────────────┼───────────────────────────────────────────────────┤
│ Nothing owns the kernel page tables after boot  │ The updater maps and unmaps, with broadcast TLB   │
│                                                 │ invalidation                                      │
└─────────────────────────────────────────────────┴───────────────────────────────────────────────────┘

Some things must not change across an update: the 288-byte trap frame, the lock, the CoreRecord fields used outside the lock, the direct-map base, and the syscall numbers and statuses userspace relies on.

Three levels of update

- Level 0, same layout (bug fixes, new policy, new operations): no conversion, so the pause is one lock hold. A fingerprint mismatch refuses the update before publishing. It can't detect a field whose meaning changed, so it also needs a manual version number.
- Level 1, changed layout, same size: convert lazily. Carved::validate already checks every identity it resolves, and its header has 16 unused bits for a layout version. That avoids an object walker, which matters because the kernel can't list its objects. Not covered: inline KeyEntry payloads (version per KeyTable), Nucleus and CoreState (convert at the switch).
- Level 2, objects grow: hard. Identity includes the kernel address, and nothing records back-references or spare space. Either reserve padding now or refuse. I'd refuse.

Rollback: before publishing it's free. At level 0 you can also publish the old image back. After a level 1 conversion, or a panic in the new kernel, there is none.

Security

A live update is arbitrary kernel code execution, and the contract requires an explicit decision for that. Today:
- No authority expresses it.
- The direct map aliases kernel text read-write.
- User Frames can't be sealed, so an image could change between check and use. It must be copied into kernel-owned memory first, then verified.

Also, SMP planning keeps the door open to splitting the kernel lock. That would remove the free quiescence and need per-core grace periods instead.

Suggested slices

1. Move state out of the image; add repr(C) and the fingerprint. Worth doing anyway.
2. PIE nucleus, separate stack region, irqchip adopt path.
3. The hook, and a QEMU test on four cores: two builds swapped under preemption, PPC and timer load, checking that no call is lost and no deadline is missed.
4. Retire the old image, then repeat A→B→A many times.
5. Level 1 conversion.
6. Delivery: a bundled resource first, block_v1 later.

Embedding two nuclei needs image-build work: it allows one nucleus, and output names are fixed.

Decisions for you

1. Scope: (a) level 0 only (recommended); (b) levels 0 and 1; (c) include growth.
2. Who performs it: (a) the resident EL1t boot Thread, which needs no new kernel operation (recommended for the prototype); (b) a bootstrap-only capability with a kernel operation, the better production shape.
3. Image trust: (a) none, test builds only (recommended first); (b) a hash fixed at boot; (c) a signature.
4. Syscall ABI across an update: (a) must be a superset (recommended); (b) components are updated with the kernel.

Not checked: whether any path bypasses Carved::validate, the BCM2836 component's init, and whether a PIE nucleus links without a GOT. Prior art (K42 hot-swapping, Linux live update) would deserve a research pass before writing a design.
