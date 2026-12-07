//! manager — a small, native, dependency-free system monitor and process manager.
//! The OS is sampled on a worker; the UI draws only from snapshots it already owns.

fn main() {
    let args = std::env::args().skip(1).collect();
    let code = manager::cli::run(args);
    if code != 0 {
        std::process::exit(code);
    }
}
