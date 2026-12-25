// Host builds only check that the crate builds; the component itself runs on
// Vesper.
#![cfg_attr(target_os = "vesper", no_std, no_main)]

//! The log server component (`doc/agentic/logging-design.md`): it writes the
//! lines its clients put on their `log_v1` io-channels (see
//! `interfaces/log/log_v1.if`) to the `serial_output_v1` of the UART the
//! `console` role names (LOGGING-21), beside the shell's console. Under QEMU
//! it writes them to the semihosting console instead, at once, and leaves the
//! serial output alone.
//!
//! Its one Thread takes, in turn, at most one line from each client's channel
//! (so a client that floods gets no more of the UART than the others),
//! formats it with its timestamp and level ([`liblog_protocol::format_line`]),
//! gathers the lines in buffers of the serial output's data pages and hands
//! them to the PL011 driver. A buffer holding a client's last line (a panic
//! or a fault) goes back only once the driver sent it, so the client can wait
//! for that line to leave for the UART. When the serial buffers are all in flight it
//! stops taking lines: the clients' buffers fill up and the clients drop
//! lines and count them, never waiting. With nothing to do it sleeps until a
//! client's `flush` or a few milliseconds pass.
//!
//! `flush` runs on the client's Thread: it only advances the server's own
//! `EventCount` (`DriverInit::event_count`), which the server's Thread sleeps
//! on.
//!
//! It also exports `log_server_v1`: `set_level` sets the least severe level it
//! writes, for every client (`trace` until then); lines below it go back
//! unwritten.

#[cfg(target_os = "vesper")]
mod component;

#[cfg(not(target_os = "vesper"))]
fn main() {}
