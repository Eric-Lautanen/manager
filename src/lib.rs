//! manager's dependency-free core. The binary in `main.rs` is only a thin dispatcher.
//! Keeping this a library makes every module testable from integration tests and keeps the
//! OS-independent layers independent of argument parsing and windowing.

pub mod act;
pub mod alert;
pub mod app;
pub mod cli;
pub mod error;
pub mod explain;
pub mod gfx;
pub mod io;
pub mod layout;
pub mod model;
pub mod platform;
pub mod query;
pub mod sampler;
pub mod settings;
pub mod sys;
pub mod time;
pub mod ui;
