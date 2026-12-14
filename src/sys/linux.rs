//! Linux data source: `/proc` and `/sys`, plus a small libc declaration for `sysconf`.
//! All `unsafe` is confined to this file and carries a SAFETY comment.

use crate::model::{
    Capability, CoreRecord, CpuKind, MemoryHealth, Metric, ProcessRecord, ProcessState, Snapshot,
    Unavailable,
};
use crate::sys::{parse, Source, SourceError};
use crate::time::{Clock, SystemClock};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const SC_CLK_TCK: i32 = 2; // POSIX _SC_CLK_TCK on Linux.

fn ticks_per_second() -> f64 {
    // SAFETY: `sysconf` is a libc function already linked by std; `_SC_CLK_TCK` takes no
    // pointer argument and cannot invalidate Rust state. A failure falls back to 100.
    let value = unsafe { sysconf(SC_CLK_TCK) };
    if value > 0 {
        value as f64
    } else {
        100.0
    }
}

extern "C" {
    fn sysconf(name: i32) -> i64;
}

pub struct LinuxSource {
    ticks: f64,
}

impl LinuxSource {
    pub fn new() -> Self {
        Self {
            ticks: ticks_per_second(),
        }
    }

    fn read(path: &Path) -> Result<String, SourceError> {
        Ok(fs::read_to_string(path)?)
    }

    fn process_state(c: char) -> ProcessState {
        match c {
            'R' => ProcessState::Running,
            'S' => ProcessState::Sleeping,
            'D' => ProcessState::DiskWait,
            'T' | 't' => ProcessState::Stopped,
            'Z' => ProcessState::Zombie,
            _ => ProcessState::Unknown,
        }
    }

    fn memory_health(mem: &std::collections::HashMap<String, u64>) -> (MemoryHealth, String) {
        if let Ok(psi) = fs::read_to_string("/proc/pressure/memory") {
            if let Some(line) = psi.lines().find(|l| l.starts_with("some ")) {
                if let Some(value) = line.split_whitespace().find(|v| v.starts_with("avg10=")) {
                    if let Ok(stall) = value.trim_start_matches("avg10=").parse::<f32>() {
                        let health = if stall > 20.0 {
                            MemoryHealth::Critical
                        } else if stall > 5.0 {
                            MemoryHealth::Warning
                        } else {
                            MemoryHealth::Normal
                        };
                        return (health, "PSI memory avg10".into());
                    }
                }
            }
        }
        let total = *mem.get("MemTotal").unwrap_or(&0) as f64;
        let available = *mem.get("MemAvailable").unwrap_or(&0) as f64;
        let swap = *mem.get("SwapTotal").unwrap_or(&0) as f64;
        if total <= 0.0 {
            return (MemoryHealth::Unknown, "no meminfo".into());
        }
        let ratio = available / total;
        let health = if ratio < 0.05 || (swap > 0.0 && ratio < 0.1) {
            MemoryHealth::Critical
        } else if ratio < 0.15 {
            MemoryHealth::Warning
        } else {
            MemoryHealth::Normal
        };
        (health, "MemAvailable ratio (PSI unavailable)".into())
    }
}

impl Default for LinuxSource {
    fn default() -> Self {
        Self::new()
    }
}

impl Source for LinuxSource {
    fn sample(&mut self) -> Result<Snapshot, SourceError> {
        let clock = SystemClock;
        let mut snap = Snapshot::empty();
        snap.taken_at_wall = clock.now_wall();
        snap.taken_at_mono = clock.now_mono();
        snap.capabilities.extend([
            Capability::CpuTotal,
            Capability::CpuPerCore,
            Capability::Memory,
            Capability::Disk,
            Capability::Network,
            Capability::Owner,
        ]);
        if Path::new("/proc/pressure/memory").exists() {
            snap.capabilities.insert(Capability::MemoryPressure);
        }

        let stat_text = Self::read(Path::new("/proc/stat"))?;
        let stat = parse::proc_stat_all(&stat_text).ok_or_else(|| {
            SourceError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "bad /proc/stat",
            ))
        })?;
        let cpu_seconds = |t: parse::CpuTicks| (t.busy() as f64 / self.ticks) as f32;
        // `user+kernel` must equal the documented busy total (nice, irq, softirq and steal
        // included), or the headline CPU % and the ledger disagree with per-core bars.
        snap.system.cpu_user =
            Metric::Value((stat.total.user + stat.total.nice) as f64 / self.ticks);
        snap.system.cpu_kernel = Metric::Value(
            (stat.total.system + stat.total.irq + stat.total.softirq + stat.total.steal) as f64
                / self.ticks,
        );
        snap.system.cpu_idle = Metric::Value(stat.total.idle as f64 / self.ticks);
        snap.system.cpu_irq =
            Metric::Value((stat.total.irq + stat.total.softirq) as f64 / self.ticks);
        snap.system.cores = stat
            .cores
            .iter()
            .map(|c| CoreRecord {
                usage: Metric::Value(cpu_seconds(*c)),
                frequency_mhz: Metric::Unavailable(Unavailable::NotSupported),
                kind: CpuKind::Unknown,
            })
            .collect();

        let mem = parse::meminfo(&Self::read(Path::new("/proc/meminfo"))?);
        snap.system.mem_total = Metric::Value(mem.get("MemTotal").copied().unwrap_or(0));
        snap.system.mem_available = Metric::Value(mem.get("MemAvailable").copied().unwrap_or(0));
        snap.system.mem_cached = Metric::Value(
            mem.get("Cached").copied().unwrap_or_default()
                + mem.get("SReclaimable").copied().unwrap_or_default(),
        );
        snap.system.swap_used = Metric::Value(
            mem.get("SwapTotal").copied().unwrap_or_default()
                - mem.get("SwapFree").copied().unwrap_or_default(),
        );
        let used = snap.system.mem_total.value().unwrap_or(0)
            - snap.system.mem_available.value().unwrap_or(0);
        snap.system.mem_used = Metric::Value(used);
        let (health, source) = Self::memory_health(&mem);
        snap.system.memory_health = health;
        snap.system.memory_health_source = source;

        if let Ok(text) = Self::read(Path::new("/proc/loadavg")) {
            snap.system.load_avg = parse::loadavg(&text);
        }
        snap.system.uptime_secs = Metric::Value(snap.taken_at_wall as u64 - stat.btime);
        snap.churn = stat.processes_created;

        let disks = parse::diskstats(&Self::read(Path::new("/proc/diskstats"))?);
        let (read_sectors, write_sectors) = parse::disk_totals(&disks);
        snap.system.disk_read_bps = Metric::Value(read_sectors as f64 * 512.0);
        snap.system.disk_write_bps = Metric::Value(write_sectors as f64 * 512.0);
        if let Ok(text) = Self::read(Path::new("/proc/net/dev")) {
            let mut rx = 0u64;
            let mut tx = 0u64;
            for dev in parse::net_dev(&text) {
                rx += dev.rx_bytes;
                tx += dev.tx_bytes;
            }
            snap.system.net_rx_bps = Metric::Value(rx as f64);
            snap.system.net_tx_bps = Metric::Value(tx as f64);
        }

        let mut threads = 0u64;
        if let Ok(entries) = fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let Ok(pid) = name.parse::<u32>() else {
                    continue;
                };
                let base = entry.path();
                let Ok(stat_text) = Self::read(&base.join("stat")) else {
                    continue;
                };
                let Some(p) = parse::proc_stat(&stat_text) else {
                    continue;
                };
                let start_ms =
                    stat.btime as i64 * 1000 + (p.starttime as f64 / self.ticks * 1000.0) as i64;
                let mut rec = ProcessRecord::new(pid, start_ms, p.comm);
                rec.parent_pid = (p.ppid != 0).then_some(p.ppid);
                rec.state = Self::process_state(p.state);
                rec.cpu_time = Metric::Value((p.utime + p.stime) as f64 / self.ticks);
                rec.threads = Metric::Value(p.threads);
                threads += p.threads as u64;
                rec.start = start_ms;
                rec.age_secs =
                    Metric::Value((snap.taken_at_wall as f64) - start_ms as f64 / 1000.0);
                rec.path = fs::read_link(base.join("exe"))
                    .ok()
                    .map(|p| Metric::Value(p.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| Metric::Unavailable(Unavailable::AccessDenied));
                rec.cmdline = Self::read(&base.join("cmdline"))
                    .ok()
                    .map(|s| Metric::Value(s.replace('\0', " ").trim().to_owned()))
                    .unwrap_or_else(|| Metric::Unavailable(Unavailable::AccessDenied));
                if let Ok(io) = Self::read(&base.join("io")) {
                    let io = parse::proc_io(&io);
                    rec.disk_read_bps = Metric::Value(io.read_bytes as f64);
                    rec.disk_write_bps = Metric::Value(io.write_bytes as f64);
                }
                let status = Self::read(&base.join("status")).unwrap_or_default();
                for line in status.lines() {
                    if let Some(v) = line.strip_prefix("VmRSS:") {
                        let kb = v
                            .split_whitespace()
                            .next()
                            .and_then(|s| s.parse::<u64>().ok());
                        if let Some(kb) = kb {
                            rec.mem = Metric::Value(kb * 1024);
                        }
                    }
                    if let Some(v) = line.strip_prefix("Uid:") {
                        if let Some(uid) = v.split_whitespace().next() {
                            rec.user = Metric::Value(format!("uid:{uid}"));
                        }
                    }
                }
                snap.processes.push(rec);
            }
        }
        snap.system.process_count = Metric::Value(snap.processes.len());
        snap.system.thread_count = Metric::Value(threads as usize);
        snap.system.cpu_total = Metric::Unavailable(Unavailable::NotYetSampled);
        snap.ledger.busy = Metric::Unavailable(Unavailable::NotYetSampled);
        snap.ledger.attributed = Metric::Unavailable(Unavailable::NotYetSampled);
        snap.ledger.unattributed = Metric::Unavailable(Unavailable::NotYetSampled);
        Ok(snap)
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        let mut caps = BTreeSet::new();
        for cap in [
            Capability::CpuTotal,
            Capability::CpuPerCore,
            Capability::Memory,
            Capability::Disk,
            Capability::Network,
            Capability::Owner,
            Capability::Suspend,
        ] {
            caps.insert(cap);
        }
        if Path::new("/proc/pressure/memory").exists() {
            caps.insert(Capability::MemoryPressure);
        }
        caps
    }

    fn name(&self) -> String {
        "linux:/proc".into()
    }
}
