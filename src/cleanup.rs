//! Removing originals once their fonts are installed, and finding leftover copies
//! (re-downloads, unzipped folders, already-installed fonts) in Downloads.
//!
//! Everything here is deliberately conservative: a folder is only removed whole when
//! it holds nothing but fonts and the usual licence/readme/specimen files, well-known
//! folders (Downloads, Desktop, a drive root...) are never removed, and a sibling is
//! only treated as a duplicate after its contents are checked.

use crate::engine::{desktop_fonts_in, source_kind, Cleanup, SourceKind};
use crate::extract::{archive_kind, archive_stem, crc32_file, list_entries, ListedEntry};
use crate::fontmeta::{is_font_ext, is_legacy_font_ext};
use crate::installer::{InstalledIndex, Target};
use crate::util::{base_download_name, ext_lower, file_name, hash_file, is_junk_name, plural};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Removal {
    pub recycle: bool,
}

impl Removal {
    pub fn remove(&self, path: &Path) -> Result<(), String> {
        if is_protected(path) {
            return Err(format!("{} is a system or personal folder; not removing it", path.display()));
        }
        if self.recycle {
            move_to_trash(path).map_err(|e| format!("couldn't move to the {}: {e}", crate::util::TRASH_NAME))
        } else if path.is_dir() {
            fs::remove_dir_all(path).map_err(|e| format!("couldn't delete: {e}"))
        } else {
            fs::remove_file(path).map_err(|e| format!("couldn't delete: {e}"))
        }
    }
}

#[cfg(target_os = "macos")]
fn move_to_trash(path: &Path) -> Result<(), trash::Error> {
    // The Finder method needs permission to script Finder; NSFileManager doesn't.
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    let mut ctx = trash::TrashContext::default();
    ctx.set_delete_method(DeleteMethod::NsFileManager);
    ctx.delete(path)
}

#[cfg(not(target_os = "macos"))]
fn move_to_trash(path: &Path) -> Result<(), trash::Error> {
    trash::delete(path)
}

const SEP: char = std::path::MAIN_SEPARATOR;

/// Canonical, lowercased and without a trailing separator, for comparing paths. Lowercase
/// matches the default case-insensitive file systems on Windows and macOS, and only
/// errs toward protecting more.
fn normalized(path: &Path) -> String {
    let p = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = p.to_string_lossy().to_lowercase();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
    s.trim_end_matches(SEP).to_string()
}

/// Drive and volume roots, the user's personal folders, the system's own folders, and
/// every folder that contains one of those.
pub fn is_protected(path: &Path) -> bool {
    let p = normalized(path);
    if p.is_empty() || !p.contains(SEP) || p.ends_with(':') {
        return true;
    }
    // An external drive on a Mac: /Volumes/Name.
    if let Some(rest) = p.strip_prefix("/volumes/")
        && !rest.contains(SEP)
    {
        return true;
    }
    let mut known: Vec<PathBuf> = [
        dirs::home_dir(),
        dirs::desktop_dir(),
        dirs::download_dir(),
        dirs::document_dir(),
        dirs::picture_dir(),
        dirs::audio_dir(),
        dirs::video_dir(),
        dirs::public_dir(),
        dirs::data_local_dir(),
        dirs::data_dir(),
        dirs::config_dir(),
        dirs::cache_dir(),
        dirs::font_dir(),
    ]
    .into_iter()
    .flatten()
    .collect();
    #[cfg(windows)]
    for var in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial", "WINDIR", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
        if let Some(v) = std::env::var_os(var) {
            known.push(PathBuf::from(v));
        }
    }
    #[cfg(not(windows))]
    {
        for dir in [
            "/Applications", "/Library", "/System", "/Users", "/Volumes", "/Network", "/private", "/usr", "/bin",
            "/sbin", "/etc", "/opt", "/var", "/tmp", "/home", "/root", "/mnt", "/media", "/srv",
        ] {
            known.push(PathBuf::from(dir));
        }
        if let Some(home) = dirs::home_dir() {
            for sub in ["Library", "Applications", "Library/Mobile Documents/com~apple~CloudDocs"] {
                known.push(home.join(sub));
            }
        }
    }
    known.iter().any(|k| {
        let k = normalized(k);
        k == p || k.starts_with(&format!("{p}{SEP}"))
    })
}

/// Files a font download typically comes with, besides the fonts.
const ACCESSORY_EXTS: &[&str] = &[
    "txt", "md", "markdown", "rtf", "pdf", "html", "htm", "css", "scss", "less", "js", "json", "xml",
    "csv", "png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "ico", "tif", "tiff", "fea", "plist", "url",
    "webloc", "ini", "log",
];

/// True for a folder of fonts plus readmes, licences and specimens, and nothing else.
pub fn is_font_package(dir: &Path) -> bool {
    if is_protected(dir) {
        return false;
    }
    let mut fonts = 0usize;
    let mut seen = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { return false };
        for entry in entries.flatten() {
            seen += 1;
            if seen > 5000 {
                return false;
            }
            let p = entry.path();
            if is_junk_name(&file_name(&p)) {
                continue;
            }
            let Ok(ft) = entry.file_type() else { return false };
            if ft.is_symlink() {
                return false;
            }
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            let ext = ext_lower(&p);
            if is_font_ext(&ext) || is_legacy_font_ext(&ext) {
                fonts += 1;
            } else if !(ext.is_empty() || ACCESSORY_EXTS.contains(&ext.as_str()) || archive_kind(&p).is_some()) {
                return false;
            }
        }
    }
    fonts > 0
}

/// True when every file in `dir` is also in the archive (same name and size, and same
/// CRC where the archive records one): the folder is an unzipped copy of it.
fn folder_is_copy_of(dir: &Path, listing: &[ListedEntry]) -> bool {
    let mut by_name: HashMap<&str, Vec<&ListedEntry>> = HashMap::new();
    for e in listing {
        by_name.entry(e.name.as_str()).or_default().push(e);
    }
    let mut files = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { return false };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = file_name(&p);
            if is_junk_name(&name) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { return false };
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            files += 1;
            if files > 5000 {
                return false;
            }
            let Some(candidates) = by_name.get(name.to_lowercase().as_str()) else { return false };
            let mut crc: Option<Option<u32>> = None;
            let matched = candidates.iter().any(|e| {
                e.size == meta.len()
                    && match e.crc32 {
                        None => true,
                        Some(want) => *crc.get_or_insert_with(|| crc32_file(&p).ok()) == Some(want),
                    }
            });
            if !matched {
                return false;
            }
        }
    }
    files > 0
}

fn full_ext(path: &Path) -> String {
    let name = file_name(path).to_lowercase();
    if name.ends_with(".tar.gz") {
        "tar.gz".into()
    } else {
        ext_lower(path)
    }
}

fn download_base(path: &Path) -> String {
    if archive_kind(path).is_some() {
        base_download_name(&archive_stem(path))
    } else if path.is_dir() {
        base_download_name(&file_name(path))
    } else {
        base_download_name(&path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
    }
}

/// Copies of `path` sitting next to it: identical re-downloads ("Inter (1).zip"),
/// the folder Windows' "Extract All" made from it, or the archive a dropped folder came from.
fn sibling_duplicates(path: &Path, kind: SourceKind) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Some(parent) = path.parent() else { return found };
    let Ok(entries) = fs::read_dir(parent) else { return found };
    let base = download_base(path);
    let me = normalized(path);
    let siblings: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| normalized(p) != me && download_base(p) == base)
        .collect();
    if siblings.is_empty() {
        return found;
    }
    match kind {
        SourceKind::Archive(_) | SourceKind::FontFile => {
            let size = fs::metadata(path).map(|m| m.len()).ok();
            let hash = hash_file(path).ok();
            let listing = matches!(kind, SourceKind::Archive(_)).then(|| list_entries(path).ok()).flatten();
            for sib in siblings {
                if sib.is_file() {
                    let same = full_ext(&sib) == full_ext(path)
                        && fs::metadata(&sib).map(|m| m.len()).ok() == size
                        && hash.is_some()
                        && hash_file(&sib).ok() == hash;
                    if same {
                        found.push(sib);
                    }
                } else if sib.is_dir()
                    && let Some(listing) = &listing
                        && !is_protected(&sib) && folder_is_copy_of(&sib, listing) {
                            found.push(sib);
                        }
            }
        }
        SourceKind::Folder => {
            for sib in siblings {
                if sib.is_file() && archive_kind(&sib).is_some()
                    && let Ok(listing) = list_entries(&sib)
                        && folder_is_copy_of(path, &listing) {
                            found.push(sib);
                        }
            }
        }
        SourceKind::Other => {}
    }
    found
}

/// Removes folders inside `root` that removing `files` left empty (never `root` itself).
fn prune_empty_dirs(root: &Path, files: &[PathBuf]) {
    let root = normalized(root);
    for f in files {
        let mut dir = f.parent();
        while let Some(d) = dir {
            let n = normalized(d);
            if n == root || !n.starts_with(&root) || fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
    }
}

/// Removes a dropped item whose fonts are all installed. Returns what happened and
/// any duplicate copies removed alongside it.
pub fn clean_source(
    path: &Path,
    kind: SourceKind,
    handled_files: &[PathBuf],
    sweep: bool,
    removal: &Removal,
) -> (Cleanup, Vec<PathBuf>) {
    let recycled = removal.recycle;
    // Work out the duplicates before anything is removed, while they can still be compared.
    let siblings = if sweep { sibling_duplicates(path, kind) } else { Vec::new() };

    let cleanup = match kind {
        SourceKind::Folder if is_protected(path) || !is_font_package(path) => {
            let reason = if is_protected(path) {
                "kept the folder itself because it's a system or personal folder".to_string()
            } else {
                "kept the folder because it has other files in it".to_string()
            };
            let mut removed = 0;
            let mut errors = Vec::new();
            for f in handled_files {
                match removal.remove(f) {
                    Ok(()) => removed += 1,
                    Err(e) => errors.push(e),
                }
            }
            prune_empty_dirs(path, handled_files);
            if let Some(e) = errors.first() {
                Cleanup::Failed(format!("removed {removed}, but {}: {e}", plural(errors.len(), "file failed", "files failed")))
            } else {
                Cleanup::RemovedFonts { count: removed, recycled, reason }
            }
        }
        SourceKind::Other => Cleanup::Kept("not a font, archive or folder".into()),
        _ => match removal.remove(path) {
            Ok(()) => Cleanup::Removed { recycled },
            Err(e) => Cleanup::Failed(e),
        },
    };
    let mut also = Vec::new();
    if matches!(cleanup, Cleanup::Removed { .. }) {
        for sib in siblings {
            if removal.remove(&sib).is_ok() {
                also.push(sib);
            }
        }
    }
    (cleanup, also)
}

/// Something in Downloads that's safe to remove.
#[derive(Clone, Debug)]
pub struct Leftover {
    pub path: PathBuf,
    pub size: u64,
    pub reason: String,
}

fn item_size(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        for entry in entries.flatten() {
            match entry.metadata() {
                Ok(m) if m.is_dir() => stack.push(entry.path()),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    total
}

/// Finds font downloads in `dir` (not its subfolders) that are no longer needed:
/// archives, folders and font files whose fonts are all installed, and identical
/// re-downloads of the same file.
pub fn scan_leftovers(dir: &Path, target: &Target, progress: &mut dyn FnMut(String)) -> Result<Vec<Leftover>, String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("couldn't open {}: {e}", dir.display()))?;
    let index = InstalledIndex::load(target);
    let tmp = tempfile::Builder::new()
        .prefix("fontdropper-scan-")
        .tempdir()
        .map_err(|e| format!("couldn't create a temp folder: {e}"))?;
    let mut items: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| !is_junk_name(&file_name(p))).collect();
    items.sort();

    let mut leftovers: Vec<Leftover> = Vec::new();
    let mut flagged: Vec<PathBuf> = Vec::new();
    for (slot, item) in items.iter().enumerate() {
        let kind = source_kind(item);
        let worth_a_look = match kind {
            SourceKind::FontFile => true,
            SourceKind::Archive(_) => fs::metadata(item).map(|m| m.len() < (1 << 30)).unwrap_or(false) && crate::extract::archive_has_fonts(item),
            SourceKind::Folder => is_font_package(item),
            SourceKind::Other => false,
        };
        if !worth_a_look {
            continue;
        }
        progress(format!("Checking {}", file_name(item)));
        let Some(fonts) = desktop_fonts_in(item, kind, tmp.path(), slot) else { continue };
        if fonts.is_empty() {
            continue;
        }
        if fonts.iter().all(|(size, hash)| index.find_identical(*size, hash).is_some()) {
            let reason = if fonts.len() == 1 {
                "its font is already installed".to_string()
            } else {
                format!("all {} fonts in it are already installed", fonts.len())
            };
            leftovers.push(Leftover { path: item.clone(), size: item_size(item), reason });
            flagged.push(item.clone());
        }
    }

    // Identical re-downloads: keep the one with the shortest name ("Inter.zip" over "Inter (1).zip").
    let mut by_size: HashMap<u64, Vec<&PathBuf>> = HashMap::new();
    for item in &items {
        if item.is_file() && matches!(source_kind(item), SourceKind::Archive(_) | SourceKind::FontFile)
            && let Ok(m) = fs::metadata(item) {
                by_size.entry(m.len()).or_default().push(item);
            }
    }
    for (size, group) in by_size {
        if group.len() < 2 {
            continue;
        }
        let mut by_hash: HashMap<crate::util::Hash, Vec<&PathBuf>> = HashMap::new();
        for p in group {
            if let Ok(h) = hash_file(p) {
                by_hash.entry(h).or_default().push(p);
            }
        }
        for (_, mut same) in by_hash {
            if same.len() < 2 {
                continue;
            }
            same.sort_by_key(|p| (file_name(p).len(), file_name(p)));
            let original = file_name(same[0]);
            for dup in &same[1..] {
                if !flagged.contains(dup) {
                    leftovers.push(Leftover { path: (*dup).clone(), size, reason: format!("identical copy of {original}") });
                    flagged.push((*dup).clone());
                }
            }
        }
    }
    leftovers.sort_by_key(|l| file_name(&l.path).to_lowercase());
    Ok(leftovers)
}
