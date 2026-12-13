#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Pure-Rust native desktop UI for the NoteF Markdown knowledge workspace.
//!
//! Built on `eframe`/`egui` 0.38.0 and [`notef_core`], enforcing strict separation
//! between the UI render loop and the background [`worker`] thread.

pub mod app;
pub mod export;
pub mod graph_sim;
pub mod launch;
pub mod theme;
pub mod views;
pub mod worker;

pub use app::NoteFApp;
