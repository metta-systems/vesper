#![no_std]
#![no_main]

pub mod address_space;
pub mod asid_pool;
pub mod cache;
#[cfg(debug_kernel)]
pub mod debug_console;
pub mod event_count;
pub mod export;
pub mod fault;
pub mod frame;
pub mod invocation;
pub mod irq;
pub mod key;
pub mod key_table;
pub mod notification;
pub mod object_type;
pub mod page_table;
pub mod rights;
pub mod scheduler;
pub mod scheduler_record;
pub mod stack_pool;
pub mod syscall_status;
pub mod thread;
pub mod time;
pub mod untyped;
pub mod wait_set;

use syscall_status as code;

#[cfg(debug_kernel)]
pub use debug_console::DebugConsoleKey;

pub use {
    address_space::{ADDRESS_SPACE_FP_SIMD_BIT, AddressSpaceKey, AddressSpaceOp},
    asid_pool::{ASIDPoolKey, ASIDPoolOp},
    event_count::{EventCountKey, EventCountOp},
    frame::{FrameAttribute, FrameKey, FrameOp},
    invocation::{INVOCATION_STACK_DEPTH, InvocationOp, PlacementWindow},
    irq::{IrqControlKey, IrqControlOp, IrqHandlerKey, IrqHandlerOp, IrqStats},
    key::{InconsistencyReason, InvalidKeyReason, Key, RawKey},
    key_table::{KeySlot, KeyTableKey, KeyTableOp},
    notification::{NotificationKey, NotificationOp},
    object_type::{ArchType, CoreType, ObjectType},
    page_table::{PageTableKey, PageTableOp},
    rights::Rights,
    scheduler::{SchedulerKey, SchedulerOp},
    stack_pool::{MAX_POOL_STACKS, MAX_STACK_POOLS, StackPoolHandle},
    syscall_status::{InvalidSelfReference, InvalidStackReason},
    thread::{ThreadKey, ThreadOp},
    time::{TimeKey, TimeOp},
    untyped::{UntypedKey, UntypedOp},
    wait_set::{WaitSetKey, WaitSetOp},
};

pub type SyscallResult = core::result::Result<(u64, u64), CapError>;

/// Decode the status and two result/detail words without discarding information.
///
/// Known errors require representable details and zero unused words. Object-type
/// details retain the full wire byte; unsupported kinds use category-local indices.
/// Unknown or unrepresentable errors are preserved as `CapError::UnknownResponse`.
pub fn decode_syscall_result((status, detail1, detail2): (u64, u64, u64)) -> SyscallResult {
    let Some(status) = core::num::NonZeroU64::new(status) else {
        return Ok((detail1, detail2));
    };

    let decoded = (|| {
        Some(match (status.get(), detail1, detail2) {
            (code::UNKNOWN, 0, 0) => CapError::Unknown,
            (code::NULL_CAPABILITY, 0, 0) => CapError::NullCapability,
            (code::INVALID_THREAD, 0, 0) => CapError::InvalidThread,
            (code::INVALID_ADDRESS_SPACE, 0, 0) => CapError::InvalidAddressSpace,
            (code::INVALID_POINTER, 0, 0) => CapError::InvalidPointer,
            (code::INSUFFICIENT_RIGHTS, 0, 0) => CapError::InsufficientRights,
            (code::NOT_MAPPED, 0, 0) => CapError::NotMapped,
            (code::ALREADY_MAPPED, 0, 0) => CapError::AlreadyMapped,
            (code::INVALID_OPERATION, 0, 0) => CapError::InvalidOperation,
            (code::ASID_POOL_EXHAUSTED, 0, 0) => CapError::ASIDPoolExhausted,
            (code::NO_ASID_ASSIGNED, 0, 0) => CapError::NoASIDAssigned,
            (code::INVALID_SLOT, s, 0) => CapError::InvalidSlot(KeySlot(u32::try_from(s).ok()?)),
            (code::EMPTY_SLOT, s, 0) => CapError::EmptySlot(KeySlot(u32::try_from(s).ok()?)),
            (code::SLOT_OCCUPIED, s, 0) => CapError::SlotOccupied(KeySlot(u32::try_from(s).ok()?)),
            (code::NOT_CORE_TYPE, t, 0) => {
                CapError::NotCoreType(ObjectType::from(u8::try_from(t).ok()?))
            }
            (code::UNKNOWN_CORE_TYPE, t, 0) => CapError::UnknownCoreType(u8::try_from(t).ok()?),
            (code::UNSUPPORTED_CORE_TYPE, t, 0) => {
                CapError::UnsupportedCoreType(CoreType::try_from(u8::try_from(t).ok()?).ok()?)
            }
            (code::NOT_ARCH_TYPE, t, 0) => {
                CapError::NotArchType(ObjectType::from(u8::try_from(t).ok()?))
            }
            (code::UNKNOWN_ARCH_TYPE, t, 0) => CapError::UnknownArchType(u8::try_from(t).ok()?),
            (code::UNSUPPORTED_ARCH_TYPE, t, 0) => {
                CapError::UnsupportedArchType(ArchType::try_from(u8::try_from(t).ok()?).ok()?)
            }
            (code::INVALID_OBJECT_TYPE, t, 0) => {
                CapError::InvalidObjectType(ObjectType::from(u8::try_from(t).ok()?))
            }
            (code::TYPE_MISMATCH, expected, found) => CapError::TypeMismatch {
                expected: ObjectType::from(u8::try_from(expected).ok()?),
                found: ObjectType::from(u8::try_from(found).ok()?),
            },
            (code::INSUFFICIENT_MEMORY, 0, 0) => CapError::InsufficientMemory,
            (code::POOL_EXHAUSTED, 0, 0) => CapError::PoolExhausted,
            (code::INVALID_SIZE, s, 0) => CapError::InvalidSize(usize::try_from(s).ok()?),
            (code::INVALID_FRAME_SIZE, s, 0) => {
                CapError::InvalidFrameSize(usize::try_from(s).ok()?)
            }
            (code::INVALID_KEY, key, diagnostic) if diagnostic >> 8 <= 8 => CapError::InvalidKey {
                key: RawKey::from_wire(key),
                reason: InvalidKeyReason::try_from(u8::try_from(diagnostic & 0xff).ok()?).ok()?,
                operand: u8::try_from(diagnostic >> 8).ok()?,
            },
            (code::INCONSISTENT_KEY, key, diagnostic) if diagnostic >> 8 <= 8 => {
                CapError::InconsistentKey {
                    key: RawKey::from_wire(key),
                    reason: InconsistencyReason::try_from(u8::try_from(diagnostic & 0xff).ok()?)
                        .ok()?,
                    operand: u8::try_from(diagnostic >> 8).ok()?,
                }
            }
            (code::KEY_SLOT_EXHAUSTED, s, 0) => {
                CapError::KeySlotExhausted(KeySlot(u32::try_from(s).ok()?))
            }
            (code::MISSING_INTERMEDIATE, vaddr, 0) => CapError::MissingIntermediate { vaddr },
            (code::PHYSICAL_ALIAS, paddr, 0) => CapError::PhysicalAlias { paddr },
            (code::COUNTER_OVERFLOW, 0, 0) => CapError::CounterOverflow,
            (code::INVALID_STACK, value, reason) => CapError::InvalidStack {
                value,
                reason: InvalidStackReason::try_from(reason).ok()?,
            },
            (code::NESTING_DEPTH, count, 0) => CapError::NestingDepth { count },
            (code::UNEXPECTED_RETURN, word1, word2) => CapError::UnexpectedReturn { word1, word2 },
            (code::INSUFFICIENT_BUDGET, remaining, 0) => CapError::InsufficientBudget { remaining },
            (code::IRQ_LINE_ACTIVE, line, 0) => CapError::IrqLineActive {
                line: u32::try_from(line).ok()?,
            },
            (code::KEY_NOT_ACCEPTED, 0, 0) => CapError::KeyNotAccepted,
            (code::NO_PLACEMENT_SLOT, 0, 0) => CapError::NoPlacementSlot,
            (code::NOT_BOUND, 0, 0) => CapError::NotBound,
            (code::STALE_GENERATION, current, 0) => CapError::StaleGeneration { current },
            (code::TIMED_OUT, value, 0) => CapError::TimedOut { value },
            (code::WATCHED, 0, 0) => CapError::Watched,
            (code::ALREADY_BADGED, 0, 0) => CapError::AlreadyBadged,
            (code::NO_FREE_STACK, count, 0) => CapError::NoFreeStack { count },
            (code::MEMBER_RETIRED, slot, 0) => CapError::MemberRetired { slot },
            (code::INVALID_SELF_REFERENCE, slot, key) => CapError::InvalidSelfReference {
                reference: InvalidSelfReference::from_slot(slot)?,
                key: RawKey::from_wire(key),
            },
            _ => return None,
        })
    })();

    Err(decoded.unwrap_or(CapError::UnknownResponse {
        status,
        detail1,
        detail2,
    }))
}

pub enum CapError {
    Unknown,
    NullCapability,
    InvalidThread,
    InvalidAddressSpace,
    InvalidPointer,
    InsufficientRights,
    NotMapped,
    AlreadyMapped,
    InvalidOperation,
    ASIDPoolExhausted,
    NoASIDAssigned,
    InvalidSlot(KeySlot),
    EmptySlot(KeySlot),
    SlotOccupied(KeySlot),
    // Key types
    NotCoreType(ObjectType),
    UnknownCoreType(u8),
    UnsupportedCoreType(CoreType),
    NotArchType(ObjectType),
    UnknownArchType(u8),
    UnsupportedArchType(ArchType),
    InvalidObjectType(ObjectType),
    TypeMismatch {
        expected: ObjectType,
        found: ObjectType,
    },
    // Object pools
    InsufficientMemory,
    PoolExhausted,
    InvalidSize(usize),
    InvalidFrameSize(usize),
    /// Invalid submitted key, with the offending input-register index (0–7).
    InvalidKey {
        key: RawKey,
        reason: InvalidKeyReason,
        operand: u8,
    },
    /// Changed identity, retaining the submitted key rather than a replacement.
    InconsistentKey {
        key: RawKey,
        reason: InconsistencyReason,
        operand: u8,
    },
    KeySlotExhausted(KeySlot),
    /// A mapping walk reached an absent intermediate page table.
    MissingIntermediate {
        /// The virtual address whose walk could not proceed.
        vaddr: u64,
    },
    /// The alias policy rejected the mapping: the frame's physical extent
    /// overlaps a live mapping in the target `AddressSpace`.
    PhysicalAlias {
        /// The physical base of the conflicting live mapping.
        paddr: u64,
    },
    /// An `EventCount.Advance` would exceed the counter's `u64` range
    /// The counter is unchanged and queued `Await`s
    /// complete with this same error.
    CounterOverflow,
    /// Invalid stack pool: its extent, stack size or stack count.
    InvalidStack {
        /// The offending submitted value, not a computed difference.
        value: u64,
        reason: InvalidStackReason,
    },
    /// A Call reached the fixed invocation-stack depth before pushing a record.
    /// `count` is the current saved-continuation count, not an attempted depth.
    NestingDepth {
        count: u64,
    },
    /// A `Thread.Return` helper received a local `SUCCESS`; a completed Return
    /// resumes the source instead. Synthesized in userspace with the local
    /// x1/x2 verbatim; it guarantees neither unchanged state nor safe retry.
    UnexpectedReturn {
        word1: u64,
        word2: u64,
    },
    /// A finite source Time holds less budget than the requested transfer.
    InsufficientBudget {
        /// The source's remaining budget in nanoseconds.
        remaining: u64,
    },
    /// The interrupt line already has a live `IRQHandler`, or the nucleus
    /// keeps it for its own timer.
    IrqLineActive {
        /// The line the specifier decoded to.
        line: u32,
    },
    /// An `Invocation.CallWithKey` named an Invocation that accepts no lent
    /// key: its exporter declared an empty key-placement window.
    KeyNotAccepted,
    /// The Invocation's key-placement window has no slot that is vacant and
    /// able to issue a fresh incarnation, so the lent key cannot be placed.
    NoPlacementSlot,
    /// The operation needs the `AddressSpace`'s keytable, and none has been
    /// bound to it with `AddressSpace.Bind` yet.
    NotBound,
    /// `Scheduler.Dispatch` named a Thread whose generation is not the
    /// expected one; `current` is its generation now.
    StaleGeneration {
        current: u64,
    },
    /// A wait with a finite timeout reached its deadline first; `value` is
    /// the `EventCount` value (or the Notification bitmap, always zero).
    TimedOut {
        value: u64,
    },
    /// A Notification listed in a `WaitSet` was awaited directly, or a
    /// Notification with a direct waiter was added to a `WaitSet`.
    Watched,
    /// A `CopyDerive` asked to set a badge on a key that already has one.
    AlreadyBadged,
    /// A `Call` found no free stack in its Invocation's stack pool. `count` is
    /// the pool's stack count.
    NoFreeStack {
        count: u64,
    },
    /// A member of a `WaitSet` is no longer live; `slot` is its slot.
    MemberRetired {
        slot: u64,
    },
    /// A `KeyTable` does not name itself in the well-known self slot
    /// `reference` names; `key` led to the table (the invoked key at syscall
    /// entry, the table key of `AddressSpace.Bind`).
    InvalidSelfReference {
        reference: InvalidSelfReference,
        key: RawKey,
    },
    /// Client-side lossless fallback, not a new wire status. The nonzero status
    /// ensures that re-encoding an error can never produce success.
    UnknownResponse {
        status: core::num::NonZeroU64,
        detail1: u64,
        detail2: u64,
    },
}

impl CapError {
    /// Attribute a key error to its input register; leave other errors unchanged.
    ///
    /// Callers should supply 0–8 (8 is `x8`, the lent key of `CallWithKey`).
    /// Out-of-range indices are retained, not masked;
    /// the shared decoder preserves them as an unknown response.
    #[must_use]
    pub fn with_key_operand(self, operand: u8) -> Self {
        match self {
            Self::InvalidKey { key, reason, .. } => Self::InvalidKey {
                key,
                reason,
                operand,
            },
            Self::InconsistentKey { key, reason, .. } => Self::InconsistentKey {
                key,
                reason,
                operand,
            },
            other => other,
        }
    }

    pub fn code(self) -> (u64, u64, u64) {
        match self {
            CapError::Unknown => (code::UNKNOWN, 0, 0),
            CapError::NullCapability => (code::NULL_CAPABILITY, 0, 0),
            CapError::InvalidThread => (code::INVALID_THREAD, 0, 0),
            CapError::InvalidAddressSpace => (code::INVALID_ADDRESS_SPACE, 0, 0),
            CapError::InvalidPointer => (code::INVALID_POINTER, 0, 0),
            CapError::InsufficientRights => (code::INSUFFICIENT_RIGHTS, 0, 0),
            CapError::NotMapped => (code::NOT_MAPPED, 0, 0),
            CapError::AlreadyMapped => (code::ALREADY_MAPPED, 0, 0),
            CapError::InvalidOperation => (code::INVALID_OPERATION, 0, 0),
            CapError::ASIDPoolExhausted => (code::ASID_POOL_EXHAUSTED, 0, 0),
            CapError::NoASIDAssigned => (code::NO_ASID_ASSIGNED, 0, 0),
            CapError::InvalidSlot(s) => (code::INVALID_SLOT, u64::from(s.0), 0),
            CapError::EmptySlot(s) => (code::EMPTY_SLOT, u64::from(s.0), 0),
            CapError::SlotOccupied(s) => (code::SLOT_OCCUPIED, u64::from(s.0), 0),
            CapError::NotCoreType(t) => (code::NOT_CORE_TYPE, u64::from(t.as_u8()), 0),
            CapError::UnknownCoreType(t) => (code::UNKNOWN_CORE_TYPE, u64::from(t), 0),
            CapError::UnsupportedCoreType(t) => {
                (code::UNSUPPORTED_CORE_TYPE, u64::from(t.as_u8()), 0)
            }
            CapError::NotArchType(t) => (code::NOT_ARCH_TYPE, u64::from(t.as_u8()), 0),
            CapError::UnknownArchType(t) => (code::UNKNOWN_ARCH_TYPE, u64::from(t), 0),
            CapError::UnsupportedArchType(t) => {
                (code::UNSUPPORTED_ARCH_TYPE, u64::from(t.as_u8()), 0)
            }
            CapError::InvalidObjectType(t) => (code::INVALID_OBJECT_TYPE, u64::from(t.as_u8()), 0),
            CapError::TypeMismatch { expected, found } => (
                code::TYPE_MISMATCH,
                u64::from(expected.as_u8()),
                u64::from(found.as_u8()),
            ),
            CapError::InsufficientMemory => (code::INSUFFICIENT_MEMORY, 0, 0),
            CapError::PoolExhausted => (code::POOL_EXHAUSTED, 0, 0),
            CapError::InvalidSize(s) => (code::INVALID_SIZE, s.try_into().unwrap(), 0),
            CapError::InvalidFrameSize(s) => (code::INVALID_FRAME_SIZE, s.try_into().unwrap(), 0),
            CapError::InvalidKey {
                key,
                reason,
                operand,
            } => (
                code::INVALID_KEY,
                key.to_wire(),
                u64::from(reason as u8) | (u64::from(operand) << 8),
            ),
            CapError::InconsistentKey {
                key,
                reason,
                operand,
            } => (
                code::INCONSISTENT_KEY,
                key.to_wire(),
                u64::from(reason as u8) | (u64::from(operand) << 8),
            ),
            CapError::KeySlotExhausted(s) => (code::KEY_SLOT_EXHAUSTED, u64::from(s.0), 0),
            CapError::MissingIntermediate { vaddr } => (code::MISSING_INTERMEDIATE, vaddr, 0),
            CapError::PhysicalAlias { paddr } => (code::PHYSICAL_ALIAS, paddr, 0),
            CapError::CounterOverflow => (code::COUNTER_OVERFLOW, 0, 0),
            CapError::InvalidStack { value, reason } => {
                (code::INVALID_STACK, value, u64::from(reason as u8))
            }
            CapError::NestingDepth { count } => (code::NESTING_DEPTH, count, 0),
            CapError::UnexpectedReturn { word1, word2 } => (code::UNEXPECTED_RETURN, word1, word2),
            CapError::InsufficientBudget { remaining } => (code::INSUFFICIENT_BUDGET, remaining, 0),
            CapError::IrqLineActive { line } => (code::IRQ_LINE_ACTIVE, u64::from(line), 0),
            CapError::KeyNotAccepted => (code::KEY_NOT_ACCEPTED, 0, 0),
            CapError::NoPlacementSlot => (code::NO_PLACEMENT_SLOT, 0, 0),
            CapError::NotBound => (code::NOT_BOUND, 0, 0),
            CapError::StaleGeneration { current } => (code::STALE_GENERATION, current, 0),
            CapError::TimedOut { value } => (code::TIMED_OUT, value, 0),
            CapError::Watched => (code::WATCHED, 0, 0),
            CapError::AlreadyBadged => (code::ALREADY_BADGED, 0, 0),
            CapError::NoFreeStack { count } => (code::NO_FREE_STACK, count, 0),
            CapError::MemberRetired { slot } => (code::MEMBER_RETIRED, slot, 0),
            CapError::InvalidSelfReference { reference, key } => (
                code::INVALID_SELF_REFERENCE,
                u64::from(reference.slot().0),
                key.to_wire(),
            ),
            CapError::UnknownResponse {
                status,
                detail1,
                detail2,
            } => (status.get(), detail1, detail2),
        }
    }
}
