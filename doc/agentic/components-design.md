# Components design

The rules for EL0 components: Meddle interfaces and imports, how Kickstart wires a component
to its exporters, the device memory, mailbox and PCI resources Kickstart hands out, and the
shell and component loading. The numbered sections are the maintainer's decisions and the
key implementation choices. Open questions and future work are in
[components-decisions.md](components-decisions.md), open work in
[components-implementation-plan.md](components-implementation-plan.md), finished work in
[components-completed.md](components-completed.md). Capability semantics (Invocation, `Call`,
`CallWithKey`, `Thread.Return`, badges, stack pools) are in the
[capabilities contract](capabilities-contract.md#invocation-protected-procedure-call).

## Decisions

### Component interfaces and imports

Interfaces are Meddle files, one `<name>_vN.if` per interface version. A shared interface lives in the top-level `interfaces/<name>/` directory with its generated crates (`server/`, `client/`); an interface used only by one test's parts stays with them. A component's own `interfaces/` directory holds its `imports.if` of `uses <interface> via device <link>, ... { function, ... }` or `uses <interface> via component <name> { function, ... }` declarations. The component describes both in its ELF (`build/metadata`, `doc/split.md` decision 9): the generated `<interface>_export!` macro records each interface it exports, and its build script records its imports (`libmeddle::build::component_imports`); image-build reads them from there. `libs/meddle` generates the interface crate (trait, decoding, one `ppc_export!` entry `<interface>_<function>` per function) and the client crate (typed calls). The call convention is the userspace convention in `libs/meddle-runtime`: arguments flattened into `x2..x7`, unused words zero, and the answer `r0..r5` = the outcome and five words, outcome 0 for success, `n` for exception `n - 1`, `u64::MAX` for undecodable arguments.

#### COMPONENTS-1: several results

2026-11-23. A function declares any number of results, and an exception any number of fields, flattened in declaration order into `r1..r5` (at most five words; unused words zero, checked by the client like unused argument words); each value keeps its own words, with no packing. A generated function with several results returns them as a tuple in declaration order.

#### COMPONENTS-2: the return key

2026-10-12. The component builder hands a component its provisioned `Thread.Return` key in its init record (for a Kickstart driver, `DriverInit::return_key`); an exporting component records it with `export::init_return_key` before answering (the generated trait's `enter` hook).

#### COMPONENTS-3: choosing the exporter through the device tree

2026-10-12. An import is linked through the device tree: `via device` names the chain, and Kickstart reads the client node's property the first step names, takes its first cell as a phandle, and binds the import to the loaded instance whose node has that phandle and which exports the interface at the same type code. A chain `via first, second, ...` resolves the link step by step, each property read from the node the previous one reached, so a client can reach its exporter through an intermediate node (a firmware-service node through `firmware, mboxes` to the mailbox). An import with no such instance is not granted, and the client's call reports it as not granted. Taking the first cell is the current rule; consumer properties with several providers are not distinguished yet.

#### COMPONENTS-4: providers without a link

Implementation choice. The first step of a chain may instead be `device compatible "string"`, the one enabled node with that compatible string, for exporters no property of the client leads to (the power management node reaching the mailbox through the firmware node, a role binding reaching `power_v1` or `fb_v1`, COMPONENTS-45); later steps follow properties as before.

#### COMPONENTS-5: naming a component

2026-10-18. `via component <name>` names a manifest component, which is the namespace until a namespace entry replaces it. The exporter is the one loaded instance of that component that exports the interface at the same type code: none leaves the import not granted, and more than one is reported by Kickstart and not granted, never resolved to the first. Only `via device` takes a link chain. The spellings without `device` are not accepted.

#### COMPONENTS-45: roles

2026-12-11. `via role <name>` leaves the provider to the image: the image list binds each role once for the whole image (`role "<name>" { ... }`), its children the providers tried in order, each a `device` chain spelled as in `imports.if` or a `component`. Assembly (`vesper-image-build`) puts a role's bound providers in its place in the import before writing the archive, so Kickstart sees only device chains, components and `every`. A role the image list does not bind prints a build warning, and the import stays unlinked unless another of its providers finds an exporter.

Which one an import uses:

- `via component` when the client is tied to that component: its stack (`usb-hid` to `usb_core`), its own protocol (the log server, the compositor's windows), or a test of it (the panel probe).
- `via role` when the image chooses who provides it: a board's device (the firmware mailbox, the power control, the USB host, the SD card, the audio output, a framebuffer) or one of several implementations (the integer or floating-point synthesiser, the input source, the PCI host bridge).
- `via device <property>` when the client's own node already names the provider (the panel's `dc-gpios`).

A component that is not built for one SoC names no board compatible string in its `imports.if`; the SoC's own drivers (`*-bcm2835`, `power`, `fb`) keep theirs. The Raspberry Pi roles are in `kernel/kickstart/roles.compdl`, which the BSP config names (`roles` in `build/bsp/raspberry-pi.kdl`); `alruna` hands every build the BSP's roles lists (`VESPER_ROLES`) and the image build merges them into every list, so every image binds them and no image list names the board. `via every` stays as it is: several outputs (the compositor's displays) are every exporter the image loads, and a role resolves to one provider.

#### COMPONENTS-6: target stacks

2026-10-12. The exporter reserves one guarded stack for each (client instance, exporter instance) pair, shared by every function the client imports from it, so a client calls one exporter from one Thread at a time; the generated client's `ExclusiveStacks` proof states that obligation.

#### COMPONENTS-7: delivery of imports

2026-10-12. Kickstart creates one `Invocation` per imported function in the client's table and records it in the client's init record (`DriverInit::imports`, at most 32), each as `{type_code, function index, Invocation key, target stack end}`; the generated `Bindings::from_imports` selects its interface's records by type code.

#### COMPONENTS-8: xbuf data areas

2026-10-12. For an interface whose functions pass references (`T&`, an IoRec into a data area), Kickstart's import wiring also creates the data area for each (client instance, exporter instance) pair, mapped at the same virtual address in both (one for each interface of the pair, COMPONENTS-55). The interface declares its size.

**Declaration and layout (implementation choice):** the interface file says `data <bytes>;` (whole pages, at most 64 KiB; required exactly when a function takes a reference). Kickstart carves the pages from the boot Untyped and maps them read/write in both components at consecutive addresses of one 2 MiB window (`DATA_WINDOW_VA`), each pair at the next free address, so an address means the same to both; it keeps the Frame capabilities, so neither side can unmap the area. The client finds its area in its import records (`ImportRecord::area_base/area_len`, `Client::data_area`), the exporter in `DriverInit::areas` with the stack reserved for that client. A reference is one IoRec per call. A call runs to completion on the caller's Thread, so the exporter touches the area only during the call and no completion EventCount is needed; asynchronous submit and complete is future work.

#### COMPONENTS-9: telling clients apart

2026-10-19. Kickstart badges each client's import keys with the base of the area it shares with the exporter (nonzero and unique per pair; the client holds the key with `CALL` only, and a badged key cannot be badged again whatever its rights; a pair with no shared memory gets an unbadged key). An interface whose exporter needs its caller says `badged;`, so its functions receive the badge of the key they were called through, and the exporter finds the client with `DriverInit::area_for_badge`; it accepts references only inside that client's area. The stack a call runs on says nothing about the caller. A resource the exporter hands out itself (a pipe) carries its own badge, and the exporter records which client created it.

#### COMPONENTS-10: interface versions

2026-10-13. While no production code uses Meddle interfaces, a change to an interface edits its `<name>_vN.if` in place; the version number is bumped only for an interface the maintainer declares to have production users.

#### COMPONENTS-11: lending a key through an interface

2026-10-13. A function that lends a key through [`CallWithKey`](capabilities-contract.md#callwithkey-invocationcallwithkey-op-1) says so in a clause `lends (<kind> <name>)` after its parameters and before `returns`: the key travels in `x8`, outside the six data words, so it is not a parameter. The kind comes from a closed set matching the lendable kernel kinds (`key_table`, `frame`) so that the generated client and server are strongly typed; an untyped key is not offered. The placement window is declared per interface, not per function.

**Concrete form (implementation choice):** the interface declares `placement <slots>;` (required exactly when some function has a `lends` clause, from one to eight slots), only `local` interfaces may lend, and a function lends at most one key. Kickstart reserves that many contiguous, never reused slots in the exporter's table for each (client, exporter) pair, and every `CallWithKey` Invocation of the pair declares that window; one slot matches the one-Thread-at-a-time stack of the pair. The generated Rust puts the lent key first in client method and server trait signatures, ahead of the data parameters. The server can neither inspect the kind nor the rights of the key it receives, so a kind or rights mismatch surfaces when it uses the key.

#### COMPONENTS-12: resource keys through an interface

2026-10-19. An exporter hands out a resource (a USB pipe) as Invocation keys, one per function of a `local` interface of its own (`pipe_v1`), so each function keeps all six argument words, can be delegated separately, and holding a key is the right to use the resource. The interface says `badged;`, and its generated server functions receive the badge of the key they were called through as their first parameter (the resource's handle). A function of another interface delivers the keys: it has a `lends (key_table <name>)` clause and an `installs (<interface>)` clause after it, takes a `card32 first_slot` parameter, and returns the keys' wire values through the data area (`data` is required), because a slot's incarnation is not predictable once slots are reused. The exporter keeps one master Invocation per function in its own table, created lazily on first use from its own `AddressSpace` key (`GRANT`) on its stack pool, and derives a badged copy with `CALL` only (`BADGE` and `LEND` withheld) into the lent table at consecutive slots from `first_slot`, which needs only `INSTALL` on the lent key. Closing the resource retires its badge generation, so every copy of its keys fails from then on; the copies stay in the holders' tables until deleted. The generated export macro also defines `<interface>_entries()`, the entry addresses the exporter creates its masters from. Meddle generates no installing code, but it reads the installed interface's file from the include directories the caller lists explicitly and cross-checks it (`local`, `badged;`, not empty, same data area size as the installing interface), and the installed interface's fingerprint is part of the installing interface's type code.

#### COMPONENTS-13: channels through an interface

2026-10-19. A `local` interface can declare `channel <pages>;` (1 to 16 data pages). Kickstart provisions one io-channel (`libio-channel`: a control page and that many data pages) for each (client, exporter) pair, right after the pair's data area and at the same address in both, and records its control page in the client's `ImportRecord::channel_base` and the exporter's `ExportedArea::channel_base` (zero: none); the page count is the interface's `CHANNEL_PAGES`. The channel is per client, not per pipe or function: what travels on it says which resource it belongs to in the packet's value word. How channels are provisioned for components in general is future work (N-COMPONENTS-4). COMPONENTS-55 replaces the one channel with named queues and gives each interface of a pair an area of its own.

#### COMPONENTS-55: a channel block of named queues, an area per interface

2026-12-26. An interface's `channel` block names its queues, each with its mode and an optional length in slots (32 when not given), over data pages they share:

```
channel 1 {             # 1 data page, shared by both queues
    input receive 64;   # Channel<64>
    output transmit;    # Channel<32>
}
```

- **The control area.** Meddle generates its struct, a `libio-channel` `Channel<S>` field per queue in the order declared. A slot is 16 bytes and a packet takes one slot plus one per record, so a queue of `S` slots costs `32 + 32 S` bytes and holds fewer than `S / 2` one-record packets; `S` is more than 8 (`MAX_PACKET_RECS`). The area takes as many whole pages as its queues need (`64 + 32` fits one page, `64 + 64` takes two): Meddle records the count beside the data pages, the archive's import record carries it, and Kickstart lays out the control pages, then the data pages, with one completion `EventCount` the client waits on, as today. The client signals submissions with a call (`submitted`, `flush`). `libs/serial-channel`'s hand-made layout becomes a case of this one.
- **An area per interface.** Every (client, exporter, interface) gets an area of its own, at an address of its own: its data area, then its channel's control and data pages. A client importing two interfaces from one exporter no longer gets the first interface's area again, and each import key's badge (COMPONENTS-9) is the base of its own interface's area.

#### COMPONENTS-57: duplex queues, and a channel with no queues

2026-12-27. Two cases of COMPONENTS-55's blocks:

- **`duplex`** is a third mode, beside `transmit` and `receive`, for a queue whose packets each say their direction in their value word: `block_v1`'s requests (writes carry full buffers, reads empty ones) and `midi_synth_v1`'s (song bytes and render requests).
- **`channel 0 {}`** declares a channel with no queues and no data pages, only the completion `EventCount`: `dma_v1`, whose clients only wait for their control blocks to finish. An area with no memory still takes a page of the data window's addresses, left unmapped, so its base stays unique as its key's badge.

Not chosen: giving a mixed queue its main direction, or splitting it into a transmit and a receive queue; keeping one unused queue and data page for `dma_v1`.

#### COMPONENTS-14: GPIO pin functions

2026-10-22. One `gpio` component owns the GPIO block (`brcm,bcm2835-gpio`) and exports `gpio_v1`: `set_function` switches a pin to input, output or one of its alternate functions (`pin_function`; `PinFunction::from_select_code` reads the device tree's `brcm,function` code), `set_pull` pulls a pin up or down or neither (`pin_pull`; `PinPull::from_code` reads `brcm,pull`), and pin levels follow when a client needs them (`power`'s power-down).

#### COMPONENTS-15: pin groups

2026-10-22, amended 2026-12-11. The device tree says which pins a node uses: a driver whose device needs its pins routed imports `gpio_v1` and calls `route_pins` when it starts, which sets up its node's default pin state (`pinctrl-0`), with the functions and the pulls the group sets, pull first (`sdhost-bcm2835`: GPIO 48 to 53 to ALT0 on the Raspberry Pi 3). Only the gpio component reads the pin groups (COMPONENTS-44). Kickstart itself switches no pins, and no other driver maps the GPIO page.

### COMPONENTS-16: driver IO channels

2026-10-11. A driver and its client exchange data through Rbufs-style IO channels (`libs/io-channel`, after Nemesis Rbufs; seL4 sDDF's queues are the closest relative). Bytes live in an fbuf data area that every participant maps at the same virtual address, so an `IO_Rec` `{base, len}` names an address both understand. A channel is two FIFOs of packets in a shared control page: `submit` from client to server and `complete` back. A packet is a vector of 1 to `MAX_PACKET_RECS` `IO_Rec`s plus a value word the server returns unchanged. The client owns every buffer. In transmit mode it submits full buffers; in receive mode it submits empty ones, and they come back with each record's length cut to the bytes stored. The server checks that every record lies in the data area before it touches one. The FIFO counters live in the control page. Clients wait and signal only through `EventCount`s, one per FIFO that anybody sleeps on, which the producer advances after putting packets. A driver's interrupt Notification is internal to the driver and never reaches a client. A serial driver serves two channels, transmit and receive (`libs/serial-channel`), from two Threads. The interrupt Thread fills submitted receive buffers, drops and counts bytes when no buffer is submitted, and reports transmit-FIFO room on a driver-private `EventCount`. The transmit Thread awaits the client's submit count and, between bursts, that room count. Until fbuf address agreement exists, `libs/serial-channel` fixes the control page and data area addresses inside the driver's device window.

### Device memory Kickstart hands out

Kickstart hands out device Untypeds covering the device-tree MMIO ranges, excluding every range the kernel drives itself: the interrupt controller (GIC or BCM controller), the per-core timer and mailbox block, and any other kernel-owned device; as in seL4, a component can never map kernel-used device registers, with the Raspberry Pi mailbox below as the one exception. What Retype does with a device Untyped is in the [capabilities contract](capabilities-contract.md#allocation-and-representation).

#### COMPONENTS-17: device Untyped placement

2026-10-11. Kickstart installs the device Untypeds in a contiguous range of boot-table slots and records the first slot and the count in `BOOT_INFO`; a separate table is not used, since only Kickstart and the boot phase read the range.

#### COMPONENTS-18: device Untyped coverage

2026-10-11. Each enabled node's register range is rounded out to whole 4 KiB pages, pages shared by several nodes are merged, and each run is split into the largest aligned power-of-two blocks, so no two device Untypeds overlap; a page touching a kernel-owned range is withheld whole, along with every other device on it.

#### COMPONENTS-19: the ARM local interrupt block is withheld

2026-10-11. The `brcm,bcm2836-l1-intc` block is withheld on every board, even where no loaded component drives it (the Raspberry Pi 4), because it is an interrupt controller and also holds the core timer controls. 2026-12-10: Kickstart holds no list of such nodes; an image list names them with `withhold`, and `kernel/kickstart/boot.compdl`, which every image has, withholds this block beside the `bcm2836` interrupt controller.

#### COMPONENTS-20: other interrupt-controller nodes

2026-10-11. For now no other node is withheld for being marked as an interrupt controller; such nodes (for example the Raspberry Pi 4 `rpivid-local-intc` of the video decoders) are handed out like any other device.

#### COMPONENTS-21: video memory

2026-10-12. The framebuffer lives in `VideoCore` memory, which no device-tree node and no RAM Untyped covers. Kickstart infers it from the memory map: from the top of the RAM the device tree lists to the lowest device register, rounded down to 1 MiB and at most the first gigabyte (`VideoCore` reaches no further), and installs it as device Untypeds, split into aligned power-of-two blocks, ahead of the register Untypeds. A framebuffer the firmware names in a `simple-framebuffer` node (the Raspberry Pi 5's firmware adds one) is video memory too, and the range grows to cover it. A driver whose manifest entry says `video_memory = true` receives them (`DriverInit::video`); today that is `fb`, which checks that the framebuffer the firmware allocated lies in them. This is a heuristic: it matches the firmware's answer on the emulated boards (`0x3c000000` up to the peripheral window on the Raspberry Pi 3 and to `0x40000000` on the Raspberry Pi 4) and on the Raspberry Pi 5 board (`0x3f800000` to `0x40000000`). The Raspberry Pi 4 uses the same component.

#### COMPONENTS-42: drivers that serve only leaf nodes

2026-12-10. A driver whose ELF says `driver_leaf_nodes_only!` is never given a node with a child node: an SD host controller's node may hold an SDIO device instead of a card slot (the Raspberry Pi 5's `mmc@1100000` its Wi-Fi chip, `wifi@1`), and such a node is left undriven. The marker travels with the prebuilt driver; Kickstart keeps no list of SD host compatible strings. Today `sdhci` carries it.

#### COMPONENTS-43: the device tree, read once at start

2026-12-11. A component whose manifest entry says `device-tree #true` reads what it needs from the device tree at start and keeps none of it. Kickstart copies the blob once into fresh Frames and maps read-only copies of their keys at `DEVICE_TREE_VA` in every such component, moving the keys into the component's table (a moved key keeps its mapping). The component reads the tree in place, without an index (`libdevicetree::FlatTree`), inside `DriverInit::read_device_tree`, which then unmaps every page through those keys. The Frames stay allocated, since nothing can return them before Revoke exists.

#### COMPONENTS-44: the pin controller owns its pin groups

2026-12-11. Only the pin controller's component knows its pin-group format (`pinctrl-0` groups such as `brcm,pins`, or `pins` with `function`); neither Kickstart nor a client driver decodes it. Kickstart badges a client's key to an interface that says `badged by node;` (`gpio_v1`) with the client's node, as the offset of its `FDT_BEGIN_NODE` token in the device tree (`libdevice_driver::NodeBadge`), and nothing else. The gpio component reads the tree at start (`device-tree #true`, COMPONENTS-43) and records, for each enabled node that uses its controller, the pins the node owns (those of its pin groups and of its `*-gpios` specifiers that name this controller, `libdevicetree::gpio_pins`) and its default pin state. `gpio_v1.route_pins` sets up the caller's default pin state (`pinctrl-0`), pulls first, so a client driver routes its pins without reading pin groups itself.

### Raspberry Pi mailbox

#### COMPONENTS-22: the mailbox component

2026-10-12. The VideoCore mailboxes share a 4 KiB page with the BCM interrupt controller, so that page stays out of the device Untypeds. The mailbox is served by the `mailbox` component, an EL0 component in the TCB that drives the `brcm,bcm2835-mbox` node and exports `mailbox_v1`: Kickstart hands it a device Frame for the shared page, the one exception to never mapping kernel-used device registers.

#### COMPONENTS-23: kernel-owned page grants

2026-10-12, amended 2026-12-10. A driver whose image list entry says `shares-kernel-page #true` receives a device Frame for a kernel-owned page its node touches (today only the `mailbox` driver, in `kernel/kickstart/platform.compdl` and the test lists that bundle it); Kickstart keeps no list of its own. On the Raspberry Pi 4 the page is not kernel-owned and the component loads as an ordinary driver. Other components reach the mailbox only through Invocations of its `mailbox_v1` functions, granted per function as their `interfaces/imports.if` declares; no kernel capability kind represents the mailbox.

#### COMPONENTS-24: mailbox clients

2026-10-12. The firmware-service components (`fb`, which drives the framebuffer node, and `power`, which drives the power management node; later `cprman`, `axiperf` and `vcsm`) import `mailbox_v1`; their nodes link to the `raspberrypi,bcm2835-firmware` node through `firmware` (or, for the power management node, which has no such link, it is found by compatible string), and Kickstart resolves on through that node's `mboxes` link to the mailbox instance.

#### COMPONENTS-25: property buffers take a whitelist of tags

Maintainer direction, 2026-10-12. `property` accepts only a whitelist of tags known to be safe for any client: read-only queries and the display configuration tags. Everything else is refused, including every tag that hands over the system and the tags that change clocks or power (typed functions or per-client policy cover those); the list grows as components need tags.

### PCI

#### COMPONENTS-26: PCI host bridges

2026-11-13. The outbound memory windows of every enabled PCI host bridge (`device_type = "pci"`, its `ranges`) become device Untypeds like the register ranges. A driver whose manifest entry says `pci-host #true` receives them (`DriverInit::pci`), with its node's parsed outbound and inbound (`dma-ranges`) windows, the first register range of its MSI controller when `msi-parent` names another node, and the first register range and specifier of every reset its node's `resets` names; it pulses those resets itself. MSIs are set up from the start. Where another controller turns each MSI vector into its own interrupt line (the BCM2712 MIP), the driver routes its vectors to the ARM at bring-up and gets none of its lines. 2026-12-10: the bridge's MSI self-test is gone, and with it the line Kickstart bound for it from the MIP's `brcm,msi-offset`.

#### COMPONENTS-27: PCI child drivers

2026-11-14. Kickstart loads the drivers for functions behind a host bridge at boot, like any driver, from the device-tree nodes below the bridge; a node without `compatible` (the Raspberry Pi 4 VL805, `usb@1,0`) is matched by a manifest entry naming its device-tree path. Each child imports `pci_v1`, exported by the host bridge driver, and the badge of its Invocation key names the child; Kickstart lists each badge with the PCI address of the child's node in the host bridge driver's `DriverInit`. A child gets its BARs by calling `claim` through `CallWithKey`, lending its own KeyTable (`INSTALL | LEND`): the host bridge driver carves device Frames for them from its window Untypeds into the child's table, returns their bus and CPU addresses and sizes, and only then enables memory decode and bus mastering for that function. Where the bridge itself turns MSIs into one interrupt line (the BCM2711), the host bridge driver demultiplexes them: Kickstart installs in its table, for each child, a badged key that signals the child's Notification with the child's MSI bit. Where each vector has its own line (the BCM2712 MIP behind RP1), the host bridge driver programs RP1's MSI-X vector *n* to MIP vector *n*, and Kickstart binds the MIP line of every interrupt an RP1 child's node lists (RP1 interrupt *n*) to that child's Notification at boot, as for any interrupt. RP1's children reach their registers, which lie in RP1's BAR1, through `claim` too: the host bridge driver places BAR1 at the bus address the `rp1` node's `ranges` give and hands out the sub-ranges the child's node lists.

### The shell and loading components

The shell is the first EL0 component without a device node. It ports the commands of `userspace/shell.rs` the maintainer marked: `help`, `led on`, `led off` (through the mailbox) and `end`. `feats`, `mmu`, `map` and `trap` are not ported, and `disp` is draw-demo ([COMPONENTS-46](#components-46-the-shell-does-not-draw)). It lives in `userspace/shell/`. The sections below are the maintainer's decisions of 2026-10-13 unless dated otherwise.

#### COMPONENTS-28: component loading

Kickstart loads the `component` entries of its image (today only test builders load them), with their imports. An entry can ask for extra Threads, since draw-demo needs one for its lava lamp.

#### COMPONENTS-29: console wiring

The shell reaches its console through its `console_v1` import (COMPONENTS-53), which Kickstart links like any other: the image list binds it to the PL011's front through the `console` role (COMPONENTS-54, COMPONENTS-56). Kickstart attaches no serial channel of its own.

#### COMPONENTS-30: the framebuffer window

Kickstart gives the component that owns the display (the compositor) the page tables and table entries it needs to map the framebuffer's Frames when it wires the component up. A 1024 by 768 display fits in about two 2 MiB Frames.

A component that imports `fb_v1` receives, in `DriverInit::map_window`, its second-level `PageTable` and nine uninstalled last-level `PageTable`s, and the 18 MiB span at `FB_WINDOW_VA` (`FB_WINDOW_SPANS`) to map in. It lends a table of its own to `fb_v1.frames`, copies each Frame out of it (with `GRANT`, to learn its extent) and maps it at `FB_WINDOW_VA` plus the Frame's physical offset from the 2 MiB boundary below the framebuffer, so every Frame is aligned for its size: a 2 MiB Frame is a block in the second-level table, and a last-level table is installed (`PageTable.Map`) only for a span holding 4 KiB Frames. The mapping is write-combining (`libframebuffer`, used by the compositor).

#### COMPONENTS-31: fonts as resources

The boot image carries a `resource` entry, a new kind of image content that Kickstart wires up; a component names the resources it maps in the `resources` list of its manifest entry. Kickstart maps each read-only at `libimage::RESOURCE_BASE` (page-aligned, one after another) and reports `(base, len)` in `DriverInit::resources` in that order. (The maintainer expected a component to name the font in `uses`; the manifest list is the current form, pending that decision: N-COMPONENTS-3.)

#### COMPONENTS-32: the surface window

A component that imports `compositor_v1` receives, in `DriverInit::map_window`, its second-level `PageTable` (the last-level tables are zero) and `SURFACE_SLOTS` ranges of `SURFACE_SPANS` 2 MiB spans from `SURFACE_WINDOW_VA`, `SURFACE_SLOT_BYTES` apart, to map the Frames of its windows' surfaces in. The compositor carves a surface's 2 MiB Frames from its own Untyped, maps them in the same range of its own `AddressSpace`, and installs a copy of each (`READ | WRITE | GRANT`) into the table the client lends to `compositor_v1.create_window`; a surface is its bytes rounded up to a multiple of 2 MiB (2026-10-19, UI-COMPOSITOR-2). A surface's Frames are never taken back, since the client may still hold them.

#### COMPONENTS-33: the LED

`mailbox_v1` gets a typed `set_led(boolean on)`; the difference between the Raspberry Pi 3 and 4 is hidden behind it.

#### COMPONENTS-34: colors

Ported from the kernel-era display code; a more flexible type may follow.

#### COMPONENTS-35: write-combining mappings for device Frames

Provided by the [MEMORY-4](memory-design.md#memory-4-frame-memory-attributes): `fb` carves the framebuffer Frames with a `WriteCombining` ceiling.

#### COMPONENTS-46: the shell does not draw

2026-12-23. The shell has no `draw` command and maps no font. Its window, the static scene with the lava lamp on an extra Thread, is draw-demo (`userspace/tests/compositor/draw-demo`), a test program that compositor-test and wood-test bundle as the window to move the cursor over. So the shell builds on no crate of `metta-gui`, and of the compositor it imports only `compositor_v1.display_layout`, for its `layout` commands.

#### COMPONENTS-53: the shell's console is `console_v1`, a `via binding` import

2026-12-25. The shell reads its input as input events and writes its output as text, through one import: `uses console_v1 via binding`.

- **Two channels,** queues of one channel block (COMPONENTS-55). `console_v1`'s input channel, in receive mode, carries input-event records ([`libs/input-event`](input-design.md#event-record)): `Text` for typed text and `Key` for every control key ([INPUT-10](input-design.md#input-10-text-carries-only-text)), each frame closed by `Sync`. Its output channel, in transmit mode, carries UTF-8 text with CR, LF and BS, and ANSI cursor and erase sequences once they are implemented. The shell owns the buffers of both, as every channel client does.
- **`via binding`** is a new import form. The import stays unbound when the program loads, and whoever starts the instance binds it: for an instance the image list starts, the program's entry has a `binding` (COMPONENTS-56); a component that starts an instance at run time binds the import to its own export. The shell's other imports resolve as before.
- **A console has its own size,** in columns and rows, apart from the size of any window showing it, with a call that reads it and a notification when it changes, so ANSI navigation stays consistent. Both come with ANSI navigation.
- **A snapshot of the keys held,** which the shell reads after `Dropped` ([INPUT-13](input-design.md#input-13-a-console-has-a-snapshot-of-the-keys-held)).

The shell has no other path to the UART (COMPONENTS-29).

#### COMPONENTS-54: the PL011's front and the terminal provide `console_v1`

2026-12-25.

- **The PL011's front** ([LOGGING-16](logging-design.md#logging-16-the-pl011-drivers-front-serializes-its-clients)) exports `console_v1` to the shells an image list binds to the UART, each of which gets every key ([LOGGING-20](logging-design.md#logging-20-the-front-multiplexes-its-console-clients)). It turns received bytes into the console's records inside the driver, with a library the driver links, so a key crosses one address space boundary on its way to the shell ([LOGGING-17](logging-design.md#logging-17-received-bytes-go-to-the-fronts-console-clients)).
- **The terminal** is a compositor client and exports `console_v1` to a shell it starts for each of its windows. It receives its focused window's `Key` records from the compositor, turns them into the console's records ([INPUT-8](input-design.md#input-8-the-console-is-an-adapter)), and draws the shell's output into its surface. It starts the shell through the component loader, which loads a new instance for each start and binds its `console_v1` import to the terminal; a program started this way runs as several instances, while programs loaded by dependency still load once (COMPONENTS-50). Closing the window stops its shell.
- **The terminal is a GUI program,** started by a launcher that is defined later ([N-COMPONENTS-11](components-decisions.md#future-work)).

#### COMPONENTS-58: `console_v1.set_loopback`

2026-12-27. `console_v1` has `set_loopback(boolean on)`: while it is on, the console's output comes back as its input, so a test checks the whole console path from a client. How a provider loops back is its own: the PL011's front sets its control register's loopback bit (`UARTCR.LBE`). Not chosen: a `loopback` setting on the driver's entry in the image list, passed in its init page; feeding the UART's input from the QEMU recipe; a test-only interface beside `console_v1`.

#### COMPONENTS-56: the image list binds a program's `via binding` imports

2026-12-26. A program's entry in the image list binds each of its `via binding` imports (COMPONENTS-53) with a `binding` child, whose children are the providers a role lists (`device …`, `component …`, `role …`):

```kdl
program "shell" {
    binary "shell"
    binding "console_v1" {
        role "console"
    }
}
```

- **The `console` role.** `roles.compdl` names the board set's console UART: `role "console" { device compatible "arm,pl011" }`. With several PL011 nodes enabled (the Raspberry Pi 4 and 5), the first in device tree order, as `device compatible` finds today. A test image can bind another provider in the program's entry.
- **Resolved as any import.** The image build writes the binding's providers into the program's import record in place of the unbound `via binding`; Kickstart links it as any other import, with no lookup of its own.
- **Refused by the image build:** a program the list starts whose `via binding` import has no `binding`, a `binding` for an interface the program does not import, and a `binding` for an import that is not `via binding`. A driver's entry has no `binding`, so a driver with a `via binding` import is refused too.
- **The only provider.** Meddle refuses `via binding` combined with other providers, as it does `every`: whoever starts the instance chooses the providers.
- **Bindings wire components.** The maintainer's intent is that bindings let an image wire components together as it chooses; which other imports a binding may bind is not decided yet.

Not chosen: an unbound `via binding` import falling back to a role named after its interface, with no entry in the program's block. A device tree link that follows `/chosen` `stdout-path` or the `serial0` alias is future work ([N-COMPONENTS-12](components-decisions.md#future-work)).

### Image manifests

#### COMPONENTS-36: component declaration lists

2026-12-01. An image's manifest is a component declaration list, `image.compdl`, in KDL: an ordered list of `driver`, `program`, `component`, `resource`, `nucleus`, `privileged` and `cpu-start` entries. A program names its binary (`program "shell" { binary "shell" }`), or a binary holds the programs that run it, which share its interfaces (`binary "every-echo" { program "echo_a"; program "echo_b" }`): the second form is for many instances of one binary. `schemas/component-list.schema.kdl`, in the KDL Schema language, says what a list may hold; `libs/image-build` checks every list against it when it builds an image, and its host tests check every list in the repository.

#### COMPONENTS-37: include directories

2026-12-01. Paths in a list are relative and never contain `..`: each is looked for in the list's own directory, then in the include directories given to the image build, in order, as with `-I` of `meddler`. `alruna` gives them (`VESPER_LIST_DIRECTORIES`): the repository root, or in a virtual check the building repo's copy and those of the repos it depends on; then the checkouts of the sources (`sources.compdl`), whose files a list names relative to the checkout (`wad/doom1.wad` in Wood's).

#### COMPONENTS-41: a type of another interface, by its qualified name

2026-12-09. An interface may use a type another interface defines by naming both: `set_level(log_v1.level level)`. The checker looks the other interface up in the include directories, as for `installs`. Both interfaces are generated into the same crate pair, as `compositor_v1` and `display_layout_v1` are, so the generated code names the type by its module (`super::log_v1::Level` in the interface crate, `<interface crate>::log_v1::Level` in the client crate) and both interfaces share one Rust type, with no new crate dependency. The other interface's type code goes into the using interface's fingerprint, as an installed interface's does, so a change to the type changes both type codes.

### The component loader

Components are loaded by `libs/component-loader`, on invocations only, and Kickstart and the test kernels add `libs/kickstart-loader` over it: it links `kernel/nucleus` to carve the boot objects from the boot Untyped's watermark, grant Frames over the retained boot image, copy writable segments through the kernel's direct map, and look up kernel identities (table address, `AddressSpaceId`, TTBR), none of which an EL0 loader can do. Both load a component from the image's archive (`libimage::archive`, [split decision 10](../split.md)): its page-aligned segments and the resources it maps, and the records of its description and image list settings, read in place. The sections below are the maintainer's decisions of 2026-12-07.

#### COMPONENTS-38: a loading crate on invocations, and Kickstart's bootstrap layer

The loader is split in two. A loading crate (`libs/component-loader`, `vesper-component-loader`) uses only invocations (Retype, `AddressSpace.Bind`, `PageTable.Map`, `Frame.Map`, `Frame.GetExtent`, CopyDerive, Move) and `libimage`; Kickstart, the test kernels and the EL0 loader share it. Its caller hands it the Frames of the read-only segments and the way to copy the writable ones: Kickstart grants Frames over the retained image and copies through the direct map, the EL0 loader takes the package's Frames from the filesystem server and copies through a window in its own `AddressSpace`. The component's `SELF_KEYTABLE` key is a CopyDerive of the table key into the table itself. The crate also wires what it loads (`wiring`: device memory, interrupts, Threads, imports, data areas, channels) and asks its caller's `Environment` for what only the caller can do: writing init pages, the device tree copy, a Frame over a page the kernel keeps. The bootstrap layer (`libs/kickstart-loader`, `vesper-kickstart-loader`: carves, retained-image Frames, direct table writes, kernel identities) stays with the nucleus.

#### COMPONENTS-39: the loading crate is in the SDK

The loading crate lives in `vesper-rig`, beside the runtime and `libimage`, since both `vesper-nucleus` (Kickstart) and `metta-system` (the EL0 loader) use it.

#### COMPONENTS-40: the component's own `AddressSpace` key by CopyDerive

A component keeps a key to its own `AddressSpace` in `SELF_ADDRESS_SPACE`: drivers map their registers and Frames and create their Invocations through it (`DriverInit::address_space`). The loader places it as it places `SELF_KEYTABLE`, by CopyDerive of its own key, which CopyDerive accepts for this ([capabilities contract](capabilities-contract.md), the CopyDerive allowlist); Move and lending through `CallWithKey` do not take it.

#### COMPONENTS-61: one loading pass per archive, in Kickstart first

2026-12-29 (split item 6c).

- **One pass, run once per archive.** Kickstart's archive and `boot.archive` load through the same code: a pass over one archive that sees the instances earlier passes loaded. It loads the archive's drivers for the enabled nodes no earlier instance serves, then the primary process and the programs its imports lead to that no loaded instance provides (split decision 24, COMPONENTS-50). It links each import to an instance of this pass or of an earlier one. Kickstart runs it on its own archive; the EL0 component loader runs it on `boot.archive`, the copy chainboot hands over (COMPONENTS-60) or else the card's. In an image without a component loader, Kickstart runs it on chainboot's copy too.
- **Which programs a pass loads.** The walk starts from the archive's primary and from every driver the pass loads, and follows their imports to the programs that export them. An archive without a primary loads every program it holds, as the test kernels' archives do.
- **Trusted components** that nothing imports, the root dispatcher today and resource and revocation managers later, load because a `tcb {}` specification lists them as required (COMPONENTS-62).
- **The loader's authority.** Kickstart hands the EL0 component loader everything it does not use itself: the rest of its Untyped memory, the device Untypeds, IRQControl, an ASID pool, the root Scheduler, and keys to the AddressSpaces of the components it started, so that the loader can create Invocations into them. The card is trusted (COMPONENTS-52).
- **QEMU tests of the image read a card.** The QEMU tests of Vesper's image give QEMU the card image makesd builds, and the loader reads `/boot.archive` from it as on the boards. Test kernels need no `boot.archive`: they load everything from Kickstart's archive.

Implementation choices.

- The loader (`userspace/component-loader`) is the program filling the `component_loader` role, which the `tcb` of Kickstart's list requires. Kickstart hands it what it holds after its own pass, and `wiring::load` runs in it over the instances of the handed records (COMPONENTS-65).
- When it cannot load `boot.archive` (no card, no file, a file that does not read, unpack or open, a `tcb` role nothing fills), it panics with the reason, and what Kickstart started keeps running.
- Two kinds of driver can only be in Kickstart's archive or beside their parent: one that `shares-kernel-page` (the mailbox), since only Kickstart makes a Frame over a page the kernel keeps, and a PCI device's, which must be in the archive of its bridge, since the bridge reads its children once. Either in the wrong archive stops the loader with the reason.
- The loader keeps the memory of the file as it read it from the card. Nothing returns it, since a component cannot give Frames back to an Untyped.

#### COMPONENTS-62: the `tcb {}` specification names roles

2026-12-29.

- **Each image's list holds it**, beside `primary`: `tcb { role "root_dispatcher" }`. A list and the lists it includes hold at most one.
- **Its entries are roles**, bound as any role is (COMPONENTS-45): `role "root_dispatcher" { component "dispatcher" }`. A pass loads, for each `tcb` role of its archive or an earlier one that no loaded instance fills, the first of the role's programs the archive holds, and follows its imports as it does the primary's. Kickstart binds the instance filling `root_dispatcher` as the root Scheduler's dispatcher; the role replaces the `dispatcher #true` setting.
- **A role no instance fills fails the boot** once the last pass has run, naming the role.

Implementation choice. A `tcb` role binds only `component` providers, and a `tcb` role the list does not bind fails the build. The component loader checks after its pass, for the roles of both archives; in an image without one, Kickstart checks after its own.

#### COMPONENTS-63: a Thread that starts after boot joins the root dispatcher by a call

2026-12-30 (split item 6e). The EL0 component loader copies the Thread's key and its Time's key (CopyDerive) into spare slots of the root dispatcher's table, then calls a function the dispatcher exports, naming the slots, the Thread's priority and its cores. The record tables Kickstart shares with the dispatcher have room for every Thread it can manage (`MAX_DISPATCHED_THREADS`), not only for those that start at boot.

#### COMPONENTS-64: a client that loads after boot is appended to its exporter's init page

2026-12-30 (split item 6e). The EL0 component loader maps the exporter's init page, writes the new client's `ExportedArea` record after the last one, then raises `area_count` with release ordering, and advances an EventCount the exporter watches. An exporter that only looks a client up when it calls (`DriverInit::area_for_badge`) needs no change; one that goes through its clients' channels looks again when the EventCount moves. No exporter has a function for it.

#### COMPONENTS-65: Kickstart hands the component loader a record per instance

2026-12-30 (split item 6c). In pages it hands the EL0 component loader, Kickstart writes one record per instance it loaded: the component's index in Kickstart's archive, its node's path, and the slots of the keys to it that the loader received (its AddressSpace, table, init-page Frames and EventCount) with the handle of its export stack pool. The loader rebuilds the plan of what is loaded from the records, and links `boot.archive`'s imports to those instances.

Implementation choices (`libcomponent_loader::handoff`). The same pages hold the loader's other keys (Untyped, IRQControl, ASID pool, each core's Time and Scheduler, its own second-level table), the device and video Untypeds left, the page ranges the kernel keeps and the interrupt controllers' phandles. Kickstart maps the loader only the pages with its archive's records (`Archive::record_pages`), without the segments: the loader's own code is among those, and an AddressSpace maps a page only once.

### The filesystem server

The read-only filesystem server of [split step 6a](../split.md#step-6-boot-set-and-system-volume) reads the card's FAT32 partition first ([split decision 21](../split.md#decisions)).

#### COMPONENTS-47: our own MBR and FAT readers

2026-12-24. The server reads the card with crates of our own, both no_std and without an allocator. `libs/mbr` holds the master boot record's layout: it reads a disk's first sector into its partitions (type, bootable flag, first sector, length), and writes one. Reading fails only on a sector without the MBR signature: an inconsistent entry (a status byte neither bootable nor 0, no sectors, a start at the boot sector) is skipped as `Inconsistent`, and the partitions beside it still read; makesd's writer moves into it. `libs/fat` reads a FAT32 volume given only where it lies, and does not know how it was found. The server picks the first FAT32 partition (type `0x0b` or `0x0c`) from `libs/mbr` and hands its location to `libs/fat`. Host tests read volumes that the `fatfs` crate writes, as makesd does.

#### COMPONENTS-48: `fs_v1`, a request queue

2026-12-24. Clients reach files through `fs_v1`, a `local` interface with an io-channel (COMPONENTS-13), on which requests travel as a queue, as `block_v1`'s do (`libs/block-channel`): find a path, read a file from an offset, list a directory from an index. A file is named by where its directory entry lies on the volume: the server keeps no table of open files, and nothing is closed. Names match without regard to ASCII case, as FAT's do.

#### COMPONENTS-49: the shell reads the card

2026-12-24. The shell gets `ls` and `cat`, through `fs_v1`. The platform list carries `sdhost-bcm2835` beside `sdhci`, so a Raspberry Pi 3, whose card is on SDHOST, reaches it too; the device tree decides which of them starts.

### The boot archives

The system boots from two files ([split decision 25](../split.md#decisions)): `kernel8.img`, Kickstart with its archive linked in (the nucleus, the privileged components, and what brings the card up), and `boot.archive` in the root of the card (the main process and the other components). Each archive names the process it starts first and loads what that process depends on ([split decision 24](../split.md#decisions)). Under chainboot the host chooses whether `boot.archive` is sent over the serial line or the card's copy is used. The decided parts follow the proposal and its diagrams.

**Proposal, not decided.** How the archives are packaged:

- **One format for both.** Both are archives of `build/metadata/src/archive.rs` (`VARC`), as Kickstart reads today: a prefix (COMPONENTS-59), a header, tables of fixed-size records, one string area, then the pages, each segment and resource starting on a page and padded to whole pages. Offsets are from the start of the file, so the file is read where it lies. The records of a component are those of today: its name and kind, its segments, relocations, imports with their providers, the interfaces it exports, its exports, the resources it maps, its further Threads, its `compatible` strings and node paths, and the image list's settings (memory, budget, cores, `serial`, `layout`, `device-tree` and the like).
- **The header names the primary process.** The header gains the index of the component to start first. Decided 2026-12-28: the format version stays 1, because the format is a prototype and changes in place.
- **The dependencies are the imports.** A component's imports already name, for each function it calls, how its exporter is found: an image list component (`via component`), a device tree chain ending at a driver's `compatible` string (`via device`, and `via role` once assembly has put the role's providers in its place), or every exporter (`via every`). Its resources are dependencies too. No other dependency list is kept.
- **The index is the components table.** A dependency is looked up by what it names: a component by name, a driver by the `compatible` strings and node paths it serves, an `every` import by the interfaces each component exports. Nothing else is stored for lookup.
- **Loading by dependency.** First the archive's drivers load, one instance per enabled node each serves (COMPONENTS-50). Then the loader starts the primary process, and for each of its imports takes the first provider that a loaded instance already resolves; otherwise it loads the program the provider names from the archive and goes on with that program's imports. It loads each program once (a program a component starts at run time gets an instance per start, COMPONENTS-54); an import no loaded instance and no program of the archive resolves stays unlinked, as today.
- **Kickstart's archive** stays linked into `kernel8.img` (Kickstart's `image` feature). It holds the nucleus, the interrupt controllers, the CPU start methods, the root dispatcher, `uart-pl011` and the log server (COMPONENTS-51), and the components that bring the card up: the SD controllers' drivers and what they import (the mailbox, gpio), the filesystem server, and the EL0 component loader, its primary process. Kickstart lays out the nucleus and the privileged components as today, loads the drivers, then the component loader and what it depends on.
- **`boot.archive`** holds every other component and resource of the image. The component loader finds `/boot.archive` through `fs_v1`, reads it whole into memory of its own and unpacks it (COMPONENTS-59), then loads the components it needs from the unpacked archive. Imports it resolves to components Kickstart loaded link to the running instances.
- **Building.** An image has two lists: Kickstart's (its boot set, `kernel/kickstart/boot.compdl`, and the components that bring the card up, `images/kickstart.compdl`), which its build links in, and `boot.archive`'s (`images/vesper.compdl`). Decided 2026-12-28: a list names its primary process with one top-level `primary "<entry name>"` node. A second `primary` in a list and the lists it includes, or a name that is not an entry of the list, fails the build. Implementation choice: alruna is handed `boot.archive`'s list, which names Kickstart's with one top-level `kickstart "<list>"` node; an entry in both fails the build, and a list without the node is Kickstart's own and `boot.archive`'s at once. Decided 2026-12-28: alruna builds `boot.archive`, and Kickstart's build takes no part in it. `alruna build-image` writes `boot.archive` beside the kernel binary with image-build's `boot-archive`, and checks the imports of its components against both lists. makesd puts `boot.archive` in the boot partition's root.
- **Chainboot's archive** (COMPONENTS-60): Kickstart hands the unpacked archive to the component loader, which then does not read the card's.
- **Test kernels** keep linking their archive in (`libkicktest`) until they move onto platform images ([split item 7a](../split.md#steps-7-and-8-the-split)).

**`kernel8.img`**, as proposed:

```mermaid
flowchart TD
    subgraph K["kernel8.img"]
        kickstart["Kickstart"]
        nucleus["nucleus"]
        irq36["irqchip-bcm2836"]
        gic["irqchip-gicv2"]
        spin["cpu-start-spin-table"]
        psci["cpu-start-psci"]
        dispatcher["root-dispatcher"]
        subgraph UART["uart-pl011 driver"]
            pl011["PL011 serial side"]
            front["uart_front facade"]
        end
        logserver["log-server"]
        mailbox["mailbox"]
        gpio["gpio-bcm2835"]
        sdhost["sdhost-bcm2835<br/>(Pi 3)"]
        sdhci["sdhci<br/>(Pi 4 EMMC2, Pi 5, QEMU Arasan)"]
        fatfs["fat-fs"]
        loader["component-loader<br/>(primary)"]
    end
    card[("SD card:<br/>boot.archive")]

    kickstart -. "lays out" .-> nucleus
    kickstart -. "lays out, by compatible" .-> irq36 & gic
    kickstart -. "lays out, by enable-method" .-> spin & psci
    kickstart -. "binds last" .-> dispatcher
    kickstart -. "early console, until EL1" .-> pl011

    front --- pl011
    logserver -- "uart_front" --> front

    sdhost -- "mailbox_v1 get_clock_rate" --> mailbox
    sdhost -- "gpio_v1 route_pins" --> gpio
    sdhci -- "mailbox_v1 get_clock_rate<br/>(role firmware)" --> mailbox
    fatfs -- "block_v1 (role sd_card:<br/>SDHOST first)" --> sdhost
    fatfs -. "block_v1 (role sd_card:<br/>else)" .-> sdhci
    loader -- "fs_v1" --> fatfs
    loader -. "reads /boot.archive" .-> card

    mailbox & sdhost & sdhci & fatfs & loader -- "log_v1" --> logserver
```

**`boot.archive`**, as proposed:

```mermaid
flowchart TD
    subgraph B["boot.archive"]
        shell["shell<br/>(primary)"]
        compositor["compositor"]
        power["power"]
        fb["fb"]
        panel["panel-ili9341"]
        spi["spi-bcm2835"]
        cprman["cprman-bcm2835"]
        dma["dma-bcm2835"]
        dwc2["usb-hcd-dwc2<br/>(Pi 3)"]
        pcie["pcie-brcmstb<br/>(Pi 4, 5)"]
        xhci["usb-hcd-xhci<br/>(Pi 4 VL805)"]
        usbcore["usb-core"]
        usbhid["usb-hid"]
    end
    subgraph K["kernel8.img (already running)"]
        front["uart-pl011: uart_front"]
        logserver["log-server"]
        mailbox["mailbox"]
        gpio["gpio-bcm2835"]
        fatfs["fat-fs"]
    end

    shell -- "uart_front" --> front
    logserver -- "uart_front" --> front
    shell -- "mailbox_v1 set_led (role firmware)" --> mailbox
    shell -- "power_v1 reset (role power)" --> power
    shell -- "compositor_v1 display_layout" --> compositor
    shell -- "fs_v1 submitted" --> fatfs

    compositor -- "display_v1 (every, max 2)" --> fb
    compositor -- "display_v1 (every, max 2)" --> panel
    compositor -- "input_v1 (role input)" --> usbhid

    power -- "mailbox_v1 set_power_state" --> mailbox
    fb -- "mailbox_v1 property" --> mailbox
    panel -- "spi_v1 write (parent node)" --> spi
    panel -- "gpio_v1 (dc-gpios)" --> gpio
    spi -- "gpio_v1" --> gpio
    spi -- "mailbox_v1 get_max_clock_rate" --> mailbox
    dwc2 -- "mailbox_v1 set_power_state<br/>(role firmware)" --> mailbox
    xhci -- "pci_v1 address, claim<br/>(role pci_host)" --> pcie
    xhci -- "mailbox_v1 property" --> mailbox
    usbcore -- "usb_hcd_v1 (role usb_host:<br/>DWC2 first)" --> dwc2
    usbcore -. "usb_hcd_v1 (role usb_host:<br/>else)" .-> xhci
    usbhid -- "usb_v1 claim_interface, …" --> usbcore
    usbhid -- "usb_hcd_v1 (role usb_host)" --> dwc2
    usbhid -. "usb_hcd_v1 (role usb_host)" .-> xhci

    compositor & fb & panel & spi & cprman & dma & dwc2 & pcie & xhci & usbcore & usbhid -- "log_v1" --> logserver
```

#### COMPONENTS-50: drivers load by their nodes, programs by dependency

2026-12-24. Every driver whose device tree node is enabled loads, as today, from whichever archive holds it: Kickstart loads those of its own archive, and the component loader those of `boot.archive`. Programs load by dependency, starting from each archive's primary process ([split decision 24](../split.md#decisions)).

#### COMPONENTS-51: the log server is in Kickstart's archive

2026-12-25. Kickstart's archive carries `uart-pl011` and the log server, the system's first logging component, which takes the UART through the driver's front once early boot is done ([LOGGING-16](logging-design.md#logging-16-the-pl011-drivers-front-serializes-its-clients)). The component loader and the other components of both archives log through `log_v1`, so what goes wrong before `boot.archive` loads (no card, no `boot.archive`, an archive that does not read) is said on the UART. The shell in `boot.archive` is a client of the front too.

#### COMPONENTS-52: `boot.archive`'s grants are trusted for now

2026-12-24. The component loader honours the image list settings `boot.archive`'s records carry (`serial`, `layout`, `pci-host`, `video-memory` and the like), as Kickstart honours its linked-in list: the card is trusted. A policy of who may grant what comes with packages on the volume.

#### COMPONENTS-59: `boot.archive` is LZ4-compressed and unpacked whole

2026-12-28. An archive starts with a prefix that is never compressed: the magic, the version, a `u32` with the payload's length in its low 31 bits and the compressed flag in its top bit, and the seahash of the uncompressed payload. The payload is everything after it, from the primary index on. With the flag set it is stored as one raw LZ4 block, which fills the rest of the file (`build/metadata/src/archive.rs`, `compressed` and `unpack`).

- **Unpacking.** Whoever holds the file in memory unpacks it whole. It copies the prefix without the flag, decompresses the payload right after it, into page-aligned memory after the loaded file, and checks the seahash. The result reads as any archive does, and its offsets are those of the uncompressed file. Kickstart unpacks an archive chainboot hands it this way and returns the memory of the compressed file as free Untypeds. The component loader reads the card's file whole and unpacks it the same way.
- **The decoder** is `libs/lz4dec`, written for this: about 100 lines, no `unsafe`, no allocation and no panic path. It is about 540 bytes of code at Kickstart's opt-level, against 1.7 to 4.1 KB for lz4_flex 1.0.1, zenlz4 0.1.0 and lz4rip 0.12.23, and about 1.4 times slower than they are. Its tests compare it with the reference liblz4.
- **The encoder.** image-build compresses with LZ4HC at level 12 from `rust-lz4-flex`, a fork of lz4_flex that carries LZ4HC until lz4_flex releases it. On the image's archive its output is the size of the reference liblz4's at the same level, 38.5% of the archive, so no external `lz4` tool is needed. `boot-archive` unpacks what it wrote before writing the file.

#### COMPONENTS-60: chainboot sends `boot.archive` after the kernel

2026-12-29. Under chainboot the host chooses whether it sends `boot.archive` (`libs/chainboot-protocol`, "The load" and "The handoff").

- **The host's choice.** After the kernel's `OK` the host sends the archive's size as a `u64`, `0` when it sends none, and Kickstart then uses the card's. A size other than `0` is followed by the archive's bytes and their seahash checksum, as for the kernel; chainboot answers each step `OK` or `ERR …`. `chainofcommand --archive <file>` sends one: `just boot` and `just boot-qemu` send the built archive, and the test kernels' boot recipes send none.
- **Where it goes.** Chainboot receives it page-aligned after its own stack, above the kernel's 32 MiB load window, because Kickstart's BSS, stack and boot allocator follow the kernel file. It answers `ERR …` for a size that is not free RAM there, as the device tree says (`DeviceTree::check_free_ram`), or that would cover the device tree blob.
- **The handoff.** Chainboot leaves the archive's start in `x3` and its length as received in `x4`, both zero without one, beside the magic in `x1` and the rate in `x2`.
- **Kickstart** reads the archive's prefix before anything allocates, and starts its boot allocator after where the archive unpacks to (COMPONENTS-59). Once the device tree says both ranges are free RAM it unpacks the archive, opens it, and logs its size, its component count and its primary. It fails the boot, with the reason, when a range is not free RAM or the archive does not unpack or open. It records the unpacked archive as used memory and hands it to the component loader, mapped read-only, with Frames over its pages as over its own image's (COMPONENTS-61); the received file stays free memory for the Untypeds.
