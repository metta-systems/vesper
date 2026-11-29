#![no_std]
#![no_main]

//! placement-test's program: its one Thread, unpinned, spins forever and
//! never blocks or yields. Several of them keep the boot core's queue full,
//! so the idle cores' root dispatchers pull some of them (SMP-36).

libuser::entry!(main);

fn main(_init_va: u64) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
