//! manager's dependency-free core. The binary in `main.rs` is only a thin dispatcher.
//! Keeping this a library makes every module testable from integration tests and keeps the
//! OS-independent layers independent of argument parsing and windowing.

pub mod act;
pub mod cli;
pub mod explain;
pub mod io;
pub mod model;
pub mod sampler;
pub mod sys;
pub mod time;
