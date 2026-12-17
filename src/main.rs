#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod ui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--cli") {
        std::process::exit(cli::run(&args[1..]));
    }
    // Skip flags, including the "-psn_..." argument older macOS passes to apps.
    let paths = args.iter().filter(|a| !a.starts_with('-')).map(std::path::PathBuf::from).collect();
    if let Err(e) = ui::run(paths) {
        eprintln!("FontDropper failed to start: {e}");
        std::process::exit(1);
    }
}
