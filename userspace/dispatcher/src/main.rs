// Host builds only check that the crate builds; the dispatcher itself runs on
// Vesper.
#![cfg_attr(target_os = "vesper", no_std, no_main)]

//! The root dispatcher: the one policy that decides which Thread of each
//! core's root Scheduler runs.
//!
//! It has one Thread per online core, each dispatching its own core's root
//! Scheduler from that core's queues (its own [`root_dispatcher::Rounds`]).
//! Kickstart shares each Scheduler's record table with it and hands it a key
//! to every managed Thread, each one's priority and cores (see
//! `DriverInit::dispatch`): a Thread pinned to a core is that core's, every
//! other one the boot core's, so a core with no Thread pinned to it waits with
//! nothing dispatched. The policy is fixed priority with round-robin
//! within a level ([`root_dispatcher::Rounds`]): take the next Thread of the
//! highest level whose record says it can run and dispatch it for one slice.
//! A runnable Thread runs before every Thread of a lower level (normal,
//! input, high: see `libdevice_driver::Priority`), except that a Thread above
//! normal which has executed for a whole slice since it last blocked runs as
//! a normal one until it blocks again (the starvation guard). After each run
//! the dispatcher reads the Thread's record, its total execution time and why
//! it last stopped, to keep that account. A Thread that blocks, uses up its budget or its
//! slice, or exits activates the dispatcher, and so does a Thread becoming
//! runnable or a budget arriving, so a woken Thread is not left waiting for
//! the slice of the one running, and a woken high-priority Thread runs at
//! once. When nothing can run it waits with nothing dispatched, which lets
//! the nucleus idle.

#[cfg(target_os = "vesper")]
mod dispatcher {
    use {
        libdevice_driver::{DispatchInit, INIT_VA, MAX_DISPATCHED_THREADS, driver_init, local_key},
        libobject::{
            CapError, RawKey,
            scheduler::{SchedulerKey, activation_mask},
            scheduler_record::{StopReason, ThreadRecord},
            thread::ThreadState,
        },
        root_dispatcher::{MAX_SLOTS, Rounds},
    };

    const _: () = assert!(MAX_DISPATCHED_THREADS <= MAX_SLOTS);

    libuser::entry!(main);

    /// How long a Thread runs before the dispatcher decides again.
    const SLICE_NS: u64 = 10_000_000;

    /// How many times a record read may retry before giving up.
    const SNAPSHOT_RETRIES: u32 = 1_000;

    /// Stop on an unexpected error (`CapError` has no `Debug`).
    fn fail(what: &str, error: CapError) -> ! {
        panic!("root dispatcher: {what} failed: {:?}", error.code())
    }

    /// One Thread per online core runs this, with the core's logical index in
    /// `x0`, over that core's root Scheduler.
    fn main(core: u64) -> ! {
        // SAFETY: Kickstart maps the init page at `INIT_VA` in this
        // AddressSpace and writes it before starting any Thread.
        let init = unsafe { driver_init(INIT_VA) };
        let dispatch: &DispatchInit = &init.dispatch;
        let own = usize::try_from(core)
            .ok()
            .and_then(|core| dispatch.cores.get(core))
            .unwrap_or_else(|| panic!("root dispatcher: no core {core}"));
        let scheduler = SchedulerKey::from_key(RawKey::from_wire(own.scheduler));
        let stride = usize::try_from(dispatch.stride).unwrap_or(usize::MAX);
        let slot_count = usize::try_from(own.slot_count).unwrap_or(0);
        let records = own.records;
        let record = |slot: usize| {
            // SAFETY: Kickstart maps the record table read-only for this
            // component, 64-byte aligned, and every slot up to `slot_count`
            // lies inside it; records are read only through atomics.
            unsafe { ThreadRecord::at((records as *const u8).add(slot * stride)) }
        };
        let index = usize::try_from(core).unwrap_or(usize::MAX);
        let thread_key = |slot: usize| {
            local_key(
                init.table,
                dispatch
                    .thread_key_slot(index, slot)
                    .and_then(|key_slot| u32::try_from(key_slot).ok())
                    .unwrap_or(u32::MAX),
            )
        };
        let priority = |slot: usize| dispatch.priority(index, slot).0;

        scheduler
            .configure_activation(activation_mask::ALL)
            .unwrap_or_else(|error| fail("ConfigureActivation", error));

        let mut rounds = Rounds::new(slot_count.min(MAX_SLOTS), SLICE_NS);
        loop {
            // The next Thread of the highest level that can run now.
            let chosen = rounds.choose(|slot| {
                let snapshot = record(slot).try_snapshot(SNAPSHOT_RETRIES)?;
                (snapshot.thread_state() == Some(ThreadState::Runnable)
                    && !snapshot.awaits_budget())
                .then_some((priority(slot), snapshot.generation))
            });
            let Some((slot, generation)) = chosen else {
                // Nothing can run: wait for an event with nothing dispatched.
                scheduler
                    .dispatch_on(core, None, u64::MAX, 0)
                    .unwrap_or_else(|error| fail("Dispatch (idle)", error));
                continue;
            };
            match scheduler.dispatch_on(core, Some(thread_key(slot)), SLICE_NS, generation) {
                // Ran: account the run for the starvation guard. A Thread
                // that blocked (or exited or faulted) starts over; one that
                // was preempted or yielded keeps adding up.
                Ok(_) => {
                    if let Some(snapshot) = record(slot).try_snapshot(SNAPSHOT_RETRIES) {
                        let blocked = matches!(
                            snapshot.stop_reason(),
                            Some(StopReason::Blocked | StopReason::Exited | StopReason::Faulted)
                        );
                        rounds.ran(slot, priority(slot), snapshot.run_time_ns, blocked);
                    }
                }
                // The Thread changed between the read and the call (look
                // again).
                Err(CapError::StaleGeneration { .. }) => {}
                // It cannot be dispatched right now; wait for something to
                // change rather than choose it again.
                Err(CapError::InvalidOperation) => {
                    scheduler
                        .dispatch_on(core, None, u64::MAX, 0)
                        .unwrap_or_else(|error| fail("Dispatch (idle)", error));
                }
                Err(error) => fail("Dispatch", error),
            }
        }
    }
}

#[cfg(not(target_os = "vesper"))]
fn main() {}
