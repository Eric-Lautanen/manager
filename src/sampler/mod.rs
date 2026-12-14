//! Sampler logic: turns raw cumulative counters from a `Source` into rates, a CPU ledger,
//! bounded history and lifecycle rows. Pure with respect to the OS — fully testable with the
//! fake source.

use crate::model::{
    Capability, CpuLedger, ExitedRecord, HistoryPoint, Metric, ProcessId, Snapshot, SystemLists,
    Unavailable,
};
use crate::sys::{Source, SourceError};
use crate::time::Clock;
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

const HISTORY_CAPACITY: usize = 512;
const HISTORY_POINTS: usize = 240;
const EXITED_CAPACITY: usize = 24;
const EXITED_LIFETIME_SECS: i64 = 10;
const MAX_CLOCK_SKEW_SECS: f64 = 2.0;

/// Fixed-size ring buffer, preallocated so a low-memory machine does not stall on allocation.
pub struct Ring<T> {
    items: VecDeque<T>,
    capacity: usize,
}

impl<T> Ring<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            items: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn push(&mut self, item: T) {
        if self.items.len() == self.capacity {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn latest(&self) -> Option<&T> {
        self.items.back()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter()
    }
}

pub struct Sampler<S: Source, C: Clock> {
    source: S,
    clock: C,
    previous: Option<Snapshot>,
    history: Ring<HistoryPoint>,
    exited: Vec<ExitedRecord>,
    /// Startup/services change slowly, so they are refreshed periodically and
    /// carried onto every snapshot (a fresh `sample()` otherwise has empty lists).
    lists: SystemLists,
    tick_count: u64,
}

impl<S: Source, C: Clock> Sampler<S, C> {
    pub fn new(source: S, clock: C) -> Self {
        Self {
            source,
            clock,
            previous: None,
            history: Ring::new(HISTORY_CAPACITY),
            exited: Vec::new(),
            lists: SystemLists::default(),
            tick_count: 0,
        }
    }

    pub fn history(&self) -> &Ring<HistoryPoint> {
        &self.history
    }

    pub fn source_name(&self) -> String {
        self.source.name()
    }

    pub fn capabilities(&self) -> Vec<Capability> {
        self.source.capabilities().into_iter().collect()
    }

    /// Sample once. The first tick has no rates; a clock jump discards this tick's rates rather
    /// than showing a 4 000% spike.
    pub fn tick(&mut self) -> Result<Snapshot, SourceError> {
        let started = Instant::now();
        let mut snap = self.source.sample()?;
        snap.own_tick_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
        snap.taken_at_wall = self.clock.now_wall();
        snap.taken_at_mono = self.clock.now_mono();
        // Sources report cumulative counters. Keep the untouched sample for the next tick's
        // deltas: storing the converted snapshot made rates feed back into the next rate.
        let raw = snap.clone();
        let Some(prev) = self.previous.clone() else {
            self.remember(&mut snap, raw);
            return Ok(snap);
        };

        let wall = (snap.taken_at_wall - prev.taken_at_wall) as f64;
        let mono = snap.taken_at_mono.saturating_sub(prev.taken_at_mono) as f64 / 1000.0;
        // Rates use monotonic time; wall time is only a sanity check for sleep/resume jumps.
        // A sub-second sample has wall delta 0, which is normal and must not discard it.
        if mono <= 0.0 || (wall - mono).abs() > MAX_CLOCK_SKEW_SECS {
            mark_rates_unavailable(&mut snap);
            self.remember(&mut snap, raw);
            return Ok(snap);
        }

        let cpu_count = snap.system.cores.len().max(1) as f64;
        let denom = mono * cpu_count;
        let prev_busy = prev
            .system
            .cpu_user
            .value()
            .zip(prev.system.cpu_kernel.value());
        let now_busy = snap
            .system
            .cpu_user
            .value()
            .zip(snap.system.cpu_kernel.value());
        if let (Some((pu, pk)), Some((nu, nk))) = (prev_busy, now_busy) {
            let delta = (nu + nk) - (pu + pk);
            snap.system.cpu_total =
                Metric::Value((100.0 * delta / denom).clamp(0.0, 100.0 * cpu_count) as f32);
        }

        for (i, core) in snap.system.cores.iter_mut().enumerate() {
            if let (Some(a), Some(b)) = (
                prev.system.cores.get(i).and_then(|c| c.usage.value()),
                core.usage.value(),
            ) {
                core.usage =
                    Metric::Value((100.0 * ((b - a) as f64) / mono).clamp(0.0, 100.0) as f32);
            }
        }

        let prev_by_id: HashMap<ProcessId, &crate::model::ProcessRecord> =
            prev.processes.iter().map(|p| (p.id, p)).collect();
        let mut attributed = 0.0f32;
        for process in &mut snap.processes {
            if let Some(old) = prev_by_id.get(&process.id) {
                if let (Some(a), Some(b)) = (old.cpu_time.value(), process.cpu_time.value()) {
                    let pct = (100.0 * (b - a) / denom).clamp(0.0, 100.0 * cpu_count) as f32;
                    process.cpu_pct = Metric::Value(pct);
                    attributed += pct;
                }
                process.disk_read_bps =
                    rate_per_second(old.disk_read_bps, process.disk_read_bps, mono);
                process.disk_write_bps =
                    rate_per_second(old.disk_write_bps, process.disk_write_bps, mono);
            }
            if process.start > 0 {
                process.age_secs = Metric::Value(
                    (snap.taken_at_wall as f64 - process.start as f64 / 1000.0).max(0.0),
                );
            }
        }

        snap.system.disk_read_bps =
            rate_per_second(prev.system.disk_read_bps, snap.system.disk_read_bps, mono);
        snap.system.disk_write_bps =
            rate_per_second(prev.system.disk_write_bps, snap.system.disk_write_bps, mono);
        snap.system.net_rx_bps =
            rate_per_second(prev.system.net_rx_bps, snap.system.net_rx_bps, mono);
        snap.system.net_tx_bps =
            rate_per_second(prev.system.net_tx_bps, snap.system.net_tx_bps, mono);

        let now_ids: Vec<ProcessId> = snap.processes.iter().map(|p| p.id).collect();
        for old in &prev.processes {
            if !now_ids.contains(&old.id) {
                self.exited.push(ExitedRecord {
                    id: old.id,
                    name: old.name.clone(),
                    last_cpu_time: old.cpu_time,
                    peak_mem: old.mem,
                    exited_at: snap.taken_at_wall,
                });
            }
        }
        self.exited
            .retain(|e| snap.taken_at_wall - e.exited_at <= EXITED_LIFETIME_SECS);
        if self.exited.len() > EXITED_CAPACITY {
            self.exited.drain(..self.exited.len() - EXITED_CAPACITY);
        }
        snap.exited = self.exited.clone();
        snap.churn = snap.churn.saturating_sub(prev.churn);

        if let Some(busy) = snap.system.cpu_total.value() {
            snap.ledger = CpuLedger {
                busy: Metric::Value(busy),
                attributed: Metric::Value(attributed),
                unattributed: Metric::Value((busy - attributed).max(0.0)),
            };
        }
        self.remember(&mut snap, raw);
        Ok(snap)
    }

    fn remember(&mut self, snap: &mut Snapshot, raw: Snapshot) {
        // Startup/services change slowly: refresh every 20 ticks (about 10 s) and only for
        // real OS sources, keeping scripted scenarios deterministic. Each sample() starts
        // with empty lists, so the cached copy must be attached to EVERY snapshot or the
        // Services/Startup tabs flicker empty on 19 of every 20 refreshes.
        if !self.source.name().starts_with("fake") && self.tick_count.is_multiple_of(20) {
            self.lists = crate::sys::system_lists::collect();
        }
        snap.lists = self.lists.clone();
        self.tick_count += 1;
        let current = HistoryPoint {
            cpu: snap.system.cpu_total,
            mem_used: snap.system.mem_used,
            disk_read: snap.system.disk_read_bps,
            net_rx: snap.system.net_rx_bps,
        };
        // The ring holds only per-tick scalar samples, not whole snapshots: 512 copies of
        // 200 process records was the largest contributor to idle RAM.
        self.history.push(current);
        let mut points: Vec<HistoryPoint> = self.history.iter().copied().collect();
        if points.len() > HISTORY_POINTS {
            points.drain(..points.len() - HISTORY_POINTS);
        }
        snap.history = points;
        self.previous = Some(raw);
    }
}

fn rate_per_second(previous: Metric<f64>, current: Metric<f64>, seconds: f64) -> Metric<f64> {
    match (previous.value(), current.value()) {
        (Some(a), Some(b)) if b >= a => Metric::Value((b - a) / seconds),
        (Some(_), Some(_)) => Metric::Unavailable(Unavailable::Unknown),
        (_, _) => Metric::Unavailable(Unavailable::NotYetSampled),
    }
}

fn mark_rates_unavailable(snap: &mut Snapshot) {
    let reason = Metric::Unavailable(Unavailable::Unknown);
    let rate_reason: Metric<f64> = Metric::Unavailable(Unavailable::Unknown);
    snap.system.cpu_total = reason;
    for core in &mut snap.system.cores {
        core.usage = reason;
    }
    for process in &mut snap.processes {
        process.cpu_pct = reason;
        process.disk_read_bps = rate_reason;
        process.disk_write_bps = rate_reason;
    }
    // A clock jump makes every delta meaningless, not just CPU — raw byte counters must
    // never be shown as a rate after the sanity check discards the tick.
    snap.system.disk_read_bps = rate_reason;
    snap.system.disk_write_bps = rate_reason;
    snap.system.net_rx_bps = rate_reason;
    snap.system.net_tx_bps = rate_reason;
    snap.churn = 0;
    snap.ledger.busy = reason;
    snap.ledger.attributed = reason;
    snap.ledger.unattributed = reason;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CoreRecord, CpuKind, ProcessRecord};
    use crate::sys::fake::{FakeSource, SCENARIOS};
    use crate::time::Clock;
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    #[derive(Clone)]
    struct AdvanceClock {
        wall: Rc<Cell<i64>>,
        mono: Rc<Cell<u64>>,
    }

    impl AdvanceClock {
        fn new(wall: i64, mono: u64) -> Self {
            Self {
                wall: Rc::new(Cell::new(wall)),
                mono: Rc::new(Cell::new(mono)),
            }
        }

        fn advance(&self, wall: i64, mono: u64) {
            self.wall.set(self.wall.get() + wall);
            self.mono.set(self.mono.get() + mono);
        }
    }

    impl Clock for AdvanceClock {
        fn now_wall(&self) -> i64 {
            self.wall.get()
        }
        fn now_mono(&self) -> u64 {
            self.mono.get()
        }
    }

    #[test]
    fn scenarios_are_all_scripted() {
        assert_eq!(SCENARIOS.len(), 7);
        for name in SCENARIOS {
            assert!(FakeSource::new(name).is_ok());
        }
        assert!(FakeSource::new("nope").is_err());
    }

    #[test]
    fn lists_are_carried_onto_every_snapshot() {
        // Startup/services used to be attached only on tick 0 and every 20th
        // tick; the other 19 snapshots had empty lists, so those tabs showed
        // "no data" almost all the time.
        let clock = AdvanceClock::new(1_765_123_200, 0);
        let mut s = Sampler::new(FakeSource::new("steady").unwrap(), clock.clone());
        s.lists.startup.push(crate::model::StartupItem {
            name: "demo".to_owned(),
            enabled: true,
            source: "test".to_owned(),
        });
        let first = s.tick().unwrap();
        assert_eq!(first.lists.startup.len(), 1);
        clock.advance(1, 1000);
        let second = s.tick().unwrap();
        assert_eq!(second.lists.startup.len(), 1);
    }

    #[test]
    fn first_tick_has_no_rates_second_tick_has_ledger() {
        let clock = AdvanceClock::new(1_765_123_200, 0);
        let mut s = Sampler::new(FakeSource::new("steady").unwrap(), clock.clone());
        let first = s.tick().unwrap();
        assert_eq!(
            first.system.cpu_total.reason(),
            Some(Unavailable::NotYetSampled)
        );
        assert_eq!(s.history().len(), 1);

        clock.advance(1, 1000);
        let second = s.tick().unwrap();
        assert!(second.system.cpu_total.value().is_some());
        assert!(second.system.cores[0].usage.value().is_some());
        assert!(second.processes[0].cpu_pct.value().is_some());
        assert_eq!(s.history().len(), 2);
        let busy = second.ledger.busy.value().unwrap();
        let attributed = second.ledger.attributed.value().unwrap();
        let unattributed = second.ledger.unattributed.value().unwrap();
        assert!((busy - attributed - unattributed).abs() < 0.01);
        assert_eq!(second.exited.len(), 0);
        assert_eq!(second.churn, 0);
    }

    #[test]
    fn clock_jump_discards_rates() {
        let clock = AdvanceClock::new(1_765_123_200, 0);
        let mut s = Sampler::new(FakeSource::new("steady").unwrap(), clock.clone());
        s.tick().unwrap();
        clock.advance(3600, 1);
        let snap = s.tick().unwrap();
        assert_eq!(snap.system.cpu_total.reason(), Some(Unavailable::Unknown));
        assert_eq!(snap.ledger.busy.reason(), Some(Unavailable::Unknown));
        assert_eq!(
            snap.system.disk_read_bps.reason(),
            Some(Unavailable::Unknown)
        );
        assert_eq!(snap.system.net_rx_bps.reason(), Some(Unavailable::Unknown));
    }

    #[test]
    fn churn_and_pid_reuse_are_tracked_by_full_identity() {
        let clock = AdvanceClock::new(1_765_123_200, 0);
        let mut s = Sampler::new(FakeSource::new("churn").unwrap(), clock.clone());
        s.tick().unwrap();
        clock.advance(1, 1000);
        let snap = s.tick().unwrap();
        assert_eq!(snap.churn, 1);
        assert!(snap.exited.iter().any(|e| e.name == "shorty"));

        let reuse_clock = AdvanceClock::new(1_765_123_200, 0);
        let mut reuse = Sampler::new(FakeSource::new("pid-reuse").unwrap(), reuse_clock.clone());
        reuse.tick().unwrap();
        reuse_clock.advance(1, 1000);
        let snap = reuse.tick().unwrap();
        assert!(snap.exited.iter().any(|e| e.id.pid == 200));
    }

    /// A source whose counters grow by a fixed amount every tick, so every rate is constant.
    #[derive(Default)]
    struct CountingSource(u64);

    impl Source for CountingSource {
        fn sample(&mut self) -> Result<Snapshot, SourceError> {
            let t = self.0;
            self.0 += 1;
            let mut snap = Snapshot::empty();
            snap.taken_at_wall = 1_765_123_200 + t as i64;
            snap.taken_at_mono = t * 1_000_000;
            snap.system.cores = vec![CoreRecord {
                usage: Metric::Value(t as f32 * 0.5),
                frequency_mhz: Metric::Unavailable(Unavailable::NotSupported),
                kind: CpuKind::Unknown,
            }];
            snap.system.disk_read_bps = Metric::Value(t as f64 * 100.0);
            snap.system.disk_write_bps = Metric::Value(t as f64 * 200.0);
            snap.system.net_rx_bps = Metric::Value(t as f64 * 300.0);
            snap.system.net_tx_bps = Metric::Value(t as f64 * 400.0);
            snap.churn = t;
            snap.processes.push(ProcessRecord::new(1, 1_000, "p"));
            Ok(snap)
        }

        fn capabilities(&self) -> BTreeSet<Capability> {
            BTreeSet::new()
        }

        fn name(&self) -> String {
            "counting".into()
        }
    }

    #[test]
    fn rates_stay_constant_after_many_ticks() {
        // Cumulative counters must not be replaced by the derived rates between ticks:
        // otherwise tick 3 computes (C3 - rate2) / dt instead of (C3 - C2) / dt.
        let clock = AdvanceClock::new(1_765_123_200, 0);
        let mut s = Sampler::new(CountingSource::default(), clock.clone());
        s.tick().unwrap();
        let expected = [50.0; 4]; // each counter grows 100 per 2 s
        for want in expected {
            clock.advance(2, 2_000); // clock is in milliseconds
            let snap = s.tick().unwrap();
            assert_eq!(snap.system.disk_read_bps.value(), Some(want));
            assert_eq!(snap.system.disk_write_bps.value(), Some(want * 2.0));
            assert_eq!(snap.system.net_rx_bps.value(), Some(want * 3.0));
            assert_eq!(snap.system.net_tx_bps.value(), Some(want * 4.0));
            assert_eq!(snap.system.cores[0].usage.value(), Some(25.0));
            assert_eq!(snap.churn, 1);
        }
    }

    #[test]
    fn ring_buffer_is_bounded() {
        let mut ring = Ring::new(3);
        for i in 0..5 {
            ring.push(i);
        }
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.latest(), Some(&4));
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
    }
}
