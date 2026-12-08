use crate::{CapError, Key, RawKey, Rights, decode_syscall_result};

#[cfg(not(test))]
use libsyscall::{protected_call1, protected_call4, protected_call5};
#[cfg(test)]
use tests::{protected_call1, protected_call4, protected_call5};

#[cfg(test)]
#[path = "../tests/support/key_table.rs"]
mod tests;

// ==================================================
// == Public user interface, usable from userspace ==
// ==================================================

/// Slot index in a `KeyTable`
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct KeySlot(pub u32);

// TODO: These consts should probably NOT be parts of KeySlot impl? They are part of libOS TCB layout and what's supplied by kickstart, so maybe only keep it in kickstart-related area.
impl KeySlot {
    pub const NULL: KeySlot = KeySlot(0);
    /// Slot for a kernel-installed current-relative Thread capability with the
    /// `CurrentReturnOnly` selector: no concrete Thread identity, function,
    /// `AddressSpace` target, or Thread-management rights. It accepts only
    /// `Thread.Return`, affecting only the invoking Thread's own continuation.
    /// The `AddressSpace` builder installs it exactly once into the fresh table
    /// before the `AddressSpace` can be activated, so its packed key is
    /// deterministic: the table's guard and size, this slot and
    /// [`KeySlot::THREAD_RETURN_INCARNATION`]. The slot number alone grants no
    /// authority; a component may still delete its own sentinel.
    pub const THREAD_RETURN: KeySlot = KeySlot(1);
    /// Incarnation of the provisioning-installed `THREAD_RETURN` sentinel: the
    /// first install into a never-issued slot.
    pub const THREAD_RETURN_INCARNATION: u32 = 1;
    pub const SELF_ADDRESS_SPACE: KeySlot = KeySlot(2);
    pub const PARENT_THREAD: KeySlot = KeySlot(3);
    // KeyTable layout with self-reference
    pub const SELF_KEYTABLE: KeySlot = KeySlot(4); // Every thread has cap to own captbl here - or rather to KeyMaster
    /// The boot Untyped covering the initial carve region (Kickstart grant).
    pub const BOOT_UNTYPED: KeySlot = KeySlot(5);
    /// The boot ASID pool (Kickstart grant): the authoritative ASID namespace
    /// the bootstrap builder assigns hardware translation contexts from.
    /// Slots 6–13 are the boot test's Retype destinations, so this grant sits
    /// at the first free well-known slot after them.
    pub const BOOT_ASID_POOL: KeySlot = KeySlot(14);
    /// The boot Thread's debug console grant, only in a `debug_kernel` build;
    /// a production build leaves slot 15 free.
    #[cfg(debug_kernel)]
    pub const DEBUG_CONSOLE: KeySlot = KeySlot(15);
    /// This `AddressSpace`'s fault handler: an `Invocation` capability the
    /// kernel Calls on a faulting Thread (see [`crate::fault`]). An empty slot,
    /// or any other kind, means faults here are unhandled.
    pub const FAULT_HANDLER: KeySlot = KeySlot(16);
    /// The boot Time (Kickstart grant): the boot core's root CPU budget. Its
    /// budget is infinite or a large finite amount (see Kickstart). Every
    /// other online core has a boot Time of its own.
    pub const BOOT_TIME: KeySlot = KeySlot(17);
    /// The boot core's root Scheduler (Kickstart grant); every other online
    /// core has a root Scheduler of its own. The root Schedulers are the
    /// only authority that configures and starts Retype-created Threads.
    pub const ROOT_SCHEDULER: KeySlot = KeySlot(18);
    /// The `IRQControl` (Kickstart grant): the only authority that issues
    /// `IRQHandler`s for interrupt lines.
    pub const IRQ_CONTROL: KeySlot = KeySlot(19);
    // ... other well-known slots
}

/// Userspace handle to a capability table.
///
/// Nucleus dispatch currently rejects `KeyTable` operations as unsupported. The
/// syscall-backed wrappers preserve its errors; they do not implement lifecycle
/// or delegation policy.
pub struct KeyTableKey {
    key: Key<KeyTableType>,
}

enum KeyTableType {}

/// Existing operation vocabulary; decoding an ID does not imply kernel support.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyTableOp {
    CopyDerive = 0, // copy cap between slots or create derived cap with reduced rights
    Move = 1,       // move cap between slots
    Delete = 2,     // delete cap at slot
    Revoke = 4,     // revoke all children of cap
}

impl TryFrom<u64> for KeyTableOp {
    type Error = CapError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::CopyDerive),
            1 => Ok(Self::Move),
            2 => Ok(Self::Delete),
            4 => Ok(Self::Revoke),
            _ => Err(CapError::InvalidOperation),
        }
    }
}

impl TryFrom<u32> for KeyTableOp {
    type Error = CapError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::try_from(u64::from(value))
    }
}

// Userspace KeyMaster must track parent→child relationships,
// kernel only manages flat key tables.

// Contract status: the KeyMaster/kernel derivation and revocation trust boundary
// remains an open decision (CAPABILITIES-2).
// Contract status update: the management-authority/bookkeeping split is approved;
// selective revocation mechanisms and the table-rights matrix remain unresolved.

impl KeyTableKey {
    /// Construct a non-owning handle without installing or validating authority.
    pub const fn from_key(key: RawKey) -> Self {
        Self { key: Key::new(key) }
    }

    /// The wire encoding of the underlying key.
    pub const fn to_wire(&self) -> u64 {
        self.key.to_wire()
    }

    /// The underlying key, for passing to `Invocation.CallWithKey`.
    pub const fn raw(&self) -> RawKey {
        self.key.raw()
    }

    // This naturally supports cross-AddressSpace derivation:
    // "Create a read-only view of my buffer in their cspace"
    // derive(&my_captbl, buffer_slot, &their_captbl, their_slot, Rights::READ)?;
    /// Copy with derivation in single syscall
    ///
    /// Returns the issued destination-table-local selector, directly invocable
    /// only if that table is the caller's implicit table. The rights encoding is
    /// provisional pending the table-rights matrix; this does not enable dispatch.
    ///
    /// The client decodes errors through `decode_syscall_result`, then returns
    /// the key from the first success word and ignores the second. The producer
    /// must emit zero in `x2`; no receiver reserved-zero rejection rule is approved.
    pub fn copy_derive(
        &self,
        src_key: RawKey,
        dst_captbl: &KeyTableKey, // Could be same or different!
        dst_slot: u32,
        rights: Rights,
    ) -> Result<RawKey, CapError> {
        // SAFETY: Unsafe call.
        let result = unsafe {
            protected_call4(
                self.key.to_wire(),
                KeyTableOp::CopyDerive as u64,
                src_key.to_wire(),
                dst_captbl.key.to_wire(),
                u64::from(dst_slot),
                u64::from(rights.bits()),
            )
        };
        let (key, _) = decode_syscall_result(result)?;
        Ok(RawKey::from_wire(key))
    }

    /// `CopyDerive` that also sets a badge on the derived key.
    ///
    /// `badge` is nonzero. The source key must be unbadged
    /// (`CapError::AlreadyBadged` otherwise), carry `Rights::BADGE`, and name an
    /// `Invocation` or a `Notification`. The derived key keeps the badge for
    /// good and every later copy of it does too. Wire: as [`Self::copy_derive`]
    /// with `x6` the badge.
    pub fn copy_derive_badged(
        &self,
        src_key: RawKey,
        dst_captbl: &KeyTableKey,
        dst_slot: u32,
        rights: Rights,
        badge: u64,
    ) -> Result<RawKey, CapError> {
        // SAFETY: Unsafe call.
        let result = unsafe {
            protected_call5(
                self.key.to_wire(),
                KeyTableOp::CopyDerive as u64,
                src_key.to_wire(),
                dst_captbl.key.to_wire(),
                u64::from(dst_slot),
                u64::from(rights.bits()),
                badge,
            )
        };
        let (key, _) = decode_syscall_result(result)?;
        Ok(RawKey::from_wire(key))
    }

    // fn activate(&self, slot: u32, object: NucleusObject) -> Result<()> {
    //     let captbl = self.get_captbl_mut()?;
    //     // SAFETY: User specifies slot, but kernel validates
    //     if slot >= captbl.len() {
    //         return Err(Error::SlotOutOfRange);
    //     }
    //     if captbl.slots[slot].is_valid() {
    //         return Err(Error::SlotOccupied);  // User's bookkeeping was wrong
    //     }
    //     // Kernel creates the cap - user never touches this
    //     captbl.slots[slot] = Cap::new(object);
    //     Ok(())
    // }

    /// Move a capability to a vacant destination slot, invalidating the
    /// source on commit. Named "transfer" to avoid clashing with Rust's
    /// reserved word.
    ///
    /// Wire schema: `x2` source selector, `x3`
    /// destination-table key, `x4` vacant destination slot, `x5..x7` zero.
    /// Returns the destination-local packed key from the first success word
    /// and ignores the second. Rights and per-capability state are preserved.
    pub fn transfer(
        &self,
        src_key: RawKey,
        dst_captbl: &KeyTableKey,
        dst_slot: u32,
    ) -> Result<RawKey, CapError> {
        // SAFETY: Unsafe call.
        let result = unsafe {
            protected_call4(
                self.key.to_wire(),
                KeyTableOp::Move as u64,
                src_key.to_wire(),
                dst_captbl.key.to_wire(),
                u64::from(dst_slot),
                0,
            )
        };
        let (key, _) = decode_syscall_result(result)?;
        Ok(RawKey::from_wire(key))
    }

    /// Delete the entry selected by its incarnation in the invoked table,
    /// without automatic object retirement.
    ///
    /// Wire schema: `x2` target selector, `x3..x7` zero.
    /// Requires `REMOVE` permission on the invoked table capability.
    pub fn delete(&mut self, key: RawKey) -> Result<(), CapError> {
        // SAFETY: Unsafe call.
        let result = unsafe {
            protected_call1(self.key.to_wire(), KeyTableOp::Delete as u64, key.to_wire())
        };
        decode_syscall_result(result).map(|_| ())
    }

    // Revoke all children of cap in slot
    /// Implementation status: invokes on `self`; the legacy `_captbl` argument is
    /// unused. Revocation semantics remain unresolved and nucleus rejects this operation.
    /// The selector now retains its full incarnation, without defining a new scope
    /// or revocation protocol.
    pub fn revoke(&self, _captbl: &KeyTableKey, key: RawKey) -> Result<(), CapError> {
        // SAFETY: Unsafe call.
        let result = unsafe {
            protected_call1(self.key.to_wire(), KeyTableOp::Revoke as u64, key.to_wire())
        };
        decode_syscall_result(result).map(|_| ())
    }

    // User code to copy cap to another AddressSpace (if you have its KeyTable cap):
    /// Implementation status: retains the provisional all-rights request; no
    /// authority amplification policy is implied before the rights matrix settles.
    ///
    /// Shares `copy_derive`'s result handling, including ignoring the second
    /// success word.
    pub fn grant_to(
        &self,
        my_key: RawKey,
        their_captbl: &KeyTableKey,
        their_slot: u32,
    ) -> Result<RawKey, CapError> {
        self.copy_derive(my_key, their_captbl, their_slot, Rights::all())
    }
}
