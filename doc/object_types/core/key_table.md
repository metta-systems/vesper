# KeyTable

| | |
|---|---|
| Wire type | `0x02` (core) |
| Backing | Memory carved from an Untyped by Retype |
| Operations | CopyDerive, Move, Delete |

## Purpose

A KeyTable holds capabilities: `2^size_bits` slots (`size_bits` 1–20, chosen at Retype), each either empty or holding one key. Every AddressSpace has exactly one KeyTable, shared by all Threads running in it.

A KeyTable capability authorizes managing the entries of that table — copying, moving and deleting them — independently of what the entries themselves authorize. Because every table operation names its tables through keys in the caller's own table, a component can manage any table it holds a capability to.

## Operations

| Op | Name | Arguments | Rights | Result |
|---|---|---|---|---|
| 0 | CopyDerive | `x2` source key, `x3` destination table, `x4` destination slot, `x5` rights | `Derive` on the invoked table, `Install` on the destination | `x1` new key |
| 1 | Move | `x2` source key, `x3` destination table, `x4` destination slot | `Derive` and `Remove` on the invoked table, `Install` on the destination | `x1` new key |
| 2 | Delete | `x2` key of the entry to remove | `Remove` on the invoked table | — |
| 4 | Revoke | — | — | Not implemented: `InvalidOperation` |

Table rights: bit 0 `Derive`, bit 1 `Remove`, bit 2 `Install`, bit 6 `Lend` (the right to lend the table's key through [`CallWithKey`](invocation.md#callwithkey)).

### CopyDerive

Copies the entry named by `x2` (a key in the invoked table) into slot `x4` of the table named by `x3` (a key in the caller's table), with the rights in `x5`. `x6` is a badge to set on the copy (0: none); `x7` must be 0. The copy keeps the source's badge. Its rights must be a subset of the source's; asking for more fails with `InsufficientRights`, and a rights word wider than eight bits fails with `InvalidOperation`.

CopyDerive accepts `KeyTable`, `Frame`, `DebugConsole`, `Invocation`, `Notification`, `AddressSpace`, `Thread`, `Time`, `EventCount` and `Scheduler` entries; other kinds, the `Untyped` among them, and a Thread's Return key fail with `InvalidObjectType`. A copied Frame starts unmapped. An entry placed by [`CallWithKey`](invocation.md#callwithkey) is never a source of CopyDerive or Move: that fails with `InvalidOperation`.

#### Setting a badge

A nonzero `x6` sets a badge on the copy. The badge is a 64-bit value that stays on the key and on every copy of it; it can be set once and never changed or cleared.

- The source must be an `Invocation` or a `Notification` (other kinds fail with `InvalidObjectType`) and carry the `Badge` right (bit 7, `0x80`), else `InsufficientRights`.
- A source that already has a badge fails with `AlreadyBadged`.
- The copy's rights follow the usual subset rule, so it can drop `Badge`, and usually does.

What a badge does depends on the kind. A badged Notification signals its badge and ignores the caller's argument. A badged Invocation delivers its badge to the exporter in `x1`. The exporter checks it on every call, so a closed resource's stale badge fails there.

### Move

Moves the entry to the destination slot, keeping its rights, badge and state (a Frame or PageTable keeps its mapping, an Untyped its watermark). The source key stops working. Move accepts an entry of any kind; a Thread's Return key fails with `InvalidObjectType`. Moving an entry onto its own slot fails with `SlotOccupied`.

### Delete

Removes the entry. The object it named is unaffected: deleting a capability neither retires the object nor unmaps a Frame. Delete accepts an entry of any kind, including one whose object has been retired.

### Errors

| Error | Cause |
|---|---|
| `InsufficientRights` | A table right is missing, CopyDerive asks for rights the source lacks, or it sets a badge from a source without `Badge` |
| `InvalidObjectType` | CopyDerive of a kind that cannot be copied, CopyDerive or Move of a Return key, or a badge requested on a kind that cannot be badged |
| `AlreadyBadged` | CopyDerive sets a badge on a key that already has one |
| `InvalidOperation` | A rights word wider than eight bits, a nonzero unused argument, or a source entry placed by `CallWithKey` |
| `InvalidSlot`, `SlotOccupied` | Destination slot out of range or occupied (including a Move onto its own slot) |
| `KeySlotExhausted` | The destination slot has used up its incarnations |
| `InvalidKey`, `InconsistentKey` | A key argument failed lookup; see [key errors](../README.md#key-errors) |

Every failure leaves both tables unchanged.

## Keys and incarnations

Each slot counts how many capabilities it has held. Installing a capability increments the counter and stamps it into the new key as its incarnation; deleting or moving the capability leaves the counter as it is. A key whose incarnation no longer matches the slot fails with `InconsistentKey`, so an old key never reaches a later occupant of the same slot. A slot whose counter reaches `u32::MAX` accepts no further installs (`KeySlotExhausted`); its current entry stays usable and deletable.

Each table also has a guard, chosen at Retype and fixed for the table's lifetime. Every key issued for the table carries the guard above the slot index, so a key presented to a different table fails with `GuardMismatch`. The kernel reads a table's guard from the KeyTable capability in its slot 3 (`SELF_KEYTABLE`), which must name the table itself. If it does not, every invocation by a Thread whose AddressSpace uses the table fails with `InvalidSelfReference` before any key is looked up, with `x1` = 3 and `x2` = the invoked key.

## Implementation

A table of `2^size_bits` entries takes a 64-byte header, 64 bytes per entry and 4 bytes per incarnation counter, rounded up to 32-byte alignment: 17,472 bytes for 256 entries. A new table is all empty slots.

A KeyTable capability names the table by its kernel identity, which includes a generation. Once a table is retired, every capability naming it fails with `InconsistentKey` (`ObjectRetired`), whichever table holds the capability. Every invocation by a Thread whose AddressSpace is bound to that table fails the same way, reported against the invoked key. KeyTable has no Retire operation yet.

## Planned changes

In seL4, most capability types can be copied or minted, but some are explicitly non-derivable.
Both operations use the same underlying capability derivation mechanism:

- seL4_CNode_Copy creates a capability referring to the same kernel object, potentially with reduced rights.
- seL4_CNode_Mint does the same, but additionally allows modifying capability-specific metadata, such as badges or guard values.

**Neither operation creates a new kernel object.**

| Capability type | Copy | Mint | Notes |
|---|:---:|:---:|---|
| Untyped | ✅ | ✅ | Subject to untyped derivation constraints |
| Endpoint | ✅ | ✅ | Mint can assign a badge |
| Notification | ✅ | ✅ | Mint can assign a badge |
| CNode | ✅ | ✅ | Mint can modify guard and guard size |
| TCB | ✅ | ✅ | No configurable rights |
| Frame / Page | ✅ | ✅ | Rights can be restricted |
| Page Table / VSpace objects | ✅ | ✅ | Architecture-dependent |
| ASID Pool | ✅ | ✅ | |
| IRQHandler | ✅ | ✅ | |
| IRQControl | ❌ | ❌ | Must be moved, not duplicated |
| Domain | ❌ | ❌ | Singleton control capability |
| ASIDControl | ❌ | ❌ | Singleton control capability |
| SchedControl (MCS) | ❌ | ❌ | Singleton scheduling authority |
| SchedContext (MCS) | ✅ | ✅ | |
| Reply (MCS) | ❌ | ❌ | Reply objects exist, but their caps cannot be duplicated |
| Reply (non-MCS) | ❌ | ❌ | Special one-shot reply semantics |
| Null / Zombie | ❌ | ❌ | Not derivable |
