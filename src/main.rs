//! manager — a small, native, dependency-free system monitor and process manager.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        manager::app::run_gui();
    }
    if args[0] == "--render" {
        if let Err(e) = manager::app::render_headless(&args[1..]) {
            eprintln!("manager: {e}");
            std::process::exit(1);
        }
        return;
    }
    let code = manager::cli::run(args);
    if code != 0 {
        std::process::exit(code);
    }
}
