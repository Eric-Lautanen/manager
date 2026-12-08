//! OS data sources. Everything that talks to the OS lives in `sys/<os>.rs`; everything that
//! interprets raw OS bytes/text lives in `sys/parse/`. `sys/fake.rs` is a scripted machine that
//! makes every other layer testable without an OS.

pub mod actions;
pub mod fake;
pub mod parse;
pub mod system_lists;

use crate::model::{Capability, Snapshot};
use crate::time::{Clock, SystemClock};
use std::collections::BTreeSet;
use std::fmt;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

#[derive(Debug)]
pub enum SourceError {
    Io(std::io::Error),
    UnknownScenario(String),
    Unsupported(&'static str),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "OS data source failed: {e}"),
            Self::UnknownScenario(s) => write!(f, "unknown fake scenario '{s}'"),
            Self::Unsupported(s) => write!(f, "unsupported on this OS: {s}"),
        }
    }
}

impl std::error::Error for SourceError {}

impl From<std::io::Error> for SourceError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub trait Source: Send {
    /// One raw sample. The sampler turns cumulative counters into rates and a `Snapshot`.
    fn sample(&mut self) -> Result<Snapshot, SourceError>;
    fn capabilities(&self) -> BTreeSet<Capability>;
    fn name(&self) -> String;
}

impl Source for Box<dyn Source> {
    fn sample(&mut self) -> Result<Snapshot, SourceError> {
        (**self).sample()
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        (**self).capabilities()
    }

    fn name(&self) -> String {
        (**self).name()
    }
}

/// A source for platforms whose sampler is not implemented yet. It reports honestly that the
/// data is unavailable; it never fabricates zeros.
pub struct UnsupportedSource;

impl Source for UnsupportedSource {
    fn sample(&mut self) -> Result<Snapshot, SourceError> {
        let mut snap = Snapshot::empty();
        snap.taken_at_wall = SystemClock.now_wall();
        snap.taken_at_mono = SystemClock.now_mono();
        Ok(snap)
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        BTreeSet::new()
    }

    fn name(&self) -> String {
        "unsupported".into()
    }
}

#[cfg(target_os = "windows")]
pub fn platform_source() -> Box<dyn Source> {
    Box::new(windows::WindowsSource::new())
}

#[cfg(target_os = "linux")]
pub fn platform_source() -> Box<dyn Source> {
    Box::new(linux::LinuxSource::new())
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn platform_source() -> Box<dyn Source> {
    Box::new(UnsupportedSource)
}

/// `fake[:scenario]` for deterministic data, `real`/`auto` for the OS source.
pub fn make_source(spec: &str) -> Result<Box<dyn Source>, SourceError> {
    if let Some(scenario) = spec.strip_prefix("fake:") {
        return Ok(Box::new(fake::FakeSource::new(scenario)?));
    }
    match spec {
        "fake" => Ok(Box::new(fake::FakeSource::new("steady")?)),
        "real" | "auto" => Ok(platform_source()),
        other => Err(SourceError::UnknownScenario(other.to_owned())),
    }
}
