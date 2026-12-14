//! Config paths, the capped audit log, and small safe output encoders.
//! No dependency: JSON escaping and CSV neutralisation are hand-written.

pub mod json;
pub mod snapshot;

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const AUDIT_CAP_BYTES: u64 = 500 * 1024;

pub fn config_dir(override_dir: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = override_dir {
        return dir;
    }
    // Unit tests must never read or write the user's real settings, session or audit
    // log. A single per-process directory keeps them hermetic even when tests run in
    // parallel and one of them persists a changed theme.
    #[cfg(test)]
    {
        if let Some(dir) = test_config_dir() {
            return dir;
        }
    }
    if let Ok(dir) = std::env::var("MANAGER_CONFIG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("manager.portable").is_file() {
                return dir.to_path_buf();
            }
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    if cfg!(windows) && !home.is_empty() {
        return PathBuf::from(home)
            .join("AppData")
            .join("Roaming")
            .join("manager");
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("manager");
        }
    }
    if home.is_empty() {
        PathBuf::from("manager.cfg")
    } else {
        PathBuf::from(home).join(".config").join("manager")
    }
}

/// JSON string escape for our small hand-written serializer.
pub fn json_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for c in input.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Spreadsheet-safe CSV cell: neutralise formula prefixes and quote escapes.
pub fn csv_cell(input: &str) -> String {
    let clean: String = crate::model::sanitize(input, 4096)
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    let neutral = clean.starts_with(['=', '+', '-', '@']);
    let quoted = format!("\"{}\"", clean.replace('"', "\"\""));
    if neutral {
        format!("'{quoted}")
    } else {
        quoted
    }
}

pub struct AuditLog {
    path: PathBuf,
}

/// Stable, non-secret correlation key for one audit record. Agents can match a
/// control result to its log line without parsing the human-readable detail.
pub fn audit_id(wall: i64, action: &str, pid: u32, start: i64) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in format!("{wall}|{action}|{pid}|{start}").bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

impl AuditLog {
    pub fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("audit.log"),
        }
    }

    /// Append one JSON line. Rotate at ~500 KiB so the log cannot grow without bound.
    pub fn record(
        &mut self,
        wall: i64,
        action: &str,
        pid: u32,
        start: i64,
        result: &str,
        detail: &str,
    ) -> std::io::Result<()> {
        // A separate advisory lock serialises GUI workers and separate CLI processes. std's
        // File::lock is stable; advisory locks can be ignored by other software but our own
        // writers and readers all take it, which is the race we control.
        let guard = self.lock_file()?;
        guard.lock()?;
        if fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0) >= AUDIT_CAP_BYTES {
            let rotated = self.path.with_extension("1.log");
            let _ = fs::remove_file(&rotated);
            fs::rename(&self.path, rotated)?;
        }
        let line = format!(
            "{{\"id\":{},\"t\":\"{}\",\"action\":{},\"pid\":{pid},\"start\":{start},\"result\":{},\"detail\":{}}}\n",
            json_string(&audit_id(wall, action, pid, start)),
            crate::time::format_utc(wall),
            json_string(action),
            json_string(result),
            json_string(detail),
        );
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()
    }

    fn lock_file(&self) -> std::io::Result<fs::File> {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("audit.lock"))
    }

    pub fn read(&self) -> std::io::Result<String> {
        let guard = self.lock_file()?;
        guard.lock_shared()?;
        let mut text = String::new();
        match fs::File::open(&self.path) {
            Ok(mut f) => {
                f.read_to_string(&mut text)?;
                Ok(text)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e),
        }
    }

    /// Current log plus the single rotated backup, oldest first. An absent
    /// backup is fine; a missing current log is fine too.
    pub fn read_all(&self) -> std::io::Result<String> {
        let guard = self.lock_file()?;
        guard.lock_shared()?;
        let mut text = String::new();
        let rotated = self.path.with_extension("1.log");
        if let Ok(mut f) = fs::File::open(&rotated) {
            let mut old = String::new();
            f.read_to_string(&mut old)?;
            if !old.is_empty() {
                text.push_str(&old);
                if !old.ends_with('\n') {
                    text.push('\n');
                }
            }
        }
        match fs::File::open(&self.path) {
            Ok(mut f) => {
                f.read_to_string(&mut text)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(text)
    }
}

#[cfg(test)]
fn test_config_dir() -> Option<PathBuf> {
    use std::sync::OnceLock;
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    Some(
        DIR.get_or_init(|| {
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            let dir =
                std::env::temp_dir().join(format!("manager-test-{}-{unique}", std::process::id()));
            let _ = fs::create_dir_all(&dir);
            dir
        })
        .clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_and_csv_encoders_escape_untrusted_text() {
        assert_eq!(json_string("a\"b\n"), "\"a\\\"b\\n\"");
        assert_eq!(csv_cell("=cmd"), "'\"=cmd\"");
        assert_eq!(csv_cell("plain"), "\"plain\"");
    }

    #[test]
    fn audit_log_rotates_at_the_cap() {
        let dir = std::env::temp_dir().join(format!("manager-audit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut log = AuditLog::new(&dir);
        for i in 0..3 {
            log.record(1_765_123_200, "kill", 12 + i, 99, "ok", "none")
                .unwrap();
        }
        assert!(log.read().unwrap().contains("\"action\":\"kill\""));
        let dir2 =
            std::env::temp_dir().join(format!("manager-audit-rotate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir2);
        let mut log2 = AuditLog::new(&dir2);
        fs::create_dir_all(&dir2).unwrap();
        fs::write(
            dir2.join("audit.log"),
            vec![b'x'; AUDIT_CAP_BYTES as usize + 1],
        )
        .unwrap();
        log2.record(1, "kill", 1, 1, "ok", "none").unwrap();
        assert!(dir2.join("audit.1.log").exists());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }
}
