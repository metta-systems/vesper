# Time

| | |
|---|---|
| Wire type | `0x04` (core) |
| Backing | Kernel object carved from an Untyped by `Untyped.Retype` |
| Operations | Transfer, Merge, Query, Split |

## Purpose

A Time holds a CPU-time budget on one core. A scheduler gives budget to a child scheduler or to a Thread's Time by transferring part of its own. Nothing returns budget automatically: unused budget goes back only by an explicit Transfer or Merge. A Thread that waits for events, such as an interrupt [receiver](irq_handler.md), has its own Time.

Budgets are in nanoseconds. `u64::MAX` (`libobject::time::INFINITE_BUDGET`) is an infinite budget, which never decreases.

## Operations

| Op | Name | Arguments | Rights | Result |
|---|---|---|---|---|
| 0 | Transfer | `x2` destination Time, `x3` amount | `Write` on both Times | — |
| 1 | Merge | `x2` source Time | `Write` on both Times | — |
| 2 | Query | — | `Read` | `x1` budget, `x2` zero |
| 3 | Split | `x2` Untyped, `x3` destination table, `x4` destination slot, `x5` amount, `x6` rights of the new key | `Write` and `Weave` on the Time, `Write` on the Untyped, `Install` on the table | `x1` the new key, `x2` zero |

`Read` is rights bit 0, `Write` is bit 1 and `Weave` is bit 3 (the bit of `Grant` on other kinds). All unused argument registers must be zero.

A Time belongs to one core. Transfer and Merge act on Times of the calling core. Invoked on a key with `Weave`, they act on that Time's core from any core instead. `Weave` is on the first component's keys to the root Times of the cores (see [Implementation](#implementation)) and on no other key: `Untyped.Retype` never grants it, and Split never puts it on the key it creates.

### Transfer

Invoked on the source Time. Moves `x3` nanoseconds into the destination Time named by `x2`.

- A finite source loses the amount. An infinite source stays infinite.
- An amount of `u64::MAX` makes the destination infinite; only an infinite source can send it.
- An infinite destination stays infinite.
- A finite destination cannot reach `u64::MAX`: a sum that would is rejected.

### Merge

Invoked on the destination Time. Moves all of the budget of the source Time named by `x2` into the invoked Time and leaves the source empty with zero budget. An infinite source makes the destination infinite. The emptied source stays in its slot until it is deleted.

### Query

Returns the remaining budget in `x1`, rounded down to a whole nanosecond; `x2` is zero.

### Split

Invoked on a Time key with `Weave`, from any core. Carves a new Time of the invoked Time's core from the Untyped `x2`, as `Untyped.Retype` does, installs its key in slot `x4` of the table `x3`, and moves `x5` nanoseconds into it from the invoked Time, as Transfer does. Amount 0 leaves the new Time empty; `u64::MAX` makes it infinite and needs an infinite source. The new key has the rights `x6`, which may hold `Read` and `Write` only. `x1` returns the new key.

This is how a Time of another core is made: `Untyped.Retype` makes a Time of the calling core only.

### Errors

| Error | Cause |
|---|---|
| `InsufficientBudget` (36) | A finite source holds less than the amount; `x1` is its remaining budget |
| `InvalidOperation` | Amount 0 (Transfer), the same Time as both operands, a Time on another core than the one the call acts on, a nonzero unused argument, a finite destination sum reaching `u64::MAX`, budget taken out of a Time bound to a live Thread, or Split rights other than `Read` and `Write` |
| `InsufficientRights` | Missing `Write` on either Time, `Read` for Query, `Weave` for Split, or a right Split needs on the Untyped or the table |
| `TypeMismatch` | A key does not name a Time (or, for Split, an Untyped and a KeyTable) |

Split also fails as `Untyped.Retype` does for its Untyped and destination slot. Every failure leaves the Times, the table and the Untyped unchanged.

## Implementation

A Time bound to a Thread by [`Scheduler.ConfigureThread`](scheduler.md#configurethread) is that Thread's own while the Thread is live: Transfer and Merge can add budget to it but cannot take any out, and no other Thread can be bound to it. Once the Thread is retired the Time can be drained or bound again.

`Untyped.Retype` creates an empty Time on the creating core, carved from the Untyped's memory.

Each online core has a root Time with an infinite budget. The first component receives keys to them with `Weave`: the boot core's at slot 8 of its table, and each other core's next to that core's root Scheduler. The root dispatcher receives them in the core table of its dispatch area (`CoreDispatch::time`, `libdevice_driver::Dispatch`). A key with `Weave` is never bound to a Thread: [`Scheduler.ConfigureThread`](scheduler.md#configurethread) and a cross-core [`Scheduler.MoveThread`](scheduler.md#movethread) refuse one, and the Threads the first component starts each run on a Time split from their core's root Time.

The nucleus charges the running Thread's bound Time with the counter ticks it executes, including the time it spends in system calls. The charge is kept exactly and converted to nanoseconds, rounded up, only when it is compared with the budget, so the budget is never rounded in the Thread's favour and Query reports the remaining budget rounded down. Time spent handling interrupts is not charged. An infinite budget is never charged.

A Thread can still run past its budget: the one-shot timer stops it when the budget runs out, but taking that interrupt takes time, and under emulation the counter follows the host clock, so time the host spends with the emulator descheduled is charged to the running Thread (tens of milliseconds on a loaded host). The overrun is not forgiven. It stays charged, and a later Transfer or Merge pays it off first: a Time that ran 74 ms of a 30 ms budget and then receives 40 ms holds 70 ms against 74 ms used and is still exhausted. Budget meant to let an exhausted Thread run again must cover its overrun too; Query's remaining budget, or the record's `budget_remaining_ns`, is zero until it does.

A Thread whose Time is exhausted stops and is not run again: it is published as waiting for budget. A Transfer or Merge that brings the Time back above its charge ends the wait and announces the Thread to its dispatcher; one that leaves it exhausted changes nothing else. A Thread with no bound Time, such as the boot Thread, has no limit; the nucleus still measures how long it ran.

The nucleus runs no Thread by itself: a Scheduler's dispatcher decides which Thread runs, on which Time and for how long (a dispatch limit). The EL1 physical timer is one-shot: it is programmed for the earliest of the dispatch limit, the moment the running Thread's budget runs out, and it is off when neither applies.
