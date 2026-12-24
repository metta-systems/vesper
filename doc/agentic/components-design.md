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

2026-10-12. For an interface whose functions pass references (`T&`, an IoRec into a data area), Kickstart's import wiring also creates the data area for each (client instance, exporter instance) pair, mapped at the same virtual address in both. The interface declares its size.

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

2026-10-19. A `local` interface can declare `channel <pages>;` (1 to 16 data pages). Kickstart provisions one io-channel (`libio-channel`: a control page and that many data pages) for each (client, exporter) pair, right after the pair's data area and at the same address in both, and records its control page in the client's `ImportRecord::channel_base` and the exporter's `ExportedArea::channel_base` (zero: none); the page count is the interface's `CHANNEL_PAGES`. The channel is per client, not per pipe or function: what travels on it says which resource it belongs to in the packet's value word. How channels are provisioned for components in general is future work (N-COMPONENTS-4).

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

Kickstart ports the uart test builder's attachment of a client to a PL011 driver (see `libserial-channel`) and connects the shell to the PL011 for now; there is no general mechanism yet.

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

The loader is split in two. A loading crate (`libs/component-loader`, `vesper-component-loader`) uses only invocations (Retype, `AddressSpace.Bind`, `PageTable.Map`, `Frame.Map`, `Frame.GetExtent`, CopyDerive, Move) and `libimage`; Kickstart, the test kernels and the EL0 loader share it. Its caller hands it the Frames of the read-only segments and the way to copy the writable ones: Kickstart grants Frames over the retained image and copies through the direct map, the EL0 loader takes the package's Frames from the filesystem server and copies through a window in its own `AddressSpace`. The component's `SELF_KEYTABLE` key is a CopyDerive of the table key into the table itself. The bootstrap layer (`libs/kickstart-loader`, `vesper-kickstart-loader`: carves, retained-image Frames, direct table writes, kernel identities) stays with the nucleus.

#### COMPONENTS-39: the loading crate is in the SDK

The loading crate lives in `vesper-rig`, beside the runtime and `libimage`, since both `vesper-nucleus` (Kickstart) and `metta-system` (the EL0 loader) use it.

#### COMPONENTS-40: the component's own `AddressSpace` key by CopyDerive

A component keeps a key to its own `AddressSpace` in `SELF_ADDRESS_SPACE`: drivers map their registers and Frames and create their Invocations through it (`DriverInit::address_space`). The loader places it as it places `SELF_KEYTABLE`, by CopyDerive of its own key, which CopyDerive accepts for this ([capabilities contract](capabilities-contract.md), the CopyDerive allowlist); Move and lending through `CallWithKey` do not take it.

### The filesystem server

The read-only filesystem server of [split step 6a](../split.md#step-6-boot-set-and-system-volume) reads the card's FAT32 partition first ([split decision 21](../split.md#decisions)).

#### COMPONENTS-47: our own MBR and FAT readers

2026-12-24. The server reads the card with crates of our own, both no_std and without an allocator. `libs/mbr` holds the master boot record's layout: it reads a disk's first sector into its partitions (type, bootable flag, first sector, length), and writes one. Reading fails only on a sector without the MBR signature: an inconsistent entry (a status byte neither bootable nor 0, no sectors, a start at the boot sector) is skipped as `Inconsistent`, and the partitions beside it still read; makesd's writer moves into it. `libs/fat` reads a FAT32 volume given only where it lies, and does not know how it was found. The server picks the first FAT32 partition (type `0x0b` or `0x0c`) from `libs/mbr` and hands its location to `libs/fat`. Host tests read volumes that the `fatfs` crate writes, as makesd does.

#### COMPONENTS-48: `fs_v1`, a request queue

2026-12-24. Clients reach files through `fs_v1`, a `local` interface with an io-channel (COMPONENTS-13), on which requests travel as a queue, as `block_v1`'s do (`libs/block-channel`): find a path, read a file from an offset, list a directory from an index. A file is named by where its directory entry lies on the volume: the server keeps no table of open files, and nothing is closed. Names match without regard to ASCII case, as FAT's do.

#### COMPONENTS-49: the shell reads the card

2026-12-24. The shell gets `ls` and `cat`, through `fs_v1`. The platform list carries `sdhost-bcm2835` beside `sdhci`, so a Raspberry Pi 3, whose card is on SDHOST, reaches it too; the device tree decides which of them starts.
