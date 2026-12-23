//! Helios Core: an on-demand, user-session process that hosts sandboxed plugins for the Helios shell.
//!
//! It is not a service and never runs elevated. The shell starts it when a plugin feature is first needed,
//! passes its own process id, and the core exits when the shell exits or after a while without clients.

pub mod ai_plugin;
pub mod registry;
pub mod security;
pub mod server;
