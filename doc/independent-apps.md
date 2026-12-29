# Independent apps and runtime binding: research

Research for the maintainer, 2026-12-11. Nothing here is a decision. Every
recommendation is marked **Proposal**. Existing decisions are quoted by their IDs.
Open questions are collected in [section 7](#7-open-questions) with options.

Question: how does the full OS, with apps developed independently, get from today's
static boot wiring to runtime resolution of interface bindings against a namespace?

## 1. What exists today (checked against the tree)

| Topic | State | Where |
|---|---|---|
| Interface identity | `type_code` = 48-bit seahash fingerprint of everything that defines the interface's wire behaviour (low 16 bits zero). Linked interfaces (`installs`, qualified types) fold into it. Any change gives a new code. | `libs/meddle/src/check.rs` `type_code`; COMPONENTS-12, COMPONENTS-41 |
| Self-description | The ELF section `.vesper_description` holds postcard records (`VDSC` magic, version 1): one `Export {name, type_code}` per exported interface, one `Imports` record with providers, data/placement/channel sizes, `node_badged`. | `build/metadata/src/lib.rs`; split decision 9 |
| Imports | Declared per function: `uses <iface> via <provider> [or ...] { f, g }`. Providers: `device` chain, `component <name>`, `role <name>`, `every max N`, `binding` (whoever starts the instance binds it). | `libs/meddle/src/lib.rs`; COMPONENTS-3, -4, -5, -45, -56 |
| Roles | Bound once per image in `kernel/kickstart/roles.compdl`. `vesper-image-build` replaces a role by its providers **at assembly**, so Kickstart never sees a role. | COMPONENTS-45 |
| Who wires | Kickstart, at EL1, before anything runs, then the EL0 component loader for `boot.archive`'s components, with the same code. Per (client, exporter) pair it creates one `Invocation` per imported function in the client's table, badged with the pair's area base (`CALL` only), a data area at `DATA_WINDOW_VA`, an io-channel, a placement window for lent keys, and uses the exporter's stack pool. | COMPONENTS-6..-9, -11, -13; CAPABILITIES-25; `libs/component-loader/src/wiring.rs` |
| Delivery | `DriverInit::imports[]` of `ImportRecord {type_code, function, invocation, area_base, area_len, channel_base, channel_event}`; the generated `Bindings::from_imports` picks records by type code. | COMPONENTS-7; `libs/meddle-runtime/src/lib.rs` |
| Unbound import | The record is missing; the generated client returns `Error::NotGranted` on every call. | `libs/meddle/src/emit.rs` |
| Start record | `DriverInit` is one large driver-shaped record (regions, interrupts, video, PCI, serial, map window, dispatch, resources, device tree, node path). Apps use it too. | `libs/device-driver/src/lib.rs`; split-repos open point 7 |
| Authority grants | The image list grants them: `memory`, `serial`, `layout`, `pci-host`, `video-memory`, `shares-kernel-page`, `device-tree`, `resources`. | `kernel/kickstart/*.compdl`, `schemas/component-list.schema.kdl` |
| Loader | `libs/component-loader` loads on invocations only (COMPONENTS-38) and lives in `vesper-rig` (COMPONENTS-39). Kickstart loads its own archive with it, and the EL0 loader (`userspace/component-loader`, COMPONENTS-61) loads `boot.archive`, once, at boot. The shell does **not** load components. | `libs/component-loader/src/`, `userspace/component-loader/src/` |
| Kernel support | `AddressSpace.CreateInvocation`: "Any holder of those two rights may export; the loader is not an exclusive exporter and there is no interface registry." Invocations into a retired AddressSpace fail with `InconsistentKey`/`ObjectRetired`. `KeyTable.Revoke` (op 4) is not implemented. | capabilities contract, Construction; CAPABILITIES-19; Copy/move/revocation |
| ABI evolution | CAPABILITIES-12: everything is rebuilt from one tree; no version discovery. Q-CAPABILITIES-13 (ABI version discovery for separately built components) is open. Split decision 1: all parts move in lockstep. Split 2b: the SDK version is not recorded yet. | capabilities contract; `doc/split.md` |
| Interface versions | COMPONENTS-10: interfaces are edited in place until the maintainer declares production users. | components design |
| Namespace | None. COMPONENTS-5: "`via component <name>` names a manifest component, which is the namespace until a namespace entry replaces it." N-COMPONENTS-9 sketches a Nemesis-style namespace built from the device tree. | components design and decisions |
| Dynamic events precedent | MULTI-DISPLAY-9: hotplug is "a provider advances an EventCount and bumps a generation number"; readers reread. | `multi-display-design.md` |

Discrepancies found on the way (not part of the question, for the maintainer):

- COMPONENTS-7 says imports are "at most 32"; the code has `MAX_IMPORTS = 28`
  (`libs/device-driver/src/lib.rs:430`).
- `components-completed.md` line 29 says `MAX_DRIVER_INSTANCES` is 12; the code and
  `split.md` say 32 (`kernel/kickstart/src/drivers.rs:150`).

### What a binding is, in capability terms

This matters for every later section. A binding of one (client, exporter) pair needs:

| Step | Authority it needs |
|---|---|
| Create the Invocations | `GRANT` on the exporter's AddressSpace, `INSTALL` on the client's table (CreateInvocation) |
| Badge them | `BADGE` on the unbadged key (CAPABILITIES-13) |
| Data area and channel at one VA in both | An Untyped to carve Frames, map authority in both AddressSpaces, and a VA free in both |
| Placement window | Knowledge of free slots in the exporter's table |
| Stack pool | Exporter's pool handle |

Kickstart has all of it because it built both sides. At runtime only the party that
built both sides (the loader) has it, unless the exporter does part of the work
itself. COMPONENTS-12 already shows the second shape: an exporter creates master
Invocations from its own AddressSpace key and installs badged `CALL`-only copies
into a table the client lends (`installs`). That is a working runtime binding
mechanism for resource keys (USB pipes) today.

## 2. From file on disk to running and bound

### 2.1 Who loads

Split step 6 already names the parts: 6a filesystem server, 6b Kickstart's wiring
code as a library, 6c component loader, 6d finding components loaded after boot,
6e a dispatcher and exporter tables that accept late arrivals.

**Proposal (P-1).** One EL0 *loader* component in the boot set does both loading and
wiring. It is the runtime successor of Kickstart's loader role, and plays Nemesis's
Binder role. It holds:

- RAM Untypeds (split.md: "The loader holds RAM Untypeds to give to the components
  it loads"), today the parked boot Thread's leftover;
- the ASID pool key;
- a link to the root dispatcher to hand over new Threads (6e; `Scheduler.Adopt`
  op 9 exists);
- a `block_v1`/filesystem client to read packages (6a);
- every key it needs over the components it builds, by construction.

It is in the TCB, as Kickstart is. Kickstart keeps loading the boot set, then hands
the loader its authority and the directory of what it loaded (6d).

### 2.2 The sequence

1. **Find.** The archive says what loads (split decision 24): its header names the
   primary process (the shell, when the archive holds it), and each dependency a
   component lists that no loaded component resolves is looked up in the
   archive's index and loaded.
2. **Read.** The loader gets the package's pages as Frames from the filesystem
   server (COMPONENTS-38 says exactly this). Split decision 10 says the loader reads
   the archive "where it lies" with no ELF parser, so **Proposal (P-2):** a package
   on the volume is the same archive fragment assembly writes (pages plus fixed
   records), produced by `alruna` from the ELF; not a raw ELF.
3. **Check.** The description is untrusted data from the card (split.md Assembly:
   the loader must run image-build's import checks "at a trust boundary"). Check:
   format version, target record against the running CPU (split.md "Not implemented
   yet"), rig version (split 2b), import shapes (sizes within limits), and the
   package's hash or signature (split open decision on trust).
4. **Grant.** Policy decides what the package gets (2.3).
5. **Build.** `component-loader` creates AddressSpace, KeyTable, page tables,
   segments, stack pools, fault handler, Threads.
6. **Bind.** Resolve each import against the namespace (section 3) and wire it.
7. **Start.** Write the start record, hand the Threads to the dispatcher, start.

### 2.3 What authority an app starts with

Today an app gets a `DriverInit` with fields that are empty for it. Split open
point 7 already splits the start half from the driver half.

**Proposal (P-3).** Three classes, each with a fixed ceiling:

| Class | Example | May receive |
|---|---|---|
| Driver | `sdhci`, `xhci` | Device Untypeds, IRQs, device-tree copy, DMA view, `via device` imports |
| System service | log server, compositor, dispatcher, loader | Named privileges from the boot set's policy (`serial`, `layout`, `dispatcher`, `video-memory`) |
| App | Wood, a game, a tool | Its own AddressSpace/KeyTable keys, Return key, fault handler, a Time from its parent's budget, a RAM Untyped of its granted size, read-only resources, its resolved imports, and one key to its namespace |

The package *requests* (manifest), the policy *grants*. Split.md: "a package must not
be able to grant itself authority." The policy lives in the boot set or is
authenticated by it. No ambient authority (capabilities contract, key tenet 2): an
app with no namespace key can only call what it was bound to at start.

**Proposal (P-4).** A small `AppInit` start record for apps, with a header
`{magic, version, length}` so a newer loader can refuse an older app and the other
way round. Split.md: "`DriverInit` should carry that version too."

## 3. Runtime binding against a namespace

### 3.1 What the namespace holds

A name maps to an *offer*: something that can produce a binding for a client.
Three shapes of offer, with what they cost:

| Offer shape | How a client gets bound | Authority the namespace holder needs | Fits today |
|---|---|---|---|
| (A) Loader-wired | Loader does the Kickstart sequence for the pair | Everything in the table of 1.1, over both sides | Kickstart's code as a library (6b) |
| (B) Exporter-minted | Client calls the exporter's `connect` function, lending a KeyTable; the exporter installs badged Invocations (the `installs` pattern, COMPONENTS-12) and Frames for the data area | Only an unbadged `connect` Invocation per exporter | COMPONENTS-12 masters, `CallWithKey` |
| (C) Pre-bound key | The namespace hands out a copy of an already badged Invocation | Badged keys, minted in advance | Simplest; no per-client data area |

(B) keeps the namespace holder small, which matches Genode's and Fuchsia's model
where the server accepts sessions. Its gap is the shared VA: the data area and
channel must be at one address in both AddressSpaces (COMPONENTS-8, -16), and only
a party that knows both layouts can choose it. That is Q-CAPABILITIES-8 (machine-local
address reservation), still open.

**Proposal (P-5).** Start with (A), because Kickstart's code already does it and
6b moves it into a library. Keep (B) as the target for interfaces whose exporter
must account per-client resources itself, once the shared-VA question is answered.

### 3.2 Who owns the namespace; per-app vs global

| Option | Description | For | Against |
|---|---|---|---|
| Global directory | One service maps names to offers for everyone | Simple; matches `via component` today | One TCB service decides for all; any app can look up anything it can name (ambient-ish) |
| Per-app namespace built by the parent | The loader (or a session manager) gives each app its own view, built from policy: Fuchsia (per component, "There is no global root namespace" [FUCHSIA-NAMESPACES]), Plan 9 (per process [PLAN9-NAMES]), Genode (routing by the parent, "the routing tables act effectively as a white list" [GENODE-INIT]) | Least authority; policy per app; sandboxing by omission (Redox null namespace) | Needs a policy language; more objects |
| Merged contexts | A per-app context layered over shared contexts (Nemesis contexts and pathnames [NEMESIS-LINKAGE]) | Cheap sharing of common names | Lookup order rules |

**Proposal (P-6).** Per-app namespaces built by the parent, implemented as merged
views over one system directory. The system directory is what the loader knows (6d).
An app's view is the system directory filtered by policy plus app-private entries.
The namespace is pure userspace: the kernel has no registry and needs none
(contract: "there is no interface registry"; memory note: no new kernel kinds unless
userspace cannot do it).

### 3.3 Names

**Proposal (P-7).** A name is `(interface name, major version, provider name)`. The
provider name space mirrors today's providers:

| Today (`imports.if`) | At runtime |
|---|---|
| `via component compositor` | Lookup `component/compositor` in the app's view |
| `via role firmware` | Lookup `role/firmware`; the policy, not assembly, binds the role |
| `via every max N` | Enumerate entries exporting the interface, plus a change EventCount and generation (the MULTI-DISPLAY-9 pattern) |
| `via device ...` | Only for drivers; resolved by whoever holds the device tree (Kickstart now, a device manager later) |

`imports.if` stays the same, so a component builds unchanged for both static and
runtime binding. COMPONENTS-45 already says a generic component names roles, not
compatible strings; that is the rule independent apps need.

**Proposal (P-8).** Apps may not use `via device`. The loader refuses an app
package whose imports contain a device chain. Drivers keep it.

### 3.4 Roles at runtime

Today assembly substitutes roles. At runtime the substitution moves to the
namespace: `roles.compdl` becomes a policy file in the boot set (or the volume,
authenticated), loaded into the system directory as `role/<name>` entries. The
order of providers inside a role keeps its meaning ("the first that finds a loaded
instance exporting the interface"). Assembly can keep warning about unbound roles
for the boot set.

### 3.5 Versioning once interfaces stop being edited in place

COMPONENTS-10 holds while there are no production users. Independent apps are the
first production users. Today any change gives a new `type_code` and every client
of the old one stays unbound.

Useful facts in the current design:

- Imports are per function (`{ set_led }`), not per interface.
- Meddle keeps the strict zero convention: unused argument words are zero, and a
  nonzero one is `OUTCOME_MALFORMED`. The capabilities contract gives the same rule
  for syscalls the rationale that it "lets a future optional argument attach meaning
  to a word that old callers already transmit as zero".
- Function index = declaration order, so appending is safe and reordering is not.

Options:

| Option | Rule | Cost |
|---|---|---|
| V1 exact fingerprint | Bind only on equal `type_code`; a breaking change is a new `_vN+1`, and an exporter exports both for a while | Exporters carry old versions; Meddle could generate the old trait as an adapter |
| V2 per-function fingerprints | The description records a fingerprint per function; bind function by function | Appending functions or changing an unused function breaks nobody |
| V3 annotated evolution | Fuchsia-style `@available(added, removed)` [FUCHSIA-FIDL-VERSIONING]; trailing parameters added as zero-default words | Most flexible; Fuchsia notes it gives "API versioning, not ABI versioning" |

**Proposal (P-9).** V2 first (small change to the description and the checks), with
V1 for real breaks. V3 only if V2 proves too strict.

### 3.6 Late binding and rebinding

Split open decision: "when a component calls an import whose exporter has not
arrived yet, does the call fail (as today) or wait?"

| Option | Behaviour | Prior art |
|---|---|---|
| L1 fail | `NotGranted`, as today | Genode denies a request with no valid route [GENODE-INIT] |
| L2 wait at start | The loader does not start the app until its required imports resolve (with a timeout) | Dependency ordering in init systems |
| L3 lazy, on first call | The generated client asks the namespace on first use, then caches the binding | Fuchsia routes on open, and starts the provider on demand [FUCHSIA-PROTOCOL-OPEN] |
| L4 wait for name | The client awaits the namespace's EventCount until the name appears | MULTI-DISPLAY-9 pattern |

**Proposal (P-10).** Mark each import required or optional in `imports.if`
(default required). Required: L2. Optional: L1 now, L3/L4 later. The generated
client's `NotGranted` path is where L3 plugs in.

**Rebinding after an exporter restarts.** The kernel already gives the signal: an
Invocation whose target AddressSpace was retired fails with
`InconsistentKey`/`ObjectRetired` (CAPABILITIES-19; the contract names "the target
AddressSpace at `Invocation.Call`"). This is Hubris's model: a `TaskId` carries a
generation, a send to a restarted task returns a dead code, and the caller can
"update your `TaskId` and retry" [HUBRIS-REFERENCE] §3.4.

**Proposal (P-11).** The generated client maps `ObjectRetired` on its Invocation to
`Error::Gone`; with a namespace key it re-resolves and retries once. State lost in
the exporter (open pipes, windows) is the interface's concern, as in Hubris ("often
some kind of an init sequence may be in order").

### 3.7 Revocation on unload

What works without `KeyTable.Revoke`:

- **Unloading an exporter.** `AddressSpace.Retire` bumps its generation, so every
  Invocation into it fails at once in every client (CAPABILITIES-19). No Revoke is
  needed to cut clients off.
- **Ending one session.** The exporter validates the badge on every call; a closed
  resource's badge generation fails (Badges, "Pipe keys and revocation"). Session
  revocation is the exporter's job.

What does not work yet:

- **Reusing memory** of an unloaded component: retired objects are held until
  cleanup (CAPABILITIES-15), there is no Untyped reclamation, and the completion
  handshake is open (Q-CAPABILITIES-9). Selective revocation is Q-CAPABILITIES-10.
- **Unloading a client** cleanly: its data areas' Frames stay mapped in the
  exporter (Kickstart keeps the Frame keys today). The loader must unmap them in
  the exporter before reuse.

**Proposal (P-12).** First version: loading without unloading (split.md: "Loading
works without Revoke"). Second: unload by Retire with leaked memory (an accepted
leak under the lifecycle contract). Third: reclaim, after the CAPABILITIES-2
questions.

## 4. The developer view

### 4.1 What an app author writes

```
my-app/
  Cargo.toml          # deps on vesper-rig crates and interface client crates (git)
  build.rs            # libmeddle::build::component_imports("interfaces/imports.if", &include)
  interfaces/
    imports.if        # uses compositor_v1 via component compositor { ... }
  src/main.rs         # entry through the user runtime; reads its start record
  tests/              # host tests of the logic (the shell's pattern)
```

- `Cargo.toml` (`[package.metadata.vesper]`): kind (`program`), `hard-float`
  (split decision 9), requested memory, resources, requested privileges. **Proposal
  (P-13):** the requests move from the image list to the package's own metadata, and
  the image list or volume policy only grants.
- Source dependencies are git dependencies on `vesper-rig` and `vesper-interfaces`;
  a `.cargo/config.toml` above checkouts can `[patch]` them (split.md Assembly).
- `include` for Meddle needs the interfaces' `.if` files: they ship with
  `vesper-interfaces` (split decision 3).

### 4.2 What the tools do

| Tool | Today | Needed |
|---|---|---|
| `meddler` / `libmeddle::build` | Generates crates; records imports | Per-function fingerprints (P-9), required/optional imports (P-10) |
| `alruna build` | Builds one component from a profile, writes the target record | Also records the rig version (split 2b) |
| `alruna package` (new) | — | ELF to archive fragment + manifest + hash (P-2) |
| `alruna run` (new) | — | Builds a minimal image: boot set + log server + the exporters the app imports + the app; runs QEMU |
| `alruna check` | Assembly checks in `vesper-image-build` | The same checks as a library the EL0 loader also runs |

### 4.3 Testing without the whole OS

- **Host tests** of app logic, as `userspace/shell/tests/commands.rs` does today.
- **Host fakes of imports. Proposal (P-14):** Meddle generates a host binding for
  the client crate that calls a server-trait implementation in the same process.
  The author tests against a fake exporter with no kernel.
- **QEMU minimal image:** the app plus only what its imports need, using the
  `test_image` report key (split decision 13) or `log_v1` lines. This matches 7a:
  "a test is a program run in a platform image".

### 4.4 ABI the rig must hold stable

While split decision 1 (lockstep) holds, the rig version covers all of these. For
apps built separately, each becomes ABI:

| Surface | Today's home |
|---|---|
| Syscall transport and object ABI | `libs/object`, `libs/syscall`; CAPABILITIES-12, Q-CAPABILITIES-13 |
| Well-known slots 0..5 | Slot conventions (2026-12-08) |
| Start record layout | `DriverInit`; P-4 |
| Meddle call convention: 6 argument words, outcome + 5 result words, outcome codes | `libs/meddle-runtime`; COMPONENTS-1, CAPABILITIES-26 |
| Fixed VA windows: `DATA_WINDOW_VA`, `FB_WINDOW_VA`, `SURFACE_WINDOW_VA`, `RESOURCE_BASE`, `DEVICE_TREE_VA`, `user.ld` layout | `libs/device-driver`, `libs/image`, `userspace/runtime` |
| io-channel layout | `libs/io-channel`; COMPONENTS-16 |
| Description and archive formats | `build/metadata` (`VERSION`) |
| Return-fault hook `vesper_thread_return_fault` | Userspace conventions |

The fixed VA windows deserve attention: runtime binding with per-pair areas needs an
allocator of addresses valid in both AddressSpaces (Q-CAPABILITIES-8), and the
windows' sizes cap how many pairs an app can have.

## 5. Prior art

| System | Binding time | Namespace | Who decides | Late arrival / restart | Take | Avoid |
|---|---|---|---|---|---|---|
| Nemesis | Run time | Directed graph of contexts with pathnames [NEMESIS-LINKAGE]; pervasive interfaces passed implicitly | Domain's creator builds its contexts [M] | IDC offers bound through a Binder that sets up shared memory and event channels [M] | MIDDL ancestry of Meddle; offers as namespace values; loader-as-Binder | Pervasives as an implicit register: authority should stay explicit |
| Fuchsia CF | Route at open time | Per component; "no global root namespace" [FUCHSIA-NAMESPACES] | Parent `offer`s, child `expose`s, `use` declares [FUCHSIA-CF-CAPABILITIES] | Provider started on demand; broken route closes the channel; "routing can't be verified in advance" [FUCHSIA-PROTOCOL-OPEN]; dynamic children in collections [FUCHSIA-REALMS] | Manifest = `use` (imports.if) + policy; lazy routing; collections for apps | A full framework daemon and manifest language too early |
| Genode | Session request time | Routing table in the parent's config | Parent; first matching rule; "white list" [GENODE-INIT] | No route = denied; parent reconfigures by new config ROM [GENODE-CONFIG] | Parent-based policy; explicit RAM and capability quotas per child | Deep trees of parents before one level works |
| seL4 CAmkES | Build time | None; the ADL assembly is "a complete description of a full system" [CAMKES-TERMINOLOGY] | System builder | None | This is Vesper today (image list + Kickstart) | — |
| Hubris | Build time (task slots in `app.toml`) | None | Build | Tasks "can't be created or destroyed"; restart bumps the generation, callers get a dead code and refresh [HUBRIS-REFERENCE] | Generation-based rebinding (P-11); a supervisor for restart policy | — |
| Plan 9 | Run time | Per-process; `bind`, `mount`, union directories; `rfork` copies or shares [PLAN9-NAMES] | Each process for itself and its children | Services appear when mounted | Per-process views; inherit-then-narrow | Names as the authority (a path is not a capability) |
| Redox | Run time | Schemes (`scheme:path`); per-process namespace inherited from the parent; a "null namespace" allows no new opens [REDOX-BOOK-SECURITY] | Parent; daemon narrows itself after setup | — | Sandboxing by an empty namespace after start | String names as authority |
| KeyKOS/EROS constructors [M] | Instantiation time | — | Constructor certifies the yield is confined | — | Loader can check that an app's starting keys hold no "holes" | — |

## 6. Staged path

Each stage is small and testable. Split.md step labels in brackets.

| Stage | What | Test | Depends on |
|---|---|---|---|
| S1 | **Resolution as pure data.** Move provider resolution (`single_exporter`, `every_exporter`, `component_exporter`, role order) out of `kernel/kickstart/src/drivers.rs` into a host-testable crate: a directory of (instance, exports) and `resolve(import) -> exporter(s)`. Kickstart and `vesper-image-build` both call it. | Host tests with the Pi 3/4/5 trees and the image lists | none |
| S2 | **Pair wiring as a library** [6b]: Invocations, badges, data area, channel, placement window on invocations only, beside `component-loader`. Kickstart uses it. | `just test` unchanged | S1 |
| S3 | **EL0 loader from the boot archive** [6c, 6e]: Kickstart hands the loader its Untyped, ASID pool and directory; the loader loads one component Kickstart skipped, binds it with S1+S2, the dispatcher adopts its Threads. | QEMU test image: a probe loaded by the loader calls an exporter loaded by Kickstart. Done: `just _test-shell`, with Vesper's image | S2; dispatcher accepts new Threads |
| S4 | **Start record split and versioned** (split-repos open point 7, P-4). | Every test kernel | none (can run beside S1) |
| S5 | **Packages from the volume** [6a, 2a]: read-only filesystem server, `alruna package`, the loader reads a package; first milestone "an image that does not contain the shell loads it from the card". Policy: allowlist of package hashes in the boot set. | QEMU with an SD image; a corrupt package is refused, the system stays up (split Verification) | S3; filesystem plan item |
| S6 | **System directory and roles at run time** [6d]: `role/` and `component/` entries; `roles.compdl` becomes boot-set policy; `via component` resolves against loaded-after-boot components. | A component loaded from the volume imports `via role` | S5 |
| S7 | **Per-app namespace key and late binding** (P-6, P-10): a `namespace_v1` interface; optional imports resolved lazily; `via every` with EventCount + generation. | Start an app before its exporter; the call succeeds after the exporter loads | S6 |
| S8 | **Rebinding** (P-11): retire and reload an exporter (the log server), clients get `Gone`, re-resolve. | QEMU test | S7 |
| S9 | **Separately built apps** [2b, 8]: rig version and per-function fingerprints (P-9) in the description; the loader checks them. Needs answers to Q-CAPABILITIES-13 and COMPONENTS-10's production declaration. | An app built in its own workspace against a tagged rig runs on a newer system image | S5; the split |
| S10 | **Unload and reclaim** (P-12): needs Revoke and the CAPABILITIES-2 questions. | Load, unload, reload in a loop without running out of memory | Q-CAPABILITIES-9, -10 |

## 7. Open questions

Numbered locally (`AM-n`); none is in a decisions file. If the maintainer takes
them up, they would become `Q-COMPONENTS-<N>` entries.

1. **AM-1 Who wires at run time?** (a) The loader, with Kickstart's authority
   (offer shape A). (b) Exporters mint their own client keys (shape B). (c) Both:
   A first, B per interface later. *Proposal: (c).*
2. **AM-2 Namespace ownership.** (a) One global directory. (b) Per-app views built
   by the parent over one system directory. (c) Fully hierarchical parents (Genode).
   *Proposal: (b).*
3. **AM-3 Late linking** (split open decision). (a) Fail. (b) Wait at start for
   required imports. (c) Lazy on first call. (d) Required/optional marking with (b)
   for required, (a)/(c) for optional. *Proposal: (d).*
4. **AM-4 Grants and trust** (split open decisions). Where policy lives: (a) boot
   set only, (b) volume file signed or hashed by the boot set, (c) a device manager.
   Package trust: (a) none, (b) hashes in the boot set, (c) signatures.
5. **AM-5 Interface compatibility.** V1, V2 or V3 of 3.5. *Proposal: V2 plus V1.*
   Also: when is an interface declared to have production users (COMPONENTS-10)?
6. **AM-6 Rig and syscall ABI for separate builds** (Q-CAPABILITIES-13). (a)
   Lockstep per OS release, apps rebuilt per release; the loader refuses a different
   rig version. (b) A stable subset with a version query. *Proposal: (a) until the
   split is done.*
7. **AM-7 Shared addresses at run time** (Q-CAPABILITIES-8). (a) The loader
   allocates every component's windows from one machine-wide map. (b) Per pair,
   negotiated. (c) The client lends Frames and IoRecs are translated. *Proposal: (a);
   the loader builds every AddressSpace, so it can keep one map.*
8. **AM-8 Start record.** (a) One `DriverInit`. (b) `AppInit` and `DriverInit` with a
   shared versioned header. *Proposal: (b).*
9. **AM-9 Package format.** (a) ELF; the loader parses it. (b) The archive fragment
   assembly writes (split decision 10). *Proposal: (b).*
10. **AM-10 Restart policy.** Who restarts a dead component: (a) nobody, (b) the
    loader as supervisor (Hubris "jefe"), (c) the parent that started it.
11. **AM-11 `via device` in apps.** (a) Refused. (b) Allowed with a policy grant.
    *Proposal: (a).*
12. **AM-12 Unloading** (split open decision): first version or later? *Proposal:
    later; Retire-with-leak as the middle step.*
13. **AM-13 Instances.** One instance per package, or many (COMPONENTS-36's
    `binary` with several `program`s)? Each needs its own namespace entry name.

## Sources

Verified by fetching or by search snippets on 2026-12-11, except where marked [M]
(from memory, not verified here).

- [FUCHSIA-CF-CAPABILITIES] Fuchsia, Capabilities.
  https://fuchsia.dev/fuchsia-src/concepts/components/v2/capabilities
- [FUCHSIA-PROTOCOL-OPEN] Fuchsia, Life of a protocol open.
  https://fuchsia.dev/fuchsia-src/concepts/components/v2/capabilities/life_of_a_protocol_open
- [FUCHSIA-REALMS] Fuchsia, Realms. https://fuchsia.dev/fuchsia-src/concepts/components/v2/realms
- [FUCHSIA-NAMESPACES] Fuchsia, Namespaces. https://fuchsia.dev/fuchsia-src/concepts/process/namespaces
- [FUCHSIA-FIDL-VERSIONING] Fuchsia, FIDL versioning.
  https://fuchsia.dev/fuchsia-src/reference/fidl/language/versioning
- [GENODE-INIT] Genode Foundations 25.05, The init component.
  https://genode.org/documentation/genode-foundations/25.05/system_configuration/The_init_component.html
- [GENODE-CONFIG] Genode Foundations 25.05, Component configuration.
  https://genode.org/documentation/genode-foundations/25.05/components/Component_configuration.html
- [HUBRIS-REFERENCE] Hubris reference, §2.4, §3.4, §7.2.11. https://hubris.oxide.computer/reference/
  (Task slots in `app.toml` come from a secondary source,
  https://michaeltien8901.github.io/openprot-guide/14-hubris-guide.html, not checked
  against the Hubris repository.)
- [PLAN9-NAMES] Pike et al., The Use of Name Spaces in Plan 9. https://9p.io/sys/doc/names.html
- [REDOX-BOOK-SECURITY] Redox book, security and schemes chapters, read through
  search snippets only (the scheme page returned 403):
  https://doc.redox-os.org/book/ch04-10-security.html
- [CAMKES-TERMINOLOGY] seL4 CAmkES terminology. https://docs.sel4.systems/projects/camkes/terminology
  (That CAmkES has no runtime component creation was not confirmed from a source.)
- [NEMESIS-LINKAGE] Roscoe, Linkage in the Nemesis Single Address Space Operating
  System (1994), sections Interfaces, Pervasive Interfaces, Higher-level Naming.
  https://www.cl.cam.ac.uk/research/srg/netos/projects/archive/pegasus/papers/osr-linkage/paper.html
- [ROSCOE-THESIS] Roscoe, The Structure of a Multi-Service Operating System,
  UCAM-CL-TR-376. https://www.cl.cam.ac.uk/techreports/UCAM-CL-TR-376.html (not read)
- [M] Nemesis `IDCOffer`, Binder and merged contexts, and KeyKOS/EROS constructors:
  from memory. Web searches for Nemesis `IDCOffer` found nothing.
- Not verified: whether Genode holds a session request until the service is
  announced.
