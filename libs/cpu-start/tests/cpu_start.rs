//! Host tests of the start-method ABI: the record layouts Kickstart and a component
//! share, the status codes and the export macro.

#[cfg(test)]
mod tests {
    use {
        core::mem::{offset_of, size_of},
        vesper_cpu_start::{
            ABI_VERSION, Conduit, CpuEntry, CpuStartConfig, CpuStartOps, CpuStartRecord,
            StartStatus, cpu_start_export,
        },
    };

    #[test]
    fn cpu_entry_is_two_words() {
        assert_eq!(size_of::<CpuEntry>(), 16);
        assert_eq!(offset_of!(CpuEntry, affinity), 0);
        assert_eq!(offset_of!(CpuEntry, release_address), 8);
    }

    #[test]
    fn config_header_precedes_the_cpu_table() {
        assert_eq!(size_of::<Conduit>(), 4);
        assert_eq!(offset_of!(CpuStartConfig, cpu_count), 0);
        assert_eq!(offset_of!(CpuStartConfig, conduit), 4);
        assert_eq!(offset_of!(CpuStartConfig, psci_cpu_on), 8);
        assert_eq!(offset_of!(CpuStartConfig, reserved), 12);
        assert_eq!(size_of::<CpuStartConfig>(), 16);
        // The entries follow the header directly, whatever their number.
        assert_eq!(offset_of!(CpuStartRecord<2>, cpus), 16);
        assert_eq!(offset_of!(CpuStartRecord<64>, cpus), 16);
        assert_eq!(size_of::<CpuStartRecord<3>>(), 16 + 3 * 16);
    }

    #[test]
    fn ops_table_is_version_then_two_functions() {
        assert_eq!(offset_of!(CpuStartOps, abi_version), 0);
        assert_eq!(offset_of!(CpuStartOps, init), 8);
        assert_eq!(offset_of!(CpuStartOps, start), 16);
        assert_eq!(size_of::<CpuStartOps>(), 24);
    }

    #[test]
    fn config_lists_only_its_valid_cpus() {
        let mut record = CpuStartRecord::<4>::default();
        record.config.cpu_count = 2;
        record.cpus[1].affinity = 0x100;
        assert_eq!(record.view().cpus.len(), 2);
        assert_eq!(record.view().cpu(1).map(|cpu| cpu.affinity), Some(0x100));
        assert_eq!(record.view().cpu(2), None);
        // A count past the record is clamped, never read beyond it.
        record.config.cpu_count = u32::MAX;
        assert_eq!(record.view().cpus.len(), 4);
    }

    #[test]
    fn a_component_reads_the_cpus_in_place() {
        let mut record = CpuStartRecord::<3>::default();
        record.config.cpu_count = 3;
        record.config.psci_cpu_on = 7;
        record.cpus[2] = CpuEntry {
            affinity: 0x200,
            release_address: 0xf0,
        };
        // What Kickstart passes the component: the header, the entries after it.
        let config = core::ptr::from_ref(&record).cast::<CpuStartConfig>();
        // SAFETY: `record` is a header followed by its three entries, alive here.
        let view = unsafe { CpuStartConfig::view(config) };
        assert_eq!(view, record.view());
        assert_eq!(view.header.psci_cpu_on, 7);
        assert_eq!(view.cpu(2).map(|cpu| cpu.release_address), Some(0xf0));
    }

    #[test]
    fn statuses_round_trip_and_unknown_values_fail() {
        for status in [
            StartStatus::Success,
            StartStatus::InvalidConfig,
            StartStatus::NoSuchCpu,
            StartStatus::AlreadyOn,
            StartStatus::Pending,
            StartStatus::InvalidAddress,
            StartStatus::Denied,
            StartStatus::Failed,
        ] {
            assert_eq!(StartStatus::from_raw(status as i32), status);
        }
        assert_eq!(StartStatus::from_raw(1), StartStatus::Failed);
        assert_eq!(StartStatus::from_raw(-100), StartStatus::Failed);
    }

    unsafe extern "C" fn accept(_config: *const CpuStartConfig) -> i32 {
        StartStatus::Success as i32
    }

    unsafe extern "C" fn refuse(_cpu: u32, _mpidr: u64, _entry: u64, _context: u64) -> i32 {
        StartStatus::NoSuchCpu as i32
    }

    cpu_start_export!(
        CpuStartOps {
            abi_version: ABI_VERSION,
            reserved: 0,
            init: accept,
            start: refuse,
        },
        enable_method = ["spin-table", "psci"]
    );

    #[test]
    fn export_names_the_table_and_its_methods() {
        assert_eq!(CPU_START_OPS.abi_version, ABI_VERSION);
        assert_eq!(&CPU_START_ENABLE_METHOD, b"spin-table\0psci\0");
        // SAFETY: the stub reads nothing.
        let status = unsafe { (CPU_START_OPS.start)(0, 0, 0, 0) };
        assert_eq!(StartStatus::from_raw(status), StartStatus::NoSuchCpu);
    }
}
