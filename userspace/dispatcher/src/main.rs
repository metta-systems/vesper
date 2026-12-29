// Host builds only check that the crate builds; the dispatcher itself runs on
// Vesper.
#![cfg_attr(target_os = "vesper", no_std, no_main)]

//! The root dispatcher: the one policy that decides which Thread of each
//! core's root Scheduler runs.
//!
//! It has one Thread per online core, each dispatching its own core's root
//! Scheduler from that core's queues (its own [`root_dispatcher::Rounds`]).
//! Kickstart shares each Scheduler's record table with it and hands it a key
//! to every managed Thread and to its own Time, each one's priority and
//! cores, and every core's root Time, in its dispatch area
//! (`libdevice_driver::Dispatch`), which also holds each core's own state,
//! zeroed: a Thread pinned to a core starts on it, every other one
//! on the boot core. The
//! policy is fixed priority with round-robin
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
//! once.
//!
//! Each core publishes a steal offer (SMP-36): the Threads waiting behind the
//! one it chose, in the order it would run them, head first, each with since
//! when it has been active, together with how many busy Threads it has and
//! since when it has had more than one. When nothing can run, a core pulls
//! work ([`root_dispatcher::placement`]): from the other core with the most
//! busy Threads, crowded for two slices, it claims the Thread under that
//! core's steal cursor and takes it if it may run here, has been active for
//! two slices and did not move in the last 50 ms (SMP-37, SMP-39); otherwise
//! it skips it and looks again after a slice. It moves the Thread with the
//! owner's `MoveThread` onto a Time of this core, carries the old Time's
//! remaining budget over (the old one goes back into its core's root Time)
//! and dispatches it here. With nothing to pull it waits with nothing
//! dispatched, which lets the nucleus idle, for a slice at first and up to
//! 100 ms, then looks again.
//!
//! A Thread that starts after boot arrives through the exported
//! `dispatcher_v1.adopt` (COMPONENTS-63): the call queues it for its core,
//! whose own dispatcher Thread gives it a record slot the next time it
//! decides, which the Thread's start brings about.

#[cfg(target_os = "vesper")]
mod dispatcher {
    use {
        ::dispatcher::dispatcher_v1::{DispatcherV1, Exception},
        core::sync::atomic::{AtomicU32, AtomicU64, Ordering},
        libdevice_driver::{
            DISPATCH_CORE_BYTES, Dispatch, DriverInit, INIT_VA, MAX_DISPATCHED_THREADS,
            MOST_DISPATCHED_CORES, driver_init, local_key,
        },
        libobject::{
            CapError, KeyTableKey, RawKey, Rights, UntypedKey,
            cache::CACHE_PADDING,
            export::init_return_key,
            scheduler::{SchedulerKey, activation_mask},
            scheduler_record::{StopReason, ThreadRecord},
            thread::{ThreadReturnKey, ThreadState},
            time::TimeKey,
        },
        root_dispatcher::{
            MAX_SLOTS, Rounds,
            placement::{Backoff, active_for, movable, settled, victim},
        },
    };

    const _: () = assert!(MAX_DISPATCHED_THREADS <= MAX_SLOTS);

    libuser::entry!(main);

    /// How long a Thread runs before the dispatcher decides again.
    const SLICE_NS: u64 = 10_000_000;

    /// How many times a record read may retry before giving up.
    const SNAPSHOT_RETRIES: u32 = 1_000;

    /// Spare Times each core keeps: empty, unbound Times of that core, from
    /// earlier moves, for the next Thread moved there.
    const SPARES: usize = 8;

    /// One core's own state, in the zeroed memory Kickstart gives the cores,
    /// `DISPATCH_CORE_BYTES` apart: exactly this struct, whose alignment keeps
    /// it out of every other core's cache lines. That core's dispatcher Thread writes it; the others read it to
    /// find Threads to pull, claim from its offer and return spare Times.
    #[repr(C, align(128))]
    struct CoreState {
        /// The core's record slots: the index of the managed Thread in it,
        /// plus one (0: free). Only the core's own Thread writes it.
        slots: [AtomicU32; MAX_SLOTS + 1],
        /// The core's spare Times, as wire keys (0: none).
        spare_times: [AtomicU64; SPARES],
        /// The core's steal offer (SMP-36): the managed Threads waiting to
        /// run there, by index plus one, in the order its policy offers them,
        /// head first. Only the core's own Thread writes it.
        offers: [AtomicU32; MAX_SLOTS],
        /// For each offered Thread, since when it has been active, runnable
        /// or running without blocking (SMP-39), in nanoseconds.
        offered_since: [AtomicU64; MAX_SLOTS],
        /// The offer state: the publication's epoch in bits 63:32 (odd while
        /// the owner rewrites the offer), the steal cursor in bits 31:16 and
        /// the offer's length in bits 15:0. A pulling core claims the Thread
        /// under the cursor by moving the cursor on with a compare-and-swap,
        /// which fails if the owner republished meanwhile.
        offer_state: AtomicU64,
        /// The core's busy Threads, running or waiting to run, as its
        /// dispatcher last counted them.
        busy: AtomicU32,
        /// Since when the core has had more than one busy Thread, in
        /// nanoseconds; 0 while it has one or none (SMP-39).
        crowded_since: AtomicU64,
    }

    const _: () = assert!(align_of::<CoreState>() == CACHE_PADDING);
    // Kickstart gives each core exactly this much: a change here changes the
    // ABI constant with it.
    const _: () = assert!(size_of::<CoreState>() as u64 == DISPATCH_CORE_BYTES);

    /// Each Thread that arrived after boot (COMPONENTS-63), by index among the
    /// managed Threads; the ones before it are in the dispatch area.
    struct Arrival {
        /// The Thread, as a wire key
        thread: AtomicU64,
        /// Its priority level
        priority: AtomicU32,
        /// The cores it may run on, a `CoreSet` mask
        cores: AtomicU64,
        /// The core whose dispatcher Thread is to give it a record slot, plus
        /// one (0: it has one, or there is no such Thread). Stored last.
        waiting_for: AtomicU32,
    }

    static ARRIVALS: [Arrival; MAX_DISPATCHED_THREADS] = [const {
        Arrival {
            thread: AtomicU64::new(0),
            priority: AtomicU32::new(0),
            cores: AtomicU64::new(0),
            waiting_for: AtomicU32::new(0),
        }
    }; MAX_DISPATCHED_THREADS];

    /// How many entries of [`ARRIVALS`] are claimed.
    static ARRIVED: AtomicU32 = AtomicU32::new(0);

    /// How many arrivals are complete, for the dispatcher Threads to notice.
    static ARRIVAL_EPOCH: AtomicU32 = AtomicU32::new(0);

    /// What the dispatcher exports.
    struct Exports;

    impl DispatcherV1 for Exports {
        fn enter(_badge: u64) {
            // SAFETY: Kickstart maps the init page at `INIT_VA` in this
            // AddressSpace and writes it before starting any Thread.
            let init = unsafe { driver_init(INIT_VA) };
            init_return_key(&ThreadReturnKey::from_key(RawKey::from_wire(
                init.return_key,
            )));
        }

        fn adopt(
            thread_slot: u32,
            time_slot: u32,
            priority: u32,
            core: u32,
            cores: u64,
        ) -> Result<(), Exception> {
            // SAFETY: Kickstart maps the init page and the dispatch area and
            // writes them before it binds the dispatcher, so before anything
            // can call this.
            let (init, dispatch) = unsafe { (driver_init(INIT_VA), Dispatch::mapped()) };
            if dispatch
                .cores
                .get(core as usize)
                .is_none_or(|own| own.scheduler == 0)
            {
                return Err(Exception::NoCore { core });
            }
            let at_boot = started_at_boot(&dispatch);
            let index = ARRIVED
                .try_update(Ordering::AcqRel, Ordering::Relaxed, |arrived| {
                    (at_boot + (arrived as usize) < MAX_DISPATCHED_THREADS).then_some(arrived + 1)
                })
                .map_err(|_full| Exception::NoRoom {})? as usize
                + at_boot;
            let arrival = &ARRIVALS[index];
            arrival.thread.store(
                local_key(init.table, thread_slot).to_wire(),
                Ordering::Relaxed,
            );
            TIMES[index].store(
                local_key(init.table, time_slot).to_wire(),
                Ordering::Relaxed,
            );
            arrival.priority.store(priority, Ordering::Relaxed);
            arrival.cores.store(cores, Ordering::Relaxed);
            arrival.waiting_for.store(core + 1, Ordering::Release);
            ARRIVAL_EPOCH.fetch_add(1, Ordering::Release);
            Ok(())
        }
    }

    ::dispatcher::dispatcher_v1_export!(Exports);

    /// How many managed Threads Kickstart started: the first index an arrival
    /// takes.
    fn started_at_boot(dispatch: &Dispatch<'_>) -> usize {
        dispatch
            .cores
            .iter()
            .map(|own| usize::try_from(own.slot_count).unwrap_or(0))
            .sum()
    }

    /// Each managed Thread's own Time, as a wire key; 0 for the one Kickstart
    /// granted. Written by the core that moves the Thread, before it publishes
    /// the Thread in its record slots, and by [`Exports::adopt`].
    static TIMES: [AtomicU64; MAX_DISPATCHED_THREADS] =
        [const { AtomicU64::new(0) }; MAX_DISPATCHED_THREADS];

    /// When each managed Thread last moved, in nanoseconds; 0 for never.
    static MOVED: [AtomicU64; MAX_DISPATCHED_THREADS] =
        [const { AtomicU64::new(0) }; MAX_DISPATCHED_THREADS];

    /// The offer state's fields.
    const OFFER_CURSOR: u64 = 1 << 16;

    fn offer_epoch(state: u64) -> u64 {
        state >> 32
    }

    fn offer_cursor(state: u64) -> usize {
        usize::from(u16::try_from((state >> 16) & 0xffff).unwrap_or(0))
    }

    fn offer_len(state: u64) -> usize {
        usize::from(u16::try_from(state & 0xffff).unwrap_or(0))
    }

    /// Publish the offer of the core whose state is `own`: `offered` (managed
    /// Thread index, active since) in the order its policy chose, head first.
    fn publish_offer(own: &CoreState, offered: &[(usize, u64)]) {
        let state = &own.offer_state;
        let epoch = offer_epoch(state.load(Ordering::Relaxed));
        // Odd: rewriting, so no claim made meanwhile succeeds.
        state.store((epoch | 1) << 32, Ordering::Release);
        for ((entry, since), &(index, active)) in
            own.offers.iter().zip(&own.offered_since).zip(offered)
        {
            entry.store(u32::try_from(index + 1).unwrap_or(0), Ordering::Relaxed);
            since.store(active, Ordering::Relaxed);
        }
        let len = u64::try_from(offered.len().min(MAX_SLOTS)).unwrap_or(0);
        state.store((((epoch | 1) + 1) << 32) | len, Ordering::Release);
    }

    /// Claim the Thread under the steal cursor of the core whose state is
    /// `from`: its index and since when it has been active. `Err(true)` when
    /// the offer changed meanwhile or is being rewritten (try again soon),
    /// `Err(false)` when there is nothing left to claim.
    fn claim(from: &CoreState) -> Result<(usize, u64), bool> {
        let state = &from.offer_state;
        let seen = state.load(Ordering::Acquire);
        if offer_epoch(seen) & 1 != 0 {
            return Err(true);
        }
        let cursor = offer_cursor(seen);
        if cursor >= offer_len(seen) {
            return Err(false);
        }
        let entry = from.offers[cursor].load(Ordering::Relaxed);
        let since = from.offered_since[cursor].load(Ordering::Relaxed);
        state
            .compare_exchange(
                seen,
                seen + OFFER_CURSOR,
                Ordering::AcqRel,
                Ordering::Relaxed,
            )
            .map_err(|_changed| true)?;
        usize::try_from(entry)
            .ok()
            .and_then(|entry| entry.checked_sub(1))
            .map(|index| (index, since))
            .ok_or(true)
    }

    /// How many of the free table slots for woven Times are taken.
    static SPARE_SLOTS_TAKEN: AtomicU64 = AtomicU64::new(0);

    /// Stop on an unexpected error (`CapError` has no `Debug`).
    fn fail(what: &str, error: CapError) -> ! {
        panic!("root dispatcher: {what} failed: {:?}", error.code())
    }

    /// What every core's dispatcher Thread shares: the init page and the
    /// dispatch area's record and core table, read only, and every core's
    /// own state.
    struct Shared<'a> {
        init: &'a DriverInit,
        dispatch: Dispatch<'a>,
        stride: usize,
        capacity: usize,
        /// How many managed Threads Kickstart started; the ones from this
        /// index on are [`ARRIVALS`]
        at_boot: usize,
    }

    impl Shared<'_> {
        /// Core `core`'s record in `slot`.
        fn record(&self, core: usize, slot: usize) -> &ThreadRecord {
            let records = self.dispatch.cores[core].records;
            // SAFETY: Kickstart maps every core's record table read-only for
            // this component, 64-byte aligned, with `capacity` slots after
            // the dispatcher's own; records are read only through atomics.
            unsafe { ThreadRecord::at((records as *const u8).add(slot * self.stride)) }
        }

        /// Core `core`'s own state.
        ///
        /// # Panics
        ///
        /// If the dispatch area has no core `core`.
        fn state(&self, core: usize) -> &CoreState {
            assert!(
                core < self.dispatch.cores.len(),
                "root dispatcher: no core {core}"
            );
            let at = self.dispatch.init.core_state + core as u64 * DISPATCH_CORE_BYTES;
            // SAFETY: Kickstart maps zeroed, writable memory for each core of
            // the core table from the page-aligned `core_state` on,
            // `DISPATCH_CORE_BYTES` (a multiple of the struct's alignment)
            // apart; every bit pattern of its atomics is valid, and it is only
            // touched through them.
            unsafe { &*(at as *const CoreState) }
        }

        /// The managed Thread in `slot` of core `core`'s table, by index.
        fn index(&self, core: usize, slot: usize) -> Option<usize> {
            let entry = self.state(core).slots.get(slot)?.load(Ordering::Acquire);
            usize::try_from(entry).ok()?.checked_sub(1)
        }

        /// A key to the managed Thread of `index`.
        fn thread_key(&self, index: usize) -> RawKey {
            if index >= self.at_boot {
                return RawKey::from_wire(ARRIVALS[index].thread.load(Ordering::Relaxed));
            }
            let slot = self.dispatch.init.first_thread_key_slot + 1 + index as u64;
            local_key(self.init.table, u32::try_from(slot).unwrap_or(u32::MAX))
        }

        /// The priority level of the managed Thread of `index`.
        fn priority(&self, index: usize) -> u8 {
            if index >= self.at_boot {
                return u8::try_from(ARRIVALS[index].priority.load(Ordering::Relaxed))
                    .unwrap_or(u8::MAX);
            }
            self.dispatch.init.priorities[index].0
        }

        /// The cores the managed Thread of `index` may run on, a `CoreSet`
        /// mask.
        fn cores(&self, index: usize) -> u64 {
            if index >= self.at_boot {
                return ARRIVALS[index].cores.load(Ordering::Relaxed);
            }
            self.dispatch.init.core_sets[index].mask()
        }

        /// A free record slot of core `core`.
        fn free_slot(&self, core: usize) -> Option<usize> {
            (1..=self.capacity).find(|&slot| self.index(core, slot).is_none())
        }

        /// A key to the own Time of the managed Thread of `index`; `None` for
        /// a Thread with no Time of its own (the boot Thread).
        fn time_key(&self, index: usize) -> Option<RawKey> {
            let moved = TIMES[index].load(Ordering::Acquire);
            if moved != 0 {
                return Some(RawKey::from_wire(moved));
            }
            if self.dispatch.init.first_time_key_slot == 0 {
                return None;
            }
            let slot = self.dispatch.init.first_time_key_slot + 1 + index as u64;
            Some(local_key(
                self.init.table,
                u32::try_from(slot).unwrap_or(u32::MAX),
            ))
        }

        /// Core `core`'s root Time, with `WEAVE`.
        fn root_time(&self, core: usize) -> TimeKey {
            TimeKey::from_key(RawKey::from_wire(self.dispatch.cores[core].time))
        }

        /// Whether core `core` is online: it has a root Scheduler.
        fn online(&self, core: usize) -> bool {
            self.dispatch.cores[core].scheduler != 0
        }

        /// An empty, unbound Time of core `core`: a spare from an earlier
        /// move, or one woven from the core's root Time into a free table
        /// slot. `None` when neither is left.
        fn empty_time(&self, core: usize) -> Option<TimeKey> {
            for spare in &self.state(core).spare_times {
                let key = spare.swap(0, Ordering::AcqRel);
                if key != 0 {
                    return Some(TimeKey::from_key(RawKey::from_wire(key)));
                }
            }
            let taken = SPARE_SLOTS_TAKEN.fetch_add(1, Ordering::Relaxed);
            if taken >= self.dispatch.init.spare_slot_count {
                return None;
            }
            let slot = u32::try_from(self.dispatch.init.first_spare_slot + taken).ok()?;
            self.root_time(core)
                .split(
                    &UntypedKey::from_key(RawKey::from_wire(self.init.memory)),
                    &KeyTableKey::from_key(RawKey::from_wire(self.init.table)),
                    slot,
                    0,
                    Rights(Rights::READ | Rights::WRITE),
                )
                .ok()
                .map(TimeKey::from_key)
        }

        /// Keep `time`, an empty and unbound Time of core `core`, for the next
        /// move there; with no room left it stays unused.
        fn keep_spare(&self, core: usize, time: &TimeKey) {
            for spare in &self.state(core).spare_times {
                if spare
                    .compare_exchange(0, time.to_wire(), Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
                {
                    return;
                }
            }
        }
    }

    /// One core's dispatcher Thread: its Scheduler, its round-robin, and
    /// since when each of its Threads has been active (runnable or running
    /// without blocking; 0 while it is not), by record slot.
    struct Local<'a> {
        shared: Shared<'a>,
        core: usize,
        scheduler: SchedulerKey,
        rounds: Rounds,
        active_since: [u64; MAX_SLOTS + 1],
        /// [`ARRIVAL_EPOCH`] when this core last looked for arrivals
        arrival_epoch: u32,
    }

    /// What an idle core's look for work found.
    enum Pull {
        /// A Thread moved here.
        Moved,
        /// A crowded core offers Threads, but the one this core claimed could
        /// not move here, or the offer changed: look again after a slice.
        Watching,
        /// No core has Threads to spare: wait longer before looking again.
        Nothing,
    }

    impl Local<'_> {
        /// Give each Thread that arrived for this core a record slot
        /// (COMPONENTS-63). Its caller starts it after `adopt` returned, which
        /// activates this Thread, so it is seen here before it can run.
        fn take_arrivals(&mut self) {
            let epoch = ARRIVAL_EPOCH.load(Ordering::Acquire);
            if epoch == self.arrival_epoch {
                return;
            }
            self.arrival_epoch = epoch;
            let shared = &self.shared;
            for (index, arrival) in ARRIVALS.iter().enumerate().skip(shared.at_boot) {
                if arrival.waiting_for.load(Ordering::Acquire) as usize != self.core + 1 {
                    continue;
                }
                // Every core's table holds a record for every Thread.
                let slot = shared
                    .free_slot(self.core)
                    .expect("root dispatcher: a slot for every managed Thread");
                self.scheduler
                    .assign_record(
                        shared.thread_key(index),
                        u32::try_from(slot).unwrap_or(u32::MAX),
                    )
                    .unwrap_or_else(|error| fail("AssignRecord", error));
                self.rounds.reset(slot);
                self.active_since[slot] = 0;
                shared.state(self.core).slots[slot]
                    .store(u32::try_from(index + 1).unwrap_or(0), Ordering::Release);
                arrival.waiting_for.store(0, Ordering::Release);
            }
        }

        /// Look for a Thread to pull to this core at time `now_ns` and move it
        /// here (SMP-36 to SMP-39).
        fn pull(&mut self, now_ns: u64) -> Pull {
            let shared = &self.shared;
            // The cores crowded for two slices, by their busy Threads.
            let core_count = shared.dispatch.cores.len();
            let mut busy = [0_usize; MOST_DISPATCHED_CORES];
            for (core, count) in busy.iter_mut().enumerate().take(core_count) {
                let state = shared.state(core);
                if core != self.core
                    && shared.online(core)
                    && active_for(state.crowded_since.load(Ordering::Acquire), now_ns)
                {
                    *count = usize::try_from(state.busy.load(Ordering::Acquire)).unwrap_or(0);
                }
            }
            let Some(from) = victim(&busy[..core_count], self.core) else {
                return Pull::Nothing;
            };
            // The Thread under its steal cursor: that one or none (SMP-36).
            let (index, since) = match claim(shared.state(from)) {
                Ok(claimed) => claimed,
                Err(true) => return Pull::Watching,
                Err(false) => return Pull::Nothing,
            };
            if !movable(shared.cores(index), self.core)
                || !active_for(since, now_ns)
                || !settled(MOVED[index].load(Ordering::Relaxed), now_ns)
                || shared.time_key(index).is_none()
                || !self.take(index, from, now_ns)
            {
                // Skipped: try again later.
                return Pull::Watching;
            }
            Pull::Moved
        }

        /// Move the managed Thread of `index` from core `from` to this core
        /// at time `now_ns`; whether it moved. Its new Time, of this core,
        /// gets the old one's remaining budget, and the old one goes back into
        /// `from`'s root Time (SMP-38).
        fn take(&mut self, index: usize, from: usize, now_ns: u64) -> bool {
            let shared = &self.shared;
            let Some(old_time) = shared.time_key(index).map(TimeKey::from_key) else {
                return false;
            };
            let Some(slot) = shared.free_slot(self.core) else {
                return false;
            };
            let Some(new_time) = shared.empty_time(self.core) else {
                return false;
            };
            let moved =
                SchedulerKey::from_key(RawKey::from_wire(shared.dispatch.cores[from].scheduler))
                    .move_thread_to_core(
                        shared.thread_key(index),
                        RawKey::from_wire(shared.dispatch.cores[self.core].scheduler),
                        u32::try_from(slot).unwrap_or(u32::MAX),
                        RawKey::from_wire(new_time.to_wire()),
                    );
            if moved.is_err() {
                // It ran, blocked or moved meanwhile: the Time stays a spare.
                shared.keep_spare(self.core, &new_time);
                return false;
            }
            // The budget follows the Thread; no budget crosses cores.
            let remaining = old_time.query().map_or(0, |query| query.budget_ns);
            if shared.root_time(from).merge(&old_time).is_ok() {
                shared.keep_spare(from, &old_time);
            }
            // An infinite budget stays infinite: Transfer of `INFINITE_BUDGET`
            // from an infinite root Time makes the new Time infinite.
            if remaining != 0 {
                shared
                    .root_time(self.core)
                    .transfer(&new_time, remaining)
                    .unwrap_or_else(|error| fail("Transfer (moved budget)", error));
            }
            TIMES[index].store(new_time.to_wire(), Ordering::Release);
            MOVED[index].store(now_ns, Ordering::Relaxed);
            shared.state(self.core).slots[slot]
                .store(u32::try_from(index + 1).unwrap_or(0), Ordering::Release);
            self.rounds.reset(slot);
            self.active_since[slot] = now_ns.max(1);
            true
        }
    }

    /// One Thread per online core runs this, with the core's logical index in
    /// `x0`, over that core's root Scheduler.
    fn main(core: u64) -> ! {
        // SAFETY: Kickstart maps the init page at `INIT_VA` in this
        // AddressSpace and writes it before starting any Thread.
        let init = unsafe { driver_init(INIT_VA) };
        // SAFETY: Kickstart maps and writes the dispatch area before it binds
        // the dispatcher, and nothing writes its record or core table later.
        let dispatch = unsafe { Dispatch::mapped() };
        let index = usize::try_from(core)
            .ok()
            .filter(|&index| {
                dispatch
                    .cores
                    .get(index)
                    .is_some_and(|own| own.scheduler != 0)
            })
            .unwrap_or_else(|| panic!("root dispatcher: no core {core}"));
        let own = &dispatch.cores[index];
        let capacity = usize::try_from(dispatch.init.capacity)
            .unwrap_or(0)
            .min(MAX_SLOTS);
        let shared = Shared {
            init,
            dispatch,
            stride: usize::try_from(dispatch.init.stride).unwrap_or(usize::MAX),
            capacity,
            at_boot: started_at_boot(&dispatch),
        };
        // The Threads Kickstart started on this core, in slots 1 up.
        let started = usize::try_from(own.slot_count).unwrap_or(0).min(capacity);
        for (slot, entry) in shared
            .state(index)
            .slots
            .iter()
            .enumerate()
            .skip(1)
            .take(started)
        {
            if let Some(thread) = dispatch.index(index, slot) {
                entry.store(u32::try_from(thread + 1).unwrap_or(0), Ordering::Release);
            }
        }
        let mut this = Local {
            shared,
            core: index,
            scheduler: SchedulerKey::from_key(RawKey::from_wire(own.scheduler)),
            rounds: Rounds::new(capacity, SLICE_NS),
            active_since: [0; MAX_SLOTS + 1],
            arrival_epoch: 0,
        };

        this.scheduler
            .configure_activation(activation_mask::ALL)
            .unwrap_or_else(|error| fail("ConfigureActivation", error));

        let mut backoff = Backoff::new(SLICE_NS);
        loop {
            // The next Thread of the highest level that can run now. A slot
            // whose Thread another core took is free again. Every Thread
            // that can run is busy, and active since it last stopped
            // blocking (SMP-39).
            let now_ns = libuser::clock::now_ns().max(1);
            this.take_arrivals();
            let shared = &this.shared;
            let priority = |thread: usize| shared.priority(thread);
            let own_state = shared.state(index);
            let active_since = &mut this.active_since;
            let mut busy = [(0_usize, 0_u8); MAX_SLOTS];
            let mut busy_count = 0;
            let chosen = this.rounds.choose(|slot| {
                let thread = shared.index(index, slot)?;
                let snapshot = shared.record(index, slot).try_snapshot(SNAPSHOT_RETRIES)?;
                match snapshot.thread_state() {
                    Some(ThreadState::Donated) => {
                        own_state.slots[slot].store(0, Ordering::Release);
                        active_since[slot] = 0;
                        None
                    }
                    Some(ThreadState::Runnable) if !snapshot.awaits_budget() => {
                        if active_since[slot] == 0 {
                            active_since[slot] = now_ns;
                        }
                        if let Some(entry) = busy.get_mut(busy_count) {
                            *entry = (slot, priority(thread));
                            busy_count += 1;
                        }
                        Some((priority(thread), (thread, snapshot.generation)))
                    }
                    _ => {
                        active_since[slot] = 0;
                        None
                    }
                }
            });
            // What the idle cores see of this one: how busy it is, since when
            // it has been crowded, and its offer, the Threads waiting behind
            // the chosen one in the order it would run them, head first
            // (SMP-36).
            own_state
                .busy
                .store(u32::try_from(busy_count).unwrap_or(0), Ordering::Release);
            let crowded = &own_state.crowded_since;
            if busy_count > 1 {
                if crowded.load(Ordering::Relaxed) == 0 {
                    crowded.store(now_ns, Ordering::Release);
                }
            } else {
                crowded.store(0, Ordering::Release);
            }
            let chosen_slot = chosen.map(|(slot, _)| slot);
            let waiting = &mut busy[..busy_count];
            this.rounds.order(waiting);
            let mut offered = [(0_usize, 0_u64); MAX_SLOTS];
            let mut offered_count = 0;
            for &(slot, _) in waiting
                .iter()
                .filter(|&&(slot, _)| Some(slot) != chosen_slot)
            {
                if let (Some(thread), Some(entry)) =
                    (shared.index(index, slot), offered.get_mut(offered_count))
                {
                    *entry = (thread, this.active_since[slot]);
                    offered_count += 1;
                }
            }
            publish_offer(own_state, &offered[..offered_count]);
            let Some((slot, (thread, generation))) = chosen else {
                // Nothing can run here: pull a Thread, or wait a while with
                // nothing dispatched and look again.
                // The timer counts on the kernel's clock; the offers on this
                // component's reading of the same counter.
                let kernel_now_ns = this
                    .scheduler
                    .arm_timer(0)
                    .unwrap_or_else(|error| fail("ArmTimer", error))
                    .now_ns;
                let wait_ns = match this.pull(now_ns) {
                    Pull::Moved => {
                        backoff.reset();
                        continue;
                    }
                    // A candidate waits: see whether it has waited a slice.
                    Pull::Watching => {
                        backoff.reset();
                        SLICE_NS
                    }
                    Pull::Nothing => backoff.wait(),
                };
                this.scheduler
                    .arm_timer(kernel_now_ns.saturating_add(wait_ns))
                    .unwrap_or_else(|error| fail("ArmTimer", error));
                this.scheduler
                    .dispatch_on(core, None, u64::MAX, 0)
                    .unwrap_or_else(|error| fail("Dispatch (idle)", error));
                // Whatever woke it, the wait is over.
                this.scheduler
                    .arm_timer(0)
                    .unwrap_or_else(|error| fail("ArmTimer", error));
                continue;
            };
            backoff.reset();
            let level = this.shared.priority(thread);
            match this.scheduler.dispatch_on(
                core,
                Some(this.shared.thread_key(thread)),
                SLICE_NS,
                generation,
            ) {
                // Ran: account the run for the starvation guard. A Thread
                // that blocked (or exited or faulted) starts over; one that
                // was preempted or yielded keeps adding up.
                Ok(_) => {
                    if let Some(snapshot) = this
                        .shared
                        .record(index, slot)
                        .try_snapshot(SNAPSHOT_RETRIES)
                    {
                        let blocked = matches!(
                            snapshot.stop_reason(),
                            Some(StopReason::Blocked | StopReason::Exited | StopReason::Faulted)
                        );
                        this.rounds.ran(slot, level, snapshot.run_time_ns, blocked);
                        // A Thread that blocked is active again only once it
                        // wakes.
                        if blocked {
                            this.active_since[slot] = 0;
                        }
                    }
                }
                // The Thread changed between the read and the call (look
                // again).
                Err(CapError::StaleGeneration { .. }) => {}
                // It cannot be dispatched right now. Another core took it:
                // look again. Otherwise wait for something to change rather
                // than choose it again.
                Err(CapError::InvalidOperation) => {
                    let taken = this
                        .shared
                        .record(index, slot)
                        .try_snapshot(SNAPSHOT_RETRIES)
                        .is_some_and(|snapshot| {
                            snapshot.thread_state() == Some(ThreadState::Donated)
                        });
                    if !taken {
                        this.scheduler
                            .dispatch_on(core, None, u64::MAX, 0)
                            .unwrap_or_else(|error| fail("Dispatch (idle)", error));
                    }
                }
                Err(error) => fail("Dispatch", error),
            }
        }
    }
}

#[cfg(not(target_os = "vesper"))]
fn main() {}
