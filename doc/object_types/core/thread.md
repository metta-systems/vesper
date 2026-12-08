# Thread

| | |
|---|---|
| Wire type | `0x03` (core) |
| Backing | Kernel object carved from an Untyped; boot creates the first ones |
| Operations | Return, Suspend, Resume, Retire |

## Purpose

A Thread is a schedulable flow of execution. At any moment it runs in one AddressSpace — its own, or the target of an [Invocation](invocation.md) it has called into — and resolves keys in that AddressSpace's KeyTable.

A Thread capability takes one of two forms:

- **Named** — refers to a specific Thread and allows controlling it.
- **Return key** — refers to no particular Thread. It lets the invoking Thread return from its current [Invocation](invocation.md) call. Every AddressSpace has one at `KeySlot::THREAD_RETURN` (slot 1).

## Operations

| Op | Name | Arguments | Rights | Result |
|---|---|---|---|---|
| 0 | Return | `x2..x7` six words `r0..r5` | Return key | Does not return; the caller of the Invocation resumes |
| 1 | Grant | — | — | Not implemented: `InvalidOperation` |
| 2 | Suspend | — | `Write` on a named Thread | — |
| 3 | Resume | — | `Write` on a named Thread | — |
| 4 | Retire | — | `Retire` on a named Thread | Does not return when the Thread retires itself |

### Return

Ends the current Invocation call and resumes the Thread in the AddressSpace it called from, with `x0 = 0` and `x1..x6 = r0..r5`; see [Invocation](invocation.md#register-state) for the full register state. `x0` holds the key of slot 1 in the current AddressSpace's table.

The key is the same for every Thread in the AddressSpace: `ThreadReturnKey::provisioned(guard, size_bits)` builds it from the table's guard and size, since slot 1 always holds incarnation 1. A component that deletes its slot 1 entry can no longer return.

| Situation | Outcome |
|---|---|
| Key fails lookup | Key error; the call is not ended |
| Return on a named Thread | `InvalidOperation` |
| No call to return from | Fault, kind 1 (`IllegalReturn`) |
| The calling AddressSpace has been retired | Fault, kind 2 (`ReturnTargetRetired`) |

The two faults are reported at the Return's `svc` through [fault delivery](#fault-delivery); the call is not ended.

`ThreadReturnKey::return_from_invocation(words)` wraps Return, the six words in an array. It returns `Result<Infallible, CapError>`: on success it does not return; a rejection is `Err`; a local `Success` status is reported as `CapError::UnexpectedReturn` (status 35).

### Suspend

Takes the Thread out of scheduling. A suspended Thread is a flag on the Thread, not a different execution context: its saved state, its pending wait and its Time are untouched, so Suspend neither creates nor spends budget and neither completes nor cancels a wait. A queued Thread leaves the run queue; its record reads `Suspended`, and a blocked Thread's record keeps its block reason. While it is suspended the Thread is never queued, never dispatched and raises no activation: a wait that completes, a timeout, or budget arriving is recorded in the Thread and nothing more.

| Error | Cause |
|---|---|
| `InsufficientRights` | The capability lacks `Write` |
| `InvalidOperation` | The target is the caller, is inert (never started), faulted, already suspended, or the bound dispatcher of its Scheduler; the capability is the return key; an argument is nonzero |
| `InconsistentKey` | The Thread was retired (`ObjectRetired`) |

### Resume

Ends a suspension. A Thread whose wait has not completed goes back to blocked, and the wait goes on: Resume cannot skip it. Any other Thread becomes runnable as an ordinary wakeup would make it: queued, or, under a dispatcher, published runnable and activating the dispatcher if its mask asks for `THREAD_RUNNABLE`. A Thread whose Time is exhausted still waits for budget. Errors are those of Suspend, with `InvalidOperation` for a Thread that is not suspended.

### Retire

Tears down a named Thread: cancels its pending waits, cancels any activation it caused and retires it: every capability to it, including copies, then fails with `InconsistentKey` (`ObjectRetired`). The Thread's AddressSpace is unaffected; retire it separately with [`AddressSpace.Retire`](../arch/address_space.md#retire). Retire is also how a `Faulted` Thread is removed.

A Thread may retire itself with its own capability. That call never returns: the nucleus first selects the next Thread, and only then tears the caller down, and if nothing else can run the kernel idles until something does. A Thread run by a [dispatcher](scheduler.md#dispatch) activates it with the `EXITED` reason, and the Thread's record ends `Dying`. Mid-call, the whole Thread goes, callee included.

A Thread running on another core is stopped there first: the call returns once that core has taken it off the CPU, and nothing dispatches it meanwhile. Its dispatcher's `Dispatch` returns with `EXITED`. The caller keeps its core while it waits and takes interrupts. A Thread that runs with interrupts masked (a kernel test fixture) stops only when it next enters the kernel.

| Error | Cause |
|---|---|
| `InsufficientRights` | The capability lacks `Retire` |
| `InvalidOperation` | The capability is the return key, an argument is nonzero, or the target is not in a state to retire |
| `InconsistentKey` | The Thread was already retired (`ObjectRetired`) |

## Fault delivery

A synchronous exception from EL0 other than `svc` (data or instruction abort, alignment fault, undefined instruction, FP/SIMD use, `brk` and the like), or a failed Return, is a fault. The kernel delivers it by making the faulting Thread itself call the Invocation at `KeySlot::FAULT_HANDLER` (slot 16) of the AddressSpace it is running in. The handler runs on the faulting Thread, on a stack from the Invocation's pool, and receives:

| Register | Contents |
|---|---|
| `x0` | The fault frame's address, in the fault area of the handler's stack pool (below) |
| `x2` | Fault kind (`FaultKind`): 0 CPU exception, 1 `IllegalReturn`, 2 `ReturnTargetRetired` |
| `x3` | `ESR_EL1` (0 for a Return fault) |
| `x4` | `FAR_EL1` (0 for a Return fault) |
| `x5` | Faulting PC |
| `x6` | Faulting SP |
| `x7` | Invocation depth at the fault |

The handler finishes with an ordinary `Thread.Return`; `r0` selects what happens next (`FaultAction`):

| `r0` | Action |
|---|---|
| 0 | Retry: resume the faulting instruction with the saved state |
| 1 | Skip: resume at the next instruction |
| 2 or any other value | Terminate: the Thread becomes `Faulted` |

After a Return fault, use skip or terminate; retry repeats the failing Return.

### Fault frame

The kernel writes the faulting state as a [`FaultFrame`](../../../libs/object/src/fault.rs) (832 bytes, 16-byte aligned) into the slot of the handler pool's [fault area](../arch/address_space.md#stack-pools) that belongs to the stack the handler runs on. The handler starts with SP at the top of that stack, which the kernel leaves untouched:

| Bytes | Contents |
|---|---|
| 0..16 | `size` (832), `version` (1), `flags` (bit 0: the FP part is filled), reserved |
| 16..264 | `x0..x30` |
| 264..296 | SP, PC, `pstate` (SPSR), `TPIDR_EL0` |
| 304..824 | `V0..V31`, FPCR, FPSR: filled for an AddressSpace that allows FP, zero otherwise |

The handler may change the frame. Retry and Skip resume from the frame as it is when the handler returns (Skip then moves past the instruction at the frame's PC). The kernel copies the frame once and checks the copy: its header must be unchanged, and its `pstate` may differ from the faulting one only in the condition flags (NZCV). A frame that fails the check terminates the Thread with its faulting state.

A fault is unhandled when slot 4 (`KeySlot::FAULT_HANDLER`) holds no usable Invocation, when this AddressSpace's handler is already handling another fault, when the Thread faults again inside its own handler, when the forced call itself fails (for example, the invocation stack is full), or when the handler's pool has no fault area. An unhandled fault leaves the Thread `Faulted`: it never runs again, and the kernel runs the next Thread. A `Faulted` Thread is removed with Retire.

## Implementation

A component creates a Thread with [`Untyped.Retype`](untyped.md#retype), which carves it from the Untyped's memory. The new Thread is inert until the root [Scheduler](scheduler.md) configures it (AddressSpace, EL0 entry and stack, its own Time) and starts it. The boot code carves the first Threads from the boot Untyped. The run queue links through the Threads themselves, so it has no fixed size. A Thread starts either at EL0 or, for trusted boot code, at EL1 using `SP_EL0`. Its saved state (all general registers, SP, PC, flags and `TPIDR_EL0`) lives in the Thread, so a blocked Thread holds no kernel stack. Each Thread has room for 16 nested Invocation calls.

At EL0, a Thread can read the virtual counter (`CNTVCT_EL0`, `CNTFRQ_EL0`) and its own `TPIDR_EL0`; `TPIDRRO_EL0` reads as zero. The physical counter, timers, performance monitors and the debug communications channel trap as faults, and so does FP/SIMD outside an AddressSpace that [allows it](../arch/address_space.md#fpsimd).

### FP/SIMD state

A Thread running in an AddressSpace that allows FP/SIMD keeps its V registers, FPCR and FPSR across preemption and blocking, and across a handled fault through the [fault frame](#fault-frame)'s FP part. A new Thread starts with them zero. Calls follow the [Invocation register state](invocation.md#register-state). The kernel saves the registers when the Thread stops in such an AddressSpace and loads them when it continues there; Threads in other AddressSpaces cost nothing. Each Thread holds 528 bytes for this.
