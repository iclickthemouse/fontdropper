//! Small helpers shared by the engine and the UI.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

pub type Hash = [u8; 32];

/// The operating system's name, for messages.
#[cfg(windows)]
pub const OS_NAME: &str = "Windows";
#[cfg(target_os = "macos")]
pub const OS_NAME: &str = "macOS";
#[cfg(not(any(windows, target_os = "macos")))]
pub const OS_NAME: &str = "Linux";

/// What the operating system calls its trash.
#[cfg(windows)]
pub const TRASH_NAME: &str = "Recycle Bin";
#[cfg(not(windows))]
pub const TRASH_NAME: &str = "Trash";

/// Opens a folder in Explorer, Finder or the desktop's file manager.
pub fn reveal_folder(dir: &Path) {
    #[cfg(windows)]
    let opener = "explorer";
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let opener = "xdg-open";
    let _ = std::process::Command::new(opener).arg(dir).spawn();
}

pub fn hash_bytes(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

pub fn hash_file(path: &Path) -> io::Result<Hash> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

pub fn hex_prefix(hash: &Hash, bytes: usize) -> String {
    hash.iter().take(bytes).map(|b| format!("{b:02x}")).collect()
}

/// Lower-case extension without the dot ("" when there is none).
pub fn ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Packaging noise: macOS resource forks and Explorer/Finder metadata.
pub fn is_junk_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with("._")
        || lower == "__macosx"
        || lower == ".ds_store"
        || lower == "thumbs.db"
        || lower == "desktop.ini"
}

/// True when any component of a relative path is packaging noise.
pub fn has_junk_component(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(n) => is_junk_name(&n.to_string_lossy()),
        _ => false,
    })
}

/// Keeps only plain path components, so an archive entry can't escape the extraction folder.
pub fn safe_relative(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Turns any string into a valid Windows file name.
pub fn sanitize_file_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        s = "font".to_string();
    }
    if s.chars().count() > 120 {
        s = s.chars().take(120).collect();
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        s.insert(0, '_');
    }
    s
}

/// "Inter (1)" and "Inter(2)" -> "inter": the name a browser started from before it
/// added a counter to avoid overwriting an earlier download.
pub fn base_download_name(stem: &str) -> String {
    let t = stem.trim_end();
    if t.ends_with(')')
        && let Some(open) = t.rfind('(') {
            let inner = &t[open + 1..t.len() - 1];
            if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()) {
                return t[..open].trim_end().to_lowercase();
            }
        }
    t.to_lowercase()
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {many}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_names() {
        assert_eq!(base_download_name("Inter (1)"), "inter");
        assert_eq!(base_download_name("Inter(12)"), "inter");
        assert_eq!(base_download_name("Inter"), "inter");
        assert_eq!(base_download_name("Font (Bold)"), "font (bold)");
    }

    #[test]
    fn sanitizing() {
        assert_eq!(sanitize_file_name("a/b:c?.otf"), "a_b_c_.otf");
        assert_eq!(sanitize_file_name("CON.ttf"), "_CON.ttf");
        assert_eq!(sanitize_file_name("  . "), "font");
    }

    #[test]
    fn relative_paths() {
        assert!(safe_relative(Path::new("../x.ttf")).is_none());
        assert!(safe_relative(Path::new("/abs/x.ttf")).is_none());
        assert_eq!(
            safe_relative(Path::new("./a/b.ttf")),
            Some(PathBuf::from("a").join("b.ttf"))
        );
    }
}
