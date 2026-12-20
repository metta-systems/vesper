/*
 * SPDX-License-Identifier: BlueOak-1.0.0
 * Copyright (c) Berkus Decker <berkus+vesper@metta.systems>
 */

#![no_std]
// #![feature(custom_test_frameworks)]
// #![test_runner(libtest::test_runner)]
// #![reexport_test_harness_main = "test_main"]

pub mod semihosting {
    #[repr(C)]
    struct ExitParameters {
        arg0: u64,
        arg1: u64,
    }

    #[expect(non_upper_case_globals)]
    const ADP_Stopped_ApplicationExit: u64 = 0x20026;

    #[inline]
    pub fn exit(code: u32) -> ! {
        let params = ExitParameters {
            arg0: ADP_Stopped_ApplicationExit,
            arg1: u64::from(code),
        };
        sys_exit_call(&params)
    }

    #[inline]
    pub fn exit_success() -> ! {
        exit(0)
    }

    #[inline]
    pub fn exit_failure() -> ! {
        exit(1)
    }

    #[cfg(target_arch = "aarch64")]
    fn sys_exit_call(params: &ExitParameters) -> ! {
        // SAFETY: safe enough!
        unsafe {
            core::arch::asm!(
                "hlt #0xF000",
                in("w0") 0x20, // Sys_Exit_Extended
                in("x1") core::ptr::from_ref(params) as u64,
                options(nostack)
            );
            loop {
                core::arch::asm!("wfe", options(nomem, nostack));
            }
        }
    }

    // Host builds (the host tests on x86-64) link the semihosting callers but
    // never run under QEMU.
    #[cfg(not(target_arch = "aarch64"))]
    fn sys_exit_call(_params: &ExitParameters) -> ! {
        unimplemented!("semihosting is only available on aarch64")
    }

    #[cfg(target_arch = "aarch64")]
    #[inline]
    pub fn sys_write0_call(text: &core::ffi::CStr) {
        // SAFETY: text must be \0-terminated, which CStr above shall ensure.
        unsafe {
            core::arch::asm!(
                "hlt #0xF000",
                in("w0") 0x04, // Sys_Write0
                in("x1") text.as_ptr() as u64,
                options(nostack)
            );
        }
    }

    #[cfg(not(target_arch = "aarch64"))]
    pub fn sys_write0_call(_text: &core::ffi::CStr) {
        unimplemented!("semihosting is only available on aarch64")
    }

    #[doc(inline)]
    pub use crate::{semi_print as print, semi_println as println};
}

// For the print macros, so their callers need not depend on libprint.
#[doc(hidden)]
pub use libprint as __libprint;

#[macro_export]
macro_rules! semi_print {
    // semi::print!("a {} event", "log")
    ($($arg:tt)+) => {
        #[cfg(qemu)]
        {
            let mut buf = [0_u8; 4096]; // Increase this buffer size to allow dumping larger panic texts.
            $crate::semihosting::sys_write0_call(
                $crate::__libprint::format_cstr(&mut buf, core::format_args!($($arg)+)).unwrap(),
            );
        }
        #[cfg(not(qemu))]
        {}
    };
}

#[macro_export]
macro_rules! semi_println {
    // semi::println!()
    () => {
        #[cfg(qemu)]
        {
            let mut buf = [0_u8; 4096]; // Increase this buffer size to allow dumping larger panic texts.
            $crate::semihosting::sys_write0_call(
                $crate::__libprint::format_cstr(&mut buf, core::format_args_nl!("")).unwrap(),
            );
        }
        #[cfg(not(qemu))]
        {}
    };
    // semi::println!("a {} event", "log")
    ($($arg:tt)+) => {
        #[cfg(qemu)]
        {
            let mut buf = [0_u8; 4096]; // Increase this buffer size to allow dumping larger panic texts.
            $crate::semihosting::sys_write0_call(
                $crate::__libprint::format_cstr(&mut buf, core::format_args_nl!($($arg)+)).unwrap(),
            );
        }
        #[cfg(not(qemu))]
        {}
    };
}
