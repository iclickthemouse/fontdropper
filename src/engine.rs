//! One drop, start to finish: find the fonts in every dropped item, drop duplicates,
//! install what's new, then clean up the originals.

use crate::cleanup::{self, Removal};
use crate::extract::{archive_kind, extract_fonts, ArchiveKind};
use crate::fontmeta::{self, is_font_ext, is_legacy_font_ext, sniff, FontFormat, FontInfo};
use crate::installer::{self, InstallResult, InstalledIndex, Target};
use crate::util::{ext_lower, file_name, hash_bytes, hex_prefix, is_junk_name, Hash, OS_NAME};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Options {
    /// Remove the dropped archive/folder/files once everything in them is installed.
    pub delete_originals: bool,
    /// Send removed items to the Recycle Bin instead of deleting them outright.
    pub use_recycle_bin: bool,
    /// When a drop has the same font as both OTF and TTF, install the OTF.
    pub prefer_otf: bool,
    /// Also remove re-downloads ("Inter (1).zip") and unzipped copies next to the original.
    pub sweep_duplicates: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { delete_originals: true, use_recycle_bin: true, prefer_otf: true, sweep_duplicates: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Archive(ArchiveKind),
    Folder,
    FontFile,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Installed,
    Updated,
    AlreadyInstalled,
    /// Another file in the same drop is the same font; that one was used.
    Duplicate { kept: String },
    WebFont,
    Unsupported(String),
    SystemHasOtherVersion,
    Invalid(String),
    Failed(String),
}

impl Outcome {
    /// Outcomes that mean the original still holds something the user may need.
    pub fn blocks_cleanup(&self) -> bool {
        matches!(self, Outcome::SystemHasOtherVersion | Outcome::Failed(_))
    }

    pub fn is_installed(&self) -> bool {
        matches!(self, Outcome::Installed | Outcome::Updated | Outcome::AlreadyInstalled | Outcome::Duplicate { .. })
    }

    pub fn describe(&self) -> String {
        match self {
            Outcome::Installed => "Installed".into(),
            Outcome::Updated => "Updated (replaced your older copy)".into(),
            Outcome::AlreadyInstalled => "Already installed".into(),
            Outcome::Duplicate { kept } => format!("Duplicate of {kept}"),
            Outcome::WebFont => format!("Web font (WOFF): {OS_NAME} can't install these"),
            Outcome::Unsupported(what) => format!("{what}: FontDropper can't install this format"),
            Outcome::SystemHasOtherVersion => format!("{OS_NAME} already has a different version for all users"),
            Outcome::Invalid(why) => format!("Skipped: {why}"),
            Outcome::Failed(why) => format!("Failed: {why}"),
        }
    }
}

/// Font bytes the UI can draw a preview with.
#[derive(Clone)]
pub struct Preview {
    pub key: String,
    pub bytes: Arc<Vec<u8>>,
    pub index: u32,
}

impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Preview({})", self.key)
    }
}

#[derive(Clone, Debug)]
pub struct FontReport {
    pub source: usize,
    /// Where it was found, relative to the dropped item ("static/Inter-Bold.ttf").
    pub location: String,
    pub name: String,
    pub family: String,
    pub format: Option<FontFormat>,
    pub outcome: Outcome,
    pub installed_path: Option<PathBuf>,
    pub preview: Option<Preview>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cleanup {
    /// Cleanup is switched off.
    Off,
    Removed { recycled: bool },
    /// Fonts were removed from the folder, but the folder itself had other files.
    RemovedFonts { count: usize, recycled: bool, reason: String },
    Kept(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct SourceReport {
    pub path: PathBuf,
    pub name: String,
    pub kind: SourceKind,
    pub error: Option<String>,
    pub cleanup: Cleanup,
    /// Re-downloads and unzipped copies removed alongside the original.
    pub also_removed: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct JobReport {
    pub sources: Vec<SourceReport>,
    pub fonts: Vec<FontReport>,
}

impl JobReport {
    pub fn count(&self, pred: impl Fn(&Outcome) -> bool) -> usize {
        self.fonts.iter().filter(|f| pred(&f.outcome)).count()
    }
}

/// A font file found in a dropped item.
struct Candidate {
    source: usize,
    file: PathBuf,
    location: String,
}

struct Collected {
    candidates: Vec<Candidate>,
    /// Files and archives inside a dropped folder that the fonts came from.
    handled_files: Vec<PathBuf>,
    error: Option<String>,
}

const MAX_FOLDER_ENTRIES: usize = 20_000;
const MAX_FOLDER_DEPTH: usize = 12;
const MAX_PREVIEW_BYTES: usize = 24 << 20;
const MAX_PREVIEWS: usize = 400;

pub fn source_kind(path: &Path) -> SourceKind {
    if path.is_dir() {
        SourceKind::Folder
    } else if let Some(kind) = archive_kind(path) {
        SourceKind::Archive(kind)
    } else if is_font_ext(&ext_lower(path)) || is_legacy_font_ext(&ext_lower(path)) {
        SourceKind::FontFile
    } else {
        SourceKind::Other
    }
}

fn collect(source: usize, path: &Path, kind: SourceKind, tmp: &Path) -> Collected {
    let mut out = Collected { candidates: Vec::new(), handled_files: Vec::new(), error: None };
    match kind {
        SourceKind::FontFile => out.candidates.push(Candidate { source, file: path.to_path_buf(), location: file_name(path) }),
        SourceKind::Archive(_) => {
            let dir = tmp.join(format!("s{source}"));
            if let Err(e) = extract_fonts(path, &dir) {
                out.error = Some(e);
            }
            out.candidates = fonts_under(&dir, source, &format!("{}/", file_name(path)));
        }
        SourceKind::Folder => {
            let mut nested = 0usize;
            let mut seen = 0usize;
            let mut stack = vec![(path.to_path_buf(), 0usize)];
            while let Some((dir, depth)) = stack.pop() {
                let Ok(entries) = fs::read_dir(&dir) else {
                    out.error = Some(format!("couldn't read {}", dir.display()));
                    continue;
                };
                for entry in entries.flatten() {
                    seen += 1;
                    if seen > MAX_FOLDER_ENTRIES {
                        out.error = Some("folder is too large to scan".into());
                        break;
                    }
                    let p = entry.path();
                    if is_junk_name(&file_name(&p)) {
                        continue;
                    }
                    let Ok(ft) = entry.file_type() else { continue };
                    if ft.is_symlink() {
                        continue;
                    }
                    if ft.is_dir() {
                        if depth < MAX_FOLDER_DEPTH {
                            stack.push((p, depth + 1));
                        }
                        continue;
                    }
                    let rel = format!("{}/{}", file_name(path), p.strip_prefix(path).unwrap_or(&p).to_string_lossy().replace('\\', "/"));
                    let ext = ext_lower(&p);
                    if is_font_ext(&ext) || is_legacy_font_ext(&ext) {
                        out.candidates.push(Candidate { source, file: p.clone(), location: rel });
                        out.handled_files.push(p);
                    } else if archive_kind(&p).is_some() {
                        nested += 1;
                        let dir = tmp.join(format!("s{source}-{nested}"));
                        match extract_fonts(&p, &dir) {
                            Ok(()) => {
                                let found = fonts_under(&dir, source, &format!("{rel}/"));
                                if !found.is_empty() {
                                    out.handled_files.push(p);
                                }
                                out.candidates.extend(found);
                            }
                            Err(e) => out.error = Some(format!("{rel}: {e}")),
                        }
                    }
                }
            }
        }
        SourceKind::Other => out.error = Some("not a font, archive or folder".into()),
    }
    out.candidates.sort_by(|a, b| a.location.cmp(&b.location));
    out
}

fn fonts_under(dir: &Path, source: usize, prefix: &str) -> Vec<Candidate> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let ext = ext_lower(&p);
            if is_font_ext(&ext) || is_legacy_font_ext(&ext) {
                let rel = p.strip_prefix(dir).unwrap_or(&p).to_string_lossy().replace('\\', "/").replace(".contents/", "/");
                found.push(Candidate { source, file: p, location: format!("{prefix}{rel}") });
            }
        }
    }
    found
}

/// A readable desktop font from the drop, waiting to be installed.
struct Ready {
    report: usize,
    bytes: Arc<Vec<u8>>,
    hash: Hash,
    info: FontInfo,
    file: PathBuf,
}

fn format_rank(format: FontFormat, prefer_otf: bool) -> u8 {
    match (format, prefer_otf) {
        (FontFormat::OpenTypeCff, true) | (FontFormat::TrueType, false) => 0,
        (FontFormat::TrueType, true) | (FontFormat::OpenTypeCff, false) => 1,
        _ => 2,
    }
}

pub fn run(paths: &[PathBuf], opts: &Options, target: &Target, progress: &mut dyn FnMut(String)) -> JobReport {
    let mut report = JobReport::default();
    let tmp = match tempfile::Builder::new().prefix("fontdropper-").tempdir() {
        Ok(t) => t,
        Err(e) => {
            for p in paths {
                report.sources.push(SourceReport {
                    path: p.clone(),
                    name: file_name(p),
                    kind: source_kind(p),
                    error: Some(format!("couldn't create a temp folder: {e}")),
                    cleanup: Cleanup::Kept("nothing was installed".into()),
                    also_removed: vec![],
                });
            }
            return report;
        }
    };

    // 1. Find every font in every dropped item.
    let mut candidates = Vec::new();
    let mut handled: Vec<Vec<PathBuf>> = Vec::new();
    let mut unique_paths: Vec<PathBuf> = Vec::new();
    for p in paths {
        if !unique_paths.iter().any(|u| u == p) {
            unique_paths.push(p.clone());
        }
    }
    for (i, path) in unique_paths.iter().enumerate() {
        progress(format!("Reading {}", file_name(path)));
        let kind = if path.exists() { source_kind(path) } else { SourceKind::Other };
        let mut collected = collect(i, path, kind, tmp.path());
        if !path.exists() {
            collected.error = Some("no longer exists".into());
        }
        report.sources.push(SourceReport {
            path: path.clone(),
            name: file_name(path),
            kind,
            error: collected.error,
            cleanup: Cleanup::Off,
            also_removed: vec![],
        });
        candidates.extend(collected.candidates);
        handled.push(collected.handled_files);
    }

    // 2. Read and identify each one.
    let mut ready: Vec<Ready> = Vec::new();
    for cand in candidates {
        let mut font = FontReport {
            source: cand.source,
            location: cand.location.clone(),
            name: file_name(&cand.file),
            family: String::new(),
            format: None,
            outcome: Outcome::Invalid("unreadable".into()),
            installed_path: None,
            preview: None,
        };
        let ext = ext_lower(&cand.file);
        if is_legacy_font_ext(&ext) {
            font.outcome = Outcome::Unsupported(match ext.as_str() {
                "pfb" | "pfm" | "afm" => "Type 1 font".to_string(),
                "fon" | "fnt" => "Bitmap font".to_string(),
                "eot" => "Embedded OpenType (web) font".to_string(),
                _ => "Mac resource font".to_string(),
            });
            report.fonts.push(font);
            continue;
        }
        match fs::read(&cand.file) {
            Err(e) => font.outcome = Outcome::Failed(format!("couldn't read the file: {e}")),
            Ok(bytes) => {
                font.format = sniff(&bytes);
                match font.format {
                    Some(f) if f.is_web() => font.outcome = Outcome::WebFont,
                    _ => match fontmeta::parse(&bytes) {
                        Err(why) => font.outcome = Outcome::Invalid(why),
                        Ok(info) => {
                            font.name = info.registry_name();
                            font.family = info.family();
                            ready.push(Ready {
                                report: report.fonts.len(),
                                hash: hash_bytes(&bytes),
                                bytes: Arc::new(bytes),
                                info,
                                file: cand.file.clone(),
                            });
                        }
                    },
                }
            }
        }
        report.fonts.push(font);
    }

    // 3. Keep one file per font: identical bytes first, then same name in another format.
    let mut keep: Vec<usize> = Vec::new();
    let mut by_hash: HashMap<Hash, usize> = HashMap::new();
    // (duplicate's report index, report index of the copy that was used instead)
    let mut duplicates: Vec<(usize, usize)> = Vec::new();
    for (i, r) in ready.iter().enumerate() {
        if let Some(&first) = by_hash.get(&r.hash) {
            let kept = report.fonts[ready[first].report].location.clone();
            report.fonts[r.report].outcome = Outcome::Duplicate { kept };
            duplicates.push((r.report, ready[first].report));
        } else {
            by_hash.insert(r.hash, i);
            keep.push(i);
        }
    }
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for &i in &keep {
        by_name.entry(ready[i].info.registry_name().to_lowercase()).or_default().push(i);
    }
    let mut install_list: Vec<usize> = Vec::new();
    for &i in &keep {
        let group = &by_name[&ready[i].info.registry_name().to_lowercase()];
        let best = *group
            .iter()
            .min_by(|&&a, &&b| {
                let (ra, rb) = (&ready[a], &ready[b]);
                format_rank(ra.info.format, opts.prefer_otf)
                    .cmp(&format_rank(rb.info.format, opts.prefer_otf))
                    .then(rb.info.revision().total_cmp(&ra.info.revision()))
                    .then(a.cmp(&b))
            })
            .expect("group is never empty");
        if best == i {
            install_list.push(i);
        } else {
            let kept = report.fonts[ready[best].report].location.clone();
            report.fonts[ready[i].report].outcome = Outcome::Duplicate { kept };
            duplicates.push((ready[i].report, ready[best].report));
        }
    }

    // 4. Install.
    let mut index = InstalledIndex::load(target);
    let mut changed = false;
    let total = install_list.len();
    let mut previews = 0usize;
    for (n, &i) in install_list.iter().enumerate() {
        let r = &ready[i];
        progress(format!("Installing {} ({}/{total})", report.fonts[r.report].name, n + 1));
        let result = installer::install(target, &mut index, &r.bytes, r.hash, &r.info, &r.file);
        let font = &mut report.fonts[r.report];
        match result {
            Ok(InstallResult::Installed(p)) => {
                changed = true;
                font.outcome = Outcome::Installed;
                font.installed_path = Some(p);
            }
            Ok(InstallResult::Updated { path, .. }) => {
                changed = true;
                font.outcome = Outcome::Updated;
                font.installed_path = Some(path);
            }
            Ok(InstallResult::AlreadyInstalled(p)) => {
                font.outcome = Outcome::AlreadyInstalled;
                font.installed_path = Some(p);
            }
            Ok(InstallResult::SystemHasOtherVersion(p)) => {
                font.outcome = Outcome::SystemHasOtherVersion;
                font.installed_path = Some(p);
            }
            Err(e) => font.outcome = Outcome::Failed(e),
        }
        if font.outcome.is_installed() && previews < MAX_PREVIEWS && r.bytes.len() <= MAX_PREVIEW_BYTES && fontmeta::preview_ok(&r.bytes, 0) {
            previews += 1;
            font.preview = Some(Preview { key: format!("preview-{}", hex_prefix(&r.hash, 8)), bytes: r.bytes.clone(), index: 0 });
        }
    }
    if changed {
        installer::notify_font_change(target);
    }
    drop(ready);
    // A duplicate is only as installed as the copy that was used in its place.
    for &(dup, kept) in duplicates.iter().rev() {
        let kept_outcome = report.fonts[kept].outcome.clone();
        if !kept_outcome.is_installed() {
            report.fonts[dup].outcome = kept_outcome;
        }
    }

    // 5. Clean up the originals.
    if opts.delete_originals {
        progress("Cleaning up".into());
        for (i, handled_files) in handled.iter().enumerate() {
            let decision = cleanup_decision(&report, i);
            let (path, kind) = (report.sources[i].path.clone(), report.sources[i].kind);
            report.sources[i].cleanup = match decision {
                Err(reason) => Cleanup::Kept(reason),
                Ok(()) => {
                    let removal = Removal { recycle: opts.use_recycle_bin };
                    let (cleanup, also) = cleanup::clean_source(&path, kind, handled_files, opts.sweep_duplicates, &removal);
                    report.sources[i].also_removed = also;
                    cleanup
                }
            };
        }
    }
    report
}

/// Ok when every font in the source is now installed (or is a harmless skip like a web font).
fn cleanup_decision(report: &JobReport, source: usize) -> Result<(), String> {
    let src = &report.sources[source];
    if src.kind == SourceKind::Other {
        return Err("kept: not a font, archive or folder".into());
    }
    if src.error.is_some() {
        return Err("kept, since part of it couldn't be read".into());
    }
    let fonts: Vec<&FontReport> = report.fonts.iter().filter(|f| f.source == source).collect();
    if !fonts.iter().any(|f| f.outcome.is_installed()) {
        return Err(format!("kept because it has no fonts {OS_NAME} can install"));
    }
    let blocking = fonts.iter().filter(|f| f.outcome.blocks_cleanup()).count();
    if blocking > 0 {
        return Err(format!("kept because {} weren't installed", crate::util::plural(blocking, "font", "fonts")));
    }
    Ok(())
}

/// The desktop fonts in an item as (size, hash), for the Downloads scan.
/// None when the item couldn't be read completely.
pub(crate) fn desktop_fonts_in(path: &Path, kind: SourceKind, tmp: &Path, slot: usize) -> Option<Vec<(u64, Hash)>> {
    let collected = collect(slot, path, kind, tmp);
    if collected.error.is_some() {
        return None;
    }
    let mut fonts = Vec::new();
    for cand in collected.candidates {
        let Ok(bytes) = fs::read(&cand.file) else { return None };
        match sniff(&bytes) {
            Some(f) if !f.is_web() && fontmeta::parse(&bytes).is_ok() => fonts.push((bytes.len() as u64, hash_bytes(&bytes))),
            _ => {}
        }
    }
    fonts.sort();
    fonts.dedup();
    Some(fonts)
}
