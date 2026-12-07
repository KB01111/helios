//! `helios-guard`: keeps Explorer's taskbars hidden while a Helios process (the owner) replaces them, and puts them
//! back the moment the owner ends, however it ends: a clean exit, a fail-fast, Task Manager, or a hang someone killed.
//!
//! The owner starts `helios-guard --owner <pid> --record <file>` and signals `Local\HeliosTaskbarGuard.Release.<pid>`
//! to end the takeover. While it runs the guard also re-hides a taskbar that Explorer shows again (an Explorer restart
//! broadcasts `TaskbarCreated`; a display change makes Explorer re-lay out its bars), so Helios mode survives both.
//! Before changing a work area it writes the record file; if the guard itself is killed, the hub's next start reads
//! it and finishes the job. Nothing is written to Explorer's configuration: hiding is a window state.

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
