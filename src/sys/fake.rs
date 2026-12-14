//! Scripted deterministic machine. Used by tests, `--render` and CLI demos; never shipped as a
//! real data source in the GUI.

use crate::model::{
    Capability, ConnectionRecord, CoreRecord, CpuKind, CpuLedger, ExitedRecord, MemoryHealth,
    Metric, ProcessId, ProcessRecord, ProcessState, ServiceItem, Snapshot, StartupItem,
    SystemLists, SystemRecord, Unavailable,
};
use crate::sys::{Source, SourceError};
use std::collections::BTreeSet;

pub const SCENARIOS: [&str; 8] = [
    "steady",
    "churn",
    "unavailable",
    "pid-reuse",
    "hung",
    "big",
    "alert",
    "demo",
];

pub struct FakeSource {
    scenario: String,
    tick: u64,
}

impl FakeSource {
    pub fn new(scenario: &str) -> Result<Self, SourceError> {
        if !SCENARIOS.contains(&scenario) {
            return Err(SourceError::UnknownScenario(scenario.to_owned()));
        }
        Ok(Self {
            scenario: scenario.to_owned(),
            tick: 0,
        })
    }

    pub fn scenario(&self) -> &str {
        &self.scenario
    }

    fn process(&self, pid: u32, name: &str, start: i64, cpu_time: f64, mem: u64) -> ProcessRecord {
        let mut p = ProcessRecord::new(pid, start, name);
        p.parent_pid = Some(1);
        p.path = Metric::Value(format!("C:\\apps\\{name}"));
        p.cmdline = Metric::Value(format!("{name} --demo"));
        p.user = Metric::Value("user".into());
        p.state = ProcessState::Sleeping;
        p.cpu_pct = Metric::Unavailable(Unavailable::NotYetSampled);
        p.cpu_time = Metric::Value(cpu_time);
        p.threads = Metric::Value(8);
        p.handles = Metric::Value(120);
        p.priority = Metric::Value(8);
        p.mem = Metric::Value(mem);
        p.mem_virtual = Metric::Value(mem * 4);
        p.disk_read_bps = Metric::Unavailable(Unavailable::NotYetSampled);
        p.disk_write_bps = Metric::Unavailable(Unavailable::NotYetSampled);
        p.age_secs = Metric::Value(3600.0 + self.tick as f64);
        p.app_family = Some(name.to_owned());
        p.is_protected = Metric::Value(false);
        p.is_critical = Metric::Value(false);
        p.is_elevated = Metric::Value(false);
        p
    }

    fn unavailable(&self) -> bool {
        self.scenario == "unavailable"
    }
}

impl Source for FakeSource {
    fn sample(&mut self) -> Result<Snapshot, SourceError> {
        let t = self.tick;
        self.tick += 1;
        let mut snap = Snapshot::empty();
        snap.taken_at_wall = 1_765_123_200 + t as i64;
        snap.taken_at_mono = t * 1_000_000;
        snap.capabilities.insert(Capability::CpuTotal);
        snap.capabilities.insert(Capability::CpuPerCore);
        snap.capabilities.insert(Capability::Memory);
        snap.capabilities.insert(Capability::Disk);
        snap.capabilities.insert(Capability::Network);
        snap.capabilities.insert(Capability::CommandLine);
        snap.capabilities.insert(Capability::Owner);
        snap.capabilities.insert(Capability::Connections);

        let system_user = 100.0 + t as f64 * 2.0;
        let system_kernel = 40.0 + t as f64;
        let total_cpu = system_user + system_kernel;
        snap.system = SystemRecord {
            // Rates are set by the sampler; the source reports cumulative seconds.
            cpu_total: Metric::Unavailable(Unavailable::NotYetSampled),
            cpu_user: Metric::Value(system_user),
            cpu_kernel: Metric::Value(system_kernel),
            cpu_idle: Metric::Value(1000.0),
            cpu_irq: Metric::Value(5.0),
            cores: (0..4)
                .map(|i| CoreRecord {
                    usage: Metric::Value((i as f64 * 2.0 + t as f64 * 0.5) as f32),
                    frequency_mhz: Metric::Value(2400 + i as u32 * 100),
                    kind: if i < 2 {
                        CpuKind::Performance
                    } else {
                        CpuKind::Efficiency
                    },
                })
                .collect(),
            mem_total: Metric::Value(16 * 1024 * 1024 * 1024),
            mem_used: Metric::Value(8 * 1024 * 1024 * 1024 + t * 1024),
            mem_available: Metric::Value(8 * 1024 * 1024 * 1024),
            mem_cached: Metric::Value(2 * 1024 * 1024 * 1024),
            swap_used: Metric::Value(0),
            memory_health: MemoryHealth::Normal,
            memory_health_source: "fake:mem_available".into(),
            disk_read_bps: Metric::Unavailable(Unavailable::NotYetSampled),
            disk_write_bps: Metric::Unavailable(Unavailable::NotYetSampled),
            net_rx_bps: Metric::Unavailable(Unavailable::NotYetSampled),
            net_tx_bps: Metric::Unavailable(Unavailable::NotYetSampled),
            process_count: Metric::Value(4),
            thread_count: Metric::Value(32),
            uptime_secs: Metric::Value(86_400),
            load_avg: Some([0.5, 0.6, 0.7]),
        };

        let mut processes = vec![
            self.process(1, "system", 1_000, 10.0 + t as f64 * 0.1, 50 * 1024 * 1024),
            self.process(
                100,
                "browser",
                2_000,
                20.0 + t as f64 * 1.5,
                500 * 1024 * 1024,
            ),
            self.process(
                101,
                "browser-helper",
                2_001,
                5.0 + t as f64 * 0.2,
                100 * 1024 * 1024,
            ),
            self.process(200, "app", 3_000, 2.0 + t as f64 * 0.05, 80 * 1024 * 1024),
        ];
        processes[1].parent_pid = Some(1);
        processes[2].parent_pid = Some(100);
        processes[2].app_family = Some("browser".into());
        processes[3].parent_pid = Some(1);

        if self.scenario == "alert" {
            // Deterministic numbers for threshold-rule tests and demos: supply
            // every metric an agent is likely to set a rule on.
            snap.system.mem_available = Metric::Value(512 * 1024 * 1024);
            processes[1].mem = Metric::Value(6 * 1024 * 1024 * 1024);
            processes[1].disk_read_bps = Metric::Value(20.0 * 1024.0 * 1024.0);
        }
        if self.scenario == "hung" {
            processes[3].state = ProcessState::NotResponding;
            processes[3].cmdline = Metric::Unavailable(Unavailable::AccessDenied);
        }
        if self.unavailable() {
            for p in &mut processes {
                p.cmdline = Metric::Unavailable(Unavailable::AccessDenied);
                p.user = Metric::Unavailable(Unavailable::AccessDenied);
                p.mem = Metric::Unavailable(Unavailable::AccessDenied);
            }
        }
        if self.scenario == "churn" {
            // One short-lived process appears on even ticks and exits on odd ones.
            if t.is_multiple_of(2) {
                processes.push(self.process(300, "shorty", 4_000 + t as i64, 0.5, 1024));
            } else {
                snap.exited.push(ExitedRecord {
                    id: ProcessId::new(300, 4_000 + t as i64 - 1),
                    name: "shorty".into(),
                    last_cpu_time: Metric::Value(0.5),
                    peak_mem: Metric::Value(1024),
                    exited_at: snap.taken_at_wall,
                });
                snap.churn = 1;
            }
        }
        if self.scenario == "pid-reuse" {
            // Same PID, different start time: a completely different process.
            processes[3].id = ProcessId::new(200, 3_000 + t as i64 * 10_000);
            processes[3].name = if (t / 2).is_multiple_of(2) {
                "app"
            } else {
                "other"
            }
            .into();
        }
        if self.scenario == "big" {
            for i in 0..5_000u32 {
                let mut p = self.process(
                    10_000 + i,
                    "worker",
                    10_000 + i as i64,
                    (i % 100) as f64 * 0.01,
                    1024 * 1024,
                );
                p.parent_pid = Some(1);
                processes.push(p);
            }
        }
        if self.scenario == "demo" {
            // A fuller, recognisable desktop for README screenshots. Rates are per tick and
            // become CPU percentages in the sampler.
            let rows: &[(u32, &str, f64, u64, u32)] = &[
                (4, "System", 0.08, 120, 16),
                (520, "csrss.exe", 0.01, 12, 6),
                (600, "wininit.exe", 0.0, 8, 4),
                (640, "lsass.exe", 0.02, 40, 8),
                (680, "services.exe", 0.01, 14, 7),
                (720, "svchost.exe", 0.04, 30, 12),
                (1024, "svchost.exe", 0.03, 24, 10),
                (1180, "dwm.exe", 0.24, 160, 32),
                (2150, "explorer.exe", 0.16, 220, 40),
                (3300, "SearchIndexer.exe", 0.12, 180, 22),
                (4100, "MsMpEng.exe", 0.20, 300, 28),
                (5200, "chrome.exe", 0.45, 620, 36),
                (5212, "chrome.exe", 0.30, 410, 28),
                (5230, "chrome.exe", 0.18, 240, 20),
                (6100, "msedge.exe", 0.22, 350, 26),
                (7200, "code.exe", 0.35, 480, 32),
                (7400, "WindowsTerminal.exe", 0.06, 90, 14),
                (7520, "powershell.exe", 0.04, 60, 10),
                (8000, "cargo.exe", 0.50, 210, 12),
                (8012, "rustc.exe", 0.30, 160, 8),
                (9100, "discord.exe", 0.10, 280, 30),
                (9200, "Spotify.exe", 0.08, 190, 24),
                (10010, "notepad.exe", 0.01, 20, 6),
                (10100, "PhoneExperienceHost.exe", 0.03, 110, 18),
            ];
            processes = rows
                .iter()
                .enumerate()
                .map(|(i, (pid, name, rate, mem_mb, threads))| {
                    let mut p = self.process(
                        *pid,
                        name,
                        10_000 + i as i64,
                        5.0 + rate * t as f64,
                        *mem_mb * 1024 * 1024,
                    );
                    p.threads = Metric::Value(*threads);
                    p.user = Metric::Value(if *pid < 100 {
                        "SYSTEM".into()
                    } else {
                        "user".into()
                    });
                    p
                })
                .collect();
        }
        snap.processes = processes;
        snap.connections = vec![
            ConnectionRecord {
                pid: Some(100),
                local_port: 5432,
                remote: "0.0.0.0:5432".into(),
                state: "listen".into(),
                protocol: "tcp".into(),
            },
            ConnectionRecord {
                pid: Some(200),
                local_port: 443,
                remote: "93.184.216.34:443".into(),
                state: "established".into(),
                protocol: "tcp".into(),
            },
        ];
        snap.system.process_count = Metric::Value(snap.processes.len());
        snap.lists = SystemLists {
            startup: vec![StartupItem {
                name: "demo-agent".into(),
                enabled: true,
                source: "fake".into(),
            }],
            services: vec![ServiceItem {
                name: "demo-service".into(),
                state: "running".into(),
            }],
        };
        let busy = total_cpu as f32;
        let attributed = snap
            .processes
            .iter()
            .filter_map(|p| p.cpu_time.value())
            .fold(0.0, |a, b| a + b as f32);
        snap.ledger = CpuLedger {
            busy: Metric::Value(busy),
            attributed: Metric::Value(attributed),
            unattributed: Metric::Value((busy - attributed).max(0.0)),
        };
        Ok(snap)
    }

    fn name(&self) -> String {
        format!("fake:{}", self.scenario)
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        let mut caps = BTreeSet::new();
        for cap in [
            Capability::CpuTotal,
            Capability::CpuPerCore,
            Capability::Memory,
            Capability::Disk,
            Capability::Network,
            Capability::CommandLine,
            Capability::Owner,
            Capability::Connections,
        ] {
            caps.insert(cap);
        }
        if self.unavailable() {
            caps.remove(&Capability::CommandLine);
            caps.remove(&Capability::Owner);
        }
        caps
    }
}
