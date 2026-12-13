// Host builds only check the interface implementation; the component itself
// runs on Vesper.
#![cfg_attr(target_os = "vesper", no_std, no_main)]

//! The gpio component: the one owner of the BCM2835 or BCM2711 GPIO block,
//! behind `gpio_v1` (see `interfaces/gpio_v1.if`).
//!
//! Kickstart loads it for the `brcm,bcm2835-gpio` or `brcm,bcm2711-gpio`
//! node; the matched string tells the pin count and how pulls are set
//! ([`gpio_bcm2835::Chip`]). It is the one component that reads the
//! controller's pin groups (COMPONENTS-44): at start it reads the device tree
//! (`device-tree #true`) and records, for every enabled node that uses this
//! controller, the pins the node owns (its pin groups, its `*-gpios`
//! specifiers, its backlight's) and its default pin state (`pinctrl-0`). A
//! driver whose device needs its pins routed imports `gpio_v1` and calls
//! `route_pins` when it starts.
//!
//! A client drives the pins it owns only: its key's badge is its node
//! (`libdevice_driver::NodeBadge`), and every function refuses a pin the node
//! does not name. Calls from different clients take turns, since switching one
//! pin rewrites the register it shares with nine others, and a pull change
//! takes the block's one pull control register through several steps.

use gpio::gpio_v1::{Exception, GpioV1, PinFunction, PinPull};

/// The block.
struct Gpio;

/// `pin` if `chip()`'s block has it and the key with `badge` owns it.
fn owned(badge: u64, pin: u32) -> Result<u32, Exception> {
    gpio_bcm2835::place(chip(), pin).ok_or(Exception::InvalidPin { pin })?;
    if owns(badge, pin) {
        Ok(pin)
    } else {
        Err(Exception::NotOwned { pin })
    }
}

impl GpioV1 for Gpio {
    #[cfg(target_os = "vesper")]
    fn enter(_badge: u64) {
        component::record_return_key();
        component::wait_ready();
    }

    fn route_pins(badge: u64) -> u32 {
        route_pins(badge)
    }

    fn set_function(badge: u64, pin: u32, function: PinFunction) -> Result<(), Exception> {
        let pin = owned(badge, pin)?;
        let (register, slot) =
            gpio_bcm2835::place(chip(), pin).ok_or(Exception::InvalidPin { pin })?;
        set_function(register, slot, function);
        Ok(())
    }

    fn set_pull(badge: u64, pin: u32, pull: PinPull) -> Result<(), Exception> {
        set_pull(owned(badge, pin)?, pull);
        Ok(())
    }

    fn set_level(badge: u64, pin: u32, high: bool) -> Result<(), Exception> {
        set_level(owned(badge, pin)?, high);
        Ok(())
    }
}

gpio::gpio_v1_export!(Gpio);

#[cfg(target_os = "vesper")]
use component::{chip, owns, route_pins, set_function, set_level, set_pull};

#[cfg(not(target_os = "vesper"))]
const fn chip() -> gpio_bcm2835::Chip {
    gpio_bcm2835::Chip::Bcm2835
}

#[cfg(not(target_os = "vesper"))]
const fn owns(_badge: u64, _pin: u32) -> bool {
    true
}

#[cfg(not(target_os = "vesper"))]
const fn route_pins(_badge: u64) -> u32 {
    0
}

#[cfg(not(target_os = "vesper"))]
fn set_function(_register: usize, _slot: usize, _function: PinFunction) {}

#[cfg(not(target_os = "vesper"))]
fn set_pull(_pin: u32, _pull: PinPull) {}

#[cfg(not(target_os = "vesper"))]
fn set_level(_pin: u32, _high: bool) {}

#[cfg(target_os = "vesper")]
mod component {
    use {
        super::{PinFunction, PinPull},
        core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
        gpio_bcm2835::{Chip, MmioRegisterBlock, RegisterBlock, apply_pull, select},
        libdevice_driver::{
            DriverInit, INIT_VA, NodeBadge, Turnstile, device_address, driver_compatible,
            driver_init, map_device_pages,
        },
        libdevicetree::{FlatTree, Tree, brcm_pins, cell, gpio_pins, strings},
        libobject::{
            EventCountKey, KeyTableKey, NotificationKey, ObjectType, RawKey, Rights, UntypedKey,
            export::init_return_key, thread::ThreadReturnKey,
        },
    };

    libuser::entry!(main);

    driver_compatible!("brcm,bcm2835-gpio", "brcm,bcm2711-gpio");

    /// The block the node is, from the compatible string it matched.
    pub fn chip() -> Chip {
        Chip::from_compatible_index(init().compatible_index)
            .expect("gpio: one of the driver's compatible strings")
    }

    /// Most nodes that use the controller the component records.
    const MAX_NODES: usize = 64;

    /// The nodes that use the controller, recorded at start: their offsets
    /// in the device tree, the pins each owns and the pins of each one's
    /// default pin state, as masks (bit `n` is pin `n`), and how many there
    /// are. Written once before the component is ready, read only afterwards
    /// (every call waits for readiness first, [`wait_ready`]).
    static NODE_OFFSETS: [AtomicU32; MAX_NODES] = [const { AtomicU32::new(0) }; MAX_NODES];
    static NODE_OWNED: [AtomicU64; MAX_NODES] = [const { AtomicU64::new(0) }; MAX_NODES];
    static NODE_DEFAULT: [AtomicU64; MAX_NODES] = [const { AtomicU64::new(0) }; MAX_NODES];
    static NODE_COUNT: AtomicUsize = AtomicUsize::new(0);

    /// Each pin's default function select code (bits 7:0) and pull code plus
    /// one (bits 15:8, zero: the group sets no pull), from the first enabled
    /// node whose default pin state names it.
    static DEFAULTS: [AtomicU32; 64] = [const { AtomicU32::new(0) }; 64];

    /// Wait until `main` has recorded the nodes: a client's call can come
    /// before the component's own Thread finished setting up, and every
    /// function reads the nodes.
    pub fn wait_ready() {
        EventCountKey::from_key(RawKey::from_wire(init().event_count))
            .await_ge(1, EventCountKey::WAIT_INFINITE)
            .unwrap_or_else(|error| panic!("gpio: ready wait failed: {:?}", error.code()));
    }

    /// The recorded node of the client with `badge`, by its position.
    fn node_of(badge: u64) -> Option<usize> {
        let offset = NodeBadge::offset(badge)?;
        NODE_OFFSETS[..NODE_COUNT.load(Ordering::Acquire)]
            .iter()
            .position(|recorded| recorded.load(Ordering::Relaxed) == offset)
    }

    /// Whether the key with `badge` owns `pin`: its node names the pin. A
    /// key without a node, or whose node uses no pin, owns nothing.
    pub fn owns(badge: u64, pin: u32) -> bool {
        node_of(badge).is_some_and(|node| {
            pin < 64 && NODE_OWNED[node].load(Ordering::Relaxed) & (1 << pin) != 0
        })
    }

    /// `gpio_v1.route_pins`: give each pin of the caller's default pin state
    /// its pull, if its group sets one, then its function.
    pub fn route_pins(badge: u64) -> u32 {
        let Some(node) = node_of(badge) else {
            return 0;
        };
        let pins = NODE_DEFAULT[node].load(Ordering::Relaxed);
        let mut count = 0;
        for pin in (0..64).filter(|pin| pins & (1 << pin) != 0) {
            let setting = DEFAULTS[pin as usize].load(Ordering::Relaxed);
            let (Some(function), Some((register, slot))) = (
                PinFunction::from_select_code(setting & 0xff),
                gpio_bcm2835::place(chip(), pin),
            ) else {
                continue;
            };
            // The pull settles before the pin connects to its function.
            if let Some(pull) = (setting >> 8).checked_sub(1).and_then(PinPull::from_code) {
                set_pull(pin, pull);
            }
            set_function(register, slot, function);
            count += 1;
        }
        count
    }

    /// Record the nodes that use the controller from the device tree copy
    /// (COMPONENTS-44); the copy is unmapped afterwards.
    fn record_nodes(init: &DriverInit) {
        let _recorded = init.read_device_tree(|blob| {
            let tree = FlatTree::new(blob).ok()?;
            let own = tree.node(init.node_path()?)?;
            let controller = cell(own.property("phandle")?, 0)?;
            let mut count = 0;
            let mut defaulted = 0_u64;
            for node in tree.nodes() {
                let enabled = node
                    .property("status")
                    .and_then(|value| strings(value).next())
                    .is_none_or(|status| status == "okay" || status == "ok");
                let owned = gpio_pins(tree, &node, controller);
                if !enabled || owned == 0 || count == MAX_NODES {
                    continue;
                }
                let mut default = 0_u64;
                for pin in brcm_pins(tree, &node).filter(|pin| pin.pin < 64) {
                    default |= 1 << pin.pin;
                    if defaulted & (1 << pin.pin) == 0 {
                        defaulted |= 1 << pin.pin;
                        let pull = pin.pull.map_or(0, |code| code + 1);
                        DEFAULTS[pin.pin as usize]
                            .store(pin.function & 0xff | pull << 8, Ordering::Relaxed);
                    }
                }
                NODE_OFFSETS[count].store(tree.offset(&node)?, Ordering::Relaxed);
                NODE_OWNED[count].store(owned, Ordering::Relaxed);
                NODE_DEFAULT[count].store(default, Ordering::Relaxed);
                count += 1;
            }
            NODE_COUNT.store(count, Ordering::Release);
            Some(())
        });
    }

    /// Where the block's registers are mapped (zero until set up).
    static REGISTERS_VA: AtomicU64 = AtomicU64::new(0);

    /// Admits one caller at a time to the registers.
    static TURNSTILE: Turnstile = Turnstile::new();

    /// The wait between the steps of a pull change: the manual asks for 150
    /// cycles, and Linux waits 1 µs.
    const PULL_STEP_NS: u64 = 1_000;

    fn init() -> &'static libdevice_driver::DriverInit {
        // SAFETY: Kickstart maps every driver's init record at `INIT_VA`; it
        // is read in this component's own `AddressSpace` only.
        unsafe { driver_init(INIT_VA) }
    }

    /// Record this component's `Thread.Return` key for its exports.
    pub fn record_return_key() {
        init_return_key(&ThreadReturnKey::from_key(RawKey::from_wire(
            init().return_key,
        )));
    }

    /// The block's registers.
    ///
    /// # Safety
    ///
    /// The caller holds a turn of [`TURNSTILE`], so no other caller touches
    /// them.
    unsafe fn registers() -> MmioRegisterBlock<'static> {
        // SAFETY: `main` mapped the registers for good before the first call.
        unsafe {
            RegisterBlock::new_mmio(REGISTERS_VA.load(Ordering::Acquire) as *mut RegisterBlock)
        }
    }

    /// Give `pin` (a pin of the block) the pull `pull`.
    pub fn set_pull(pin: u32, pull: PinPull) {
        let _turn = TURNSTILE.enter(init());
        // SAFETY: this caller holds the turn.
        let mut registers = unsafe { registers() };
        apply_pull(&mut registers, chip(), pin, pull, |_| {
            let until = libuser::clock::now_ns() + PULL_STEP_NS;
            while libuser::clock::now_ns() < until {
                core::hint::spin_loop();
            }
        })
        .expect("gpio: a pin of the block");
    }

    /// Drive `pin` (a pin of the block) high or low. One write to `GPSETn` or
    /// `GPCLRn`, which touches no other pin; the turn keeps it apart from a
    /// pull change all the same.
    pub fn set_level(pin: u32, high: bool) {
        let _turn = TURNSTILE.enter(init());
        // SAFETY: this caller holds the turn.
        let mut registers = unsafe { registers() };
        gpio_bcm2835::set_level(&mut registers, chip(), pin, high)
            .expect("gpio: a pin of the block");
    }

    /// Switch the pin at `slot` of function select register `register`.
    pub fn set_function(register: usize, slot: usize, function: PinFunction) {
        let _turn = TURNSTILE.enter(init());
        // SAFETY: this caller holds the turn.
        let mut registers = unsafe { registers() };
        let current = registers
            .read_function_select(register)
            .expect("gpio: a register of the block");
        registers
            .write_function_select(register, select(current, slot, function))
            .expect("gpio: a register of the block");
    }

    /// Map the block's registers, set up the turnstile, then park: everything
    /// else happens in calls.
    fn main(init_va: u64) -> ! {
        // SAFETY: Kickstart passes the init page's address in x0.
        let init = unsafe { driver_init(init_va) };
        let slot = map_device_pages(init)
            .unwrap_or_else(|error| panic!("gpio: mapping registers failed: {:?}", error.code()));
        REGISTERS_VA.store(
            device_address(init, init.regions()[0].start).expect("gpio: registers mapped"),
            Ordering::Release,
        );
        // Before the ready advance below, which every call waits for.
        record_nodes(init);
        let table = KeyTableKey::from_key(RawKey::from_wire(init.table));
        let turns = UntypedKey::from_key(RawKey::from_wire(init.memory))
            .retype(
                ObjectType::EVENT_COUNT,
                0,
                0,
                1,
                &table,
                u32::try_from(slot).unwrap_or(u32::MAX),
                Rights::all(),
            )
            .unwrap_or_else(|error| panic!("gpio: Retype failed: {:?}", error.code()));
        TURNSTILE.open(turns);
        EventCountKey::from_key(RawKey::from_wire(init.event_count))
            .advance(1)
            .unwrap_or_else(|error| panic!("gpio: ready advance failed: {:?}", error.code()));
        let park = NotificationKey::from_key(RawKey::from_wire(init.notification));
        loop {
            let _bits = park.await_bits(NotificationKey::WAIT_INFINITE);
        }
    }
}

#[cfg(not(target_os = "vesper"))]
fn main() {}
