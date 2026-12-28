# vesper-nucleus-tests (doc/split-repos.md): the kernel tests and their programs

# Sort components alphabetically!
# vesper-nucleus-tests' EL0 programs (in `user_components`)
vesper_nucleus_tests_components := 'dispatch-actor dispatch-child dispatch-dispatcher driver-probe endpoint-client endpoint-component endpoint-server fault-bare fault-faulter fp-bench-worker fp-probe fp-worker hello irq-receiver preempt-reader preempt-spinner'

# === E2E test kernels (Kickstart images with test programs) ===

# Build the endpoint-test e2e kernel (three-party rendezvous through an endpoint component)
_build-endpoint-test board=boards features='qemu,test_image':(_build-components board features) (_build-test-kernel 'endpoint-test' board features)

# Build the fp-trap-test e2e kernel (its nucleus carries the test-only `fp_trap_test` trap hook); `features` adds `fp_entry_trap`
_build-fp-trap-test board=boards features='qemu,fp_trap_test,test_image':(_build-components board 'qemu' features) (_build-test-kernel 'fp-trap-test' board features)

# Build the fp-test e2e kernel (FP/SIMD state per AddressSpace); `features`: 'qemu' for QEMU, '' for the boards, plus `fp_entry_trap` for the kernel-entry FP guard
_build-fp-test board=boards features='qemu,test_image' component_features=(if features =~ 'qemu' { 'qemu' } else { '' }): (_build-components board component_features features) (_build-test-kernel 'fp-test' board features)

# Build the fp-bench kernel (an FP workload timed with a Signal, an integer-only Call and an FP Call per loop iteration); `features`: 'qemu' for QEMU, '' for the boards, plus `fp_entry_trap` for the guarded profile
_build-fp-bench board=boards features='qemu,test_image' component_features=(if features =~ 'qemu' { 'qemu' } else { '' }): (_build-components board component_features features) (_build-test-kernel 'fp-bench' board features)

# Build the preempt-test e2e kernel (timer tick and preemption of EL1t and EL0 Threads)
_build-preempt-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'preempt-test' board)

# Build the dispatch-test e2e kernel (a userspace root dispatcher bound to the Scheduler)
_build-dispatch-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'dispatch-test' board)

# Build the driver-test e2e kernel (Kickstart driver matching and the driver init page)
_build-driver-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'driver-test' board)

# Build the irq-test e2e kernel (interrupt delivery to an EL0 receiver Thread)
_build-irq-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'irq-test' board)

# Build the fault-test e2e kernel (fault delivery to EL0 fault handlers)
_build-fault-test board=boards: (_build-components board 'qemu' 'qemu,test_image') (_build-test-kernel 'fault-test' board 'qemu,test_image')

# Build every-test's programs: the echo_v1 exporter and the client importing it via every, for the image configuration `board` + `image_features`; only every-test bundles them, so they are not in `user_components`
_build-every-programs board=boards features='qemu' image_features=features: (_alruna-build 'every-echo every-client' board 'user' features image_features)

# Build the every-test e2e kernel (three programs exporting echo_v1 and a client importing it via every max 2)
_build-every-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-every-programs board 'qemu' test_kernel_features) (_build-test-kernel 'every-test' board)

# Build placement-test's program: an unpinned spinner, for the image configuration `board` + `image_features`; only placement-test bundles it, so it is not in `user_components`
_build-placement-programs board=boards features='qemu' image_features=features: (_alruna-build 'placement-spinner' board 'user' features image_features)

# Build the placement-test e2e kernel (five unpinned spinners the idle cores' dispatchers pull from the boot core)
_build-placement-test board=boards: (_build-components board 'qemu' test_kernel_features) (_build-placement-programs board 'qemu' test_kernel_features) (_build-test-kernel 'placement-test' board)

# Build the smp-test e2e kernel (its nucleus carries the test-only `smp_test` IPI ping hook)
_build-smp-test board=boards features='qemu,debug_kernel,smp_test': (_build-test-kernel 'smp-test' board features)

# Build preempt-test with its suite on core 1 (its `on_core1`)
_build-preempt-test-core1 board=boards: (_build-components board 'qemu' test_kernel_features) (_build-test-kernel 'preempt-test' board test_kernel_features 'on_core1')

# === Hardware test images (booted on a Raspberry Pi via chainofcommand) ===

# Build smp-test for the boards and boot it via chainofcommand (e.g. `just chainboot_serial=/dev/ttyUSB0 boot-smp-test`), or put it on a card image as kernel8.img (`just sdimage smp-test-<boards>.bin`): the UART shows each secondary core's affinity, the coherency counter, an IPI round trip with each core and `smp-test: PASS` or `smp-test: FAIL`
[group("hw")]
boot-smp-test features='smp_test': (_build-test-kernel 'smp-test' boards features) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --kernel "{{ images_dir / 'smp-test-' + boards + (if features == '' { '' } else { '-' + replace(features, ',', '+') }) + profile_suffix + '.bin' }}"

# Build fp-bench and boot it via chainofcommand on a Raspberry Pi 4 (e.g. `just chainboot_serial=/dev/ttyUSB0 boot-fp-bench`); `just boot-fp-bench fp_entry_trap` builds the second profile, with the nucleus's kernel-entry FP guard. The UART shows, for Doom's vertex projection over E1M1 with nothing, a Signal, a Call into an integer-only component and a Call into an FP component per 16-vertex chunk, the fastest and slowest of five runs and what one call adds, then the benchmark Thread's FP counters and the nucleus's FP totals
[group("hw")]
boot-fp-bench features='' image=trim_start_match(features + ',test_image', ','): (_build-fp-bench boards image) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --rate-reset false --kernel "{{ images_dir / 'fp-bench-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# Build fp-test and boot it via chainofcommand on a Raspberry Pi 4 (e.g. `just chainboot_serial=/dev/ttyUSB0 boot-fp-test`); `just boot-fp-test fp_entry_trap` runs it with the nucleus's kernel-entry FP guard. The UART shows each check: the FP spinners across preemption, a Call into an FP and into an integer-only component, a handled fault, then `✅` or the failed assertion's panic
[group("hw")]
boot-fp-test features='' image=trim_start_match(features + ',test_image', ','): (_build-fp-test boards image) chainofcommand
    target/debug/chainofcommand {{ chainofcommand_args }} --rate-reset false --kernel "{{ images_dir / 'fp-test-' + boards + '-' + replace(image, ',', '+') + profile_suffix + '.bin' }}"

# === Testing ===

_test-vesper-nucleus-tests: _test-capability _test-memory _test-smp _test-smp-rpi4 _test-sync _test-ppc _test-preempt _test-preempt-rpi4 _test-sync-core1 _test-sync-core1-rpi4 _test-ppc-core1 _test-ppc-core1-rpi4 _test-preempt-core1 _test-preempt-core1-rpi4 _test-dispatch _test-dispatch-rpi4 _test-irq _test-irq-rpi4 _test-driver _test-driver-rpi4 _test-every _test-placement _test-placement-rpi4 _test-endpoint _test-fp-trap _test-fp-entry-trap _test-fp _test-fp-bench _test-fault

# Boot capability-test: boot-table invariants, debug console key, KeyTable/Frame Retype, Untyped split
_test-capability: (_run-test-kernel 'capability-test')

# Boot ppc-test: Invocation construction and same-Thread PPC Call/Return into the Bounce AddressSpace
_test-ppc: (_run-test-kernel 'ppc-test')

# Boot sync-test: Notification, EventCount, blocking waits through the Bounce Thread, Thread.Retire
_test-sync: (_run-test-kernel 'sync-test')

# Boot ppc-test and sync-test with their suites on core 1 (the crates' `on_core1`): after its provisioning the boot Thread moves to core 1, under the test dispatcher bound to core 1's root Scheduler, and the checks run there as on the boot core
_test-ppc-core1: (_run-test-kernel 'ppc-test' ('_build-test-kernel ppc-test ' + boards + ' ' + test_kernel_features + ' on_core1') 'rpi3' test_kernel_features '' 'on_core1')
_test-ppc-core1-rpi4: (_run-test-kernel 'ppc-test' ('_build-test-kernel ppc-test ' + boards + ' ' + test_kernel_features + ' on_core1') 'rpi4' test_kernel_features '' 'on_core1')
_test-sync-core1: (_run-test-kernel 'sync-test' ('_build-test-kernel sync-test ' + boards + ' ' + test_kernel_features + ' on_core1') 'rpi3' test_kernel_features '' 'on_core1')
_test-sync-core1-rpi4: (_run-test-kernel 'sync-test' ('_build-test-kernel sync-test ' + boards + ' ' + test_kernel_features + ' on_core1') 'rpi4' test_kernel_features '' 'on_core1')

# Boot memory-test: PageTable/Frame mapping, alias policy, ASIDs, activation and TLB invalidation, AddressSpace.Retire
_test-memory: (_run-test-kernel 'memory-test')

# Boot smp-test: the secondary cores come online through the spin table, report their affinity and logical index, pass a cross-core cacheable counter, and make an IPI round trip with the boot core
_test-smp: (_run-test-kernel 'smp-test' '_build-smp-test' 'rpi3' 'qemu,debug_kernel,smp_test')

# Boot smp-test on the Raspberry Pi 4 machine (IPIs through the GIC-400's SGIs)
_test-smp-rpi4: (_run-test-kernel 'smp-test' '_build-smp-test' 'rpi4' 'qemu,debug_kernel,smp_test')

# Boot preempt-test: interrupt-controller component, kernel timer tick and round-robin preemption of Threads that never yield
_test-preempt: (_run-test-kernel 'preempt-test' '_build-preempt-test' 'rpi3' test_kernel_features qemu_icount_opts)

# Boot preempt-test on the Raspberry Pi 4 machine: the same image, ticking through the GICv2 component
_test-preempt-rpi4: (_run-test-kernel 'preempt-test' '_build-preempt-test' 'rpi4' test_kernel_features qemu_icount_opts)

# Boot preempt-test with its suite on core 1, on both machines: core 1's timer ticks through the BCM2836 local controller and through the GIC
_test-preempt-core1: (_run-test-kernel 'preempt-test' '_build-preempt-test-core1' 'rpi3' test_kernel_features qemu_icount_opts 'on_core1')
_test-preempt-core1-rpi4: (_run-test-kernel 'preempt-test' '_build-preempt-test-core1' 'rpi4' test_kernel_features qemu_icount_opts 'on_core1')

# Boot dispatch-test: a userspace root dispatcher runs worker Threads round-robin through Scheduler.Dispatch
_test-dispatch: (_run-test-kernel 'dispatch-test' '_build-dispatch-test' 'rpi3' test_kernel_features qemu_icount_opts)

# Boot dispatch-test on the Raspberry Pi 4 machine
_test-dispatch-rpi4: (_run-test-kernel 'dispatch-test' '_build-dispatch-test' 'rpi4' test_kernel_features qemu_icount_opts)

# Boot driver-test: Kickstart loads a probe driver per matching device tree node and hands it registers, interrupts, memory and a Time; the PL011 probe's high-priority Thread must wake on time beside two spinning normal Threads (the root dispatcher's priorities), and a spinning input Thread must not keep them off the CPU (the starvation guard)
_test-driver: (_run-test-kernel 'driver-test' '_build-driver-test' 'rpi3' test_kernel_features qemu_icount_opts)

# Boot driver-test on the Raspberry Pi 4 machine: the same checks through the GICv2 component
_test-driver-rpi4: (_run-test-kernel 'driver-test' '_build-driver-test' 'rpi4' test_kernel_features qemu_icount_opts)

# Boot every-test: a client importing echo_v1 `via every max 2` from three exporting programs is linked to the first two, each pair with a data area of its own, and calls both
_test-every: (_run-test-kernel 'every-test' '_build-every-test')

# Boot placement-test: five unpinned spinners start on the boot core, and each idle core's dispatcher pulls one onto a Time of its own core
_test-placement: (_run-test-kernel 'placement-test' '_build-placement-test')

# Boot placement-test on QEMU's raspi4b
_test-placement-rpi4: (_run-test-kernel 'placement-test' '_build-placement-test' 'rpi4')

# Boot irq-test: IRQControl.Issue, IRQHandler binding and Ack, repeated virtual-timer interrupts delivered to an EL0 receiver Thread
_test-irq: (_run-test-kernel 'irq-test' '_build-irq-test')

# Boot irq-test on the Raspberry Pi 4 machine: the same checks through the GICv2 component
_test-irq-rpi4: (_run-test-kernel 'irq-test' '_build-irq-test' 'rpi4')

# Boot endpoint-test: client, endpoint and server AddressSpaces rendezvous through PPC
_test-endpoint: (_run-test-kernel 'endpoint-test' '_build-endpoint-test' 'rpi3' 'qemu,test_image')

# Boot fp-trap-test: an FP/SIMD instruction must trap at EL1t and at EL0
_test-fp-trap: (_run-test-kernel 'fp-trap-test' '_build-fp-trap-test' 'rpi3' 'qemu,fp_trap_test,test_image')

# Boot fp-trap-test with the nucleus's `fp_entry_trap` guard: kernel FP/SIMD use serving an FP frame traps at EL1
_test-fp-entry-trap: (_run-test-kernel 'fp-trap-test' ('_build-fp-trap-test ' + boards + ' qemu,fp_trap_test,fp_entry_trap,test_image') 'rpi3' 'qemu,fp_trap_test,fp_entry_trap,test_image')

# Boot fp-test: FP components keep their V registers across preemption, Calls and a handled fault, and FP/SIMD traps in an integer-only callee
_test-fp: (_run-test-kernel 'fp-test' ('_build-fp-test ' + boards + ' ' + test_kernel_features) 'rpi3' test_kernel_features)

# Boot a short fp-bench on the Raspberry Pi 4 machine: every variant runs and computes the same checksum (the timings mean nothing under QEMU)
_test-fp-bench: (_run-test-kernel 'fp-bench' ('_build-fp-bench ' + boards + ' ' + test_kernel_features) 'rpi4' test_kernel_features)

# Boot fault-test: faults are delivered to EL0 fault handlers (skip, retry, terminate, Return faults) and every unhandled case parks the Thread
_test-fault: (_run-test-kernel 'fault-test' '_build-fault-test' 'rpi3' 'qemu,test_image')
