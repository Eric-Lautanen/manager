//! Pure parsers for OS text formats. No OS calls, no global state: these run on every
//! developer machine and in CI with fixtures captured elsewhere.

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcStat {
    pub pid: u32,
    pub comm: String,
    pub state: char,
    pub ppid: u32,
    pub utime: u64,
    pub stime: u64,
    pub threads: u32,
    pub starttime: u64,
}

/// Parse `/proc/<pid>/stat`. The command in parentheses may contain spaces, parentheses and
/// escapes, so fields are read from the **last** `)`, never by splitting on whitespace.
pub fn proc_stat(line: &str) -> Option<ProcStat> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    if close <= open {
        return None;
    }
    let pid = line[..open].trim().parse().ok()?;
    let comm = line[open + 1..close].to_owned();
    let fields: Vec<&str> = line[close + 1..].split_whitespace().collect();
    // `fields[0]` is field 3 (state); /proc/stat fields are 1-based.
    if fields.len() <= 19 {
        return None;
    }
    Some(ProcStat {
        pid,
        comm,
        state: fields[0].chars().next()?,
        ppid: fields[1].parse().ok()?,
        utime: fields[11].parse().ok()?,
        stime: fields[12].parse().ok()?,
        threads: fields[17].parse().ok()?,
        starttime: fields[19].parse().ok()?,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTicks {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl CpuTicks {
    /// Busy ticks as defined in docs/METRICS.md. Guest time is excluded because the kernel
    /// already includes it in user time (verify against proc(5) for the target kernel).
    pub fn busy(self) -> u64 {
        self.user + self.nice + self.system + self.irq + self.softirq + self.steal
    }

    pub fn total(self) -> u64 {
        self.busy() + self.idle + self.iowait
    }
}

/// Parse the `cpu` (or `cpuN`) line from `/proc/stat`.
pub fn cpu_line(line: &str) -> Option<CpuTicks> {
    let mut it = line.split_whitespace();
    let label = it.next()?;
    if label != "cpu"
        && !label
            .strip_prefix("cpu")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut nums = [0u64; 8];
    for slot in &mut nums {
        *slot = it.next()?.parse().ok()?;
    }
    Some(CpuTicks {
        user: nums[0],
        nice: nums[1],
        system: nums[2],
        idle: nums[3],
        iowait: nums[4],
        irq: nums[5],
        softirq: nums[6],
        steal: nums[7],
    })
}

/// Parse `/proc/stat` into overall ticks, per-core ticks, btime and the process-creation
/// counter used for the churn indicator.
pub struct ProcStatAll {
    pub total: CpuTicks,
    pub cores: Vec<CpuTicks>,
    pub btime: u64,
    pub processes_created: u64,
}

pub fn proc_stat_all(text: &str) -> Option<ProcStatAll> {
    let mut total = None;
    let mut cores = Vec::new();
    let mut btime = 0;
    let mut processes_created = 0;
    for line in text.lines() {
        if line.starts_with("cpu") {
            let label = line.split_whitespace().next().unwrap_or("");
            let is_core = label
                .strip_prefix("cpu")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if label == "cpu" || is_core {
                let ticks = cpu_line(line)?;
                if label == "cpu" {
                    total = Some(ticks);
                } else {
                    cores.push(ticks);
                }
            }
        } else if let Some(value) = line.strip_prefix("btime ") {
            btime = value.trim().parse().ok()?;
        } else if let Some(value) = line.strip_prefix("processes ") {
            processes_created = value.trim().parse().ok()?;
        }
    }
    Some(ProcStatAll {
        total: total?,
        cores,
        btime,
        processes_created,
    })
}

/// `/proc/meminfo` values are in kB. Unknown keys are kept for future use.
pub fn meminfo(text: &str) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let number = value
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok());
        if let Some(number) = number {
            out.insert(key.trim().to_owned(), number * 1024);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcIo {
    pub rchar: u64,
    pub wchar: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
}

pub fn proc_io(text: &str) -> ProcIo {
    let mut out = ProcIo::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let Ok(number) = value.trim().parse::<u64>() else {
            continue;
        };
        match key {
            "rchar" => out.rchar = number,
            "wchar" => out.wchar = number,
            "read_bytes" => out.read_bytes = number,
            "write_bytes" => out.write_bytes = number,
            _ => {}
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct NetDev {
    pub name: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

pub fn net_dev(text: &str) -> Vec<NetDev> {
    let mut out = Vec::new();
    for line in text.lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let nums: Vec<&str> = rest.split_whitespace().collect();
        if nums.len() < 16 {
            continue;
        }
        let rx = nums[0].parse();
        let tx = nums[8].parse();
        if let (Ok(rx_bytes), Ok(tx_bytes)) = (rx, tx) {
            out.push(NetDev {
                name: name.trim().to_owned(),
                rx_bytes,
                tx_bytes,
            });
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiskStat {
    pub name: String,
    /// 512-byte sectors.
    pub read_sectors: u64,
    pub write_sectors: u64,
    pub io_ticks_ms: u64,
}

/// Return the whole device a partition entry belongs to, if it looks like one.
/// `/proc/diskstats` lists both `sda` and `sda1`; counting both double-counts I/O.
fn disk_parent(name: &str) -> Option<&str> {
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if base.is_empty() || base == name {
        return None;
    }
    // NVMe and MMC partitions use a `p` separator: `nvme0n1p1` → `nvme0n1`.
    Some(base.strip_suffix('p').unwrap_or(base))
}

/// Machine-wide disk sectors, excluding loop/ram pseudo-devices and partitions whose whole
/// device is also present. Pure so it is testable with fixtures on every OS.
pub fn disk_totals(disks: &[DiskStat]) -> (u64, u64) {
    let names: std::collections::BTreeSet<&str> = disks.iter().map(|d| d.name.as_str()).collect();
    let mut read = 0u64;
    let mut write = 0u64;
    for disk in disks {
        if disk.name.starts_with("loop") || disk.name.starts_with("ram") {
            continue;
        }
        if disk_parent(&disk.name).is_some_and(|parent| names.contains(parent)) {
            continue;
        }
        read = read.saturating_add(disk.read_sectors);
        write = write.saturating_add(disk.write_sectors);
    }
    (read, write)
}

pub fn diskstats(text: &str) -> Vec<DiskStat> {
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 13 {
            continue;
        }
        // 0-based: name=2, read sectors=4, write sectors=7, io_ticks=10.
        let Ok(read_sectors) = fields[4].parse() else {
            continue;
        };
        let Ok(write_sectors) = fields[7].parse() else {
            continue;
        };
        let Ok(io_ticks_ms) = fields[10].parse() else {
            continue;
        };
        out.push(DiskStat {
            name: fields[2].to_owned(),
            read_sectors,
            write_sectors,
            io_ticks_ms,
        });
    }
    out
}

pub fn loadavg(text: &str) -> Option<[f32; 3]> {
    let mut it = text.split_whitespace();
    Some([
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    ])
}

pub fn uptime(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_handles_nasty_comm_names() {
        let line =
            "1234 (my (weird) app) S 1 2 3 4 5 0 10 20 30 40 50 60 70 80 90 100 7 0 12345 999 0";
        let s = proc_stat(line).unwrap();
        assert_eq!(s.pid, 1234);
        assert_eq!(s.comm, "my (weird) app");
        assert_eq!(s.state, 'S');
        assert_eq!(s.ppid, 1);
        assert_eq!(s.utime, 50);
        assert_eq!(s.stime, 60);
        assert_eq!(s.threads, 7);
        assert_eq!(s.starttime, 12345);
        assert!(proc_stat("1234 (truncated").is_none());
    }

    #[test]
    fn cpu_ticks_and_busy_exclude_guest() {
        let ticks = cpu_line("cpu  100 20 30 400 5 6 7 8 9 10").unwrap();
        assert_eq!(ticks.user, 100);
        assert_eq!(ticks.busy(), 100 + 20 + 30 + 6 + 7 + 8);
        assert_eq!(ticks.total(), ticks.busy() + 400 + 5);
        assert!(cpu_line("bogus 1 2 3 4 5 6 7 8").is_none());
        let all =
            proc_stat_all("cpu  1 2 3 4 5 6 7 8\ncpu0 1 0 1 2 0 0 0 0\nbtime 100\nprocesses 42\n")
                .unwrap();
        assert_eq!(all.cores.len(), 1);
        assert_eq!(all.btime, 100);
        assert_eq!(all.processes_created, 42);
    }

    #[test]
    fn meminfo_io_net_and_disk_parsers() {
        let mem = meminfo(
            "MemTotal:       16384256 kB\nMemAvailable:    8029312 kB\nHugePages_Total:       0\n",
        );
        assert_eq!(mem["MemTotal"], 16_384_256 * 1024);
        assert_eq!(mem["MemAvailable"], 8_029_312 * 1024);
        let io = proc_io("rchar: 100\nwchar: 200\nread_bytes: 300\nwrite_bytes: 400\n");
        assert_eq!(
            io,
            ProcIo {
                rchar: 100,
                wchar: 200,
                read_bytes: 300,
                write_bytes: 400
            }
        );
        let net =
            net_dev("Inter-|   Receive\n face |bytes\n  lo: 100 1 0 0 0 0 0 0 200 1 0 0 0 0 0 0\n");
        assert_eq!(
            net,
            vec![NetDev {
                name: "lo".into(),
                rx_bytes: 100,
                tx_bytes: 200
            }]
        );
        // name, rcomplete, r_sectors, r_ms, wcomplete, w_sectors, w_ms, inflight, io_ticks…
        let disks = diskstats(" 8 0 sda 100 200 300 400 500 600 0 800 900 8 0 0 0\n");
        assert_eq!(disks[0].read_sectors, 200);
        assert_eq!(disks[0].write_sectors, 500);
        assert_eq!(disks[0].io_ticks_ms, 800);
        assert_eq!(loadavg("0.10 0.20 0.30 1/100 1234"), Some([0.1, 0.2, 0.3]));
        assert_eq!(uptime("123.45 678.90"), Some(123.45));
    }

    #[test]
    fn disk_totals_sum_whole_devices_and_skip_partitions_and_loops() {
        // name, reads, read sectors, ..., writes, write sectors, ..., io_ticks
        let text = concat!(
            " 8 0 sda 1 100 2 3 200 4 5 6 7 0 0 0\n",
            " 8 1 sda1 1 900 2 3 900 4 5 6 7 0 0 0\n",
            " 7 0 loop0 1 500 2 3 500 4 5 6 7 0 0 0\n",
            "259 0 nvme0n1 1 300 2 3 400 4 5 6 7 0 0 0\n",
            "259 1 nvme0n1p1 1 700 2 3 800 4 5 6 7 0 0 0\n",
        );
        assert_eq!(disk_totals(&diskstats(text)), (400, 600));
    }
}
