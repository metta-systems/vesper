//! Host tests of the PL011 register logic against an in-memory register
//! block.
//!
//! Each test plays the hardware through a *device view*: the PL011 register
//! layout with every register readable and writable, so a test can present
//! flags and received data and observe what the driver programmed.

#[cfg(test)]
mod tests {
    use {
        core::cell::Cell,
        derive_mmio::Mmio,
        libio_channel::{Channel, Cursor, DataArea, Event as Signal, IoRec, NoEvent, Packet},
        uart_pl011::{
            Arrivals, CONSOLE_SUBJECT, ConsoleInput, Frame, INPUT_SLOTS, Interrupts, OUTPUT_SLOTS,
            Output, PART_NUMBER0, Pl011, RECEIVE_BURST, RegisterBlock, TRANSMIT_BURST,
            id_names_pl011, loopback_burst,
        },
        vesper_input_event::{
            console::{ConsoleDecoder, FRAME_BYTES, FRAME_RECORDS},
            record::{EVENT_SIZE, Event, KEY_DOWN, KEY_UP, Kind},
            usage::{code, keyboard, page},
        },
    };

    #[test]
    fn loopback_sends_one_byte_per_input_buffer_every_console_client_posted() {
        // A queued packet takes at most 1 + MAX_PACKET_RECS (8) slots, so 9
        // slots are one buffer for certain.
        assert_eq!(loopback_burst(0, Some(0)), 0);
        assert_eq!(loopback_burst(0, Some(8)), 0);
        assert_eq!(loopback_burst(0, Some(9)), 1);
        assert_eq!(loopback_burst(0, Some(30)), 3);
        // Never more than a burst.
        assert_eq!(loopback_burst(0, Some(9 * 20)), TRANSMIT_BURST);
        // Without a console client nothing needs a buffer.
        assert_eq!(loopback_burst(0, None), TRANSMIT_BURST);
        // Nothing while sent bytes are still on their way back.
        assert_eq!(loopback_burst(1, Some(9 * 20)), 0);
        assert_eq!(loopback_burst(1, None), 0);
    }

    /// The PL011 register block as the hardware sees it, with plain words so
    /// the tests check the bit positions the driver uses.
    #[derive(Mmio)]
    #[mmio(no_owned)]
    #[repr(C)]
    struct Device {
        data: u32,
        receive_status: u32,
        _reserved0: [u32; 4],
        flag: u32,
        _reserved1: [u32; 2],
        integer_baud_rate: u32,
        fractional_baud_rate: u32,
        line_control: u32,
        control: u32,
        interrupt_fifo_level_select: u32,
        interrupt_mask: u32,
        raw_interrupt_status: u32,
        masked_interrupt_status: u32,
        interrupt_clear: u32,
        dma_control: u32,
        _reserved2: [u32; 997],
        peripheral_id0: u32,
        _identification: [u32; 7],
    }

    const _: () = assert!(size_of::<Device>() == size_of::<RegisterBlock>());

    const FR_RXFE: u32 = 1 << 4;
    const FR_TXFF: u32 = 1 << 5;
    const INT_RX: u32 = 1 << 4;
    const INT_TX: u32 = 1 << 5;
    const INT_RT: u32 = 1 << 6;
    const INT_OE: u32 = 1 << 10;
    const CR_UARTEN: u32 = 1 << 0;
    const CR_LBE: u32 = 1 << 7;
    const CR_TXE: u32 = 1 << 8;
    const CR_RXE: u32 = 1 << 9;
    const LCR_H_FEN: u32 = 1 << 4;
    const LCR_H_WLEN_8: u32 = 0b11 << 5;

    /// A device view and a driver over the same zeroed, leaked block.
    fn device() -> (MmioDevice<'static>, Pl011<'static>) {
        let words = size_of::<Device>().div_ceil(size_of::<u64>());
        let memory: &'static mut [u64] = Box::leak(vec![0_u64; words].into_boxed_slice());
        let block = memory.as_mut_ptr();
        // SAFETY: zeroed, aligned memory of the block's size, leaked for
        // 'static; the tests use the two handles one at a time.
        unsafe {
            (
                Device::new_mmio(block.cast::<Device>()),
                Pl011::new(RegisterBlock::new_mmio(block.cast::<RegisterBlock>())),
            )
        }
    }

    #[test]
    fn a_pl011_identifies_itself() {
        let (mut device, uart) = device();
        assert!(!uart.is_pl011());
        device.write_peripheral_id0(u32::from(PART_NUMBER0));
        assert!(uart.is_pl011());
    }

    #[test]
    fn a_stated_peripheral_id_names_a_pl011_by_its_part_number() {
        // The Raspberry Pi 5's uart10 (`arm,primecell-periphid`): revision 3,
        // designer Arm, part 0x011.
        assert!(id_names_pl011(0x0034_1011));
        // A PL010 (part 0x010) and a PL061 GPIO (part 0x061) are not.
        assert!(!id_names_pl011(0x0004_1010));
        assert!(!id_names_pl011(0x0004_1061));
    }

    #[test]
    fn configure_sets_8n1_with_fifos_and_all_three_interrupts() {
        let (mut device, mut uart) = device();
        device.write_dma_control(0b11);
        device.write_interrupt_mask(0x7ff);
        uart.configure(false);
        assert_eq!(device.read_line_control(), LCR_H_WLEN_8 | LCR_H_FEN);
        assert_eq!(device.read_interrupt_mask(), INT_RX | INT_RT | INT_TX);
        assert_eq!(
            device.read_interrupt_fifo_level_select(),
            0,
            "both trigger levels at 1/8"
        );
        assert_eq!(device.read_dma_control(), 0);
        assert_eq!(
            device.read_interrupt_clear(),
            0x7ff,
            "every pending interrupt cleared"
        );
        assert_eq!(device.read_control(), CR_UARTEN | CR_TXE | CR_RXE);
    }

    #[test]
    fn configure_keeps_the_firmware_baud_rate() {
        let (mut device, mut uart) = device();
        device.write_integer_baud_rate(26);
        device.write_fractional_baud_rate(3);
        uart.configure(false);
        assert_eq!(
            (
                device.read_integer_baud_rate(),
                device.read_fractional_baud_rate()
            ),
            (26, 3)
        );
    }

    #[test]
    fn configure_loops_back_on_request() {
        let (device, mut uart) = device();
        uart.configure(true);
        assert_eq!(device.read_control(), CR_UARTEN | CR_TXE | CR_RXE | CR_LBE);
    }

    #[test]
    fn set_loopback_changes_only_the_loopback_bit_and_keeps_the_fifos_on() {
        let (device, mut uart) = device();
        uart.configure(false);
        uart.set_loopback(true);
        assert_eq!(device.read_control(), CR_UARTEN | CR_TXE | CR_RXE | CR_LBE);
        assert_eq!(device.read_line_control(), LCR_H_WLEN_8 | LCR_H_FEN);
        uart.set_loopback(false);
        assert_eq!(device.read_control(), CR_UARTEN | CR_TXE | CR_RXE);
        assert_eq!(device.read_line_control(), LCR_H_WLEN_8 | LCR_H_FEN);
    }

    #[test]
    fn quiesce_masks_everything_and_switches_off() {
        let (device, mut uart) = device();
        uart.configure(true);
        uart.quiesce();
        assert_eq!(device.read_interrupt_mask(), 0);
        assert_eq!(device.read_control() & CR_UARTEN, 0);
    }

    /// A data area over leaked host memory, so records name real bytes.
    fn data_area(bytes: usize) -> (&'static mut [u8], DataArea) {
        let memory: &'static mut [u8] = Box::leak(vec![0_u8; bytes].into_boxed_slice());
        let area = DataArea {
            base: memory.as_ptr() as u64,
            len: bytes as u64,
        };
        (memory, area)
    }

    fn buffer(value: u64, recs: &[IoRec]) -> Packet {
        Packet::new(value, recs).expect("a well-formed packet")
    }

    /// The receive completion count, single-threaded.
    #[derive(Default)]
    struct Completions(Cell<u64>);

    impl Signal for &Completions {
        type Error = ();

        fn advance(&self) -> Result<(), ()> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }

        fn await_at_least(&self, _target: u64) -> Result<u64, ()> {
            unreachable!("the driver never waits for its own completions")
        }
    }

    #[test]
    fn take_interrupts_clears_exactly_the_pending_sources() {
        let (mut device, mut uart) = device();
        device.write_masked_interrupt_status(INT_RX | INT_TX);
        assert_eq!(
            uart.take_interrupts(),
            Interrupts {
                receive: true,
                transmit: true
            }
        );
        assert_eq!(device.read_interrupt_clear(), INT_RX | INT_TX);

        device.write_masked_interrupt_status(INT_RT);
        assert_eq!(
            uart.take_interrupts(),
            Interrupts {
                receive: true,
                transmit: false
            }
        );
        assert_eq!(device.read_interrupt_clear(), INT_RT);

        device.write_masked_interrupt_status(INT_OE);
        assert!(
            uart.take_interrupts().receive,
            "an overrun is a receive event"
        );

        device.write_masked_interrupt_status(INT_TX);
        assert_eq!(
            uart.take_interrupts(),
            Interrupts {
                receive: false,
                transmit: true
            }
        );
    }

    #[test]
    fn a_receive_pass_takes_the_data_bits_of_at_most_a_burst() {
        let (mut device, mut uart) = device();
        let mut bytes = [0; RECEIVE_BURST];
        // A byte with a framing error flag: only its data bits are taken. The
        // view's FIFO never empties, so the pass stops at the burst.
        device.write_data(0x100 | 0x41);
        assert_eq!(uart.receive(&mut bytes), RECEIVE_BURST);
        assert!(bytes.iter().all(|&byte| byte == 0x41));

        device.write_flag(FR_RXFE);
        assert_eq!(uart.receive(&mut bytes), 0, "an empty FIFO gives nothing");
    }

    /// A console client's input queue and data area, the client's side.
    struct ConsoleClient {
        queue: &'static Channel<INPUT_SLOTS>,
        memory: &'static mut [u8],
        area: DataArea,
    }

    impl ConsoleClient {
        fn new() -> Self {
            let (memory, area) = data_area(FRAME_BYTES * 4);
            Self {
                queue: Box::leak(Box::new(Channel::new())),
                memory,
                area,
            }
        }

        /// Post buffer `index` of `bytes`, from `index * FRAME_BYTES`.
        fn post(&self, index: u64, bytes: u64) {
            let base = self.area.base + index * FRAME_BYTES as u64;
            let (mut submit, _) = self.queue.client(NoEvent, NoEvent);
            submit
                .put(&buffer(index, &[IoRec { base, len: bytes }]))
                .expect("room");
        }

        /// The records of the next returned buffer, `None` if none came back.
        fn returned(&self) -> Option<Vec<Event>> {
            let packet = self.queue.complete.get().expect("a sound FIFO")?;
            let index = usize::try_from(packet.value()).unwrap();
            let len = usize::try_from(packet.recs()[0].len).unwrap();
            let start = index * FRAME_BYTES;
            Some(
                self.memory[start..start + len]
                    .chunks(EVENT_SIZE)
                    .map(|record| Event::from_bytes(record).expect("a record"))
                    .collect(),
            )
        }
    }

    fn kinds(records: &[Event]) -> Vec<Kind> {
        records.iter().map(|record| record.kind).collect()
    }

    /// The frames `bytes` decode into, as the interrupt Thread cuts them.
    fn frames(bytes: &[u8]) -> Vec<Frame> {
        let mut frames = vec![Frame::new()];
        ConsoleDecoder::new(CONSOLE_SUBJECT).feed(bytes, 5, |record| {
            if !frames.last_mut().unwrap().push(record) {
                let mut next = Frame::new();
                assert!(next.push(record));
                frames.push(next);
            }
        });
        frames
    }

    #[test]
    fn every_frame_goes_to_every_console_client_and_one_without_a_buffer_sees_dropped() {
        let posting = ConsoleClient::new();
        let idle = ConsoleClient::new();
        let (posting_done, idle_done) = (Completions::default(), Completions::default());
        // SAFETY: the areas are leaked host memory.
        let mut inputs = unsafe {
            [
                ConsoleInput::new(posting.queue, &posting_done, posting.area),
                ConsoleInput::new(idle.queue, &idle_done, idle.area),
            ]
        };
        posting.post(0, FRAME_BYTES as u64);
        posting.post(1, FRAME_BYTES as u64);

        let [first] = frames(b"hi\r")[..] else {
            panic!("one frame");
        };
        let delivered: Vec<bool> = inputs
            .iter_mut()
            .map(|input| input.deliver(&first, 9))
            .collect();
        assert_eq!(delivered, [true, false]);
        for input in &mut inputs {
            input.signal().expect("advance");
        }
        let enter = code(page::KEYBOARD, keyboard::ENTER);
        let records = posting.returned().expect("the first buffer");
        assert_eq!(
            kinds(&records),
            [Kind::Text, Kind::Text, Kind::Key, Kind::Key, Kind::Sync]
        );
        assert_eq!(records[1].value, 'i' as i32);
        assert_eq!(
            (records[2].code, records[2].value, records[3].value),
            (enter, KEY_DOWN, KEY_UP)
        );
        assert_eq!(records[4], Event::sync(9, CONSOLE_SUBJECT));
        assert_eq!(idle.returned(), None, "no buffer, no frame");
        assert_eq!((posting_done.0.get(), idle_done.0.get()), (1, 0));

        // The idle client posts one now: its next frame says it missed one.
        idle.post(0, FRAME_BYTES as u64);
        let [second] = frames(b"x")[..] else {
            panic!("one frame");
        };
        for input in &mut inputs {
            assert!(input.deliver(&second, 10));
        }
        assert_eq!(
            kinds(&posting.returned().expect("the second buffer")),
            [Kind::Text, Kind::Sync]
        );
        let records = idle.returned().expect("the idle client's buffer");
        assert_eq!(kinds(&records), [Kind::Dropped, Kind::Text, Kind::Sync]);
        assert_eq!(records[0].subject, CONSOLE_SUBJECT);
    }

    #[test]
    fn a_frame_takes_at_most_frame_records_and_a_longer_input_makes_more() {
        let mut frame = Frame::new();
        for index in 0..FRAME_RECORDS {
            assert!(frame.push(Event::sync(index as u64, 0)), "record {index}");
        }
        assert!(!frame.push(Event::sync(0, 0)), "the frame is full");
        // Control-C is four records: five of them make two frames.
        let frames = frames(&[0x03; 5]);
        assert_eq!(
            frames
                .iter()
                .map(|frame| frame.records().len())
                .collect::<Vec<_>>(),
            [16, 4]
        );
    }

    #[test]
    fn a_short_or_outside_buffer_comes_back_empty_and_the_next_frame_says_dropped() {
        let client = ConsoleClient::new();
        // SAFETY: the area is leaked host memory.
        let mut input = unsafe { ConsoleInput::new(client.queue, NoEvent, client.area) };
        let [frame] = frames(b"a")[..] else {
            panic!("one frame");
        };
        // Two records' room: a Text and its Sync fit, a Dropped too does not.
        client.post(0, 2 * EVENT_SIZE as u64);
        assert!(input.deliver(&frame, 1));
        assert_eq!(client.returned().map(|records| records.len()), Some(2));

        // A buffer running past the area's end.
        let (mut submit, _) = client.queue.client(NoEvent, NoEvent);
        let past = client.area.base + client.area.len - 8;
        submit
            .put(&buffer(
                3,
                &[IoRec {
                    base: past,
                    len: 64,
                }],
            ))
            .expect("room");
        assert!(!input.deliver(&frame, 2));
        assert_eq!(
            client.queue.complete.get(),
            Ok(Some(buffer(3, &[IoRec { base: past, len: 0 }]))),
            "back empty"
        );

        client.post(1, 2 * EVENT_SIZE as u64);
        assert!(
            !input.deliver(&frame, 3),
            "Dropped, Text and Sync are three"
        );
        assert_eq!(client.returned(), Some(Vec::new()));
        client.post(2, FRAME_BYTES as u64);
        assert!(input.deliver(&frame, 4));
        assert_eq!(
            kinds(&client.returned().expect("a frame")),
            [Kind::Dropped, Kind::Text, Kind::Sync]
        );
    }

    /// An output queue over a data area, the client's side.
    fn output_queue() -> (&'static Channel<OUTPUT_SLOTS>, DataArea) {
        let (_memory, area) = data_area(256);
        (Box::leak(Box::new(Channel::new())), area)
    }

    fn submit(queue: &Channel<OUTPUT_SLOTS>, area: DataArea, value: u64) {
        let (mut submit, _) = queue.client(NoEvent, NoEvent);
        submit
            .put(&buffer(
                value,
                &[IoRec {
                    base: area.base,
                    len: 4,
                }],
            ))
            .expect("room");
    }

    #[test]
    fn arrivals_keep_each_clients_order_and_take_turns_on_who_is_looked_at_first() {
        let (first_queue, first_area) = output_queue();
        let (second_queue, second_area) = output_queue();
        // SAFETY: the areas are leaked host memory.
        let mut outputs = unsafe {
            [
                Some(Output::new(first_queue, NoEvent, first_area)),
                None,
                Some(Output::new(second_queue, NoEvent, second_area)),
            ]
        };
        let mut arrivals = Arrivals::<3>::new();
        submit(first_queue, first_area, 10);
        submit(first_queue, first_area, 11);
        submit(second_queue, second_area, 20);
        submit(second_queue, second_area, 21);
        arrivals.gather(&mut outputs);
        let mut taken = Vec::new();
        while let Some((client, packet)) = arrivals.take() {
            taken.push((client, packet.value()));
        }
        // Room for three: the second client's second packet stays queued.
        assert_eq!(taken, [(0, 10), (0, 11), (2, 20)]);

        submit(first_queue, first_area, 12);
        arrivals.gather(&mut outputs);
        // The look starts after the first client now: the second client's
        // packet comes before the first client's.
        assert_eq!(
            arrivals.take().map(|(client, p)| (client, p.value())),
            Some((2, 21))
        );
        assert_eq!(
            arrivals.take().map(|(client, p)| (client, p.value())),
            Some((0, 12))
        );
        assert!(arrivals.is_empty() && arrivals.take().is_none());
    }

    #[test]
    fn a_completed_output_packet_comes_back_cut_to_what_was_sent() {
        let (queue, area) = output_queue();
        let done = Completions::default();
        // SAFETY: the area is leaked host memory.
        let mut outputs = [Some(unsafe { Output::new(queue, &done, area) })];
        submit(queue, area, 7);
        let mut arrivals = Arrivals::<4>::new();
        arrivals.gather(&mut outputs);
        let (client, packet) = arrivals.take().expect("the packet");
        let output = outputs[client].as_mut().expect("the client");
        assert!(output.holds(&packet));
        let mut sent = Cursor::START;
        for _ in 0..3 {
            sent.next_address(&packet).expect("a byte");
        }
        output.complete(packet, sent).expect("advance");
        assert_eq!(
            queue.complete.get(),
            Ok(Some(buffer(
                7,
                &[IoRec {
                    base: area.base,
                    len: 3
                }]
            )))
        );
        assert_eq!(done.0.get(), 1);
    }

    #[test]
    fn transmit_writes_one_burst() {
        let (device, mut uart) = device();
        let mut bytes = 0..20_u8;
        assert_eq!(uart.transmit(|| bytes.next()), TRANSMIT_BURST);
        assert_eq!(
            device.read_data(),
            u32::try_from(TRANSMIT_BURST).unwrap() - 1,
            "the last byte written"
        );
        assert_eq!(bytes.next(), Some(u8::try_from(TRANSMIT_BURST).unwrap()));
    }

    #[test]
    fn transmit_stops_when_the_bytes_run_out() {
        let (device, mut uart) = device();
        let mut bytes = [1_u8, 2, 3].into_iter();
        assert_eq!(uart.transmit(|| bytes.next()), 3);
        assert_eq!(device.read_data(), 3);
    }

    #[test]
    fn transmit_takes_no_byte_a_full_fifo_has_no_room_for() {
        let (mut device, mut uart) = device();
        device.write_flag(FR_TXFF);
        let mut asked = 0;
        assert_eq!(
            uart.transmit(|| {
                asked += 1;
                Some(7)
            }),
            0
        );
        assert_eq!(asked, 0);
    }
}
