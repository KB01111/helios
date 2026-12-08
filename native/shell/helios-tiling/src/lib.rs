//! Helios Desktop's tiling rules, with no Win32 in them so every rule is unit tested and checked against the hub's
//! C# implementation through the shared golden fixtures (`tests/fixtures/tiling`).
//!
//! - [`layout`]: the master and stack layout (more layouts follow the same fixture-checked port).
//! - [`policy`]: which windows tile, and when tiling pauses (full-screen games).
//! - [`journal`]: which windows Helios really moved, where they were, and which refused.
//! - [`saved`]: layouts saved per workspace and display, by app slot rather than window handle.
//! - [`template`]: workspace templates such as Code.

pub mod journal;
pub mod layout;
pub mod policy;
pub mod saved;
pub mod template;

pub use layout::{Direction, Layout, Placement, Rect, WindowId, Workspace};
