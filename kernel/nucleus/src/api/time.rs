//! `Time` operations: `Transfer`/`Merge`/`Query`/`Split`.
//!
//! Wire schema (see `doc/agentic/scheduling-design.md`, SCHEDULING-24 to
//! SCHEDULING-26 and SCHEDULING-46):
//! - `Transfer` `0`, invoked on the source: `x2` destination Time key, `x3`
//!   amount in nanoseconds (`u64::MAX` = infinite, only from an infinite
//!   source), `x4..x7` zero. `WRITE` on both. Success returns zeros.
//! - `Merge` `1`, invoked on the destination: `x2` source Time key, `x3..x7`
//!   zero. `WRITE` on both. Moves all of the source's budget and leaves it
//!   empty. Success returns zeros.
//! - `Query` `2`: no arguments; `READ`. Returns the remaining budget in `x1`
//!   and zero in `x2`.
//! - `Split` `3`, invoked on a `WEAVE` key: `x2` Untyped key, `x3`
//!   destination-table key, `x4` destination slot, `x5` amount (0 leaves the
//!   new Time empty), `x6` the new key's rights (`READ` and `WRITE` only),
//!   `x7` zero. `WRITE` and `WEAVE` on the invoked Time, `WRITE` on the
//!   Untyped, `INSTALL` on the table. Carves a Time of the invoked Time's
//!   core, funded in the same step; nothing changes on failure. Success
//!   returns the new key in the destination table in `x1`, as Retype does,
//!   and zero in `x2`.
//!
//! `WEAVE` on the invoked key makes Transfer and Merge act on its Time's core
//! from any core; without it they act on the calling core's Times only. The
//! same Time as both operands, a Time of another core than the acting one, a
//! zero amount,
//! nonzero reserved words, and a source bound
//! to a live Thread (by `Scheduler.ConfigureThread`) fail with
//! `InvalidOperation`. Both new states are computed before either is
//! written, so every failure leaves both Times unchanged.

use {
    crate::{
        api::untyped::carve_time,
        objects::{
            ArchObjects, KeyTable, Nucleus, Time,
            access::{Access, GuardMut},
            carved::CarvedId,
            key_table::CallerTable,
            object_pool::PairIdentityError,
        },
    },
    libobject::{CapError, ObjectType, RawKey, Rights, time::TimeOp},
    libqemu::semihosting as semi,
};

/// Handle a `Time` capability invocation.
pub fn invoke<A: ArchObjects>(
    access: &Access,
    caller: CallerTable,
    key: RawKey,
    op: u64,
    args: &[u64; 6],
    nucleus: &mut Nucleus<A>,
) -> Result<(u64, u64), CapError> {
    let op = TimeOp::try_from(op)?;
    let frequency = nucleus.counter_frequency();
    // Transfer and Merge move budget between Times of the calling core, or,
    // invoked on a `WEAVE` key, of that Time's core from any core.
    let calling_core = nucleus.current_cpu();
    let acting_core = |invoked: &Time, rights: Rights| {
        if rights.has(Rights::WEAVE) {
            invoked.core()
        } else {
            calling_core
        }
    };
    match op {
        TimeOp::Transfer => {
            if args[2..].iter().any(|&arg| arg != 0) {
                return Err(CapError::InvalidOperation);
            }
            let destination_key = RawKey::from_wire(args[0]);
            let amount = args[1];
            let (source_id, source_rights) = resolve_time(access, caller, key, 0, Rights::WRITE)?;
            let (destination_id, _) =
                resolve_time(access, caller, destination_key, 2, Rights::WRITE)?;
            // The guards end with this block, before the nucleus is touched.
            let refilled = {
                let (mut source, mut destination) = resolve_both(
                    access,
                    (key, source_id, 0),
                    (destination_key, destination_id, 2),
                )?;
                // A Time bound to a live Thread is that Thread's own:
                // nothing drains it.
                if source.is_bound() {
                    return Err(CapError::InvalidOperation);
                }
                let core = acting_core(&source, source_rights);
                let (new_source, new_destination) =
                    Time::transfer(&source, &destination, amount, frequency, core)?;
                *source = new_source;
                *destination = new_destination;
                destination.bound_thread()
            };
            // The destination's Thread may have been waiting for budget.
            if let Some(thread) = refilled {
                nucleus.budget_arrived(thread);
            }
            semi::println!("✅ Time::Transfer({amount}ns)");
            Ok((0, 0))
        }

        TimeOp::Merge => {
            if args[1..].iter().any(|&arg| arg != 0) {
                return Err(CapError::InvalidOperation);
            }
            let source_key = RawKey::from_wire(args[0]);
            let (destination_id, destination_rights) =
                resolve_time(access, caller, key, 0, Rights::WRITE)?;
            let (source_id, _) = resolve_time(access, caller, source_key, 2, Rights::WRITE)?;
            // The guards end with this block, before the nucleus is touched.
            let (remaining, refilled) = {
                let (mut destination, mut source) =
                    resolve_both(access, (key, destination_id, 0), (source_key, source_id, 2))?;
                // A Time bound to a live Thread is that Thread's own:
                // nothing drains it.
                if source.is_bound() {
                    return Err(CapError::InvalidOperation);
                }
                let core = acting_core(&destination, destination_rights);
                let (new_destination, new_source) =
                    Time::merge(&destination, &source, frequency, core)?;
                *destination = new_destination;
                *source = new_source;
                (
                    destination.remaining_ns(frequency),
                    destination.bound_thread(),
                )
            };
            // The destination's Thread may have been waiting for budget.
            if let Some(thread) = refilled {
                nucleus.budget_arrived(thread);
            }
            semi::println!("✅ Time::Merge({remaining}ns)");
            Ok((0, 0))
        }

        TimeOp::Query => {
            if args.iter().any(|&arg| arg != 0) {
                return Err(CapError::InvalidOperation);
            }
            let (id, _) = resolve_time(access, caller, key, 0, Rights::READ)?;
            let time = access
                .resolve_object::<Time>(id)
                .map_err(|error| error.for_key(key, 0))?;
            let budget_ns = time.remaining_ns(frequency);
            semi::println!("✅ Time::Query({budget_ns}ns)");
            Ok((budget_ns, 0))
        }

        TimeOp::Split => split::<A>(access, caller, key, args, frequency, nucleus),
    }
}

/// `Split` `3`: carve a Time of the invoked `WEAVE` Time's core, funded from
/// it. The new state of both Times is computed first, the carve installs the
/// new Time already funded, and only then is the source written: a failed
/// carve changes nothing.
fn split<A: ArchObjects>(
    access: &Access,
    caller: CallerTable,
    key: RawKey,
    args: &[u64; 6],
    frequency: u64,
    nucleus: &mut Nucleus<A>,
) -> Result<(u64, u64), CapError> {
    let [untyped, table, slot, amount, rights, reserved] = *args;
    if reserved != 0 {
        return Err(CapError::InvalidOperation);
    }
    // The new key is a plain Time's: `WEAVE` never leaves the root Times.
    let rights = Rights::from_wire(rights)?;
    if rights.bits() & !(Rights::READ | Rights::WRITE) != 0 {
        return Err(CapError::InvalidOperation);
    }
    let (source_id, _) = resolve_time(access, caller, key, 0, Rights::WRITE | Rights::WEAVE)?;
    let mut source = access
        .resolve_object::<Time>(source_id)
        .map_err(|error| error.for_key(key, 0))?;
    // A Time bound to a live Thread is that Thread's own: nothing drains it.
    if source.is_bound() {
        return Err(CapError::InvalidOperation);
    }
    let core = source.core();
    let (new_source, new_time) = if amount == 0 {
        (*source, Time::empty(core))
    } else {
        Time::transfer(&source, &Time::empty(core), amount, frequency, core)?
    };
    let new_key = carve_time::<A>(
        access,
        caller,
        RawKey::from_wire(untyped),
        RawKey::from_wire(table),
        slot,
        rights,
        new_time,
        nucleus,
    )?;
    *source = new_source;
    semi::println!("✅ Time::Split({amount}ns, core {core})");
    Ok((new_key.to_wire(), 0))
}

/// Look `key` up in the caller's table, check that it is a Time capability
/// with `required` rights, and copy out its identity and rights. `operand` is
/// the input register reported in key errors.
fn resolve_time(
    access: &Access,
    caller: CallerTable,
    key: RawKey,
    operand: u8,
    required: u8,
) -> Result<(CarvedId, Rights), CapError> {
    let caller_table = access.resolve_caller_table(caller)?;
    let entry = caller_table
        .lookup(key, caller.guard)
        .map_err(|error| error.with_key_operand(operand))?;
    if entry.object_type() != ObjectType::TIME {
        return Err(CapError::TypeMismatch {
            expected: ObjectType::TIME,
            found: entry.object_type(),
        });
    }
    if !entry.rights().has(required) {
        return Err(CapError::InsufficientRights);
    }
    let id = entry
        .carved_id()
        .map_err(|error| error.with_key_operand(operand))?;
    Ok((id, entry.rights()))
}

/// Resolve two distinct Times for update. Each operand is (key, identity,
/// input register); naming one Time twice fails with `InvalidOperation`.
fn resolve_both<'ctx>(
    access: &Access<'ctx>,
    first: (RawKey, CarvedId, u8),
    second: (RawKey, CarvedId, u8),
) -> Result<(GuardMut<'ctx, Time>, GuardMut<'ctx, Time>), CapError> {
    access
        .resolve_object_pair_mut::<Time>(first.1, second.1)
        .map_err(|error| match error {
            PairIdentityError::First(error) => error.for_key(first.0, first.2),
            PairIdentityError::Second(error) => error.for_key(second.0, second.2),
            PairIdentityError::Aliased => CapError::InvalidOperation,
        })
}
