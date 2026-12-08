use vesper_objects::{
    ADDRESS_SPACE_FP_SIMD_BIT, CapError, Key, KeySlot, KeyTableKey, ObjectType, PlacementWindow,
    RawKey, Rights, UntypedKey, decode_syscall_result, stack_pool, thread,
};

// The wrapper modules below name `crate::FrameAttribute`, as in the library.
#[cfg(test)]
pub use frame_client::FrameAttribute;

#[cfg(test)]
#[path = "support/cap_error.rs"]
mod cap_error;

#[cfg(test)]
#[path = "support/key_identity.rs"]
mod key_identity;

// Compile the actual wrapper methods with a test-only transport.
#[cfg(test)]
#[path = "../src/asid_pool.rs"]
pub mod asid_pool_client;

#[cfg(test)]
#[path = "../src/address_space.rs"]
pub mod address_space_client;

#[cfg(test)]
#[path = "../src/thread.rs"]
pub mod thread_client;

#[cfg(test)]
#[path = "../src/invocation.rs"]
pub mod invocation_client;

#[cfg(test)]
#[path = "../src/export.rs"]
pub mod export_client;

#[cfg(test)]
#[path = "../src/event_count.rs"]
pub mod event_count_client;

#[cfg(test)]
#[path = "../src/frame.rs"]
pub mod frame_client;

#[cfg(test)]
#[path = "../src/key_table.rs"]
pub mod key_table_client;

#[cfg(test)]
#[path = "../src/notification.rs"]
pub mod notification_client;

#[cfg(test)]
#[path = "../src/page_table.rs"]
pub mod page_table_client;

#[cfg(test)]
#[path = "../src/untyped.rs"]
pub mod untyped_client;

#[cfg(test)]
#[path = "../src/time.rs"]
pub mod time_client;

#[cfg(test)]
#[path = "../src/scheduler.rs"]
pub mod scheduler_client;

#[cfg(test)]
#[path = "../src/scheduler_record.rs"]
pub mod scheduler_record_client;

#[cfg(test)]
#[path = "../src/irq.rs"]
pub mod irq_client;

#[cfg(test)]
mod tests {
    use core::mem::{align_of, size_of};

    use vesper_objects::{ArchType, CapError, CoreType, ObjectType};

    #[test]
    fn untyped_operation_matches_existing_wire_id() {
        use vesper_objects::untyped::UntypedOp;

        assert_eq!(UntypedOp::Retype as u8, 0);
        assert_eq!(UntypedOp::Retype as u32, 0);
        assert!(matches!(UntypedOp::try_from(0_u32), Ok(UntypedOp::Retype)));
        assert!(matches!(UntypedOp::try_from(0_u64), Ok(UntypedOp::Retype)));
        assert_eq!(size_of::<UntypedOp>(), 1);
        assert_eq!(align_of::<UntypedOp>(), 1);
    }

    #[test]
    fn untyped_operation_rejects_every_unassigned_value() {
        use vesper_objects::untyped::UntypedOp;

        for raw in 1_u32..=255 {
            assert!(matches!(
                UntypedOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
            assert!(matches!(
                UntypedOp::try_from(u64::from(raw)),
                Err(CapError::InvalidOperation)
            ));
        }
        for raw in [256_u64, 1 << 16, u64::from(u32::MAX), u64::MAX] {
            assert!(matches!(
                UntypedOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn untyped_operation_rejects_high_bit_aliases_before_narrowing() {
        use vesper_objects::untyped::UntypedOp;

        for bit in 8..64 {
            assert!(matches!(
                UntypedOp::try_from(1_u64 << bit),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn key_table_operations_match_existing_wire_ids() {
        use vesper_objects::key_table::KeyTableOp;

        for (op, raw) in [
            (KeyTableOp::CopyDerive, 0_u32),
            (KeyTableOp::Move, 1),
            (KeyTableOp::Delete, 2),
            (KeyTableOp::Revoke, 4),
        ] {
            assert_eq!(op as u32, raw);
            assert_eq!(KeyTableOp::try_from(raw).map_err(CapError::code), Ok(op));
            assert_eq!(
                KeyTableOp::try_from(u64::from(raw)).map_err(CapError::code),
                Ok(op)
            );
        }
        assert_eq!(size_of::<KeyTableOp>(), 1);
        assert_eq!(align_of::<KeyTableOp>(), 1);
    }

    #[test]
    fn key_table_operations_reject_every_unassigned_byte() {
        use vesper_objects::key_table::KeyTableOp;

        for raw in 0_u32..=255 {
            if matches!(raw, 0 | 1 | 2 | 4) {
                continue;
            }
            assert!(matches!(
                KeyTableOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
            assert!(matches!(
                KeyTableOp::try_from(u64::from(raw)),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn key_table_operations_reject_high_bit_aliases_before_narrowing() {
        use vesper_objects::key_table::KeyTableOp;

        for low in [0_u64, 1, 2, 4] {
            for bit in 8..64 {
                let raw = low | (1_u64 << bit);
                assert!(matches!(
                    KeyTableOp::try_from(raw),
                    Err(CapError::InvalidOperation)
                ));
                if let Ok(raw) = u32::try_from(raw) {
                    assert!(matches!(
                        KeyTableOp::try_from(raw),
                        Err(CapError::InvalidOperation)
                    ));
                }
            }
        }
        for raw in [u64::from(u32::MAX), u64::MAX] {
            assert!(matches!(
                KeyTableOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
        }
        assert!(matches!(
            KeyTableOp::try_from(u32::MAX),
            Err(CapError::InvalidOperation)
        ));
    }

    #[test]
    fn frame_operations_match_existing_wire_ids() {
        use vesper_objects::frame::FrameOp;

        assert_eq!(FrameOp::Map as u8, 0);
        assert_eq!(FrameOp::Map as u32, 0);
        assert_eq!(FrameOp::Unmap as u8, 1);
        assert_eq!(FrameOp::GetAddress as u8, 2);
        assert_eq!(FrameOp::CleanData as u8, 3);
        assert_eq!(FrameOp::InvalidateData as u8, 4);
        assert_eq!(FrameOp::CleanInvalidateData as u8, 5);
        assert_eq!(FrameOp::UnifyInstruction as u8, 6);
        for (raw, op) in [
            (3_u8, FrameOp::CleanData),
            (4, FrameOp::InvalidateData),
            (5, FrameOp::CleanInvalidateData),
            (6, FrameOp::UnifyInstruction),
        ] {
            assert_eq!(FrameOp::try_from(u64::from(raw)).ok(), Some(op));
        }
        for value in [7, 8, 255, 256, 1 << 32, u64::MAX] {
            assert!(matches!(
                FrameOp::try_from(value),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn thread_operations_match_selected_wire_ids() {
        use vesper_objects::thread::ThreadOp;

        for (op, raw) in [
            (ThreadOp::Return, 0_u32),
            (ThreadOp::Grant, 1),
            (ThreadOp::Suspend, 2),
            (ThreadOp::Resume, 3),
            (ThreadOp::Retire, 4),
        ] {
            assert_eq!(op as u32, raw);
            assert_eq!(
                ThreadOp::try_from(raw)
                    .map(|decoded| decoded as u32)
                    .map_err(CapError::code),
                Ok(raw)
            );
            assert_eq!(
                ThreadOp::try_from(u64::from(raw))
                    .map(|decoded| decoded as u32)
                    .map_err(CapError::code),
                Ok(raw)
            );
        }
        assert!(matches!(ThreadOp::try_from(0_u32), Ok(ThreadOp::Return)));
        assert!(matches!(ThreadOp::try_from(0_u64), Ok(ThreadOp::Return)));
        assert_eq!(size_of::<ThreadOp>(), 1);
        assert_eq!(align_of::<ThreadOp>(), 1);
    }

    #[test]
    fn thread_operations_reject_every_unassigned_byte() {
        use vesper_objects::thread::ThreadOp;

        for raw in 5_u32..=255 {
            assert!(matches!(
                ThreadOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
            assert!(matches!(
                ThreadOp::try_from(u64::from(raw)),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn thread_operations_reject_high_bit_aliases_and_malformed_values() {
        use vesper_objects::thread::ThreadOp;

        for low in [0_u64, 1, 2, 3, 4] {
            for bit in 8..64 {
                let raw = low | (1_u64 << bit);
                assert!(matches!(
                    ThreadOp::try_from(raw),
                    Err(CapError::InvalidOperation)
                ));
                if let Ok(raw) = u32::try_from(raw) {
                    assert!(matches!(
                        ThreadOp::try_from(raw),
                        Err(CapError::InvalidOperation)
                    ));
                }
            }
        }
        for raw in [u64::from(u32::MAX), u64::MAX] {
            assert!(matches!(
                ThreadOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
        }
        assert!(matches!(
            ThreadOp::try_from(u32::MAX),
            Err(CapError::InvalidOperation)
        ));
    }

    #[test]
    fn invocation_call_matches_selected_wire_id() {
        use vesper_objects::invocation::InvocationOp;

        assert_eq!(InvocationOp::Call as u8, 0);
        assert_eq!(InvocationOp::Call as u32, 0);
        assert!(matches!(
            InvocationOp::try_from(0_u32),
            Ok(InvocationOp::Call)
        ));
        assert!(matches!(
            InvocationOp::try_from(0_u64),
            Ok(InvocationOp::Call)
        ));
        assert_eq!(size_of::<InvocationOp>(), 1);
        assert_eq!(align_of::<InvocationOp>(), 1);
    }

    #[test]
    fn invocation_operation_rejects_every_unassigned_byte() {
        use vesper_objects::invocation::InvocationOp;

        for raw in 2_u32..=255 {
            assert!(matches!(
                InvocationOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
            assert!(matches!(
                InvocationOp::try_from(u64::from(raw)),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn invocation_operation_rejects_high_bit_aliases_and_malformed_values() {
        use vesper_objects::invocation::InvocationOp;

        for low in [0_u64, 1] {
            for bit in 8..64 {
                let raw = low | (1_u64 << bit);
                assert!(matches!(
                    InvocationOp::try_from(raw),
                    Err(CapError::InvalidOperation)
                ));
                if let Ok(raw) = u32::try_from(raw) {
                    assert!(matches!(
                        InvocationOp::try_from(raw),
                        Err(CapError::InvalidOperation)
                    ));
                }
            }
        }
        for raw in [u64::from(u32::MAX), u64::MAX] {
            assert!(matches!(
                InvocationOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
        }
        assert!(matches!(
            InvocationOp::try_from(u32::MAX),
            Err(CapError::InvalidOperation)
        ));
    }

    #[test]
    fn thread_return_and_other_well_known_slots_match_selected_layout() {
        use vesper_objects::KeySlot;

        assert_eq!(KeySlot::NULL, KeySlot(0));
        assert_eq!(KeySlot::THREAD_RETURN, KeySlot(1));
        assert_eq!(KeySlot::SELF_ADDRESS_SPACE, KeySlot(2));
        assert_eq!(KeySlot::PARENT_THREAD, KeySlot(3));
        assert_eq!(KeySlot::SELF_KEYTABLE, KeySlot(4));
        assert_eq!(KeySlot::BOOT_UNTYPED, KeySlot(5));
        assert_eq!(KeySlot::BOOT_ASID_POOL, KeySlot(14));
        #[cfg(debug_kernel)]
        assert_eq!(KeySlot::DEBUG_CONSOLE, KeySlot(15));
        assert_eq!(KeySlot::FAULT_HANDLER, KeySlot(16));
        assert_eq!(KeySlot::BOOT_TIME, KeySlot(17));
        assert_eq!(KeySlot::ROOT_SCHEDULER, KeySlot(18));
        assert_eq!(KeySlot::IRQ_CONTROL, KeySlot(19));
    }

    #[test]
    fn thread_return_slot_is_not_a_packed_key() {
        use vesper_objects::{KeySlot, RawKey};

        const RETURN_KEY: RawKey = RawKey::from_parts(0xC0F_FEE, 8, KeySlot::THREAD_RETURN.0, 7);
        assert_eq!(RETURN_KEY.to_wire(), 0x0000_0007_C0FF_EE01);
        assert_eq!(RETURN_KEY.incarnation(), 7);
        assert_eq!(RETURN_KEY.slot(), KeySlot(0xC0FF_EE01));
        assert_ne!(RETURN_KEY.to_wire(), u64::from(KeySlot::THREAD_RETURN.0));
    }

    #[test]
    fn page_table_operations_match_existing_wire_ids() {
        use vesper_objects::page_table::PageTableOp;

        assert_eq!(PageTableOp::Map as u8, 0);
        assert_eq!(PageTableOp::Map as u32, 0);
        assert_eq!(PageTableOp::Unmap as u8, 1);
        for value in [2, 255, 256, 1 << 32, u64::MAX] {
            assert!(matches!(
                PageTableOp::try_from(value),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn asid_pool_operations_match_existing_wire_ids() {
        use vesper_objects::asid_pool::ASIDPoolOp;

        assert_eq!(ASIDPoolOp::Assign as u8, 0);
        assert_eq!(ASIDPoolOp::Assign as u32, 0);
        for value in [1, 255, 256, 1 << 32, u64::MAX] {
            assert!(matches!(
                ASIDPoolOp::try_from(value),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    /// Every byte decodes to exactly the `assigned` IDs; every other byte,
    /// every single high bit, and every high-bit alias of an assigned ID is
    /// rejected before narrowing.
    fn assert_operation_decoder_is_exact<Op: TryFrom<u64, Error = CapError>>(assigned: &[u64]) {
        for raw in 0_u64..=255 {
            let decoded = Op::try_from(raw);
            if assigned.contains(&raw) {
                assert!(decoded.is_ok(), "assigned op {raw} rejected");
            } else {
                assert!(
                    matches!(decoded, Err(CapError::InvalidOperation)),
                    "unassigned op {raw} accepted"
                );
            }
        }
        for bit in 8..64 {
            assert!(matches!(
                Op::try_from(1_u64 << bit),
                Err(CapError::InvalidOperation)
            ));
            for &id in assigned {
                assert!(matches!(
                    Op::try_from(id | (1_u64 << bit)),
                    Err(CapError::InvalidOperation)
                ));
            }
        }
    }

    #[test]
    fn frame_operation_decoder_is_exact() {
        assert_operation_decoder_is_exact::<vesper_objects::frame::FrameOp>(&[0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn page_table_operation_decoder_is_exact() {
        assert_operation_decoder_is_exact::<vesper_objects::page_table::PageTableOp>(&[0, 1]);
    }

    #[test]
    fn asid_pool_operation_decoder_is_exact() {
        assert_operation_decoder_is_exact::<vesper_objects::asid_pool::ASIDPoolOp>(&[0]);
    }

    #[test]
    fn address_space_operation_decoder_is_exact() {
        assert_operation_decoder_is_exact::<vesper_objects::address_space::AddressSpaceOp>(&[
            0, 1, 2, 3, 4, 5,
        ]);
    }

    #[test]
    fn notification_operation_decoder_is_exact() {
        assert_operation_decoder_is_exact::<vesper_objects::notification::NotificationOp>(&[
            0, 1, 2,
        ]);
    }

    #[test]
    fn rights_bits_match_literal_wire_values() {
        use vesper_objects::Rights;

        assert_eq!(Rights::READ, 0x01);
        assert_eq!(Rights::WRITE, 0x02);
        assert_eq!(Rights::MAP, 0x02);
        assert_eq!(Rights::SEND, 0x02);
        assert_eq!(Rights::RECV, 0x01);
        assert_eq!(Rights::CALL, 0x04);
        assert_eq!(Rights::GRANT, 0x08);
        assert_eq!(Rights::EXECUTE, 0x10);
        assert_eq!(Rights::RETIRE, 0x20);
        assert_eq!(Rights::DERIVE, 0x01);
        assert_eq!(Rights::REMOVE, 0x02);
        assert_eq!(Rights::INSTALL, 0x04);
        assert_eq!(Rights::LEND, 0x40);
        assert_eq!(Rights::BADGE, 0x80);
        assert_eq!(Rights::empty().bits(), 0);
        assert_eq!(
            Rights::all().bits(),
            Rights::READ
                | Rights::WRITE
                | Rights::CALL
                | Rights::GRANT
                | Rights::EXECUTE
                | Rights::RETIRE
                | Rights::LEND
                | Rights::BADGE
        );
    }

    #[test]
    fn rights_wire_decoding_accepts_only_defined_bits() {
        use vesper_objects::Rights;

        // All eight bits are defined.
        for word in 0_u64..=0xFF {
            assert!(matches!(
                Rights::from_wire(word),
                Ok(rights) if u64::from(rights.bits()) == word
            ));
        }
        // Wider words would lose bits on narrowing.
        for bit in 8..64 {
            for valid in [0_u64, 0x01, 0x7F, 0xFF] {
                assert!(matches!(
                    Rights::from_wire(valid | (1_u64 << bit)),
                    Err(CapError::InvalidOperation)
                ));
            }
        }
    }

    #[test]
    fn rights_permit_exactly_subsets() {
        use vesper_objects::Rights;

        for held in 0_u8..=0x7F {
            for requested in 0_u8..=0x7F {
                assert_eq!(
                    Rights(held).permits(Rights(requested)),
                    requested & !held == 0
                );
                assert_eq!(Rights(held).has(requested), held & requested == requested);
            }
        }
    }

    #[test]
    fn notification_operations_match_existing_wire_ids() {
        use vesper_objects::notification::NotificationOp;

        assert_eq!(NotificationOp::Signal as u8, 0);
        assert_eq!(NotificationOp::Await as u8, 1);
        assert_eq!(NotificationOp::Poll as u8, 2);
        assert_eq!(size_of::<NotificationOp>(), 1);
        assert_eq!(align_of::<NotificationOp>(), 1);
        for id in [0_u32, 1, 2] {
            assert!(NotificationOp::try_from(id).is_ok());
            assert!(NotificationOp::try_from(u64::from(id)).is_ok());
        }
    }

    #[test]
    fn notification_operation_rejects_every_unassigned_value() {
        use vesper_objects::notification::NotificationOp;

        for raw in 3_u32..=255 {
            assert!(matches!(
                NotificationOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
            assert!(matches!(
                NotificationOp::try_from(u64::from(raw)),
                Err(CapError::InvalidOperation)
            ));
        }
        for raw in [256_u64, 1 << 16, u64::from(u32::MAX), u64::MAX] {
            assert!(matches!(
                NotificationOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn event_count_operations_match_existing_wire_ids() {
        use vesper_objects::event_count::EventCountOp;

        assert_eq!(EventCountOp::Advance as u8, 0);
        assert_eq!(EventCountOp::Await as u8, 1);
        assert_eq!(EventCountOp::Read as u8, 2);
        assert_eq!(size_of::<EventCountOp>(), 1);
        assert_eq!(align_of::<EventCountOp>(), 1);
        for id in [0_u32, 1, 2] {
            assert!(EventCountOp::try_from(id).is_ok());
            assert!(EventCountOp::try_from(u64::from(id)).is_ok());
        }
    }

    #[test]
    fn event_count_operation_rejects_every_unassigned_value() {
        use vesper_objects::event_count::EventCountOp;

        for raw in 3_u32..=255 {
            assert!(matches!(
                EventCountOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
            assert!(matches!(
                EventCountOp::try_from(u64::from(raw)),
                Err(CapError::InvalidOperation)
            ));
        }
        for raw in [256_u64, 1 << 16, u64::from(u32::MAX), u64::MAX] {
            assert!(matches!(
                EventCountOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn event_count_operation_rejects_high_bit_aliases_before_narrowing() {
        use vesper_objects::event_count::EventCountOp;

        for bit in 8..64 {
            assert!(matches!(
                EventCountOp::try_from(1_u64 << bit),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[test]
    fn core_and_arch_types_display_their_variant_names() {
        use std::fmt::Write as _;

        fn name(kind: impl core::fmt::Display) -> String {
            let mut out = String::new();
            write!(out, "{kind}").unwrap();
            out
        }

        for (kind, expected) in [
            (CoreType::Null, "Null"),
            (CoreType::Untyped, "Untyped"),
            (CoreType::KeyTable, "KeyTable"),
            (CoreType::Thread, "Thread"),
            (CoreType::Time, "Time"),
            (CoreType::Scheduler, "Scheduler"),
            (CoreType::Invocation, "Invocation"),
            (CoreType::Notification, "Notification"),
            (CoreType::EventCount, "EventCount"),
            (CoreType::WaitSet, "WaitSet"),
            (CoreType::IRQControl, "IRQControl"),
            (CoreType::IRQHandler, "IRQHandler"),
            #[cfg(debug_kernel)]
            (CoreType::DebugConsole, "DebugConsole"),
        ] {
            assert_eq!(name(kind), expected);
        }
        for (kind, expected) in [
            (ArchType::Frame, "Frame"),
            (ArchType::PageTable, "PageTable"),
            (ArchType::AddressSpace, "AddressSpace"),
            (ArchType::ASIDPool, "ASIDPool"),
            (ArchType::ASIDControl, "ASIDControl"),
            (ArchType::IOSpace, "IOSpace"),
            (ArchType::IOPort, "IOPort"),
        ] {
            assert_eq!(name(kind), expected);
        }
    }

    #[cfg(debug_kernel)]
    #[test]
    fn debug_console_operation_is_defined() {
        use vesper_objects::debug_console::DebugConsoleOp;

        assert_eq!(DebugConsoleOp::Write as u8, 0);
        assert!(matches!(
            DebugConsoleOp::try_from(0_u32),
            Ok(DebugConsoleOp::Write)
        ));
        assert!(matches!(
            DebugConsoleOp::try_from(0_u64),
            Ok(DebugConsoleOp::Write)
        ));
        for raw in [1_u32, 127, 255, 256, 1 << 16, u32::MAX] {
            assert!(matches!(
                DebugConsoleOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[cfg(debug_kernel)]
    #[test]
    fn debug_console_operation_rejects_all_full_width_aliases() {
        use vesper_objects::debug_console::DebugConsoleOp;

        for bit in 0..64 {
            assert!(matches!(
                DebugConsoleOp::try_from(1_u64 << bit),
                Err(CapError::InvalidOperation)
            ));
        }
        for raw in [u64::from(u32::MAX), u64::MAX] {
            assert!(matches!(
                DebugConsoleOp::try_from(raw),
                Err(CapError::InvalidOperation)
            ));
        }
    }

    #[cfg(debug_kernel)]
    #[test]
    fn debug_console_client_wraps_its_key() {
        use vesper_objects::{DebugConsoleKey, KeySlot, RawKey};

        // Construct handles only: host tests must not execute the SVC transport.
        // Model two issued keys, including a later occupant of the same slot.
        const ISSUED: RawKey = RawKey::new(KeySlot(127), 0x1234_5678);
        const REISSUED: RawKey = RawKey::new(KeySlot(127), 0x8765_4321);
        const CONSOLE: DebugConsoleKey = DebugConsoleKey::from_key(ISSUED);
        const OTHER: DebugConsoleKey = DebugConsoleKey::from_key(REISSUED);
        assert_eq!(CONSOLE.raw().to_wire(), 0x1234_5678_0000_007f);
        assert_eq!(OTHER.raw().to_wire(), 0x8765_4321_0000_007f);
    }

    #[cfg(debug_kernel)]
    #[test]
    fn panic_console_is_the_key_last_set() {
        use vesper_objects::{
            KeySlot, RawKey,
            debug_console::{panic_console, set_panic_console},
        };

        assert!(panic_console().is_none());
        let key = RawKey::new(KeySlot(15), 1);
        set_panic_console(key);
        assert_eq!(panic_console().map(|console| console.raw()), Some(key));
    }

    // Literal ABI oracles: do not derive these IDs from the production catalogue.
    // `DebugConsole` exists only in a `debug_kernel` build; elsewhere 127 decodes as unknown.
    const CORE_TYPES: &[(CoreType, ObjectType, u8)] = &[
        (CoreType::Null, ObjectType::NULL, 0),
        (CoreType::Untyped, ObjectType::UNTYPED, 1),
        (CoreType::KeyTable, ObjectType::KEY_TABLE, 2),
        (CoreType::Thread, ObjectType::THREAD, 3),
        (CoreType::Time, ObjectType::TIME, 4),
        (CoreType::Scheduler, ObjectType::SCHEDULER, 5),
        (CoreType::Invocation, ObjectType::INVOCATION, 6),
        (CoreType::Notification, ObjectType::NOTIFICATION, 7),
        (CoreType::EventCount, ObjectType::EVENT_COUNT, 8),
        (CoreType::WaitSet, ObjectType::WAIT_SET, 9),
        (CoreType::IRQControl, ObjectType::IRQ_CONTROL, 10),
        (CoreType::IRQHandler, ObjectType::IRQ_HANDLER, 11),
        #[cfg(debug_kernel)]
        (CoreType::DebugConsole, ObjectType::DEBUG_CONSOLE, 127),
    ];

    // Architecture entries carry both the category-local index and the wire ID.
    const ARCH_TYPES: [(ArchType, ObjectType, u8, u8); 7] = [
        (ArchType::Frame, ObjectType::FRAME, 0, 0x80),
        (ArchType::PageTable, ObjectType::PAGE_TABLE, 1, 0x81),
        (ArchType::AddressSpace, ObjectType::ADDRESS_SPACE, 2, 0x82),
        (ArchType::ASIDPool, ObjectType::ASID_POOL, 3, 0x83),
        (ArchType::ASIDControl, ObjectType::ASID_CONTROL, 4, 0x84),
        (ArchType::IOSpace, ObjectType::IO_SPACE, 5, 0x85),
        (ArchType::IOPort, ObjectType::IO_PORT, 6, 0x86),
    ];

    #[test]
    fn core_catalogue_matches_wire_abi() {
        for &(kind, alias, wire) in CORE_TYPES {
            let object = ObjectType::from(wire);
            assert_eq!(kind.as_u8(), wire, "{kind:?}");
            assert_eq!(alias.as_u8(), wire, "{kind:?}");
            assert_eq!(alias, object, "{kind:?}");
            assert_eq!(ObjectType::from_core(kind), object, "{kind:?}");
            assert_eq!(ObjectType::from(kind), object, "{kind:?}");
            assert_eq!(CoreType::try_from(wire).map_err(CapError::code), Ok(kind));
            assert_eq!(CoreType::try_from(alias).map_err(CapError::code), Ok(kind));
        }
    }

    #[test]
    fn arch_catalogue_matches_wire_abi() {
        for (kind, alias, index, wire) in ARCH_TYPES {
            let object = ObjectType::from(wire);
            assert_eq!(kind.as_u8(), index, "{kind:?}");
            assert_eq!(alias.as_u8(), wire, "{kind:?}");
            assert_eq!(alias, object, "{kind:?}");
            assert_eq!(ObjectType::from_arch(kind), object, "{kind:?}");
            assert_eq!(ObjectType::from(kind), object, "{kind:?}");
            assert_eq!(ArchType::try_from(index).map_err(CapError::code), Ok(kind));
            assert_eq!(ArchType::try_from(alias).map_err(CapError::code), Ok(kind));
        }
    }

    #[test]
    fn every_raw_byte_preserves_its_wire_id_and_category() {
        assert_eq!(ObjectType::ARCH_BIT, 0x80);
        for raw in u8::MIN..=u8::MAX {
            let object = ObjectType::from(raw);
            assert_eq!(object.as_u8(), raw, "raw {raw:#04x}");
            assert_eq!(object.index(), raw & 0x7f, "raw {raw:#04x}");
            assert_eq!(object.is_core(), raw < 0x80, "raw {raw:#04x}");
            assert_eq!(object.is_arch(), raw >= 0x80, "raw {raw:#04x}");
        }
    }

    #[test]
    fn every_object_conversion_checks_category_before_reserved_index() {
        for raw in u8::MIN..=u8::MAX {
            let object = ObjectType::from(raw);
            let expected_core = if raw < 0x80 {
                CORE_TYPES
                    .iter()
                    .find(|entry| entry.2 == raw)
                    .map(|entry| entry.0)
                    .ok_or((16, u64::from(raw), 0))
            } else {
                Err((15, u64::from(raw), 0))
            };
            let expected_arch = if raw >= 0x80 {
                ARCH_TYPES
                    .iter()
                    .find(|entry| entry.3 == raw)
                    .map(|entry| entry.0)
                    .ok_or((19, u64::from(raw & 0x7f), 0))
            } else {
                Err((18, u64::from(raw), 0))
            };

            assert_eq!(
                CoreType::try_from(object).map_err(CapError::code),
                expected_core,
                "core conversion of {raw:#04x}"
            );
            assert_eq!(
                ArchType::try_from(object).map_err(CapError::code),
                expected_arch,
                "arch conversion of {raw:#04x}"
            );
        }
    }

    #[test]
    fn every_local_index_conversion_rejects_reserved_and_high_bit_values() {
        for raw in u8::MIN..=u8::MAX {
            let expected_core = CORE_TYPES
                .iter()
                .find(|entry| entry.2 == raw)
                .map(|entry| entry.0)
                .ok_or((16, u64::from(raw), 0));
            let expected_arch = ARCH_TYPES
                .iter()
                .find(|entry| entry.2 == raw)
                .map(|entry| entry.0)
                .ok_or((19, u64::from(raw), 0));

            assert_eq!(
                CoreType::try_from(raw).map_err(CapError::code),
                expected_core,
                "core local index {raw:#04x}"
            );
            assert_eq!(
                ArchType::try_from(raw).map_err(CapError::code),
                expected_arch,
                "arch local index {raw:#04x}"
            );
        }
    }

    #[test]
    fn object_types_have_one_byte_size_and_alignment() {
        assert_eq!(size_of::<ObjectType>(), 1);
        assert_eq!(align_of::<ObjectType>(), 1);
        assert_eq!(size_of::<CoreType>(), 1);
        assert_eq!(align_of::<CoreType>(), 1);
        assert_eq!(size_of::<ArchType>(), 1);
        assert_eq!(align_of::<ArchType>(), 1);
    }

    #[test]
    fn constructors_and_accessors_work_in_const_contexts() {
        const CORE: ObjectType = ObjectType::from_core(CoreType::Time);
        const ARCH: ObjectType = ObjectType::from_arch(ArchType::IOPort);
        const CORE_WIRE: u8 = CORE.as_u8();
        const ARCH_WIRE: u8 = ARCH.as_u8();
        const CORE_INDEX: u8 = CORE.index();
        const ARCH_INDEX: u8 = ARCH.index();
        const CORE_CATEGORY: (bool, bool) = (CORE.is_core(), CORE.is_arch());
        const ARCH_CATEGORY: (bool, bool) = (ARCH.is_core(), ARCH.is_arch());
        const CORE_LOCAL: u8 = CoreType::Time.as_u8();
        const ARCH_LOCAL: u8 = ArchType::IOPort.as_u8();

        assert_eq!(CORE, ObjectType::TIME);
        assert_eq!(ARCH, ObjectType::IO_PORT);
        assert_eq!((CORE_WIRE, CORE_INDEX, CORE_LOCAL), (4, 4, 4));
        assert_eq!((ARCH_WIRE, ARCH_INDEX, ARCH_LOCAL), (0x86, 6, 6));
        assert_eq!(CORE_CATEGORY, (true, false));
        assert_eq!(ARCH_CATEGORY, (false, true));
    }

    #[test]
    fn cap_error_raw_type_payloads_preserve_all_bits() {
        for raw in u8::MIN..=u8::MAX {
            let object = ObjectType::from(raw);
            let payload = u64::from(raw);
            assert_eq!(CapError::NotCoreType(object).code(), (15, payload, 0));
            assert_eq!(CapError::UnknownCoreType(raw).code(), (16, payload, 0));
            assert_eq!(CapError::NotArchType(object).code(), (18, payload, 0));
            assert_eq!(CapError::UnknownArchType(raw).code(), (19, payload, 0));
            assert_eq!(CapError::InvalidObjectType(object).code(), (21, payload, 0));
            assert_eq!(
                CapError::TypeMismatch {
                    expected: object,
                    found: ObjectType::FRAME,
                }
                .code(),
                (22, payload, 0x80)
            );
            assert_eq!(
                CapError::TypeMismatch {
                    expected: ObjectType::FRAME,
                    found: object,
                }
                .code(),
                (22, 0x80, payload)
            );
        }
    }

    #[test]
    fn cap_error_unsupported_types_use_local_indices() {
        for &(kind, _, index) in CORE_TYPES {
            assert_eq!(
                CapError::UnsupportedCoreType(kind).code(),
                (17, u64::from(index), 0),
                "{kind:?}"
            );
        }
        for (kind, _, index, _) in ARCH_TYPES {
            assert_eq!(
                CapError::UnsupportedArchType(kind).code(),
                (20, u64::from(index), 0),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn cap_error_type_mismatch_uses_canonical_wire_ids_in_both_directions() {
        for &(_, core, core_wire) in CORE_TYPES {
            for (_, arch, _, arch_wire) in ARCH_TYPES {
                assert_eq!(
                    CapError::TypeMismatch {
                        expected: core,
                        found: arch,
                    }
                    .code(),
                    (22, u64::from(core_wire), u64::from(arch_wire))
                );
                assert_eq!(
                    CapError::TypeMismatch {
                        expected: arch,
                        found: core,
                    }
                    .code(),
                    (22, u64::from(arch_wire), u64::from(core_wire))
                );
            }
        }
    }
}
