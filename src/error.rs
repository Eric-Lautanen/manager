// Copied from Eric-Lautanen/editor at commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae.
// Manager-specific fixes are recorded in docs/EDITOR_FINDINGS.md.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Parse {
        line: usize,
        col: usize,
        msg: String,
    },
    Platform(String),
    Usage(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Parse { line, col, msg } => write!(f, "parse error at {line}:{col}: {msg}"),
            Self::Platform(m) => write!(f, "platform error: {m}"),
            Self::Usage(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
