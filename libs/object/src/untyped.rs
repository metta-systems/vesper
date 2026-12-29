use {
    crate::{
        CapError, FrameAttribute, Key, KeyTableKey, ObjectType, RawKey, Rights,
        decode_syscall_result,
    },
    core::fmt,
};

#[cfg(not(test))]
use libsyscall::protected_call6;
#[cfg(test)]
use tests::protected_call6;

#[cfg(test)]
#[path = "../tests/support/untyped.rs"]
mod tests;

// ==================================================
// == Public user interface, usable from userspace ==
// ==================================================

/// Userspace handle to an Untyped capability.
///
/// The wrappers preserve kernel errors.
pub struct UntypedKey {
    key: Key<UntypedType>,
}

enum UntypedType {}

/// Existing operation vocabulary; decoding an ID does not imply kernel support.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum UntypedOp {
    /// Create one or more objects of one kind from the Untyped's unused
    /// watermark range, installing capabilities into consecutive destination
    /// slots and returning the first destination-local key.
    Retype = 0,
    /// Query the region's physical base and size.
    GetExtent = 1,
}

impl TryFrom<u64> for UntypedOp {
    type Error = CapError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Retype),
            1 => Ok(Self::GetExtent),
            _ => Err(CapError::InvalidOperation),
        }
    }
}

impl TryFrom<u32> for UntypedOp {
    type Error = CapError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::try_from(u64::from(value))
    }
}

// ┌────────────────────────────────────────────────────────────┐
// │  ALLOWED OPERATIONS ON UNTYPED                             │
// ├────────────────────────────────────────────────────────────┤
// │  ✓ Untyped_Retype  → Create children (objects/sub-untypeds)│
// │  ✓ CNode_Revoke    → Delete all children, reset watermark  │
// │  ✓ CNode_Delete    → Delete this cap (if no children)      │
// │  ✓ CNode_Move      → Move cap to different slot            │
// ├────────────────────────────────────────────────────────────┤
// │  DISALLOWED                                                │
// ├────────────────────────────────────────────────────────────┤
// │  ✗ CNode_Copy      → Cannot duplicate                      │
// │  ✗ CNode_Mint      → Cannot derive with reduced rights     │
// │  ✗ CNode_Mutate    → Cannot modify                        │
// └────────────────────────────────────────────────────────────┘
// Contract status: Retype is implemented (KeyTable/Frame/PageTable/
// Notification/EventCount allowlist, plus the Untyped split:
// the child region is `2^size_bits` bytes at minimum the watermark encoding
// granularity, and a device Untyped may be split with the flag propagating).
// Revoke remains unsupported pending its scope/completion contract
// (Q-CAPABILITIES-9, Q-CAPABILITIES-10).
// Delete/Move of the Untyped entry apply through the KeyTable management
// operations like any other entry. Copy/Mint of an Untyped stay
// rejected: one region must not gain independent allocation watermarks.

impl UntypedKey {
    /// The wire encoding of the underlying key.
    pub const fn to_wire(&self) -> u64 {
        self.key.to_wire()
    }

    /// Construct a non-owning handle without installing or validating authority.
    pub const fn from_key(key: RawKey) -> Self {
        Self { key: Key::new(key) }
    }

    /// Query the region's physical extent (requires `GRANT`), whatever part
    /// of it is carved.
    ///
    /// Returns `(physical base address, size in bytes)`.
    pub fn get_extent(&self) -> Result<(u64, u64), CapError> {
        // SAFETY: the syscall transport is the encapsulated unsafe boundary.
        let result = unsafe {
            protected_call6(
                self.key.to_wire(),
                UntypedOp::GetExtent as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            )
        };
        decode_syscall_result(result)
    }

    /// Retype `count` objects of `kind` from this Untyped's unused watermark
    /// range, installing capabilities into `count` consecutive vacant slots of
    /// the destination table.
    ///
    /// Wire schema
    /// `x2` object kind, `x3` `size_bits` with the table guard
    /// packed in bits 39:8 (`KeyTable` kind only; zero for every other kind),
    /// `x4` count, `x5` destination-table key, `x6` first destination slot,
    /// `x7` requested rights. Returns the first destination-local key from
    /// the first success word and ignores the second; the remaining keys are
    /// at the consecutive destination slots.
    ///
    /// The kernel's kind allowlist is `KeyTable` (a variable-size carve: the
    /// `size_bits` byte selects the capacity, 1..=20 entries as
    /// `2^size_bits`), `Frame` (an architecture kind with
    /// architecture-validated `size_bits`; the carved frame contents are
    /// sanitized by the kernel at retype), `PageTable`, `Notification`,
    /// `EventCount`, and `Untyped` itself (a split into smaller Untypeds:
    /// the child region is `2^size_bits` bytes, at least the watermark
    /// encoding granularity, and no bytes are initialized or sanitized);
    /// other kinds are rejected as unsupported rather than created. The
    /// `guard` argument names the created table's guard (fixed for its
    /// lifetime, recorded in the capability) and must be zero for every other
    /// kind. Device Untypeds cannot be retyped into any of these except
    /// `Untyped` — the split touches no bytes and propagates the device
    /// flag — until per-kind device policy is approved (Q-CAPABILITIES-15).
    #[allow(clippy::too_many_arguments)]
    pub fn retype(
        &self,
        kind: ObjectType,
        size_bits: u8,
        guard: u32,
        count: u32,
        dst_table: &KeyTableKey,
        dst_slot: u32,
        rights: Rights,
    ) -> Result<RawKey, CapError> {
        self.retype_word(
            kind,
            (u64::from(guard) << 8) | u64::from(size_bits),
            count,
            dst_table,
            dst_slot,
            rights,
        )
    }

    /// Retype a `Frame` or an `Untyped` out of a device Untyped, lowering the
    /// memory-attribute ceiling of the objects created to `ceiling`
    /// ([`FrameAttribute::Default`] inherits the source's). The ceiling is
    /// carried in bits 15:8 of `x3`; a ceiling looser than the source's, or any
    /// ceiling on a RAM source, is refused with `InvalidOperation`.
    #[allow(clippy::too_many_arguments)]
    pub fn retype_with_ceiling(
        &self,
        kind: ObjectType,
        size_bits: u8,
        ceiling: FrameAttribute,
        count: u32,
        dst_table: &KeyTableKey,
        dst_slot: u32,
        rights: Rights,
    ) -> Result<RawKey, CapError> {
        self.retype_word(
            kind,
            (u64::from(ceiling.code()) << 8) | u64::from(size_bits),
            count,
            dst_table,
            dst_slot,
            rights,
        )
    }

    /// Retype `count` inert `AddressSpace`s. `fp_simd` sets their fixed
    /// FP/SIMD flag, carried in bit
    /// [`ADDRESS_SPACE_FP_SIMD_BIT`](crate::ADDRESS_SPACE_FP_SIMD_BIT) of `x3`.
    pub fn retype_address_space(
        &self,
        fp_simd: bool,
        count: u32,
        dst_table: &KeyTableKey,
        dst_slot: u32,
        rights: Rights,
    ) -> Result<RawKey, CapError> {
        self.retype_word(
            ObjectType::ADDRESS_SPACE,
            u64::from(fp_simd) << crate::ADDRESS_SPACE_FP_SIMD_BIT,
            count,
            dst_table,
            dst_slot,
            rights,
        )
    }

    fn retype_word(
        &self,
        kind: ObjectType,
        x3: u64,
        count: u32,
        dst_table: &KeyTableKey,
        dst_slot: u32,
        rights: Rights,
    ) -> Result<RawKey, CapError> {
        // SAFETY: Unsafe call.
        let result = unsafe {
            protected_call6(
                self.key.to_wire(),
                UntypedOp::Retype as u64,
                u64::from(kind.as_u8()),
                x3,
                u64::from(count),
                dst_table.to_wire(),
                u64::from(dst_slot),
                u64::from(rights.bits()),
            )
        };
        let (key, _) = decode_syscall_result(result)?;
        Ok(RawKey::from_wire(key))
    }
}

impl fmt::Debug for UntypedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UntypedKey")
            .field("key", &self.key)
            .finish()
    }
}
