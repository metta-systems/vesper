#![no_std]

//! Register logic of the Arm PL011 UART, and the PL011's front: the
//! `console_v1` and `serial_output_v1` clients sharing it (LOGGING-16).
//!
//! The UART runs with its FIFOs on and three interrupt sources: receive
//! (the receive FIFO reached its trigger level), receive timeout (bytes wait
//! in a FIFO below the level) and transmit (the transmit FIFO drained
//! through its level). The driver serves it from two Threads:
//!
//! - the interrupt Thread takes the pending sources
//!   ([`Pl011::take_interrupts`]), takes the received bytes
//!   ([`Pl011::receive`]), decodes them into console records
//!   (`libinput_event::console`) and gives every console client each
//!   [`Frame`] ([`ConsoleInput`], LOGGING-17, LOGGING-20);
//! - the transmit Thread takes the clients' output packets in the order it
//!   finds them ([`Arrivals`], LOGGING-18) and writes each whole to the FIFO,
//!   one burst at a time ([`Pl011::transmit`]), waiting for the transmit
//!   interrupt between bursts.
//!
//! The two touch disjoint registers once the UART is configured: the
//! interrupt Thread reads the data and status registers and clears
//! interrupts, the transmit Thread writes the data register.
//!
//! The baud rate and the UART clock stay as the boot set them (chainboot,
//! or Kickstart's early console, which negotiates the rate with the host):
//! the driver rewrites only the line control, which latches the divisors
//! already in place.
//!
//! Resources: the PL011 Technical Reference Manual (Arm DDI 0183), the
//! BCM2835/BCM2711 ARM Peripherals manuals, QEMU `hw/char/pl011.c`.

use {
    bitbybit::{bitenum, bitfield},
    console::{console_v1, serial_output_v1},
    derive_mmio::Mmio,
    libio_channel::{
        Channel, Consumer, Corrupt, Cursor, DataArea, Event as Signal, MAX_PACKET_RECS, NoEvent,
        Packet, Producer,
    },
    libmmio::assert_register_offsets,
    vesper_input_event::{
        console::{FRAME_BYTES, FRAME_RECORDS},
        record::{EVENT_SIZE, Event, Kind},
    },
};

/// Slots of a console client's input queue.
pub const INPUT_SLOTS: usize = console_v1::INPUT_SLOTS;

/// Slots of every client's output queue: `console_v1` and `serial_output_v1`
/// declare one length, so one transmit side serves both.
pub const OUTPUT_SLOTS: usize = console_v1::OUTPUT_SLOTS;

const _: () = assert!(serial_output_v1::OUTPUT_SLOTS == OUTPUT_SLOTS);

/// The `subject` of the console's records: the front has one device.
pub const CONSOLE_SUBJECT: u32 = 0;

/// Data Register: reading pops the receive FIFO, writing pushes the
/// transmit FIFO.
#[bitfield(u32, default = 0, debug)]
#[derive(PartialEq, Eq)]
pub struct Data {
    /// Received or transmitted byte
    #[bits(0..=7, rw)]
    byte: u8,
    /// Framing error
    #[bit(8, r)]
    framing_error: bool,
    /// Parity error
    #[bit(9, r)]
    parity_error: bool,
    /// Break error
    #[bit(10, r)]
    break_error: bool,
    /// Overrun error: the receive FIFO was full when a byte arrived
    #[bit(11, r)]
    overrun_error: bool,
}

/// Flag Register.
#[bitfield(u32, default = 0, debug)]
#[derive(PartialEq, Eq)]
pub struct Flags {
    /// UART busy: set while a byte, including its stop bits, is being sent
    /// from the shift register, and as soon as the transmit FIFO is not empty
    #[bit(3, r)]
    busy: bool,
    /// Receive FIFO empty
    #[bit(4, r)]
    receive_fifo_empty: bool,
    /// Transmit FIFO full
    #[bit(5, r)]
    transmit_fifo_full: bool,
    /// Receive FIFO full
    #[bit(6, r)]
    receive_fifo_full: bool,
    /// Transmit FIFO empty. With the FIFOs on, set when the transmit FIFO is
    /// empty; the shift register may still be sending.
    #[bit(7, r)]
    transmit_fifo_empty: bool,
}

/// Data bits per frame.
#[bitenum(u2, exhaustive = true)]
#[derive(Debug, PartialEq, Eq)]
pub enum WordLength {
    FiveBits = 0b00,
    SixBits = 0b01,
    SevenBits = 0b10,
    EightBits = 0b11,
}

/// Line Control Register.
#[bitfield(u32, default = 0, debug)]
#[derive(PartialEq, Eq)]
pub struct LineControl {
    /// Parity checking and generation
    #[bit(1, rw)]
    parity_enable: bool,
    /// Two stop bits
    #[bit(3, rw)]
    two_stop_bits: bool,
    /// FIFOs on; off makes them one-byte holding registers
    #[bit(4, rw)]
    fifo_enable: bool,
    /// Data bits per frame
    #[bits(5..=6, rw)]
    word_length: WordLength,
}

/// Control Register.
#[bitfield(u32, default = 0, debug)]
#[derive(PartialEq, Eq)]
pub struct Control {
    /// UART enable. Disabled in the middle of a byte, the UART finishes it
    /// before stopping.
    #[bit(0, rw)]
    uart_enable: bool,
    /// Loopback: the transmitter feeds the receiver internally and nothing
    /// goes out on the line
    #[bit(7, rw)]
    loopback_enable: bool,
    /// Transmit enable
    #[bit(8, rw)]
    transmit_enable: bool,
    /// Receive enable
    #[bit(9, rw)]
    receive_enable: bool,
}

/// FIFO fill level that raises an interrupt.
#[bitenum(u3, exhaustive = false)]
#[derive(Debug, PartialEq, Eq)]
pub enum FifoLevel {
    OneEighth = 0b000,
    OneQuarter = 0b001,
    OneHalf = 0b010,
    ThreeQuarters = 0b011,
    SevenEighths = 0b100,
}

/// Interrupt FIFO Level Select Register.
#[bitfield(u32, default = 0, debug)]
#[derive(PartialEq, Eq)]
pub struct InterruptFifoLevelSelect {
    /// Transmit interrupt trigger level
    #[bits(0..=2, rw)]
    transmit: Option<FifoLevel>,
    /// Receive interrupt trigger level
    #[bits(3..=5, rw)]
    receive: Option<FifoLevel>,
}

/// Interrupt sources, as the mask, raw status, masked status and clear
/// registers lay them out.
#[bitfield(u32, default = 0, debug)]
#[derive(PartialEq, Eq)]
pub struct InterruptSources {
    /// Receive
    #[bit(4, rw)]
    receive: bool,
    /// Transmit
    #[bit(5, rw)]
    transmit: bool,
    /// Receive timeout
    #[bit(6, rw)]
    receive_timeout: bool,
    /// Framing error
    #[bit(7, rw)]
    framing_error: bool,
    /// Parity error
    #[bit(8, rw)]
    parity_error: bool,
    /// Break error
    #[bit(9, rw)]
    break_error: bool,
    /// Overrun error
    #[bit(10, rw)]
    overrun_error: bool,
}

impl InterruptSources {
    /// Every source, the modem status ones (bits 0-3) included.
    pub const ALL: Self = Self::new_with_raw_value(0x7ff);

    /// Whether a receive source is set: received bytes wait, or a receive
    /// error happened.
    pub const fn any_receive(&self) -> bool {
        self.receive()
            || self.receive_timeout()
            || self.overrun_error()
            || self.break_error()
            || self.parity_error()
            || self.framing_error()
    }
}

/// DMA Control Register.
#[bitfield(u32, default = 0, debug)]
#[derive(PartialEq, Eq)]
pub struct DmaControl {
    /// Receive DMA
    #[bit(0, rw)]
    receive_dma_enable: bool,
    /// Transmit DMA
    #[bit(1, rw)]
    transmit_dma_enable: bool,
}

/// Peripheral Identification Register 0.
#[bitfield(u32, default = 0, debug)]
#[derive(PartialEq, Eq)]
pub struct PeripheralId0 {
    /// Part number, low byte: 0x11 on every PL011
    #[bits(0..=7, r)]
    part_number0: u8,
}

/// The PL011 register block (TRM, "Summary of registers").
#[derive(Mmio)]
#[mmio(no_owned)]
#[repr(C)]
pub struct RegisterBlock {
    #[mmio(Read, Write)]
    data: Data,
    #[mmio(Read, Write)]
    receive_status: u32,
    _reserved0: [u32; 4],
    #[mmio(PureRead)]
    flag: Flags,
    _reserved1: [u32; 2],
    integer_baud_rate: u32,
    fractional_baud_rate: u32,
    line_control: LineControl,
    control: Control,
    interrupt_fifo_level_select: InterruptFifoLevelSelect,
    interrupt_mask: InterruptSources,
    #[mmio(PureRead)]
    raw_interrupt_status: InterruptSources,
    #[mmio(PureRead)]
    masked_interrupt_status: InterruptSources,
    #[mmio(Write)]
    interrupt_clear: InterruptSources,
    dma_control: DmaControl,
    _reserved2: [u32; 997],
    #[mmio(PureRead)]
    peripheral_id0: PeripheralId0,
    _identification: [u32; 7],
}

assert_register_offsets!(RegisterBlock, 0x1000, {
    data: 0x000,
    receive_status: 0x004,
    flag: 0x018,
    integer_baud_rate: 0x024,
    fractional_baud_rate: 0x028,
    line_control: 0x02c,
    control: 0x030,
    interrupt_fifo_level_select: 0x034,
    interrupt_mask: 0x038,
    raw_interrupt_status: 0x03c,
    masked_interrupt_status: 0x040,
    interrupt_clear: 0x044,
    dma_control: 0x048,
    peripheral_id0: 0xfe0,
});

/// `PART_NUMBER0` of every PL011.
pub const PART_NUMBER0: u8 = 0x11;

/// Whether a stated AMBA peripheral ID names a PL011: `PeriphID3` to
/// `PeriphID0` as one word (a device tree's `arm,primecell-periphid`), whose
/// low byte, `PeriphID0`, is [`PART_NUMBER0`].
pub const fn id_names_pl011(peripheral_id: u32) -> bool {
    peripheral_id.to_le_bytes()[0] == PART_NUMBER0
}

/// Most bytes one [`Pl011::receive`] pass takes from the receive FIFO: a
/// device that keeps receiving cannot hold the driver in one pass.
pub const RECEIVE_BURST: usize = 32;

/// Most bytes one [`Pl011::transmit`] burst writes to the transmit FIFO:
/// half the shallowest FIFO, so in loopback the receive FIFO never
/// overflows before the receive side drains it.
pub const TRANSMIT_BURST: usize = 8;

/// How many bytes the transmit side may send in loopback (COMPONENTS-58), at
/// most [`TRANSMIT_BURST`]: none while sent bytes are still on their way back
/// (`in_flight`), else one per input buffer certain to be posted by every
/// console client. A byte sent in loopback must come back, so the driver
/// sends none whose frame a client could miss, and a client that recycles its
/// buffers slower than the driver's Threads run loses nothing.
///
/// Each byte needs at most one buffer: a receive pass makes a frame only from
/// bytes it took, at most one per [`FRAME_RECORDS`] records, and a byte makes
/// at most four records. The buffers certain to be posted are at least
/// `fewest_posted_slots / (MAX_PACKET_RECS + 1)`, the fewest slots any console
/// client's input queue holds; with no console client, `None`, every byte may
/// go.
#[must_use]
pub fn loopback_burst(in_flight: u64, fewest_posted_slots: Option<u64>) -> usize {
    if in_flight > 0 {
        return 0;
    }
    fewest_posted_slots.map_or(TRANSMIT_BURST, |slots| {
        usize::try_from(slots / (MAX_PACKET_RECS as u64 + 1))
            .map_or(TRANSMIT_BURST, |buffers| buffers.min(TRANSMIT_BURST))
    })
}

/// The interrupt sources [`Pl011::take_interrupts`] found pending.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Interrupts {
    /// Received bytes wait, or a receive error happened
    pub receive: bool,
    /// The transmit FIFO drained to its trigger level
    pub transmit: bool,
}

/// The records of one console frame, before the `Sync` that closes it: at
/// most [`FRAME_RECORDS`], so a buffer of [`FRAME_BYTES`] holds the frame.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    records: [Event; FRAME_RECORDS],
    len: usize,
}

impl Frame {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            records: [Event::sync(0, CONSOLE_SUBJECT); FRAME_RECORDS],
            len: 0,
        }
    }

    /// Add `record`; `false` if the frame is full.
    pub fn push(&mut self, record: Event) -> bool {
        let Some(slot) = self.records.get_mut(self.len) else {
            return false;
        };
        *slot = record;
        self.len += 1;
        true
    }

    #[must_use]
    pub fn records(&self) -> &[Event] {
        &self.records[..self.len]
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}

impl Default for Frame {
    fn default() -> Self {
        Self::new()
    }
}

/// One console client's input queue, the front's side: each empty buffer
/// the client posts comes back holding one frame (LOGGING-20).
pub struct ConsoleInput<'channel, Completed: Signal> {
    queue: &'channel Channel<INPUT_SLOTS>,
    requests: Consumer<'channel, INPUT_SLOTS, NoEvent>,
    completions: Producer<'channel, INPUT_SLOTS, Completed>,
    area: DataArea,
    /// A frame was lost since the last one delivered, so the next starts with
    /// `Dropped` (INPUT-12)
    missed: bool,
}

impl<'channel, Completed: Signal> ConsoleInput<'channel, Completed> {
    /// Serve the client's input `queue`, advancing `completed` after
    /// returning buffers, which must lie in `area`.
    ///
    /// # Safety
    ///
    /// `area` is mapped read/write for as long as the input is used.
    pub unsafe fn new(
        queue: &'channel Channel<INPUT_SLOTS>,
        completed: Completed,
        area: DataArea,
    ) -> Self {
        let (requests, completions) = queue.server(NoEvent, completed);
        Self {
            queue,
            requests,
            completions,
            area,
            missed: false,
        }
    }

    /// Slots the client's posted buffers take: at least `slots /
    /// (MAX_PACKET_RECS + 1)` buffers wait.
    #[must_use]
    pub fn posted_slots(&self) -> u64 {
        self.queue.submit.queued_slots()
    }

    /// Put `frame`, closed by a `Sync` at `timestamp`, in the first buffer the
    /// client posted, after a `Dropped` if it missed frames. A frame is never
    /// split: a buffer outside the data area or too short for it comes back
    /// empty and the frame is lost, as it is when no buffer waits. Whether the
    /// frame was delivered.
    pub fn deliver(&mut self, frame: &Frame, timestamp: u64) -> bool {
        let mut bytes = [0_u8; FRAME_BYTES];
        let mut length = 0;
        let dropped = Event::new(timestamp, CONSOLE_SUBJECT, Kind::Dropped, 0, 0);
        let sync = Event::sync(timestamp, CONSOLE_SUBJECT);
        let records = self.missed.then_some(dropped).into_iter();
        for record in records.chain(frame.records().iter().copied()).chain([sync]) {
            bytes[length..length + EVENT_SIZE].copy_from_slice(&record.to_bytes());
            length += EVENT_SIZE;
        }
        let delivered = match self.requests.get() {
            Ok(Some(mut packet)) => {
                let fits = self.area.holds(&packet) && packet.bytes() >= length as u64;
                let mut cursor = Cursor::START;
                if fits {
                    for &byte in &bytes[..length] {
                        let Some(address) = cursor.next_address(&packet) else {
                            break;
                        };
                        // SAFETY: `area` holds the packet and is mapped
                        // read/write (`Self::new`); the client gave the buffer
                        // to the front until it comes back.
                        unsafe {
                            (address as *mut u8).write_volatile(byte);
                        }
                    }
                }
                cursor.cut(&mut packet);
                // A client with more buffers out than the FIFO holds loses the
                // extra ones.
                let _lost = self.completions.put(&packet);
                fits
            }
            Ok(None) | Err(Corrupt) => false,
        };
        self.missed = !delivered;
        delivered
    }

    /// Tell the client about the buffers returned since the last signal.
    pub fn signal(&mut self) -> Result<(), Completed::Error> {
        self.completions.signal()
    }
}

/// One client's output queue, the front's side: `console_v1`'s or
/// `serial_output_v1`'s, which share a layout.
pub struct Output<'channel, Completed: Signal> {
    requests: Consumer<'channel, OUTPUT_SLOTS, NoEvent>,
    completions: Producer<'channel, OUTPUT_SLOTS, Completed>,
    area: DataArea,
}

impl<'channel, Completed: Signal> Output<'channel, Completed> {
    /// Serve the client's output `queue`, advancing `completed` after
    /// completing packets, which must lie in `area`.
    ///
    /// # Safety
    ///
    /// `area` is mapped readable for as long as the output is used.
    pub unsafe fn new(
        queue: &'channel Channel<OUTPUT_SLOTS>,
        completed: Completed,
        area: DataArea,
    ) -> Self {
        let (requests, completions) = queue.server(NoEvent, completed);
        Self {
            requests,
            completions,
            area,
        }
    }

    /// Whether `packet` lies in the client's data area.
    #[must_use]
    pub fn holds(&self, packet: &Packet) -> bool {
        self.area.holds(packet)
    }

    /// Give `packet` back, cut to the bytes `sent` passed, and tell the
    /// client. A client with more packets out than the FIFO holds loses the
    /// extra ones.
    pub fn complete(&mut self, mut packet: Packet, sent: Cursor) -> Result<(), Completed::Error> {
        sent.cut(&mut packet);
        let _lost = self.completions.put(&packet);
        self.completions.signal()
    }
}

/// Output packets taken from the clients' queues in the order the front
/// found them, waiting to be written (LOGGING-18): a packet that reached its
/// queue before another was found first, and is written first.
pub struct Arrivals<const CAPACITY: usize> {
    entries: [Option<(usize, Packet)>; CAPACITY],
    oldest: usize,
    len: usize,
    /// The client looked at first in the next [`Self::gather`]
    first_client: usize,
}

impl<const CAPACITY: usize> Arrivals<CAPACITY> {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: [const { None }; CAPACITY],
            oldest: 0,
            len: 0,
            first_client: 0,
        }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Take the packets the clients submitted since the last look, each
    /// client's in its order, while there is room. The client looked at first
    /// moves on each time, so packets found in one look are fair between
    /// clients. A client that garbled its queue loses what it published. A
    /// client's index is its position in `outputs`, where `None` is no client.
    pub fn gather<Completed: Signal>(&mut self, outputs: &mut [Option<Output<'_, Completed>>]) {
        let count = outputs.len();
        for offset in 0..count {
            let client = (self.first_client + offset) % count;
            let Some(output) = &mut outputs[client] else {
                continue;
            };
            while self.len < CAPACITY {
                let Ok(Some(packet)) = output.requests.get() else {
                    break;
                };
                self.entries[(self.oldest + self.len) % CAPACITY] = Some((client, packet));
                self.len += 1;
            }
        }
        if count > 0 {
            self.first_client = (self.first_client + 1) % count;
        }
    }

    /// The oldest packet waiting, with the index of its client in the slice
    /// [`Self::gather`] took it from.
    pub fn take(&mut self) -> Option<(usize, Packet)> {
        if self.len == 0 {
            return None;
        }
        let entry = self.entries[self.oldest].take();
        self.oldest = (self.oldest + 1) % CAPACITY;
        self.len -= 1;
        entry
    }
}

impl<const CAPACITY: usize> Default for Arrivals<CAPACITY> {
    fn default() -> Self {
        Self::new()
    }
}

/// One PL011.
pub struct Pl011<'registers> {
    registers: MmioRegisterBlock<'registers>,
}

impl<'registers> Pl011<'registers> {
    /// The UART whose registers are `registers`.
    pub const fn new(registers: MmioRegisterBlock<'registers>) -> Self {
        Self { registers }
    }

    /// Whether the registers identify a PL011.
    pub fn is_pl011(&self) -> bool {
        self.registers.read_peripheral_id0().part_number0() == PART_NUMBER0
    }

    /// Bring the UART up for interrupt-driven use: 8N1 with FIFOs, the
    /// receive, receive-timeout and transmit interrupts unmasked, DMA off,
    /// and the transmitter and receiver on, looped back to each other if
    /// `loopback`.
    ///
    /// The transmit interrupt rises only as the transmit FIFO drains
    /// through its trigger level, and clearing it keeps it low until the
    /// next time, so it stays unmasked: an idle transmitter raises nothing.
    pub fn configure(&mut self, loopback: bool) {
        let registers = &mut self.registers;
        // Let what the boot console left in the transmit FIFO leave before
        // the line settings change, while the UART still sends: BUSY stays
        // set as long as the FIFO holds a byte, and a UART switched off never
        // empties it.
        while registers.read_flag().busy() {
            core::hint::spin_loop();
        }
        registers.write_control(Control::ZERO);
        // Turning the FIFOs off flushes the transmit FIFO.
        registers.modify_line_control(|line| line.with_fifo_enable(false));
        registers.write_interrupt_mask(InterruptSources::ZERO);
        registers.write_interrupt_clear(InterruptSources::ALL);
        registers.write_dma_control(
            DmaControl::ZERO
                .with_transmit_dma_enable(false)
                .with_receive_dma_enable(false),
        );
        // Writing LCR_H latches the baud rate divisors in place.
        registers.write_line_control(
            LineControl::ZERO
                .with_word_length(WordLength::EightBits)
                .with_fifo_enable(true)
                .with_two_stop_bits(false)
                .with_parity_enable(false),
        );
        registers.write_interrupt_fifo_level_select(
            InterruptFifoLevelSelect::ZERO
                .with_receive(FifoLevel::OneEighth)
                .with_transmit(FifoLevel::OneEighth),
        );
        registers.write_interrupt_mask(
            InterruptSources::ZERO
                .with_receive(true)
                .with_receive_timeout(true)
                .with_transmit(true),
        );
        registers.write_control(
            Control::ZERO
                .with_uart_enable(true)
                .with_transmit_enable(true)
                .with_receive_enable(true)
                .with_loopback_enable(loopback),
        );
    }

    /// Mask every interrupt source and switch the UART off.
    pub fn quiesce(&mut self) {
        self.registers.write_interrupt_mask(InterruptSources::ZERO);
        self.registers.write_interrupt_clear(InterruptSources::ALL);
        self.registers.write_control(Control::ZERO);
    }

    /// Clear the pending interrupt sources and say which they were. Only
    /// the sources read are cleared, so one rising meanwhile stays pending.
    pub fn take_interrupts(&mut self) -> Interrupts {
        let pending = self.registers.read_masked_interrupt_status();
        self.registers.write_interrupt_clear(pending);
        Interrupts {
            receive: pending.any_receive(),
            transmit: pending.transmit(),
        }
    }

    /// Turn loopback on or off ([`Control::loopback_enable`]) as the TRM's
    /// note on reprogramming the control register says (Arm DDI 0183
    /// §3.3.8): let what the transmit FIFO holds leave, disable the UART,
    /// flush the transmit FIFO through `FEN`, reprogram the control register,
    /// enable the UART. The other settings stay.
    pub fn set_loopback(&mut self, on: bool) {
        let registers = &mut self.registers;
        // A UART switched off never empties its FIFO: wait while it sends.
        while registers.read_flag().busy() {
            core::hint::spin_loop();
        }
        let control = registers.read_control();
        registers.write_control(control.with_uart_enable(false));
        registers.modify_line_control(|line| line.with_fifo_enable(false));
        registers.modify_line_control(|line| line.with_fifo_enable(true));
        registers.write_control(control.with_loopback_enable(on).with_uart_enable(true));
    }

    /// Take up to [`RECEIVE_BURST`] bytes from the receive FIFO into `into`;
    /// how many.
    pub fn receive(&mut self, into: &mut [u8; RECEIVE_BURST]) -> usize {
        let mut count = 0;
        while count < RECEIVE_BURST && !self.registers.read_flag().receive_fifo_empty() {
            into[count] = self.registers.read_data().byte();
            count += 1;
        }
        count
    }

    /// Write the bytes `next` yields to the transmit FIFO until
    /// [`TRANSMIT_BURST`] were written, the FIFO is full, or `next` runs
    /// dry; how many were written. `next` is only asked for a byte the FIFO
    /// has room for.
    pub fn transmit(&mut self, mut next: impl FnMut() -> Option<u8>) -> usize {
        let mut written = 0;
        while written < TRANSMIT_BURST && !self.registers.read_flag().transmit_fifo_full() {
            let Some(byte) = next() else {
                break;
            };
            self.registers.write_data(Data::ZERO.with_byte(byte));
            written += 1;
        }
        written
    }
}
