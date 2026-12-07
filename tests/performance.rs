//! Performance and soak checks. Ignored by default so CI's normal test run stays fast; run with
//! `cargo test --test performance -- --ignored --nocapture`.

use manager::sampler::Sampler;
use manager::sys::fake::FakeSource;
use manager::time::Clock;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

#[derive(Clone)]
struct StepClock {
    wall: Rc<Cell<i64>>,
    mono: Rc<Cell<u64>>,
}

impl Clock for StepClock {
    fn now_wall(&self) -> i64 {
        self.wall.get()
    }
    fn now_mono(&self) -> u64 {
        self.mono.get()
    }
}

#[test]
#[ignore = "long soak with 5,000 fake processes"]
fn five_thousand_processes_stay_within_the_sample_budget() {
    let clock = StepClock {
        wall: Rc::new(Cell::new(1_765_123_200)),
        mono: Rc::new(Cell::new(0)),
    };
    let mut sampler = Sampler::new(FakeSource::new("big").unwrap(), clock.clone());
    sampler.tick().unwrap();
    let started = Instant::now();
    for i in 0..120 {
        clock.wall.set(1_765_123_201 + i as i64);
        clock.mono.set(((i + 1) * 1000) as u64);
        let snap = sampler.tick().unwrap();
        assert!(snap.processes.len() >= 5_000);
    }
    let per_tick = started.elapsed().as_millis() / 120;
    println!("{per_tick} ms per tick with 5,000 processes");
    assert!(per_tick < 100, "sampler is too slow: {per_tick} ms/tick");
}
