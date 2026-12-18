//! Host tests of the pin set a Thread declares (SMP-18, SMP-32) and of what
//! the root dispatcher reads per core from its dispatch area.

#[cfg(test)]
mod tests {
    use vesper_device_driver::{
        CoreDispatch, CoreSet, DISPATCH_CORE_BYTES, Dispatch, DispatchInit, MAX_DISPATCHED_THREADS,
        Priority, ThreadDeclaration, driver_threads,
    };

    #[test]
    fn a_core_set_names_any_of_64_cores() {
        assert!(CoreSet::ANY.is_unpinned());
        assert_eq!(CoreSet::ANY.lowest(), None);
        assert_eq!(CoreSet::of(&[2, 3]).mask(), 0b1100);
        assert_eq!(CoreSet::of(&[2, 3]).lowest(), Some(2));
        // The set does not depend on how many cores the system has: every
        // core below 64 stays, and only cores a set cannot name are left out.
        assert_eq!(CoreSet::from_mask(u64::MAX).mask(), u64::MAX);
        assert_eq!(CoreSet::of(&[63]).mask(), 1 << 63);
        assert!(CoreSet::of(&[64, 99]).is_unpinned());
        assert_eq!(CoreSet::of(&[1, 64]), CoreSet::of(&[1]));
    }

    #[test]
    fn a_set_keeps_only_the_online_cores() {
        let set = CoreSet::of(&[1, 3]);
        // Core 3 is not online: core 1 is left, and the Thread starts there.
        assert_eq!(set.within(0b0011), CoreSet::of(&[1]));
        assert_eq!(set.within(0b0011).lowest(), Some(1));
        // Neither is online: the set is empty, so the Thread is unpinned.
        assert!(set.within(0b0001).is_unpinned());
        // A core beyond the system's cores is never online.
        assert_eq!(CoreSet::of(&[1, 40]).within(0b1111), CoreSet::of(&[1]));
    }

    fn worker(_init_va: u64) -> ! {
        unreachable!("never entered on the host")
    }

    driver_threads!(
        worker => Priority::HIGH; on CoreSet::of(&[1]),
        worker; on CoreSet::of(&[2, 3]),
        worker => Priority::INPUT,
        worker,
    );

    #[test]
    fn driver_threads_records_priority_and_cores() {
        let declared: [&ThreadDeclaration; 4] = core::array::from_fn(|i| &DRIVER_THREADS[i]);
        let summary = declared.map(|thread| (thread.priority, thread.cores));
        assert_eq!(
            summary,
            [
                (Priority::HIGH, CoreSet::of(&[1])),
                (Priority::NORMAL, CoreSet::of(&[2, 3])),
                (Priority::INPUT, CoreSet::ANY),
                (Priority::NORMAL, CoreSet::ANY),
            ]
        );
    }

    #[test]
    fn the_core_table_follows_the_record() {
        assert_eq!(
            DispatchInit::table_bytes(3),
            size_of::<DispatchInit>() + 3 * size_of::<CoreDispatch>()
        );
        assert_eq!(size_of::<DispatchInit>() % align_of::<CoreDispatch>(), 0);
        // Each core's state starts a cache line of its own.
        assert_eq!(DISPATCH_CORE_BYTES % 128, 0);
    }

    #[test]
    fn each_core_finds_its_threads_by_index() {
        let mut init = DispatchInit {
            core_count: 3,
            core_state: 0,
            stride: 128,
            first_thread_key_slot: 256,
            first_time_key_slot: 512,
            capacity: 5,
            first_spare_slot: 1024,
            spare_slot_count: 64,
            priorities: [Priority::NORMAL; MAX_DISPATCHED_THREADS],
            core_sets: [CoreSet::ANY; MAX_DISPATCHED_THREADS],
        };
        init.priorities[4] = Priority::HIGH;
        init.core_sets[4] = CoreSet::of(&[1]);
        let empty = CoreDispatch {
            scheduler: 0,
            time: 0,
            records: 0,
            slot_count: 0,
            first_index: 0,
        };
        // Core 0 has three Threads (indices 0 to 2), core 1 two (3 and 4),
        // core 2 none.
        let mut cores = [empty; 3];
        cores[0].slot_count = 3;
        cores[1].slot_count = 2;
        cores[1].first_index = 3;
        let dispatch = Dispatch {
            init: &init,
            cores: &cores,
        };

        assert_eq!(dispatch.index(0, 1), Some(0));
        assert_eq!(dispatch.index(0, 3), Some(2));
        assert_eq!(dispatch.index(1, 1), Some(3));
        assert_eq!(dispatch.index(1, 2), Some(4));
        // Slot 0 is the dispatcher's own record; slots past a core's count,
        // a core without Threads and a core past the table have none.
        assert_eq!(dispatch.index(0, 0), None);
        assert_eq!(dispatch.index(1, 3), None);
        assert_eq!(dispatch.index(2, 1), None);
        assert_eq!(dispatch.index(3, 1), None);

        assert_eq!(dispatch.priority(1, 2), Priority::HIGH);
        assert_eq!(dispatch.core_set(1, 2), CoreSet::of(&[1]));
        assert_eq!(dispatch.priority(1, 3), Priority::NORMAL);
        // The keys follow the index: slot 256 + 1 + index.
        assert_eq!(dispatch.thread_key_slot(0, 1), Some(257));
        assert_eq!(dispatch.thread_key_slot(1, 2), Some(261));
        assert_eq!(dispatch.thread_key_slot(1, 3), None);
        assert_eq!(dispatch.thread_count(), 5);
    }
}
