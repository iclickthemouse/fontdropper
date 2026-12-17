//! `FontDropper.exe --cli [--keep] [--permanent] [--scan DIR] PATHS...`
//! Installs without the window and prints what happened. Useful for scripts and testing.

use fontdropper::cleanup::scan_leftovers;
use fontdropper::engine::{self, Cleanup, Outcome};
use fontdropper::installer::Target;
use fontdropper::settings::Settings;
use fontdropper::util::{file_name, human_size};
use std::path::PathBuf;

fn attach_console() {
    // A release build on Windows is a GUI app with no console of its own.
    #[cfg(all(windows, not(debug_assertions)))]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

pub fn run(args: &[String]) -> i32 {
    attach_console();
    let target = match Target::from_env() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    let mut opts = Settings::load().options();
    let mut paths = Vec::new();
    let mut scan: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--keep" => opts.delete_originals = false,
            "--permanent" => opts.use_recycle_bin = false,
            "--no-sweep" => opts.sweep_duplicates = false,
            "--prefer-ttf" => opts.prefer_otf = false,
            "--scan" => scan = it.next().map(PathBuf::from),
            other => paths.push(PathBuf::from(other)),
        }
    }
    if target.sandbox {
        println!("(sandbox: installing into {})", target.font_dir.display());
    }

    if let Some(dir) = scan {
        return match scan_leftovers(&dir, &target, &mut |_| {}) {
            Ok(items) => {
                for l in &items {
                    println!("LEFTOVER\t{}\t{}\t{}", file_name(&l.path), human_size(l.size), l.reason);
                }
                println!("{} leftover item(s)", items.len());
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                2
            }
        };
    }

    if paths.is_empty() {
        eprintln!("usage: FontDropper --cli [--keep] [--permanent] [--no-sweep] [--prefer-ttf] PATHS...\n       FontDropper --cli --scan DIR");
        return 2;
    }
    let report = engine::run(&paths, &opts, &target, &mut |msg| eprintln!("  {msg}"));
    let mut failed = false;
    for f in &report.fonts {
        let tag = match &f.outcome {
            Outcome::Installed => "INSTALLED",
            Outcome::Updated => "UPDATED",
            Outcome::AlreadyInstalled => "ALREADY",
            Outcome::Duplicate { .. } => "DUPLICATE",
            Outcome::WebFont | Outcome::Unsupported(_) | Outcome::Invalid(_) => "SKIPPED",
            Outcome::SystemHasOtherVersion => "SYSTEM",
            Outcome::Failed(_) => {
                failed = true;
                "FAILED"
            }
        };
        let installed = f.installed_path.as_ref().map(|p| file_name(p)).unwrap_or_default();
        println!("{tag}\t{}\t{}\t{}\t{}", f.name, f.location, installed, f.outcome.describe());
    }
    for s in &report.sources {
        let what = match &s.cleanup {
            Cleanup::Off => "kept (cleanup off)".to_string(),
            Cleanup::Removed { recycled: true } => format!("moved to {}", fontdropper::util::TRASH_NAME),
            Cleanup::Removed { recycled: false } => "deleted".to_string(),
            Cleanup::RemovedFonts { count, reason, .. } => format!("removed {count} font file(s); {reason}"),
            Cleanup::Kept(why) => why.clone(),
            Cleanup::Failed(why) => {
                failed = true;
                format!("cleanup failed: {why}")
            }
        };
        println!("SOURCE\t{}\t{}{}", s.name, what, s.error.as_ref().map(|e| format!(" [error: {e}]")).unwrap_or_default());
        for a in &s.also_removed {
            println!("ALSO\t{}", file_name(a));
        }
    }
    if failed {
        1
    } else {
        0
    }
}
