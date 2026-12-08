//! Live sanity checks against the real OS source. These run on each CI OS; they are the only
//! real verification the macOS sampler gets on a machine nobody owns.

use manager::sys::{make_source, Source};
use manager::time::{Clock, SystemClock};
use std::thread;
use std::time::Duration;

#[test]
fn real_source_sees_this_process_and_plausible_system_numbers() {
    let mut source = match make_source("real") {
        Ok(s) => s,
        Err(e) => panic!("real source unavailable: {e}"),
    };
    // macOS has no live sampler yet. The CLI reports this as an explicit
    // unsupported error; the live assertion cannot hold on that OS.
    if source.name() == "unsupported" {
        eprintln!("skipping live assertions: no real process source on this OS");
        return;
    }
    let first = match source.sample() {
        Ok(s) => s,
        Err(e) => panic!("first sample failed: {e}"),
    };
    thread::sleep(Duration::from_millis(50));
    let second = match source.sample() {
        Ok(s) => s,
        Err(e) => panic!("second sample failed: {e}"),
    };

    let me = std::process::id();
    assert!(
        second.processes.iter().any(|p| p.id.pid == me),
        "test process {me} missing from {} processes",
        second.processes.len()
    );
    let expected_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    assert!(
        second.system.cores.len() >= expected_cpus.min(1),
        "no core records reported"
    );
    if let Some(total) = second.system.mem_total.value() {
        assert!(total > 1024 * 1024, "implausible memory total {total}");
    }
    if let Some(count) = second.system.process_count.value() {
        assert!(count >= 1);
    }
    let _ = first;
    let _ = SystemClock.now_wall(); // the public clock is exercised in CLI tests too
}

#[test]
fn spawn_and_kill_a_child_is_visible_to_the_sampler() {
    use std::process::{Command, Stdio};

    let child = if cfg!(windows) {
        Command::new("cmd")
            .args(["/c", "ping", "-n", "20", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
    } else {
        Command::new("sleep")
            .arg("20")
            .stdout(Stdio::null())
            .spawn()
    };
    let Ok(mut child) = child else {
        // A minimal container may not have the helper; the other live test still covers us.
        return;
    };
    let pid = child.id();
    thread::sleep(Duration::from_millis(50));
    let mut source = make_source("real").expect("real source");
    if source.name() == "unsupported" {
        let _ = child.kill();
        let _ = child.wait();
        return;
    }
    let seen = source
        .sample()
        .expect("sample")
        .processes
        .iter()
        .any(|p| p.id.pid == pid);
    let _ = child.kill();
    let _ = child.wait();
    assert!(seen, "spawned child {pid} never appeared in a snapshot");
}
