//! End-to-end checks against a sandbox target: fonts go into a temp folder (and on
//! Windows a private registry key), never into the real font list. Uses fonts that ship
//! with Windows or macOS, read from the system at test time.

use fontdropper::cleanup::{is_protected, scan_leftovers};
use fontdropper::engine::{run, Cleanup, JobReport, Options, Outcome};
use fontdropper::extract::write_zip;
use fontdropper::fontmeta;
use fontdropper::installer::Target;
use std::fs;
use std::path::{Path, PathBuf};

struct Sandbox {
    _dir: tempfile::TempDir,
    root: PathBuf,
    dl: PathBuf,
    target: Target,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let dl = root.join("Downloads");
        fs::create_dir_all(&dl).unwrap();
        let target = Target::sandbox(&root.join("sandbox"));
        Self { _dir: dir, root, dl, target }
    }

    fn run(&self, paths: &[PathBuf]) -> JobReport {
        let opts = Options { use_recycle_bin: false, ..Options::default() };
        run(paths, &opts, &self.target, &mut |_| {})
    }

    fn installed_files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.target.font_dir)
            .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.target.clear_sandbox_registry();
    }
}

/// The stock fonts the tests use, by role: a serif, a monospace and a sans (single
/// faces) and a collection.
#[cfg(windows)]
fn stock_path(role: &str) -> PathBuf {
    let dir = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    dir.join(match role {
        "serif" => "georgia.ttf",
        "mono" => "consola.ttf",
        "sans" => "arial.ttf",
        "collection" => "cambria.ttc",
        _ => unreachable!(),
    })
}

#[cfg(not(windows))]
fn stock_path(role: &str) -> PathBuf {
    let candidates: &[&str] = match role {
        "serif" => &["/System/Library/Fonts/Supplemental/Georgia.ttf", "/Library/Fonts/Georgia.ttf"],
        "mono" => &["/System/Library/Fonts/Supplemental/Courier New.ttf", "/System/Library/Fonts/Supplemental/Andale Mono.ttf"],
        "sans" => &["/System/Library/Fonts/Supplemental/Arial.ttf", "/System/Library/Fonts/Supplemental/Verdana.ttf"],
        "collection" => &["/System/Library/Fonts/Menlo.ttc", "/System/Library/Fonts/Avenir.ttc", "/System/Library/Fonts/Helvetica.ttc"],
        _ => unreachable!(),
    };
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("no stock {role} font on this system"))
}

fn stock(role: &str) -> Vec<u8> {
    fs::read(stock_path(role)).expect("stock font")
}

fn stock_info(role: &str) -> fontmeta::FontInfo {
    fontmeta::parse(&stock(role)).expect("stock font parses")
}

/// The file name a stock single-face font is installed under ("Georgia.ttf").
fn installed_name(role: &str) -> String {
    stock_info(role).install_file_name(&stock_path(role))
}

fn outcome_of<'a>(report: &'a JobReport, location_suffix: &str) -> &'a Outcome {
    &report
        .fonts
        .iter()
        .find(|f| f.location.ends_with(location_suffix))
        .unwrap_or_else(|| panic!("no font at {location_suffix}: {:#?}", report.fonts))
        .outcome
}

/// Bumps head.fontRevision so the file differs but the font names don't.
fn bump_revision(mut font: Vec<u8>) -> Vec<u8> {
    let n = u16::from_be_bytes([font[4], font[5]]) as usize;
    for i in 0..n {
        let rec = 12 + 16 * i;
        if &font[rec..rec + 4] == b"head" {
            let off = u32::from_be_bytes(font[rec + 8..rec + 12].try_into().unwrap()) as usize;
            let rev = i32::from_be_bytes(font[off + 4..off + 8].try_into().unwrap()) + 65536;
            font[off + 4..off + 8].copy_from_slice(&rev.to_be_bytes());
        }
    }
    font
}

fn bundle(sb: &Sandbox) -> PathBuf {
    let georgia = stock("serif");
    let consola = stock("mono");
    let nested_path = sb.root.join("nested.zip");
    write_zip(&nested_path, &[("arial.ttf", &stock("sans")), ("georgia-copy.ttf", &georgia)]).unwrap();
    let nested = fs::read(&nested_path).unwrap();
    let files: Vec<(&str, &[u8])> = vec![
        ("Pack/TTF/georgia.ttf", &georgia),
        ("Pack/TTF/consola.ttf", &consola),
        ("Pack/README.txt", b"read me"),
        ("Pack/web/pack.woff2", b"wOF2\0\0\0\0\0\0\0\0"),
        ("Pack/extras.zip", &nested),
        ("__MACOSX/Pack/TTF/._georgia.ttf", b"\0\x05\x16\x07"),
    ];
    let zip = sb.dl.join("Pack.zip");
    write_zip(&zip, &files).unwrap();
    // An identical re-download and the folder Explorer's "Extract All" makes.
    fs::copy(&zip, sb.dl.join("Pack (1).zip")).unwrap();
    for (name, bytes) in &files {
        let p = sb.dl.join("Pack").join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }
    zip
}

#[test]
fn installs_an_archive_and_tidies_up_its_copies() {
    let sb = Sandbox::new();
    let zip = bundle(&sb);
    let report = sb.run(std::slice::from_ref(&zip));

    assert_eq!(outcome_of(&report, "TTF/georgia.ttf"), &Outcome::Installed);
    assert_eq!(outcome_of(&report, "TTF/consola.ttf"), &Outcome::Installed);
    assert_eq!(outcome_of(&report, "extras.zip/arial.ttf"), &Outcome::Installed);
    assert!(matches!(outcome_of(&report, "extras.zip/georgia-copy.ttf"), Outcome::Duplicate { .. }));
    assert_eq!(outcome_of(&report, "pack.woff2"), &Outcome::WebFont);
    assert!(!report.fonts.iter().any(|f| f.location.contains("__MACOSX")));

    let src = &report.sources[0];
    assert_eq!(src.cleanup, Cleanup::Removed { recycled: false });
    assert!(!zip.exists());
    assert!(!sb.dl.join("Pack (1).zip").exists(), "re-download should be removed");
    assert!(!sb.dl.join("Pack").exists(), "unzipped copy should be removed");
    assert_eq!(src.also_removed.len(), 2);
    let mut expected = vec![installed_name("sans"), installed_name("mono"), installed_name("serif")];
    expected.sort();
    assert_eq!(sb.installed_files(), expected);
}

#[test]
fn second_drop_is_already_installed_and_scan_finds_leftovers() {
    let sb = Sandbox::new();
    let zip = bundle(&sb);
    let opts = Options { delete_originals: false, ..Options::default() };
    run(std::slice::from_ref(&zip), &opts, &sb.target, &mut |_| {});
    assert!(zip.exists(), "cleanup was off");

    let leftovers = scan_leftovers(&sb.dl, &sb.target, &mut |_| {}).unwrap();
    let mut names: Vec<String> = leftovers.iter().map(|l| fontdropper::util::file_name(&l.path)).collect();
    names.sort();
    assert_eq!(names, vec!["Pack", "Pack (1).zip", "Pack.zip"]);

    let report = sb.run(&[sb.dl.join("Pack (1).zip")]);
    assert_eq!(outcome_of(&report, "TTF/georgia.ttf"), &Outcome::AlreadyInstalled);
    assert_eq!(report.sources[0].cleanup, Cleanup::Removed { recycled: false });
}

#[test]
fn a_newer_version_replaces_the_old_one() {
    let sb = Sandbox::new();
    let v1 = sb.dl.join("georgia.ttf");
    fs::write(&v1, stock("serif")).unwrap();
    assert_eq!(sb.run(&[v1]).fonts[0].outcome, Outcome::Installed);

    let v2 = sb.dl.join("georgia-v2.ttf");
    fs::write(&v2, bump_revision(stock("serif"))).unwrap();
    let report = sb.run(std::slice::from_ref(&v2));
    assert_eq!(report.fonts[0].outcome, Outcome::Updated);
    let name = installed_name("serif");
    assert_eq!(sb.installed_files(), vec![name.clone()], "old copy replaced under the same name");
    assert_eq!(fs::read(sb.target.font_dir.join(&name)).unwrap(), bump_revision(stock("serif")));
    assert!(!v2.exists());
}

#[test]
fn folder_with_other_files_keeps_the_folder() {
    let sb = Sandbox::new();
    let project = sb.dl.join("Project");
    fs::create_dir_all(project.join("fonts")).unwrap();
    fs::write(project.join("design.psd"), b"8BPS").unwrap();
    fs::write(project.join("fonts").join("family.ttc"), stock("collection")).unwrap();

    let report = sb.run(std::slice::from_ref(&project));
    assert_eq!(report.fonts[0].outcome, Outcome::Installed);
    assert_eq!(report.fonts[0].name, stock_info("collection").registry_name());
    assert!(report.fonts[0].name.contains(" & "), "a collection lists all its faces");
    assert!(matches!(report.sources[0].cleanup, Cleanup::RemovedFonts { count: 1, .. }));
    assert!(project.join("design.psd").exists());
    assert!(!project.join("fonts").exists(), "emptied subfolder is pruned");
}

#[test]
fn font_only_folder_is_removed_whole() {
    let sb = Sandbox::new();
    let folder = sb.dl.join("Consolas Family");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("consola.ttf"), stock("mono")).unwrap();
    fs::write(folder.join("LICENSE"), b"license").unwrap();
    fs::write(folder.join("specimen.pdf"), b"%PDF").unwrap();

    let report = sb.run(std::slice::from_ref(&folder));
    assert_eq!(report.sources[0].cleanup, Cleanup::Removed { recycled: false });
    assert!(!folder.exists());
}

#[test]
fn sources_without_installable_fonts_are_kept() {
    let sb = Sandbox::new();
    let broken = sb.dl.join("broken.ttf");
    fs::write(&broken, [0u8, 1, 0, 0, 9, 9, 9, 9]).unwrap();
    let web = sb.dl.join("web-only.zip");
    write_zip(&web, &[("x.woff2", b"wOF2\0\0\0\0")]).unwrap();
    let notes = sb.dl.join("notes.txt");
    fs::write(&notes, "hi").unwrap();

    let report = sb.run(&[broken.clone(), web.clone(), notes.clone()]);
    assert!(report.sources.iter().all(|s| matches!(s.cleanup, Cleanup::Kept(_))));
    assert!(broken.exists() && web.exists() && notes.exists());
    assert!(sb.installed_files().is_empty());
}

#[test]
fn personal_and_system_folders_are_protected() {
    for dir in [dirs::home_dir(), dirs::download_dir(), dirs::desktop_dir(), dirs::document_dir()].into_iter().flatten() {
        assert!(is_protected(&dir), "{} should be protected", dir.display());
    }
    #[cfg(windows)]
    {
        assert!(is_protected(Path::new("C:\\")));
        assert!(is_protected(Path::new("C:\\Users")));
    }
    #[cfg(not(windows))]
    {
        for dir in ["/", "/Users", "/Applications", "/Library", "/System", "/Volumes/Backup"] {
            assert!(is_protected(Path::new(dir)), "{dir} should be protected");
        }
    }
    let sb = Sandbox::new();
    assert!(!is_protected(&sb.dl.join("Some Font")));
}
