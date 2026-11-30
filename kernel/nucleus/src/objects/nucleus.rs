use {
    crate::{
        api::wake_waiter,
        objects::{
            Activations, ArchObjects, EventCount, KeyTable, Notification, PendingPool, Scheduler,
            Thread, Time, WaitSet,
            access::ObjectId,
            arch::ArchPools,
            arch_objects::{AddressSpaceId, AddressSpaceObject, PageTableId},
            carved::{Carved, CarvedId},
            completion::{PendingKind, PendingState},
            core_record::ThisCore,
            event_count::AdvanceOutcome,
            fp::FpUnit,
            irq::IrqTable,
            key_table::KeyTableBinding,
            scheduler::Region,
            thread::{ExecutionContext, RecordSlot, ThreadId},
            time::{ns_to_ticks_ceil, ticks_to_ns_ceil},
            timers::SchedulerTimers,
        },
    },
    libaddress::PhysAddr,
    libcpu::smp::MAX_CPUS,
    libobject::{
        CapError,
        scheduler::{activation_mask, activation_reason},
        scheduler_record::{
            BlockReason, FLAG_AWAITING_BUDGET, FLAG_DISPATCHER, FLAG_HAS_TIME, FpTotals, NO_CPU,
            SCHEDULER_SLOT, SchedulerRecord, SchedulerSnapshot, StopReason, ThreadRecord,
            ThreadSnapshot,
        },
        syscall_status,
        thread::ThreadState,
    },
};

/// The kernel's pointer to the physical memory at `paddr`, through the
/// direct map.
#[cfg(not(test))]
pub(crate) fn kernel_window(paddr: u64) -> *mut u8 {
    PhysAddr::new(paddr).user_to_kernel().as_mut_ptr::<u8>()
}

/// The unit-test binaries run without translation, where physical and kernel
/// addresses coincide.
#[cfg(test)]
pub(crate) fn kernel_window(paddr: u64) -> *mut u8 {
    paddr as *mut u8
}

// ┌─────────────────────────────────────────────────────────────────────┐
// │                    KERNEL TYPE STRUCTURE                            │
// ├─────────────────────────────────────────────────────────────────────┤
// │                                                                     │
// │  Kernel<A: ArchObjects>                                             │
//  │  │                                                                  │
//  │  ├── pools: KernelPools<A>                                          │
//  │  │   ├── untypeds: ObjectPool<Untyped>                              │
//  │  │   ├── threads: carved by Retype                                  │
//  │  │   ├── keytables: carved by Retype (no pool; see api::untyped)     │
//  │  │   ├── notifications, event_counts, times: carved by Retype     │
//  │  │   │                                                              │
//  │  │   └── arch: ArchPools<A>                                         │
//  │  │       ├── frames: inline regions (no pool)                       │
//  │  │       ├── page_tables, address_spaces: carved by Retype/boot     │
//  │  │       ├── asid_pools: ObjectPool<A::ASIDPool>                    │
//  │  │       └── asid_controls: reserved with the kind                   │
//  │  │                                                                  │
//  │  ├── current_thread: Option<ThreadId>                              │
//  │  └── pending: PendingPool  │
//  │                                                                     │
//  └─────────────────────────────────────────────────────────────────┘

// ═══════════════════════════════════════════════════════════════════
// UNIFIED KERNEL OBJECT MANAGEMENT
// ═══════════════════════════════════════════════════════════════════

/// All kernel object pools - both core and architecture-specific
pub struct NucleusPools<A: ArchObjects> {
    // ─── Core Object Pools ───
    // pub untypeds: ObjectPool<Untyped>,
    // Threads, Notifications, EventCounts and Times are carved from Untyped
    // memory by Retype and named by their carved identity.

    // ─── Architecture-Specific Pools ───
    pub arch: ArchPools<A>,
}

/// Complete nucleus state (parameterized by architecture)
pub struct Nucleus<A: ArchObjects> {
    /// All object pools
    pub pools: NucleusPools<A>,
    /// The running core's scheduling state and totals, in its per-core record.
    pub this_core: ThisCore,
    /// Pending-invocation records for blocked callers.
    /// Bounded kernel-private storage: the closed-wait identity for blocked invocations.
    pub pending: PendingPool,
    /// The activated dispatchers of each core, by logical index: the minimal
    /// "run someone else" substrate. A Scheduler's dispatcher is on its
    /// core's list. Kernel mechanism only: scheduling policy stays in
    /// userspace.
    pub activations: [Activations; MAX_CPUS],
    /// The interrupt lines' records: live `IRQHandler`s and their bindings.
    pub irq_table: IrqTable,
    /// Preemption-timer ticks taken since boot.
    pub ticks: u64,
    /// The dispatchers' armed timers (`Scheduler.ArmTimer`), each counted
    /// by its Scheduler's core.
    pub timers: SchedulerTimers,
}

/// A Thread that a dispatcher's `Dispatch` runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dispatched {
    /// The dispatched Thread.
    pub thread: ThreadId,
    /// The Scheduler whose dispatcher dispatched it.
    pub scheduler: CarvedId,
    /// The counter value at which its limit is reached, if it has one.
    pub deadline_ticks: Option<u64>,
}

// ═══════════════════════════════════════════════════════════════════
// KERNEL INTEGRATION
// ═══════════════════════════════════════════════════════════════════

impl<A: ArchObjects> Nucleus<A> {
    /// The logical index of the core running the nucleus now: the one in its
    /// per-core record (SMP-6).
    #[expect(
        clippy::unused_self,
        reason = "the core is the caller's, not the Nucleus's; kept with its peers"
    )]
    pub fn current_cpu(&self) -> usize {
        super::core_record::current().index as usize
    }

    /// Monotonic time since the counter started, from the kernel-owned
    /// physical counter.
    #[expect(clippy::unused_self)]
    pub fn current_time_ns(&self) -> u64 {
        crate::timer::now_ns()
    }

    /// The kernel-owned physical counter, in ticks.
    #[expect(clippy::unused_self)]
    pub fn counter_ticks(&self) -> u64 {
        crate::timer::counter()
    }

    /// The counter frequency, in Hz.
    #[expect(clippy::unused_self)]
    pub fn counter_frequency(&self) -> u64 {
        crate::timer::frequency()
    }

    /// Counter ticks `id` has executed as of its last charge; `None` when
    /// the identity no longer names a live Thread. The interval of a Thread
    /// that is running now is charged when it is next switched away from or
    /// ticked.
    pub fn run_time_ticks(&self, id: ThreadId) -> Option<u64> {
        self.thread(id).map(|thread| thread.run_time_ticks)
    }

    /// Nanoseconds `id` has executed as of its last charge, rounded up.
    pub fn run_time_ns(&self, id: ThreadId) -> Option<u64> {
        let frequency = self.counter_frequency();
        self.run_time_ticks(id)
            .map(|ticks| ticks_to_ns_ceil(ticks, frequency))
    }

    /// The bound Time of the Thread `id`, if it has one that still
    /// validates.
    fn thread_time(&mut self, id: ThreadId) -> Option<&mut Time> {
        let time = self.thread(id)?.time?;
        // SAFETY: the recorded identity was a live carved Time when
        // `Scheduler.ConfigureThread` bound it; validation checks its header
        // first, and the kernel lock serializes every access, so this is the
        // only reference to the Time while `self` is borrowed.
        unsafe { Carved::<Time>::validate(time).ok().map(|time| &mut *time) }
    }

    /// Whether the Thread `id` has a bound Time that is exhausted. A Thread
    /// with no bound Time is never exhausted.
    pub fn thread_exhausted(&mut self, id: ThreadId) -> bool {
        let frequency = self.counter_frequency();
        self.thread_time(id)
            .is_some_and(|time| time.is_exhausted(frequency))
    }

    /// Charge the interval since `current_since_ticks` to the Thread
    /// `current`: its kernel-private run time and, if it has one, its bound
    /// Time. Restarts the interval at now and returns the ticks charged.
    pub fn charge_current(&mut self, current: ThreadId) -> u64 {
        let now = self.counter_ticks();
        let elapsed = now.saturating_sub(self.this_core.current_since_ticks);
        self.this_core.current_since_ticks = now;
        if let Some(thread) = self.thread_mut(current) {
            thread.run_time_ticks = thread.run_time_ticks.saturating_add(elapsed);
        }
        if let Some(time) = self.thread_time(current) {
            time.charge(elapsed);
        }
        elapsed
    }

    /// The `Scheduler` behind `id`, if it still validates.
    #[allow(
        clippy::unused_self,
        reason = "ties the Scheduler borrow to the Nucleus"
    )]
    pub(crate) fn scheduler_mut(&mut self, id: CarvedId) -> Option<&mut Scheduler> {
        // SAFETY: Scheduler identities name carved records that are never
        // freed; validation checks the header, and the kernel lock
        // serializes every access, so this is the only reference to the
        // Scheduler while `self` is borrowed.
        unsafe { Carved::<Scheduler>::validate(id).ok().map(|s| &mut *s) }
    }

    /// The Scheduler whose bound dispatcher runs the Thread `id`, if there
    /// is one and `id` is not the dispatcher itself. Such a Thread waits to
    /// be dispatched.
    pub fn dispatching_scheduler(&mut self, id: ThreadId) -> Option<CarvedId> {
        let scheduler = self.thread(id)?.scheduler?;
        let dispatcher = self.scheduler_mut(scheduler)?.dispatcher()?;
        (dispatcher != id).then_some(scheduler)
    }

    /// The logical core whose run state holds `scheduler`'s dispatcher and
    /// timer: the Scheduler's own core, or this one for a Scheduler that has
    /// none yet.
    pub(crate) fn scheduler_core(&mut self, scheduler: CarvedId) -> usize {
        let core = self
            .scheduler_mut(scheduler)
            .and_then(|scheduler| scheduler.core());
        core.unwrap_or_else(|| self.current_cpu())
    }

    /// The logical core of the Thread `id`'s Scheduler, or this one for a
    /// Thread outside every Scheduler.
    fn thread_core(&mut self, id: ThreadId) -> usize {
        match self.thread(id).and_then(|thread| thread.scheduler) {
            Some(scheduler) => self.scheduler_core(scheduler),
            None => self.current_cpu(),
        }
    }

    /// The activated dispatchers of the core running the nucleus now.
    pub fn local_activations(&mut self) -> &mut Activations {
        let core = self.current_cpu();
        &mut self.activations[core]
    }

    /// This core's bit in a core mask.
    fn this_core_bit(&self) -> u32 {
        u32::try_from(self.current_cpu())
            .ok()
            .and_then(|core| 1_u32.checked_shl(core))
            .unwrap_or(0)
    }

    /// This core enters a Thread in `address_space` (selected, or migrated
    /// there by a call or a return): it holds and runs that `AddressSpace`
    /// from now on, and no longer the one it held before (SMP-22).
    pub(crate) fn enter_address_space(&mut self, address_space: AddressSpaceId) {
        let bit = self.this_core_bit();
        if let Some(previous) = self
            .this_core
            .installed_address_space
            .filter(|&previous| previous != address_space)
            && let Some(object) = self.address_space_mut(previous)
        {
            let core_use = object.core_use_mut();
            core_use.installed &= !bit;
            core_use.running &= !bit;
        }
        if let Some(object) = self.address_space_mut(address_space) {
            let core_use = object.core_use_mut();
            core_use.installed |= bit;
            core_use.running |= bit;
        }
        self.this_core.installed_address_space = Some(address_space);
    }

    /// The Thread this core ran stopped: it runs nothing of the
    /// `AddressSpace` it still holds.
    pub(crate) fn stop_running_address_space(&mut self) {
        let bit = self.this_core_bit();
        if let Some(held) = self.this_core.installed_address_space
            && let Some(object) = self.address_space_mut(held)
        {
            object.core_use_mut().running &= !bit;
        }
    }

    /// Let go of the `AddressSpace` this idle core still holds, at a Stop:
    /// whether it held one, so the caller turns `TTBR0` walks off before the
    /// kernel lock is released.
    pub fn let_go_of_address_space(&mut self) -> bool {
        if self.this_core.current_thread.is_some() {
            return false;
        }
        let Some(held) = self.this_core.installed_address_space.take() else {
            return false;
        };
        let bit = self.this_core_bit();
        if let Some(object) = self.address_space_mut(held) {
            let core_use = object.core_use_mut();
            core_use.installed &= !bit;
            core_use.running &= !bit;
        }
        true
    }

    /// Whether no other core uses `address_space`, before its ASID or root
    /// is released (SMP-23, SMP-24): `Ok(true)` when none holds it;
    /// `Ok(false)` while idle cores still hold it, which are sent a Stop once
    /// and let go of it (the caller retries); `InvalidOperation` while one of
    /// its Threads runs on another core, which userspace must stop first.
    pub(crate) fn quiesce_address_space(
        &mut self,
        address_space: AddressSpaceId,
    ) -> Result<bool, CapError> {
        let others = !self.this_core_bit();
        let object = self
            .address_space_mut(address_space)
            .ok_or(CapError::InvalidAddressSpace)?;
        let core_use = object.core_use_mut();
        if core_use.running & others != 0 {
            core_use.stopping = false;
            return Err(CapError::InvalidOperation);
        }
        let holding = core_use.installed & others;
        if holding == 0 {
            core_use.stopping = false;
            return Ok(true);
        }
        if !core_use.stopping {
            core_use.stopping = true;
            super::core_record::send_ipis(holding, super::core_record::IPI_STOP);
        }
        Ok(false)
    }

    /// Queue `dispatcher` at the front of `core`'s activations, so it runs
    /// next there. On this core the running Thread is preempted on the way
    /// out of the kernel; another core is sent `IPI_RESCHEDULE`, and does the
    /// same when it takes it (SMP cross-core activation).
    fn activate_on(&mut self, core: usize, dispatcher: ThreadId) {
        self.activations[core].push_front(dispatcher);
        if core == self.current_cpu() {
            self.this_core.preempt_requested = true;
        } else if let Ok(cpu) = u32::try_from(core)
            && cpu < u32::BITS
        {
            super::core_record::send_ipis(1 << cpu, super::core_record::IPI_RESCHEDULE);
        }
    }

    /// Bring this core's `dispatched` up to date after another core activated
    /// a dispatcher here (this core took its `IPI_RESCHEDULE`), as that core
    /// does for an activation on its own: a `Dispatch` the activation
    /// completed leaves nothing dispatched, and a child dispatcher activated
    /// within its grant goes on running under the parent's limit. The other
    /// core changed only the Schedulers and this core's activations, so
    /// everything is read from them.
    pub fn settle_dispatched(&mut self) {
        if let Some(dispatched) = self.this_core.dispatched
            && self
                .scheduler_mut(dispatched.scheduler)
                .is_none_or(|scheduler| scheduler.parked().is_none())
        {
            self.this_core.dispatched = None;
        }
        let Some(front) = self.local_activations().peek() else {
            return;
        };
        let Some(child) = self.thread(front).and_then(|thread| thread.dispatches) else {
            return;
        };
        if let Some(object) = self.scheduler_mut(child)
            && let (Some(parent), Some(grant)) = (object.parent(), object.grant())
        {
            self.this_core.dispatched = Some(Dispatched {
                thread: front,
                scheduler: parent,
                deadline_ticks: grant.deadline_ticks,
            });
        }
    }

    /// Raise activation `reasons` for the dispatcher of `scheduler`.
    /// `mask_bit` is the activation-mask bit that selects the event, or 0
    /// for an event that always activates. A dispatcher that dispatched
    /// nothing is activated by any event, whatever the mask. A waiting
    /// dispatcher's `Dispatch` call completes and the dispatcher is queued to
    /// run next; otherwise the reasons stay pending for its next `Dispatch`.
    ///
    /// A child Scheduler's activation depends on whether its domain is
    /// running, that is, whether its parent's grant is in force. With a
    /// grant, the dispatcher runs at once, within it. Without one the
    /// dispatcher is an ordinary Thread of the parent that has become
    /// runnable: its record is published, and the parent's dispatcher is
    /// activated only if the parent's mask asks for it. A child never forces
    /// its parent.
    pub fn request_activation(&mut self, scheduler: CarvedId, reasons: u64, mask_bit: u64) {
        let Some(object) = self.scheduler_mut(scheduler) else {
            return;
        };
        let waiting_idle = object.parked().is_some_and(|(_record, idle)| idle);
        if mask_bit != 0 && object.activation_mask() & mask_bit == 0 && !waiting_idle {
            return;
        }
        object.add_pending(reasons);
        let Some(record) = object.take_parked() else {
            return;
        };
        let bits = object.take_pending();
        let (dispatcher, events) = (object.dispatcher(), object.events());
        let (parent, grant) = (object.parent(), object.grant());
        if self
            .pending
            .complete_with_status(record, syscall_status::SUCCESS, bits, events)
            .is_err()
        {
            return;
        }
        // Another core's state is that core's own: it settles its
        // `dispatched` when it takes the IPI (`settle_dispatched`).
        let core = self.scheduler_core(scheduler);
        let local = core == self.current_cpu();
        if local
            && self
                .this_core
                .dispatched
                .is_some_and(|dispatched| dispatched.scheduler == scheduler)
        {
            self.this_core.dispatched = None;
        }
        let Some(dispatcher) = dispatcher else {
            return;
        };
        match (parent, grant) {
            // The domain is not running: the parent decides when its
            // dispatcher, now runnable, gets the CPU.
            (Some(_), None) => {
                self.make_runnable(dispatcher);
            }
            (parent, grant) => {
                self.activate_on(core, dispatcher);
                // Within a grant the parent's limit goes on applying to the
                // dispatcher.
                if local && let (Some(parent), Some(grant)) = (parent, grant) {
                    self.this_core.dispatched = Some(Dispatched {
                        thread: dispatcher,
                        scheduler: parent,
                        deadline_ticks: grant.deadline_ticks,
                    });
                }
            }
        }
    }

    /// The parent's grant to the child Scheduler `child` ends: the child
    /// dispatcher's parked `Dispatch` completes with `LIMIT`, which makes it a
    /// woken Thread of the parent, and the parent's dispatcher is activated
    /// with `LIMIT`. The child's Threads keep their state.
    pub fn end_grant(&mut self, child: CarvedId) {
        let Some(object) = self.scheduler_mut(child) else {
            return;
        };
        if object.grant().is_none() {
            return;
        }
        object.set_grant(None);
        let parent = object.parent();
        let parked = object.take_parked();
        let pending = object.take_pending();
        let (dispatcher, events) = (object.dispatcher(), object.events());
        if let Some(record) = parked
            && self
                .pending
                .complete_with_status(
                    record,
                    syscall_status::SUCCESS,
                    pending | activation_reason::LIMIT,
                    events,
                )
                .is_ok()
            && let Some(dispatcher) = dispatcher
        {
            self.publish_thread(dispatcher, false);
        }
        if self
            .this_core
            .dispatched
            .is_some_and(|dispatched| dispatched.scheduler == child)
        {
            self.this_core.dispatched = None;
        }
        self.publish_scheduler_record(child);
        if let Some(parent) = parent {
            self.request_activation(parent, activation_reason::LIMIT, 0);
        }
    }

    /// The parent dispatched the dispatcher of the child Scheduler `child`:
    /// its grant runs until `deadline_ticks` (no limit for `None`), and the
    /// child sees when it ends in its record.
    pub fn set_child_grant(&mut self, child: CarvedId, deadline_ticks: Option<u64>) {
        if let Some(object) = self.scheduler_mut(child) {
            object.set_grant(Some(crate::objects::scheduler::Grant { deadline_ticks }));
            self.publish_scheduler_record(child);
        }
    }

    /// The grant of the child Scheduler `thread` is the dispatcher of ends
    /// because that dispatcher left the CPU without handing it to one of its
    /// Threads (it was preempted, blocked or waits idle). Nothing is
    /// completed: the dispatcher is not parked in a nested `Dispatch`.
    pub fn drop_grant_of(&mut self, thread: ThreadId) {
        let Some(child) = self.thread(thread).and_then(|thread| thread.dispatches) else {
            return;
        };
        if let Some(object) = self.scheduler_mut(child)
            && object.grant().is_some()
        {
            object.set_grant(None);
            self.publish_scheduler_record(child);
        }
    }

    /// The Thread `id` became runnable (it started, its wait completed, or it
    /// was resumed): publish that, and tell its Scheduler's dispatcher if the
    /// activation mask asks for it. Nothing here runs a Thread; only a
    /// dispatcher does. A Thread whose bound Time is exhausted waits for
    /// budget; a suspended Thread, one of a Scheduler with no dispatcher, and
    /// one outside every Scheduler are published and wait.
    pub fn make_runnable(&mut self, id: ThreadId) {
        let managed = self.dispatching_scheduler(id);
        if self.thread_exhausted(id) {
            if let Some(thread) = self.thread_mut(id) {
                thread.awaiting_budget = true;
            }
            self.publish_thread(id, false);
            return;
        }
        self.publish_thread(id, false);
        // A suspended Thread records the wakeup in itself and nothing more:
        // nobody is told it could run. A Scheduler with no dispatcher has no
        // execution authority yet, so its Threads wait too.
        let suspended = self.thread(id).is_some_and(|thread| thread.suspended);
        if suspended {
            return;
        }
        if let Some(scheduler) = managed {
            self.request_activation(
                scheduler,
                activation_reason::EVENT,
                activation_mask::THREAD_RUNNABLE,
            );
        } else if self.is_top_dispatcher(id) {
            // The root dispatcher itself, woken from a wait of its own (not a
            // `Dispatch`): nobody dispatches the dispatcher, so it runs next.
            let core = self.thread_core(id);
            self.activate_on(core, id);
        }
    }

    /// Whether `id` is the bound dispatcher of the Scheduler it belongs to,
    /// that is, of a Scheduler with no parent to dispatch it.
    fn is_top_dispatcher(&mut self, id: ThreadId) -> bool {
        let Some(scheduler) = self.thread(id).and_then(|thread| thread.scheduler) else {
            return false;
        };
        self.scheduler_mut(scheduler)
            .is_some_and(|scheduler| scheduler.dispatcher() == Some(id))
    }

    /// `Scheduler.MoveThread`: move the Thread `id` to the Scheduler
    /// `destination`, linking it to `slot` of that Scheduler's table. The
    /// caller has checked that the move is between a Scheduler and its direct
    /// child. The Thread must be started and not running, dispatched or a
    /// dispatcher; every check precedes the change. The
    /// record it leaves ends as `Donated`; its wait, completion and Time move
    /// with it, and if it can run the new Scheduler is told as for any
    /// wakeup.
    pub fn move_thread(
        &mut self,
        id: ThreadId,
        destination: CarvedId,
        slot: u32,
        rebind: Option<CarvedId>,
    ) -> Result<(), CapError> {
        let thread = self.thread(id).ok_or(CapError::InvalidOperation)?;
        let owner = thread.scheduler.ok_or(CapError::InvalidOperation)?;
        let started = matches!(
            thread.context,
            ExecutionContext::NotStarted { .. }
                | ExecutionContext::Preempted { .. }
                | ExecutionContext::Parked { .. }
        );
        if !started
            || owner == destination
            || thread.running_on.is_some()
            || thread.retiring
            // A child Scheduler's dispatcher is the one Thread another core
            // can hold queued and named as dispatched while it is off the
            // CPU (activated within its grant, not yet entered); this core's
            // own state, checked below, does not show that.
            || thread.dispatches.is_some()
            || self.this_core.current_thread == Some(id)
            || [self.this_core.dispatched, self.this_core.dispatch_next]
                .into_iter()
                .flatten()
                .any(|dispatched| dispatched.thread == id)
        {
            return Err(CapError::InvalidOperation);
        }
        if self
            .scheduler_mut(owner)
            .is_none_or(|owner| owner.dispatcher() == Some(id))
        {
            return Err(CapError::InvalidOperation);
        }
        let covered = self
            .scheduler_mut(destination)
            .is_some_and(|destination| destination.covers_thread_slot(slot));
        if !covered {
            return Err(CapError::InvalidOperation);
        }

        // Commit. The old record says where the Thread went; the new one
        // starts from the Thread's state as it is.
        self.publish_thread_with(id, Some(ThreadState::Donated));
        self.leave_scheduler(id);
        if let Some(thread) = self.thread_mut(id) {
            thread.scheduler = Some(destination);
            thread.record = None;
        }
        self.join_scheduler(id, destination);
        if let Some(time) = rebind {
            let core = self.scheduler_core(destination);
            self.rebind_moved_thread(id, time, core);
        }
        self.assign_record(id, destination, slot)?;
        let ready = self.thread(id).is_some_and(|thread| {
            !thread.suspended
                && match thread.context {
                    ExecutionContext::NotStarted { .. } | ExecutionContext::Preempted { .. } => {
                        true
                    }
                    ExecutionContext::Parked { record, .. } => matches!(
                        self.pending.state(record),
                        Ok(PendingState::Completed { .. })
                    ),
                    _ => false,
                }
        });
        if ready {
            self.make_runnable(id);
        }
        Ok(())
    }

    /// A cross-core move (SMP-9, SMP-10): the Thread `id` leaves its
    /// Time, with whatever budget it holds, to the source, no longer bound,
    /// and is bound to `time`, of the destination `core`, which
    /// from now on counts the timeout of its wait, if it has one (and is told
    /// to program its timer for it).
    fn rebind_moved_thread(&mut self, id: ThreadId, time: CarvedId, core: usize) {
        let old = self.thread(id).and_then(|thread| thread.time);
        // SAFETY: Time identities name carved records that are never freed;
        // validation checks the header, and the kernel lock serializes
        // access, so these are the only references to the Times.
        unsafe {
            if let Some(old) = old.and_then(|old| Carved::<Time>::validate(old).ok()) {
                (*old).unbind();
            }
            if let Ok(new) = Carved::<Time>::validate(time) {
                (*new).bind(id);
            }
        }
        let parked = self.thread_mut(id).and_then(|thread| {
            thread.time = Some(time);
            // Whether it waits for budget is decided again, against the new
            // Time, when it is announced.
            thread.awaiting_budget = false;
            match thread.context {
                ExecutionContext::Parked { record, .. } => Some(record),
                _ => None,
            }
        });
        if let Some(record) = parked
            && self.pending.retag_deadline(record, core)
            && core != self.current_cpu()
            && let Ok(cpu) = u32::try_from(core)
            && cpu < u32::BITS
        {
            super::core_record::send_ipis(1 << cpu, super::core_record::IPI_TIMER);
        }
    }

    /// The Thread `id` joins `scheduler`'s list of owned Threads.
    pub fn join_scheduler(&mut self, id: ThreadId, scheduler: CarvedId) {
        let Some(owner) = self.scheduler_mut(scheduler) else {
            return;
        };
        owner.thread_joined();
        let first = owner.first_thread();
        owner.set_first_thread(Some(id));
        if let Some(thread) = self.thread_mut(id) {
            thread.owner_next = first;
        }
    }

    /// The Thread `id` is going away, or moving: its Scheduler stops
    /// counting it and drops it from the list of owned Threads.
    pub fn leave_scheduler(&mut self, id: ThreadId) {
        let Some(thread) = self.thread(id) else {
            return;
        };
        let (scheduler, next) = (thread.scheduler, thread.owner_next);
        let Some(scheduler) = scheduler else {
            return;
        };
        let Some(owner) = self.scheduler_mut(scheduler) else {
            return;
        };
        owner.thread_left();
        let mut cursor = owner.first_thread();
        if cursor == Some(id) {
            owner.set_first_thread(next);
        } else {
            while let Some(current) = cursor {
                let following = self.thread(current).and_then(|thread| thread.owner_next);
                if following == Some(id) {
                    if let Some(thread) = self.thread_mut(current) {
                        thread.owner_next = next;
                    }
                    break;
                }
                cursor = following;
            }
        }
        if let Some(thread) = self.thread_mut(id) {
            thread.owner_next = None;
        }
    }

    /// The dispatcher of the child Scheduler `child` faulted or was
    /// retired. The child has no dispatcher now, so its Threads would have
    /// nobody to dispatch them: every one that can be is suspended (its
    /// state, waits and Time kept), the child's grant and timer end, and the
    /// parent's dispatcher is activated with `SCHED_DOMAIN_FAILED`. The parent can
    /// retire the child, bind a new dispatcher or resume the Threads.
    pub fn fail_domain(&mut self, child: CarvedId) {
        if let Some(parent) = self.fail_domain_state(child) {
            self.request_activation(parent, activation_reason::SCHED_DOMAIN_FAILED, 0);
        }
    }

    /// [`Self::fail_domain`] without the activation, for a caller that
    /// reports the parent's activation itself: the parent, if the child
    /// had a dispatcher to lose.
    pub fn fail_domain_state(&mut self, child: CarvedId) -> Option<CarvedId> {
        let object = self.scheduler_mut(child)?;
        let parent = object.parent()?;
        object.dispatcher()?;
        object.unbind_dispatcher();
        object.set_grant(None);
        let mut cursor = object.first_thread();
        self.timers.disarm(child);
        while let Some(thread) = cursor {
            cursor = self.thread(thread).and_then(|thread| thread.owner_next);
            // Illegal states (never started, faulted, running) stay as they are.
            let _suspended = self.suspend_thread(thread);
        }
        self.publish_scheduler_record(child);
        Some(parent)
    }

    /// `Thread.Suspend`: take the Thread `id` out of scheduling without
    /// touching its saved state, its pending wait or its Time. Legal for a
    /// Thread that is runnable (not yet run, or preempted) or blocked, other
    /// than the caller and a bound dispatcher.
    pub fn suspend_thread(&mut self, id: ThreadId) -> Result<(), CapError> {
        let thread = self.thread(id).ok_or(CapError::InvalidOperation)?;
        let legal = !thread.suspended
            && matches!(
                thread.context,
                ExecutionContext::NotStarted { .. }
                    | ExecutionContext::Preempted { .. }
                    | ExecutionContext::Parked { .. }
            );
        let scheduler = thread.scheduler;
        if !legal || self.this_core.current_thread == Some(id) {
            return Err(CapError::InvalidOperation);
        }
        if let Some(scheduler) = scheduler.and_then(|scheduler| self.scheduler_mut(scheduler))
            && scheduler.dispatcher() == Some(id)
        {
            return Err(CapError::InvalidOperation);
        }
        if let Some(thread) = self.thread_mut(id) {
            thread.suspended = true;
        }
        if self
            .this_core
            .dispatched
            .is_some_and(|dispatched| dispatched.thread == id)
        {
            self.this_core.dispatched = None;
        }
        self.publish_thread(id, false);
        Ok(())
    }

    /// `Thread.Resume`: end a suspension. A Thread still waiting for its
    /// wait to complete goes back to blocked; any other becomes runnable as
    /// an ordinary wakeup would make it.
    pub fn resume_thread(&mut self, id: ThreadId) -> Result<(), CapError> {
        let thread = self.thread(id).ok_or(CapError::InvalidOperation)?;
        if !thread.suspended {
            return Err(CapError::InvalidOperation);
        }
        let still_waiting = match thread.context {
            ExecutionContext::Parked { record, .. } => !matches!(
                self.pending.state(record),
                Ok(PendingState::Completed { .. })
            ),
            _ => false,
        };
        if let Some(thread) = self.thread_mut(id) {
            thread.suspended = false;
        }
        if still_waiting {
            self.publish_thread(id, false);
        } else {
            self.make_runnable(id);
        }
        Ok(())
    }

    /// Make the Thread `id`, which a tick just stopped, runnable again.
    /// A Thread a dispatcher runs waits for its next dispatch; the
    /// dispatcher has already been activated.
    pub fn requeue_preempted(&mut self, id: ThreadId) {
        if self.dispatching_scheduler(id).is_none() {
            self.make_runnable(id);
            return;
        }
        if self.thread_exhausted(id)
            && let Some(thread) = self.thread_mut(id)
        {
            thread.awaiting_budget = true;
        }
        self.publish_thread(id, false);
    }

    /// Budget arrived in the Time bound to the Thread `id`: if it was waiting
    /// for budget and the Time is no longer exhausted, publish that, and
    /// activate its dispatcher if the mask asks for time availability.
    pub fn budget_arrived(&mut self, id: ThreadId) {
        let waiting = self.thread(id).is_some_and(|thread| thread.awaiting_budget);
        if !waiting || self.thread_exhausted(id) {
            return;
        }
        if let Some(thread) = self.thread_mut(id) {
            thread.awaiting_budget = false;
        }
        self.publish_thread(id, false);
        let suspended = self.thread(id).is_some_and(|thread| thread.suspended);
        if let Some(scheduler) = self.dispatching_scheduler(id)
            && !suspended
        {
            self.request_activation(
                scheduler,
                activation_reason::EVENT,
                activation_mask::TIME_AVAILABLE,
            );
        }
    }

    /// Bind `thread` as the dispatcher of `scheduler` and start it. Its
    /// Threads run only when dispatched from now on. The dispatcher runs next.
    ///
    /// A child Scheduler's dispatcher is a Thread of its parent: it must have
    /// been configured by the parent, is not started by the bind, and runs
    /// when the parent dispatches it. Only a Scheduler that has been adopted
    /// can bind one.
    pub fn bind_dispatcher(
        &mut self,
        scheduler: CarvedId,
        thread: ThreadId,
    ) -> Result<(), CapError> {
        let object = self
            .scheduler_mut(scheduler)
            .ok_or(CapError::InvalidOperation)?;
        let (is_root, parent) = (object.is_root(), object.parent());
        let owner = self
            .thread(thread)
            .ok_or(CapError::InvalidOperation)?
            .scheduler;
        if self
            .thread(thread)
            .is_some_and(|thread| thread.dispatches.is_some())
        {
            return Err(CapError::InvalidOperation);
        }
        if !is_root {
            let parent = parent.ok_or(CapError::InvalidOperation)?;
            if owner != Some(parent)
                || !matches!(
                    self.thread(thread).map(|thread| thread.context),
                    Some(ExecutionContext::Configured { .. })
                )
            {
                return Err(CapError::InvalidOperation);
            }
            self.scheduler_mut(scheduler)
                .ok_or(CapError::InvalidOperation)?
                .bind_dispatcher(thread)?;
            if let Some(thread_object) = self.thread_mut(thread) {
                thread_object.dispatches = Some(scheduler);
            }
            self.publish_thread(thread, false);
            return Ok(());
        }
        if owner != Some(scheduler) {
            return Err(CapError::InvalidOperation);
        }
        let ExecutionContext::Configured { saved } = self
            .thread(thread)
            .ok_or(CapError::InvalidOperation)?
            .context
        else {
            return Err(CapError::InvalidOperation);
        };
        self.scheduler_mut(scheduler)
            .ok_or(CapError::InvalidOperation)?
            .bind_dispatcher(thread)?;
        let thread_object = self.thread_mut(thread).ok_or(CapError::InvalidOperation)?;
        thread_object.context = ExecutionContext::NotStarted { saved };
        thread_object.dispatches = Some(scheduler);
        // The dispatcher starts on its Scheduler's core: this one runs it at
        // its next selection, another core is told to reschedule.
        let core = self.scheduler_core(scheduler);
        if core == self.current_cpu() {
            self.activations[core].push_front(thread);
        } else {
            self.activate_on(core, thread);
        }
        self.publish_thread(thread, false);
        Ok(())
    }

    /// The counter value at which the nucleus next needs the timer, if it
    /// does: the end of the current slice when another Thread is runnable,
    /// or the instant the current Thread's budget runs out. `slice_ticks` is
    /// the slice length. Idling needs no timer, nor does a Thread running
    /// alone on an unlimited budget.
    pub fn timer_deadline_ticks(&mut self, slice_ticks: u64) -> Option<u64> {
        // A wait timeout or a dispatcher's timer needs the timer even when
        // nothing else does, idling included.
        let wakeup = self.next_wakeup_ticks();
        let own = self.running_deadline_ticks(slice_ticks);
        match (own, wakeup) {
            (Some(own), Some(wakeup)) => Some(own.min(wakeup)),
            (own, wakeup) => own.or(wakeup),
        }
    }

    /// The earliest instant a wait times out or a dispatcher's timer is due
    /// on the core running the nucleus now.
    pub fn next_wakeup_ticks(&self) -> Option<u64> {
        let core = self.current_cpu();
        match (
            self.pending.next_deadline(core),
            self.timers.next_deadline(core),
        ) {
            (Some(wait), Some(timer)) => Some(wait.min(timer)),
            (wait, timer) => wait.or(timer),
        }
    }

    /// Give the waiting record `record` a timeout of `timeout_ns` from now,
    /// counted by the core of the waiting Thread's Scheduler.
    pub fn set_wait_timeout(&mut self, record: ObjectId, timeout_ns: u64) -> Result<(), CapError> {
        let deadline = self
            .counter_ticks()
            .saturating_add(ns_to_ticks_ceil(timeout_ns, self.counter_frequency()));
        let core = self.thread_core(self.pending.waiter(record)?);
        self.pending.set_deadline(record, deadline, core)?;
        // A Thread of another core's Scheduler waiting here (one moving to
        // that core): that core programs its timer for the deadline.
        if core != self.current_cpu()
            && let Ok(cpu) = u32::try_from(core)
            && cpu < u32::BITS
        {
            super::core_record::send_ipis(1 << cpu, super::core_record::IPI_TIMER);
        }
        Ok(())
    }

    /// Arm (or, for `deadline_ns` 0, disarm) `scheduler`'s dispatcher timer
    /// for the absolute `deadline_ns` on the monotonic clock. Returns the time
    /// now and the previous deadline, both in nanoseconds, the latter 0 if
    /// the timer was not armed.
    pub fn arm_dispatcher_timer(
        &mut self,
        scheduler: CarvedId,
        deadline_ns: u64,
    ) -> Result<(u64, u64), CapError> {
        let frequency = self.counter_frequency();
        let previous = if deadline_ns == 0 {
            self.timers.disarm(scheduler)
        } else {
            let core = self.scheduler_core(scheduler);
            self.timers
                .arm(scheduler, core, ns_to_ticks_ceil(deadline_ns, frequency))?
        };
        Ok((
            ticks_to_ns_ceil(self.counter_ticks(), frequency),
            previous.map_or(0, |ticks| ticks_to_ns_ceil(ticks, frequency)),
        ))
    }

    /// End a dispatcher's timer with its dispatcher.
    pub fn disarm_dispatcher_timer(&mut self, scheduler: CarvedId) {
        self.timers.disarm(scheduler);
    }

    /// Process everything that is due: waits whose timeout has passed
    /// complete with `TIMED_OUT`, and dispatcher timers activate their
    /// dispatchers. Only what this core's timer counts is processed. The
    /// timer interrupt calls this.
    pub fn expire_deadlines(&mut self) {
        let now = self.counter_ticks();
        let core = self.current_cpu();
        while let Some(record) = self.pending.earliest_expired(now, core) {
            self.time_out_wait(record);
        }
        while let Some(scheduler) = self.timers.take_expired(core, now) {
            if let Some(object) = self.scheduler_mut(scheduler) {
                object.count_timer_expiration();
            }
            self.publish_scheduler_record(scheduler);
            self.request_activation(scheduler, activation_reason::TIMER, 0);
        }
    }

    /// Give the waiting record `record` its terminal transition by timeout:
    /// the waiter leaves the object's wait queue, completes with
    /// `TIMED_OUT` and the object's current value, and becomes runnable.
    fn time_out_wait(&mut self, record: ObjectId) {
        let Ok(waiter) = self.pending.waiter(record) else {
            return;
        };
        let object = self.pending.object(record);
        let mut value = 0;
        if let Some(object) = object {
            // SAFETY: the identity comes from a pending record, which only a
            // wait on a resolved carved object creates; carved memory is never
            // freed. A retired object fails validation and holds no queue.
            unsafe {
                if let Ok(notification) = Carved::<Notification>::validate(object) {
                    (*notification).remove_waiter(waiter, &self.pending);
                    value = (*notification).pending_bits();
                } else if let Ok(event_count) = Carved::<EventCount>::validate(object) {
                    (*event_count).remove_waiter(waiter, &self.pending);
                    value = (*event_count).read();
                } else if let Ok(wait_set) = Carved::<WaitSet>::validate(object) {
                    (*wait_set).remove_waiter(waiter, &self.pending);
                }
            }
        }
        // Only a `Waiting` record has a deadline, so this transition wins.
        if self
            .pending
            .complete_with_status(record, syscall_status::TIMED_OUT, value, 0)
            .is_err()
        {
            return;
        }
        // A completed record's waiter is parked, so it is not already queued.
        // A waiter that was torn down will never resume: release the record.
        if self.thread(waiter).is_some() {
            self.make_runnable(waiter);
        } else {
            self.pending.release(record).ok();
        }
    }

    /// Complete the waits of the `WaitSet`s that have a ready member.
    ///
    /// A set registers no wake-up with its members, so every Signal, Advance
    /// and interrupt delivery calls this after it changed a Notification or
    /// `EventCount`. Only sets with a blocked waiter are examined, found through
    /// their pending records, so the scan is bounded by the pool. A woken
    /// waiter is made runnable, which can publish a scheduling record and
    /// advance an `EventCount`, so the walk works from a snapshot and skips
    /// records an inner call already completed.
    pub fn wake_wait_sets(&mut self) {
        let mut waiting = [None; PendingPool::CAPACITY];
        for (slot, entry) in waiting
            .iter_mut()
            .zip(self.pending.waiting_of_kind(PendingKind::WaitSetAwait))
        {
            *slot = Some(entry);
        }
        for (record, object) in waiting.into_iter().flatten() {
            if !matches!(self.pending.state(record), Ok(PendingState::Waiting)) {
                continue;
            }
            // SAFETY: the identity comes from a pending record, which only a
            // wait on a resolved carved object creates; carved memory is never
            // freed. A retired object fails validation and holds no waiter.
            let Ok(wait_set) = (unsafe { Carved::<WaitSet>::validate(object) }) else {
                continue;
            };
            // SAFETY: as above; the kernel lock excludes concurrent access.
            // A retired member ends the wait with an error naming its slot.
            let (status, result0, result1) = match unsafe { (*wait_set).ready_mask() } {
                Ok(0) => continue,
                Ok(mask) => (syscall_status::SUCCESS, mask, 0),
                Err(error) => error.code(),
            };
            // SAFETY: as above.
            unsafe {
                (*wait_set).clear_waiter();
            }
            let Ok(waiter) = self.pending.waiter(record) else {
                continue;
            };
            // The record is `Waiting`, so this transition wins.
            if self
                .pending
                .complete_with_status(record, status, result0, result1)
                .is_err()
            {
                continue;
            }
            // A completed record's waiter is parked, so it is not already
            // queued. A waiter that was torn down will never resume.
            if self.thread(waiter).is_some() {
                self.make_runnable(waiter);
            } else {
                self.pending.release(record).ok();
            }
        }
    }

    /// The earliest counter value at which the running Thread needs the
    /// timer, apart from timeouts and dispatcher timers.
    fn running_deadline_ticks(&mut self, slice_ticks: u64) -> Option<u64> {
        let current = self.this_core.current_thread?;
        // An activation made the dispatcher runnable ahead of the running
        // Thread: fire at once so the nucleus switches.
        if self.this_core.preempt_requested {
            return Some(self.this_core.current_since_ticks);
        }
        let since = self.this_core.current_since_ticks;
        let frequency = self.counter_frequency();
        let exhaustion = |nucleus: &mut Self| {
            nucleus
                .thread_time(current)
                .and_then(|time| time.ticks_until_exhausted(frequency))
                .map(|left| since.saturating_add(left))
        };
        // A dispatched Thread runs until its limit or its budget runs out:
        // the dispatcher, not the queue's slice, bounds it.
        if let Some(dispatched) = self.this_core.dispatched.filter(|d| d.thread == current) {
            return match (dispatched.deadline_ticks, exhaustion(self)) {
                (Some(limit), Some(exhaustion)) => Some(limit.min(exhaustion)),
                (limit, exhaustion) => limit.or(exhaustion),
            };
        }
        let contended = !self.local_activations().is_empty();
        let mut deadline = contended.then(|| since.saturating_add(slice_ticks));
        // An exhausted Thread stops even when nothing can take over: the
        // nucleus idles.
        deadline = match (deadline, exhaustion(self)) {
            (Some(slice), Some(exhaustion)) => Some(slice.min(exhaustion)),
            (slice, exhaustion) => slice.or(exhaustion),
        };
        deadline
    }

    /// Initialize the records a newly shared `region` holds: the scheduler
    /// record, if the region covers slot 0. Thread slots are initialized
    /// when a Thread is assigned to them.
    pub fn initialize_region(&mut self, region: &Region) {
        if region.first_slot != SCHEDULER_SLOT {
            return;
        }
        // SAFETY: the region is a 64-byte-aligned RAM Frame the scheduler
        // shared; records are accessed only through atomics.
        unsafe { SchedulerRecord::at(kernel_window(region.frame_paddr)) }.initialize();
    }

    /// Link the Thread `thread` to `slot` of `scheduler`'s table: zero the
    /// slot's record, remember the link and publish the Thread's state. The
    /// caller checked that the Scheduler runs the Thread and covers the slot.
    /// The nucleus does not check that no other Thread uses the slot: the
    /// table is the scheduler's own memory.
    pub fn assign_record(
        &mut self,
        thread: ThreadId,
        scheduler: CarvedId,
        slot: u32,
    ) -> Result<(), CapError> {
        let paddr = Self::record_paddr(scheduler, slot).ok_or(CapError::InvalidOperation)?;
        let linked = self.thread_mut(thread).ok_or(CapError::InvalidOperation)?;
        linked.record = Some(RecordSlot { scheduler, slot });
        // SAFETY: a Thread slot of a shared region, 64-byte aligned; any
        // earlier occupant's record is the scheduler's to discard.
        unsafe { ThreadRecord::at(kernel_window(paddr)) }.clear();
        self.publish_thread(thread, false);
        Ok(())
    }

    /// The physical address of the record in `slot` of `scheduler`'s table,
    /// if a shared region covers it.
    fn record_paddr(scheduler: CarvedId, slot: u32) -> Option<u64> {
        // SAFETY: Scheduler identities name carved records that are never
        // freed; validation checks the header, and the kernel lock
        // serializes every access.
        let scheduler = unsafe { Carved::<Scheduler>::validate(scheduler) }.ok()?;
        // SAFETY: as above; no other reference to the Scheduler is live.
        unsafe { (*scheduler).record_paddr(slot) }
    }

    /// Write `scheduler`'s own record (slot 0), if it has one: the events
    /// published, the timers that fired and the total time spent handling
    /// interrupts. Not itself an event: the bound `EventCount` is not
    /// advanced. Only the Scheduler's own core writes it (SMP-27): the
    /// totals are this core's, and another core's would be wrong there.
    pub(crate) fn publish_scheduler_record(&mut self, scheduler: CarvedId) {
        if self.scheduler_core(scheduler) != self.current_cpu() {
            return;
        }
        // SAFETY: as in `record_paddr`.
        let Ok(object) = (unsafe { Carved::<Scheduler>::validate(scheduler) }) else {
            return;
        };
        // SAFETY: as in `record_paddr`.
        let (events, timer_expirations, record, grant, root) = unsafe {
            let object = &*object;
            (
                object.events(),
                object.timer_expirations(),
                object.record_paddr(SCHEDULER_SLOT),
                object.grant(),
                object.parent().is_none(),
            )
        };
        let Some(paddr) = record else {
            return;
        };
        let frequency = self.counter_frequency();
        let interrupt_ns = ticks_to_ns_ceil(self.this_core.interrupt_ticks, frequency);
        let idle_ns = ticks_to_ns_ceil(self.this_core.idle_ticks, frequency);
        let grant_end_ns = grant
            .and_then(|grant| grant.deadline_ticks)
            .map_or(0, |ticks| ticks_to_ns_ceil(ticks, frequency));
        // SAFETY: slot 0 of a shared region; see `publish_thread`.
        unsafe { SchedulerRecord::at(kernel_window(paddr)) }.publish(&SchedulerSnapshot {
            events,
            timer_expirations,
            dispatcher_state: 0,
            flags: 0,
            interrupt_ns,
            grant_end_ns,
            idle_ns,
            // The nucleus-wide totals are the root Scheduler's only.
            fp: if root {
                FpTotals {
                    fp_entry_toggles: A::Fp::entry_toggles(),
                    ..self.this_core.fp_totals
                }
            } else {
                FpTotals::ZERO
            },
        });
    }

    /// Publish the state of the Thread `id` to its record, if the scheduler
    /// assigned it one, then count a scheduling event. `dying` marks a Thread
    /// being retired: its final record.
    ///
    /// The nucleus is the only writer of a record and never reads one back.
    /// A region's Frame stays valid because the nucleus does not reclaim
    /// Frame memory; once Frames carry a retirement identity, it is checked
    /// here before the write.
    pub fn publish_thread(&mut self, id: ThreadId, dying: bool) {
        self.publish_thread_with(id, dying.then_some(ThreadState::Dying));
    }

    /// [`Self::publish_thread`], with `ended` the final state of a record
    /// that is being left behind: `Dying` for a retired Thread, `Donated`
    /// for one that moved to another Scheduler.
    fn publish_thread_with(&mut self, id: ThreadId, ended: Option<ThreadState>) {
        let dying = ended.is_some();
        let Some(thread) = self.thread(id) else {
            return;
        };
        let Some(record) = thread.record else {
            return;
        };
        let state = if let Some(ended) = ended {
            ended
        } else if thread.suspended {
            ThreadState::Suspended
        } else {
            match thread.context {
                ExecutionContext::Inactive | ExecutionContext::Configured { .. } => {
                    ThreadState::Inactive
                }
                ExecutionContext::NotStarted { .. } | ExecutionContext::Preempted { .. } => {
                    ThreadState::Runnable
                }
                ExecutionContext::Running => ThreadState::Running,
                // A woken waiter is parked until it resumes, but its call has
                // completed: it can run, so it is not blocked any more.
                ExecutionContext::Parked { record, .. }
                    if matches!(
                        self.pending.state(record),
                        Ok(PendingState::Completed { .. })
                    ) =>
                {
                    ThreadState::Runnable
                }
                ExecutionContext::Parked { .. } => ThreadState::Blocked,
                ExecutionContext::Faulted { .. } => ThreadState::Faulted,
            }
        };
        let block_reason = match thread.context {
            ExecutionContext::Parked { record, .. }
                if !dying && !matches!(state, ThreadState::Runnable) =>
            {
                match self.pending.kind(record) {
                    Ok(PendingKind::NotificationAwait) => BlockReason::NotificationAwait,
                    Ok(PendingKind::EventCountAwait) => BlockReason::EventCountAwait,
                    Ok(PendingKind::WaitSetAwait) => BlockReason::WaitSetAwait,
                    Ok(PendingKind::SchedulerDispatch) | Err(_) => BlockReason::None,
                }
            }
            _ => BlockReason::None,
        };
        let frequency = self.counter_frequency();
        let (awaiting_budget, last_stop, run_ticks, last_run_ticks) = (
            thread.awaiting_budget,
            thread.last_stop,
            thread.run_time_ticks,
            thread.last_run_ticks,
        );
        let running = state == ThreadState::Running;
        // A running Thread runs on its Scheduler's core (SMP-7); one with
        // no Scheduler yet (the boot Thread) on the core publishing it.
        let cpu = if running {
            let scheduler = self.thread(id).and_then(|thread| thread.scheduler);
            let core = scheduler
                .and_then(|scheduler| self.scheduler_mut(scheduler))
                .and_then(|scheduler| scheduler.core())
                .unwrap_or_else(|| self.current_cpu());
            u32::try_from(core).unwrap_or(NO_CPU)
        } else {
            NO_CPU
        };
        let dispatcher = self
            .thread(id)
            .is_some_and(|thread| thread.dispatches.is_some());
        let (budget_remaining_ns, has_time) = match self.thread_time(id) {
            Some(time) => (time.remaining_ns(frequency), true),
            None => (u64::MAX, false),
        };
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        thread.generation = thread.generation.wrapping_add(1);
        let snapshot = ThreadSnapshot {
            generation: thread.generation,
            incarnation: id.generation,
            state: state as u32,
            flags: if awaiting_budget && !dying {
                FLAG_AWAITING_BUDGET
            } else {
                0
            } | if has_time { FLAG_HAS_TIME } else { 0 }
                | if dispatcher { FLAG_DISPATCHER } else { 0 },
            block_reason: block_reason as u32,
            last_stop,
            cpu,
            run_time_ns: ticks_to_ns_ceil(run_ticks, frequency),
            last_run_ns: ticks_to_ns_ceil(last_run_ticks, frequency),
            budget_remaining_ns,
            fp: thread.fp_stats,
        };
        let Some(paddr) = Self::record_paddr(record.scheduler, record.slot) else {
            return;
        };
        // SAFETY: the address is a Thread slot of a region the scheduler
        // shared as a mapped RAM Frame; it is 64-byte aligned by
        // construction, and records are accessed only through atomics.
        unsafe { ThreadRecord::at(kernel_window(paddr)) }.publish(&snapshot);
        self.count_scheduler_event(record.scheduler);
    }

    /// Count a published scheduling event of the Scheduler `scheduler`:
    /// update its record and advance its bound `EventCount`, waking the
    /// dispatcher waiting on it.
    fn count_scheduler_event(&mut self, scheduler: CarvedId) {
        // SAFETY: as in `record_paddr`.
        let Ok(object) = (unsafe { Carved::<Scheduler>::validate(scheduler) }) else {
            return;
        };
        // SAFETY: as in `record_paddr`.
        let event_count = unsafe {
            (*object).count_event();
            (*object).event_count()
        };
        self.publish_scheduler_record(scheduler);
        let Some(event_count) = event_count else {
            return;
        };
        // SAFETY: EventCount identities name carved records that are never
        // freed; no API guard on it is live in the callers of this method.
        let Ok(event_count_object) = (unsafe { Carved::<EventCount>::validate(event_count) })
        else {
            // The EventCount was retired: the binding ends.
            // SAFETY: as above.
            unsafe { (*object).unbind_event_count() }
            return;
        };
        // SAFETY: as above.
        let outcome = unsafe { (*event_count_object).advance(1, &mut self.pending) };
        let Ok(AdvanceOutcome::Advanced { woken, .. } | AdvanceOutcome::Overflow { woken }) =
            outcome
        else {
            return;
        };
        for record in woken.iter() {
            // The woken dispatcher becomes runnable; its own record, if
            // it has one, publishes in turn.
            wake_waiter(self, record).ok();
        }
        self.wake_wait_sets();
    }

    /// Account interrupt handling: add each handled line's ticks to its
    /// record and move the start of the current interval past the
    /// `total_ticks` spent, so the running Thread's Time is not charged for
    /// them.
    pub fn account_interrupts(&mut self, handled: &[(u32, u64)], total_ticks: u64) {
        for &(line, ticks) in handled {
            self.irq_table.record_handled(line, ticks);
        }
        let now = self.counter_ticks();
        self.this_core.current_since_ticks = self
            .this_core
            .current_since_ticks
            .saturating_add(total_ticks)
            .min(now);
        self.this_core.interrupt_ticks = self.this_core.interrupt_ticks.saturating_add(total_ticks);
        // The interrupted Thread's scheduler sees the new total with its next
        // read; this is a counter refresh, not an event.
        let scheduler = self
            .this_core
            .current_thread
            .and_then(|id| self.thread(id))
            .and_then(|thread| thread.scheduler);
        if let Some(scheduler) = scheduler {
            self.publish_scheduler_record(scheduler);
        }
    }

    /// The current Thread's identity. `InvalidThread` when no Thread is
    /// current or the recorded identity no longer names a live Thread.
    pub fn current_thread_id(&self) -> Result<ThreadId, CapError> {
        let id = self
            .this_core
            .current_thread
            .ok_or(CapError::InvalidThread)?;
        self.thread(id).ok_or(CapError::InvalidThread)?;
        Ok(id)
    }

    /// The current Thread, after identity validation; see
    /// [`Self::current_thread_id`].
    pub fn current_thread_ref(&self) -> Result<&Thread, CapError> {
        self.thread(self.current_thread_id()?)
            .ok_or(CapError::InvalidThread)
    }

    /// Nucleus-private thread data, like keytables
    pub fn current_thread_mut(&mut self) -> Option<&mut Thread> {
        let id = self.current_thread_id().ok()?;
        self.thread_mut(id)
    }

    /// The live Thread behind `id`, or `None` once it is retired.
    #[expect(
        clippy::unused_self,
        reason = "the receiver ties the reference to the locked nucleus"
    )]
    pub fn thread(&self, id: ThreadId) -> Option<&Thread> {
        // SAFETY: Thread identities name carved records that are never freed;
        // the kernel lock serializes access, and the borrow of `self` bounds
        // the reference.
        unsafe { Carved::<Thread>::validate(id).ok().map(|thread| &*thread) }
    }

    /// Exclusive access to the live Thread behind `id`.
    #[expect(
        clippy::unused_self,
        reason = "the receiver ties the reference to the locked nucleus"
    )]
    pub fn thread_mut(&mut self, id: ThreadId) -> Option<&mut Thread> {
        // SAFETY: as in `thread`; `&mut self` makes the reference exclusive.
        unsafe {
            Carved::<Thread>::validate(id)
                .ok()
                .map(|thread| &mut *thread)
        }
    }

    /// Shared access to the current thread's capability table.
    /// `None` once the table is retired.
    pub fn current_thread_table(&self) -> Option<&KeyTable> {
        let binding = self.current_thread_table_binding()?;
        // SAFETY: the binding's identity names a carved record that is never
        // freed; validation rejects a retired table.
        unsafe {
            Carved::<KeyTable>::validate(binding.id())
                .ok()
                .map(|table| &*table)
        }
    }

    /// Exclusive access to the current thread's capability table; `None` once
    /// the table is retired.
    pub fn current_thread_table_mut(&mut self) -> Option<&mut KeyTable> {
        let binding = self.current_thread_table_binding()?;
        // SAFETY: as in `current_thread_table`; `&mut self` makes the
        // reference exclusive.
        unsafe {
            Carved::<KeyTable>::validate(binding.id())
                .ok()
                .map(|table| &mut *table)
        }
    }

    /// Address of the current thread's capability table (a carved `KeyTable`).
    pub fn current_thread_table_addr(&self) -> Option<u64> {
        Some(self.current_thread_table_binding()?.address())
    }

    fn current_thread_table_binding(&self) -> Option<KeyTableBinding> {
        let thread = self.current_thread_ref().ok()?;
        self.address_space(thread.address_space)?.keytable()
    }

    /// The live `AddressSpace` behind `id`, or `None` once it is retired.
    #[expect(
        clippy::unused_self,
        reason = "the receiver ties the reference to the locked nucleus"
    )]
    pub fn address_space(&self, id: AddressSpaceId) -> Option<&A::AddressSpace> {
        // SAFETY: AddressSpace identities name carved records that are never
        // freed; the kernel lock serializes access, and the borrow of `self`
        // bounds the reference.
        unsafe {
            Carved::<A::AddressSpace>::validate(id)
                .ok()
                .map(|address_space| &*address_space)
        }
    }

    /// Whether code running in the `AddressSpace` `id` may execute FP/SIMD
    /// instructions: an FP frame. A retired `AddressSpace` is not.
    pub fn address_space_fp(&self, id: AddressSpaceId) -> bool {
        self.address_space(id)
            .is_some_and(AddressSpaceObject::fp_simd)
    }

    /// Exclusive access to the live `AddressSpace` behind `id`.
    #[expect(
        clippy::unused_self,
        reason = "the receiver ties the reference to the locked nucleus"
    )]
    pub fn address_space_mut(&mut self, id: AddressSpaceId) -> Option<&mut A::AddressSpace> {
        // SAFETY: as in `address_space`; `&mut self` makes the reference
        // exclusive.
        unsafe {
            Carved::<A::AddressSpace>::validate(id)
                .ok()
                .map(|address_space| &mut *address_space)
        }
    }

    /// The live page-table metadata record behind `id`, or `None` once it is
    /// retired.
    #[expect(
        clippy::unused_self,
        reason = "the receiver ties the reference to the locked nucleus"
    )]
    pub fn page_table(&self, id: PageTableId) -> Option<&A::PageTable> {
        // SAFETY: as in `address_space`: page-table identities name carved
        // records that are never freed.
        unsafe {
            Carved::<A::PageTable>::validate(id)
                .ok()
                .map(|page_table| &*page_table)
        }
    }

    /// Unit-test fixture: carve a running Thread in `address_space` from a
    /// test arena standing in for Untyped memory.
    #[cfg(test)]
    pub fn create_thread(&mut self, address_space: AddressSpaceId) -> Option<ThreadId> {
        self.address_space(address_space)?;
        let id = test_arena::carve(Thread::new(address_space, ExecutionContext::Running))?;
        test_arena::record_thread(id);
        Some(id)
    }

    /// Unit-test fixture: the `n`-th Thread [`Self::create_thread`] carved
    /// since the last `test_arena::reset_threads`, while it is live.
    #[cfg(test)]
    pub fn fixture_thread(&self, n: usize) -> Option<ThreadId> {
        test_arena::thread(n).filter(|id| self.thread(*id).is_some())
    }

    /// Unit-test fixture: how many fixture Threads are live.
    #[cfg(test)]
    pub fn fixture_thread_count(&self) -> usize {
        (0..16)
            .filter(|n| self.fixture_thread(*n).is_some())
            .count()
    }

    /// Thread-teardown-driven cancellation (the Q-CAPABILITIES-5 cancellation
    /// trigger: cancel every pending-invocation record naming
    /// `thread` as its waiter and purge every queued wakeup for it.
    ///
    /// Call this while the Thread slot is still live — before the teardown
    /// path deallocates it — so the identity check below catches out-of-order
    /// teardown. The steps:
    ///
    /// 1. Every live synchronization object stops holding the Thread's
    ///    records (wait-queue removal; the FIFO order of other waiters is
    ///    preserved).
    /// 2. The pending-pool teardown sweep gives each of the Thread's records
    ///    its single terminal transition — `Cancelled` for a still-`Waiting`
    ///    record (teardown wins the terminal-transition rule) — and releases
    ///    it. A torn-down Thread never resumes, so nothing else would release
    ///    the bounded slots. Already-terminal records (a wakeup delivered
    ///    but not yet resumed) are released unchanged.
    /// 3. The runnable queue loses the Thread's index: a woken-but-not-yet
    ///    -resumed Thread must leave no wakeup behind for the next context
    ///    switch.
    ///
    /// No cancellation status crosses the wire: the torn-down waiter is
    /// gone, so its outcome is never delivered (the Q-CAPABILITIES-16 cancellation
    /// encodings stay open for the timeout and object-teardown paths, whose
    /// waiters do resume). Thread-slot deallocation is the teardown path's
    /// separate step (P-CAPABILITIES-7 Thread control).
    pub fn cancel_thread_pending(&mut self, thread: ThreadId) -> Result<(), CapError> {
        // Teardown cancels pending records while the Thread slot is live; a
        // stale identity means the caller tore the Thread down out of order.
        self.thread(thread).ok_or(CapError::InvalidOperation)?;

        // Every synchronization object holding one of the Thread's waiting
        // records stops holding it. Each record names its object, so no scan
        // over all objects is needed; the walk is bounded by the pending pool.
        let mut objects = [None; PendingPool::CAPACITY];
        for (slot, object) in objects.iter_mut().zip(self.pending.waited_objects(thread)) {
            *slot = Some(object);
        }
        for object in objects.into_iter().flatten() {
            // SAFETY: the identity comes from a pending record, which only a
            // wait on a resolved carved object creates; carved memory is never
            // freed. A retired object fails validation and holds no queue.
            unsafe {
                if let Ok(notification) = Carved::<Notification>::validate(object) {
                    (*notification).remove_waiter(thread, &self.pending);
                } else if let Ok(event_count) = Carved::<EventCount>::validate(object) {
                    (*event_count).remove_waiter(thread, &self.pending);
                } else if let Ok(wait_set) = Carved::<WaitSet>::validate(object) {
                    (*wait_set).remove_waiter(thread, &self.pending);
                }
            }
        }

        // Every record naming the Thread reaches its terminal disposition
        // and is released; every queued wakeup for it is purged.
        self.pending.teardown_waiter(thread)?;
        // A dispatcher torn down while it waits leaves no parked call behind.
        let scheduler = self
            .thread(thread)
            .and_then(|torn_down| torn_down.dispatches.or(torn_down.scheduler));
        if let Some(scheduler_id) = scheduler
            && let Some(scheduler) = self.scheduler_mut(scheduler_id)
            && scheduler.dispatcher() == Some(thread)
        {
            scheduler.take_parked();
            scheduler.set_grant(None);
            // Its timer ends with it.
            self.timers.disarm(scheduler_id);
        }
        // A queued dispatcher is on its Scheduler's core's list.
        let core = match scheduler {
            Some(scheduler) => self.scheduler_core(scheduler),
            None => self.current_cpu(),
        };
        self.activations[core].remove(thread);
        // A child's dispatcher that is retired takes its domain down.
        if let Some(child) = self
            .thread(thread)
            .and_then(|torn_down| torn_down.dispatches)
        {
            self.fail_domain(child);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{Nucleus, NucleusPools, test_arena},
        crate::objects::{
            Activations, ArchObjectsImpl, EventCount, Notification, ObjectPool, PendingPool,
            Thread, WaitSet,
            access::ObjectId,
            arch::{AArch64ASIDPool, ArchPools},
            carved::{self, Carved, CarvedId},
            completion::PendingState,
            core_record::{CoreState, ThisCore},
            event_count::{AdvanceOutcome, AwaitOutcome},
            notification::AwaitOutcome as NotificationAwait,
            scheduler::Region,
            thread::{ExecutionContext, RecordSlot, ThreadId},
        },
        core::mem::MaybeUninit,
        libobject::syscall_status,
    };

    // Backing bytes for the fixture's one ASID-pool slot
    // (structural only; these tests never touch the arch pools). u128
    // elements give the 16-byte minimum carve alignment; the fixture
    // asserts the carve fits.
    static mut ARCH_POOL_MEM: [u128; 8] = [0; 8];

    /// Backing for the carved Notification, `EventCount` and `WaitSet`, standing in for
    /// Untyped memory.
    #[repr(C, align(64))]
    struct CarveBacking([u8; 2048]);
    static mut CARVE_MEM: CarveBacking = CarveBacking([0; 2048]);

    /// A minimal fixture nucleus. Tests run sequentially and the fixture
    /// re-initializes the same static storage before use.
    fn fixture_nucleus() -> &'static mut Nucleus<ArchObjectsImpl> {
        static mut NUCLEUS_MEM: MaybeUninit<Nucleus<ArchObjectsImpl>> = MaybeUninit::uninit();
        static mut CORE_STATE: CoreState = CoreState::new();
        // SAFETY: the pool backings, NUCLEUS_MEM and CORE_STATE are exclusively
        // owned by the fixture; initialization happens before any use, and tests
        // are sequential. Raw pointers avoid mutable references to statics
        // (edition 2024).
        unsafe {
            let nucleus_ptr = (&raw mut NUCLEUS_MEM).cast::<Nucleus<ArchObjectsImpl>>();
            let arch_ptr = (&raw mut ARCH_POOL_MEM).cast::<u8>();
            assert!(
                ObjectPool::<AArch64ASIDPool>::carve_size(1) <= core::mem::size_of::<[u128; 8]>()
            );
            let core_state = &raw mut CORE_STATE;
            core_state.write(CoreState::new());
            nucleus_ptr.write(Nucleus {
                this_core: ThisCore::fixture(core_state),
                pending: PendingPool::new(),
                activations: [const { Activations::new() }; libcpu::smp::MAX_CPUS],
                irq_table: crate::objects::irq::IrqTable::empty(),
                ticks: 0,
                timers: crate::objects::timers::SchedulerTimers::new(),
                pools: NucleusPools {
                    // SAFETY: the arch backings are exclusively owned by the
                    // fixture; the pools are structural for these tests.
                    arch: ArchPools::new(ObjectPool::initialize(arch_ptr, 1)),
                },
            });
            &mut *nucleus_ptr
        }
    }

    /// Carve a fresh Notification and `EventCount` into the fixture backing.
    fn carve_objects() -> (CarvedId, CarvedId) {
        // SAFETY: the backing is exclusively owned by the sequential tests and
        // large and aligned enough for both records.
        unsafe {
            let base = (&raw mut CARVE_MEM).cast::<u8>();
            let notification = Carved::<Notification>::initialize(base, Notification::new());
            let event_count = Carved::<EventCount>::initialize(base.add(512), EventCount::new());
            (notification, event_count)
        }
    }

    /// The live object behind a carved identity from [`carve_objects`].
    fn object<'a, T: crate::objects::carved::CarvedObject>(id: CarvedId) -> &'a mut T {
        // SAFETY: the identity names a record carved into the fixture
        // backing, and the tests hold one reference at a time.
        unsafe {
            &mut *Carved::<T>::validate(id)
                .ok()
                .expect("carved object is live")
        }
    }

    /// Carve a running Thread in a structural `AddressSpace` (these tests
    /// never resolve it) from the test arena.
    fn carve_thread() -> ThreadId {
        test_arena::carve(Thread::new(
            carved::test_id(libobject::ObjectType::ADDRESS_SPACE, 0x1000),
            ExecutionContext::Running,
        ))
        .expect("test arena exhausted")
    }

    /// Block `waiter` on the notification `notification`, returning its
    /// pending-record identity.
    fn block_on_notification(
        nucleus: &mut Nucleus<ArchObjectsImpl>,
        notification: CarvedId,
        waiter: ThreadId,
    ) -> ObjectId {
        match object::<Notification>(notification).await_bits(
            notification,
            waiter,
            &mut nucleus.pending,
        ) {
            Ok(NotificationAwait::Blocked(record)) => record,
            _ => panic!("wait should block"),
        }
    }

    /// Carve a fresh empty `WaitSet` into the fixture backing.
    fn carve_wait_set() -> CarvedId {
        // SAFETY: the backing is exclusively owned by the sequential tests and
        // large and aligned enough for the record, clear of the other two.
        unsafe {
            let base = (&raw mut CARVE_MEM).cast::<u8>();
            Carved::<WaitSet>::initialize(base.add(1024), WaitSet::new())
        }
    }

    /// A set holding the notification `n` (bits `0b1`) and the event count
    /// `e` (target 3), with `waiter` blocked on it.
    fn block_on_wait_set(
        nucleus: &mut Nucleus<ArchObjectsImpl>,
        waiter: ThreadId,
        n: CarvedId,
        e: CarvedId,
    ) -> (CarvedId, ObjectId) {
        let set = carve_wait_set();
        let wait_set = object::<WaitSet>(set);
        assert!(wait_set.add_member(0, n, 0b1).is_ok());
        assert!(wait_set.add_member(1, e, 3).is_ok());
        match wait_set.await_ready(set, waiter, &mut nucleus.pending) {
            Ok(crate::objects::wait_set::WaitSetOutcome::Blocked(record)) => (set, record),
            _ => panic!("nothing is ready, so the wait should block"),
        }
    }

    #[test_case]
    fn a_wait_set_waiter_completes_when_a_member_becomes_ready() {
        let nucleus = fixture_nucleus();
        let waiter = carve_thread();
        let (n, e) = carve_objects();
        let (set, record) = block_on_wait_set(nucleus, waiter, n, e);

        // Nothing ready: the scan leaves the waiter alone, also after a signal
        // outside the watched bits and an advance below the target.
        nucleus.wake_wait_sets();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Waiting)
        );
        assert!(matches!(
            object::<Notification>(n).signal(0b10, &mut nucleus.pending),
            Ok(None)
        ));
        assert!(matches!(
            object::<EventCount>(e).advance(2, &mut nucleus.pending),
            Ok(AdvanceOutcome::Advanced { .. })
        ));
        nucleus.wake_wait_sets();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Waiting)
        );

        // The advance reaching the target makes slot 1 ready: the wait
        // completes with that mask, consuming nothing, and the set is free.
        assert!(matches!(
            object::<EventCount>(e).advance(1, &mut nucleus.pending),
            Ok(AdvanceOutcome::Advanced { new_value: 3, .. })
        ));
        nucleus.wake_wait_sets();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Completed {
                status: syscall_status::SUCCESS,
                result0: 0b10,
                result1: 0
            })
        );
        assert!(object::<WaitSet>(set).waiter().is_none());
        assert_eq!(
            object::<EventCount>(e).read(),
            3,
            "waiting consumed nothing"
        );
        assert_eq!(object::<Notification>(n).pending_bits(), 0b10);

        // A completed record is not completed again.
        nucleus.wake_wait_sets();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Completed {
                status: syscall_status::SUCCESS,
                result0: 0b10,
                result1: 0
            })
        );
    }

    #[test_case]
    fn a_retired_member_wakes_the_waiter_with_an_error_naming_its_slot() {
        let nucleus = fixture_nucleus();
        let waiter = carve_thread();
        let (n, e) = carve_objects();
        let (set, record) = block_on_wait_set(nucleus, waiter, n, e);
        // A member whose identity is from another generation of the record:
        // the object it named is gone.
        let gone = CarvedId {
            generation: n.generation + 1,
            ..n
        };
        assert!(object::<WaitSet>(set).add_member(5, gone, 1).is_ok());
        nucleus.wake_wait_sets();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Completed {
                status: syscall_status::MEMBER_RETIRED,
                result0: 5,
                result1: 0
            })
        );
        assert!(object::<WaitSet>(set).waiter().is_none());
        // The member stays until it is removed, and a new wait reports it at once.
        let again = carve_thread();
        assert!(matches!(
            object::<WaitSet>(set).await_ready(set, again, &mut nucleus.pending),
            Err(libobject::CapError::MemberRetired { slot: 5 })
        ));
        assert!(object::<WaitSet>(set).remove_member(5).is_ok());
    }

    #[test_case]
    fn a_wait_set_reports_every_ready_slot_at_once() {
        let nucleus = fixture_nucleus();
        let waiter = carve_thread();
        let (n, e) = carve_objects();
        let (_set, record) = block_on_wait_set(nucleus, waiter, n, e);
        // Both members become ready before the scan runs.
        assert!(matches!(
            object::<Notification>(n).signal(0b1, &mut nucleus.pending),
            Ok(None)
        ));
        assert!(matches!(
            object::<EventCount>(e).advance(4, &mut nucleus.pending),
            Ok(AdvanceOutcome::Advanced { .. })
        ));
        nucleus.wake_wait_sets();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Completed {
                status: syscall_status::SUCCESS,
                result0: 0b11,
                result1: 0
            })
        );
    }

    #[test_case]
    fn a_wait_set_wait_past_its_deadline_times_out_with_an_empty_mask() {
        let nucleus = fixture_nucleus();
        let waiter = carve_thread();
        let (n, e) = carve_objects();
        let (set, record) = block_on_wait_set(nucleus, waiter, n, e);
        nucleus.pending.set_deadline(record, 0, 0).ok().unwrap();
        nucleus.expire_deadlines();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Completed {
                status: syscall_status::TIMED_OUT,
                result0: 0,
                result1: 0
            })
        );
        assert!(
            object::<WaitSet>(set).waiter().is_none(),
            "the timed-out waiter left the set"
        );
        // The set takes a new waiter.
        let again = carve_thread();
        assert!(matches!(
            object::<WaitSet>(set).await_ready(set, again, &mut nucleus.pending),
            Ok(crate::objects::wait_set::WaitSetOutcome::Blocked(_))
        ));
    }

    #[test_case]
    fn thread_teardown_clears_a_wait_set_waiter() {
        let nucleus = fixture_nucleus();
        let waiter = carve_thread();
        let (n, e) = carve_objects();
        let (set, record) = block_on_wait_set(nucleus, waiter, n, e);
        nucleus
            .cancel_thread_pending(waiter)
            .unwrap_or_else(|_| panic!("teardown failed"));
        assert!(nucleus.pending.state(record).is_err());
        assert!(object::<WaitSet>(set).waiter().is_none());
        assert!(nucleus.pending.is_empty());
    }
    #[test_case]
    fn thread_teardown_cancels_parked_waits_and_queued_wakeups() {
        let nucleus = fixture_nucleus();

        // Three threads: A and C block on a notification, B awaits an event
        // count. C is then woken but not resumed: its record completes and its
        // index is enqueued runnable (what `wake_waiter` does).
        let a = carve_thread();
        let b = carve_thread();
        let c = carve_thread();
        let (n, e) = carve_objects();

        // C queues first, then A: a signal delivers to C (one consumer).
        let record_c = block_on_notification(nucleus, n, c);
        let record_a = block_on_notification(nucleus, n, a);
        let record_b = match object::<EventCount>(e).await_ge(e, 10, b, &mut nucleus.pending) {
            Ok(AwaitOutcome::Blocked(record)) => record,
            Ok(AwaitOutcome::Ready(_)) => panic!("await should block"),
            Err(_) => panic!("await failed"),
        };

        // Wake C without resuming it: its record is Completed and its index
        // is queued runnable.
        match object::<Notification>(n).signal(0b1, &mut nucleus.pending) {
            Ok(Some(woken)) => assert_eq!(woken, record_c),
            _ => panic!("signal should wake C"),
        }
        assert!(nucleus.local_activations().push(c));
        assert_eq!(nucleus.local_activations().len(), 1);

        // Teardown of A: its queued wait is cancelled and released; C's
        // completed record and queued wakeup, and B's await, are untouched.
        nucleus
            .cancel_thread_pending(a)
            .unwrap_or_else(|_| panic!("teardown of A failed"));
        assert!(nucleus.pending.state(record_a).is_err());
        assert_eq!(
            nucleus.pending.state(record_c).ok(),
            Some(PendingState::Completed {
                status: syscall_status::SUCCESS,
                result0: 0b1,
                result1: 0
            })
        );
        assert_eq!(
            nucleus.pending.state(record_b).ok(),
            Some(PendingState::Waiting)
        );
        assert_eq!(nucleus.local_activations().len(), 1);

        // The notification no longer holds A: the next signal delivers to no
        // one (the queue is empty), so the bits stay pending.
        let notification = object::<Notification>(n);
        assert!(matches!(
            notification.signal(0b10, &mut nucleus.pending),
            Ok(None)
        ));
        assert_eq!(notification.pending_bits(), 0b10);

        // Teardown of C: the completed-but-undelivered record is released and
        // the queued wakeup is purged.
        nucleus
            .cancel_thread_pending(c)
            .unwrap_or_else(|_| panic!("teardown of C failed"));
        assert!(nucleus.pending.state(record_c).is_err());
        assert!(nucleus.local_activations().is_empty());

        // Teardown of B: the queued await is cancelled and released.
        nucleus
            .cancel_thread_pending(b)
            .unwrap_or_else(|_| panic!("teardown of B failed"));
        assert!(nucleus.pending.state(record_b).is_err());
        assert!(nucleus.pending.is_empty());

        // The event count is fully usable: an advance wakes no one.
        match object::<EventCount>(e).advance(5, &mut nucleus.pending) {
            Ok(AdvanceOutcome::Advanced { new_value, woken }) => {
                assert_eq!(woken.iter().count(), 0);
                assert_eq!(new_value, 5);
            }
            Ok(AdvanceOutcome::Overflow { .. }) => panic!("advance should not overflow"),
            Err(_) => panic!("advance after teardown failed"),
        }
    }

    #[test_case]
    fn a_notification_await_past_its_deadline_times_out_and_leaves_the_queue() {
        let nucleus = fixture_nucleus();
        let waiter = carve_thread();
        let (n, _e) = carve_objects();
        let record = block_on_notification(nucleus, n, waiter);
        // No deadline: nothing to expire.
        assert_eq!(nucleus.next_wakeup_ticks(), None);
        nucleus.expire_deadlines();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Waiting)
        );

        // A deadline in the past: the wait completes with TIMED_OUT, the
        // waiter is runnable, and a later signal finds nobody queued.
        nucleus.pending.set_deadline(record, 0, 0).ok().unwrap();
        assert_eq!(nucleus.next_wakeup_ticks(), Some(0));
        nucleus.expire_deadlines();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Completed {
                status: syscall_status::TIMED_OUT,
                result0: 0,
                result1: 0
            })
        );
        // No queue holds the waiter: only a dispatcher runs Threads.
        assert!(nucleus.local_activations().is_empty());
        assert_eq!(nucleus.next_wakeup_ticks(), None);
        let notification = object::<Notification>(n);
        assert!(matches!(
            notification.signal(0b1, &mut nucleus.pending),
            Ok(None)
        ));
        assert_eq!(notification.pending_bits(), 0b1);
    }

    #[test_case]
    fn an_await_past_its_deadline_times_out_with_the_current_value() {
        let nucleus = fixture_nucleus();
        let waiter = carve_thread();
        let (_n, e) = carve_objects();
        match object::<EventCount>(e).advance(3, &mut nucleus.pending) {
            Ok(AdvanceOutcome::Advanced { .. }) => {}
            _ => panic!("advance failed"),
        }
        let record = match object::<EventCount>(e).await_ge(e, 10, waiter, &mut nucleus.pending) {
            Ok(AwaitOutcome::Blocked(record)) => record,
            _ => panic!("await should block"),
        };
        nucleus.pending.set_deadline(record, 0, 0).ok().unwrap();
        nucleus.expire_deadlines();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Completed {
                status: syscall_status::TIMED_OUT,
                result0: 3,
                result1: 0
            })
        );
        // The wait left the queue: reaching the target wakes no one.
        match object::<EventCount>(e).advance(7, &mut nucleus.pending) {
            Ok(AdvanceOutcome::Advanced { woken, new_value }) => {
                assert_eq!(woken.iter().count(), 0);
                assert_eq!(new_value, 10);
            }
            _ => panic!("advance failed"),
        }
    }

    #[test_case]
    fn a_completion_before_the_deadline_wins_and_the_deadline_is_forgotten() {
        let nucleus = fixture_nucleus();
        let waiter = carve_thread();
        let (n, _e) = carve_objects();
        let record = block_on_notification(nucleus, n, waiter);
        nucleus.pending.set_deadline(record, 0, 0).ok().unwrap();
        // The signal completes the record first.
        match object::<Notification>(n).signal(0b10, &mut nucleus.pending) {
            Ok(Some(woken)) => assert_eq!(woken, record),
            _ => panic!("signal should wake the waiter"),
        }
        assert_eq!(nucleus.next_wakeup_ticks(), None);
        nucleus.expire_deadlines();
        assert_eq!(
            nucleus.pending.state(record).ok(),
            Some(PendingState::Completed {
                status: syscall_status::SUCCESS,
                result0: 0b10,
                result1: 0
            })
        );
        assert!(nucleus.local_activations().is_empty());
    }

    #[test_case]
    fn the_next_wakeup_is_the_earliest_wait_deadline() {
        let nucleus = fixture_nucleus();
        let (a, b) = (carve_thread(), carve_thread());
        let (n, e) = carve_objects();
        let first = block_on_notification(nucleus, n, a);
        let second = match object::<EventCount>(e).await_ge(e, 1, b, &mut nucleus.pending) {
            Ok(AwaitOutcome::Blocked(record)) => record,
            _ => panic!("await should block"),
        };
        nucleus.pending.set_deadline(first, 900, 0).ok().unwrap();
        nucleus.pending.set_deadline(second, 400, 0).ok().unwrap();
        assert_eq!(nucleus.next_wakeup_ticks(), Some(400));
        assert_eq!(nucleus.pending.earliest_expired(399, 0), None);
        assert_eq!(nucleus.pending.earliest_expired(500, 0), Some(second));
        // A record that is not waiting takes no deadline.
        nucleus.pending.cancel(first).ok().unwrap();
        assert!(nucleus.pending.set_deadline(first, 1, 0).is_err());
        assert_eq!(nucleus.next_wakeup_ticks(), Some(400));
    }

    #[test_case]
    fn a_wait_deadline_counts_only_on_its_core() {
        let nucleus = fixture_nucleus();
        let (a, b) = (carve_thread(), carve_thread());
        let (n, e) = carve_objects();
        let here = block_on_notification(nucleus, n, a);
        let there = match object::<EventCount>(e).await_ge(e, 1, b, &mut nucleus.pending) {
            Ok(AwaitOutcome::Blocked(record)) => record,
            _ => panic!("await should block"),
        };
        nucleus.pending.set_deadline(here, 900, 0).ok().unwrap();
        nucleus.pending.set_deadline(there, 400, 1).ok().unwrap();
        // This core (0) neither programs nor fires core 1's deadline.
        assert_eq!(nucleus.next_wakeup_ticks(), Some(900));
        assert_eq!(nucleus.pending.earliest_expired(500, 0), None);
        assert_eq!(nucleus.pending.next_deadline(1), Some(400));
        assert_eq!(nucleus.pending.earliest_expired(500, 1), Some(there));
        nucleus.expire_deadlines();
        assert!(matches!(
            nucleus.pending.state(there),
            Ok(PendingState::Waiting)
        ));
    }

    #[test_case]
    fn thread_teardown_with_nothing_pending_is_a_no_op() {
        let nucleus = fixture_nucleus();
        let a = carve_thread();

        // A live thread with nothing pending tears down cleanly.
        nucleus
            .cancel_thread_pending(a)
            .unwrap_or_else(|_| panic!("teardown with nothing pending failed"));
        assert!(nucleus.pending.is_empty());
        assert!(nucleus.local_activations().is_empty());
    }

    #[test_case]
    fn thread_teardown_rejects_a_stale_thread_identity() {
        let nucleus = fixture_nucleus();
        let a = carve_thread();

        // Teardown cancels pending records while the thread slot is live;
        // after retirement the identity is stale and out-of-order teardown
        // is rejected.
        nucleus
            .cancel_thread_pending(a)
            .unwrap_or_else(|_| panic!("teardown before retirement failed"));
        // SAFETY: the identity names a test-arena record; nothing holds it.
        unsafe { Carved::<Thread>::retire(a) }
            .unwrap_or_else(|_| panic!("thread retirement failed"));
        assert!(nucleus.cancel_thread_pending(a).is_err());
    }
}

/// Unit-test arena standing in for Untyped memory: fixtures carve Threads
/// and other objects here. It only grows; each carve is a fresh record.
#[cfg(test)]
pub(crate) mod test_arena {
    use {
        crate::objects::carved::{Carved, CarvedId, CarvedObject},
        core::sync::atomic::{AtomicUsize, Ordering},
    };

    const BYTES: usize = 1 << 22;

    #[repr(C, align(64))]
    struct Arena([u8; BYTES]);

    static mut ARENA: Arena = Arena([0; BYTES]);
    static USED: AtomicUsize = AtomicUsize::new(0);

    /// Fixture Threads carved since the last [`reset_threads`], in creation
    /// order.
    static mut THREADS: [Option<CarvedId>; 16] = [None; 16];

    /// Forget the recorded fixture Threads (the arena itself never reuses
    /// memory).
    pub(crate) fn reset_threads() {
        // SAFETY: tests run sequentially; nothing borrows the list across this.
        unsafe { *(&raw mut THREADS) = [None; 16] };
    }

    /// Record a carved fixture Thread.
    pub(crate) fn record_thread(id: CarvedId) {
        // SAFETY: as in `reset_threads`.
        let threads = unsafe { &mut *(&raw mut THREADS) };
        let slot = threads
            .iter_mut()
            .find(|slot| slot.is_none())
            .expect("too many fixture Threads");
        *slot = Some(id);
    }

    /// The `n`-th fixture Thread carved since the last reset.
    pub(crate) fn thread(n: usize) -> Option<CarvedId> {
        // SAFETY: as in `reset_threads`.
        unsafe { (*(&raw const THREADS)).get(n).copied().flatten() }
    }

    /// How much of the arena is used: a mark for [`rewind`].
    pub(crate) fn mark() -> usize {
        USED.load(Ordering::Relaxed)
    }

    /// Give back everything carved since `mark`, for a test that runs many
    /// fixtures in a row. The caller guarantees that no identity of an
    /// object carved since then is used again: a fresh carve at the same
    /// address starts the same generation, so a stale identity would validate.
    pub(crate) fn rewind(mark: usize) {
        USED.store(mark, Ordering::Relaxed);
    }

    /// Carve `object` into the arena; `None` once the arena is full.
    pub(crate) fn carve<T: CarvedObject>(object: T) -> Option<CarvedId> {
        let size = Carved::<T>::SIZE.next_multiple_of(64);
        let offset = USED.fetch_add(size, Ordering::Relaxed);
        if offset + size > BYTES {
            return None;
        }
        // SAFETY: each carve takes a fresh, 64-byte aligned range of the
        // arena that nothing else names; tests run sequentially.
        Some(unsafe { Carved::<T>::initialize((&raw mut ARENA).cast::<u8>().add(offset), object) })
    }
}
