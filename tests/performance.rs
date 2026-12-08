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

/// ROADMAP section 3 asks for 2,000+ processes scrolling at 60 fps. Measure a
/// full immediate-mode paint of the 5,000-process fake machine and keep a
/// generous 16 ms ceiling (it is ignored by default, like the soak above, so
/// slow CI machines do not turn a measurement into a flaky failure).
#[test]
#[ignore = "long render with 5,000 fake processes"]
fn five_thousand_processes_render_within_the_frame_budget() {
    use manager::app::App;
    use manager::gfx::canvas::Canvas;
    use manager::platform::Handler;
    use manager::sys::make_source;

    let snapshot = make_source("fake:big").unwrap().sample().unwrap();
    assert!(snapshot.processes.len() >= 5_000);
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = tx.send(snapshot.clone());
    let mut app = App::new(snapshot, Vec::new(), rx, "fake:big".into());
    let mut canvas = Canvas::new(1280, 720);
    let started = Instant::now();
    for _ in 0..30 {
        app.paint(&mut canvas);
    }
    let per_frame_us = started.elapsed().as_micros() / 30;
    println!("{per_frame_us} µs per frame with 5,000 processes");
    assert!(
        per_frame_us < 16_000,
        "frame budget exceeded: {per_frame_us} µs/frame (60 fps needs < 16,667)"
    );
}
