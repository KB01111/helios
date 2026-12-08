//! `helios-guard`: keeps Explorer's taskbars hidden while a Helios process (the owner) replaces them, and puts them
//! back the moment the owner ends, however it ends: a clean exit, a fail-fast, Task Manager, or a hang someone killed.
//!
//! The owner starts `helios-guard --owner <pid> --record <file> [--release <event>]` and signals the release event
//! (`Local\HeliosTaskbarGuard.Release.<pid>` unless named) to end the takeover. While it runs the guard also re-hides a
//! taskbar that Explorer shows again (an Explorer restart broadcasts `TaskbarCreated`; a display change makes Explorer
//! re-lay out its bars), so Helios mode survives both. It writes the record file before it changes anything in
//! Explorer, and changes nothing while the record cannot be saved; if the guard itself is killed, the hub reads the
//! record and finishes the job. The one Explorer setting it touches, auto-hide, is put back from that record.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod plan;

#[cfg(windows)]
mod guard;

fn main() {
    let args = match plan::parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("helios-guard: {error}");
            std::process::exit(2);
        }
    };
    #[cfg(windows)]
    std::process::exit(guard::run(args));
    #[cfg(not(windows))]
    {
        let _ = args;
        std::process::exit(1);
    }
}
