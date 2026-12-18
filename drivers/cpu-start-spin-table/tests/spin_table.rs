//! Host tests of the spin-table release logic against the Raspberry Pi 3 and 4 table.

#[cfg(test)]
mod tests {
    use {
        cpu_start_spin_table::{ReleaseWord, SpinTable},
        libcpu_start::{CpuEntry, CpuStartRecord, StartStatus},
    };

    /// Records every release instead of touching memory.
    #[derive(Default)]
    struct Recorder {
        releases: Vec<(u64, u64)>,
    }

    impl ReleaseWord for Recorder {
        unsafe fn release(&mut self, word: u64, entry: u64) {
            self.releases.push((word, entry));
        }
    }

    /// The Raspberry Pi 3 and 4: Aff0 0..3, release words 0xd8, 0xe0, 0xe8, 0xf0.
    fn raspberry_pi() -> CpuStartRecord<4> {
        let mut record = CpuStartRecord::<4>::default();
        record.config.cpu_count = 4;
        for (index, word) in [0xd8, 0xe0, 0xe8, 0xf0].into_iter().enumerate() {
            record.cpus[index] = CpuEntry {
                affinity: index as u64,
                release_address: word,
            };
        }
        record
    }

    const ENTRY: u64 = 0x8_0000;

    #[test]
    fn releases_each_core_through_its_own_word() {
        let record = raspberry_pi();
        let table = SpinTable::new(record.view()).expect("valid table");
        let mut machine = Recorder::default();
        for cpu in 1..4 {
            assert_eq!(
                table.start(cpu, u64::from(cpu), ENTRY, &mut machine),
                StartStatus::Success
            );
        }
        assert_eq!(
            machine.releases,
            [(0xe0, ENTRY), (0xe8, ENTRY), (0xf0, ENTRY)]
        );
    }

    #[test]
    fn refuses_a_core_it_does_not_know_and_writes_nothing() {
        let record = raspberry_pi();
        let table = SpinTable::new(record.view()).expect("valid table");
        let mut machine = Recorder::default();
        // Past the table, and an affinity that does not match the index.
        assert_eq!(
            table.start(4, 4, ENTRY, &mut machine),
            StartStatus::NoSuchCpu
        );
        assert_eq!(
            table.start(2, 0x200, ENTRY, &mut machine),
            StartStatus::NoSuchCpu
        );
        assert!(machine.releases.is_empty());
    }

    #[test]
    fn refuses_an_entry_that_is_no_instruction_address() {
        let record = raspberry_pi();
        let table = SpinTable::new(record.view()).expect("valid table");
        let mut machine = Recorder::default();
        for entry in [0, ENTRY + 2] {
            assert_eq!(
                table.start(1, 1, entry, &mut machine),
                StartStatus::InvalidAddress
            );
        }
        assert!(machine.releases.is_empty());
    }

    #[test]
    fn needs_cpus_with_release_words() {
        assert_eq!(
            SpinTable::new(CpuStartRecord::<4>::default().view()),
            Err(StartStatus::InvalidConfig)
        );
        let mut missing = raspberry_pi();
        missing.cpus[3].release_address = 0;
        assert_eq!(
            SpinTable::new(missing.view()),
            Err(StartStatus::InvalidConfig)
        );
    }
}
