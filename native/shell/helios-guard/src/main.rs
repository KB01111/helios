//! `helios-guard`: keeps Explorer's primary taskbar hidden while a Helios process (the owner) replaces it, and puts it
//! back the moment the owner ends, however it ends: a clean exit, a fail-fast, Task Manager, or a hang someone killed.
//!
//! The owner starts `helios-guard --owner <pid> --record <file> --kind desktop|hub [--reserve <top>,<bottom>]
//! [--release <event>] [--ack <event>] [--peek <event>]`, waits for the ack event (signaled once the takeover is
//! verified), and signals the release event to end it. The guard journals every step in the record file before it
//! changes anything in Explorer; whoever finds a record nobody looks after any more restores it.
//!
//! With no arguments (Start's *Helios Recovery*, or `helios-recover` from Run) or with `--recover`, it puts Windows
//! back from any record it finds, asks a live guard to let go first, and turns the takeover off until the user turns
//! it on again. That route needs neither the GPUI desktop nor the WinUI hub.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod plan;

#[cfg(windows)]
mod guard;
#[cfg(windows)]
#[path = "../../parking.rs"]
mod parking;

fn main() {
    let command = match plan::parse_args(std::env::args().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("helios-guard: {error}");
            std::process::exit(plan::Exit::BadArguments.code());
        }
    };
    #[cfg(windows)]
    std::process::exit(match command {
        plan::Command::WatchWindows { owner, ack } => guard::watch_windows(owner, &ack),
        plan::Command::Guard(args) => guard::run(args),
        plan::Command::CheckParking => guard::check_parking(),
        plan::Command::Recover { record, quiet, only_stale, no_marker, only_kind, only_guard } => {
            guard::recover(record, quiet, only_stale, no_marker, only_kind, only_guard)
        }
    });
    #[cfg(not(windows))]
    {
        let _ = command;
        std::process::exit(1);
    }
}
