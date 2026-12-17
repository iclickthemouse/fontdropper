//! Installing fonts for the current user, without administrator rights.
//!
//! - Windows: the way Explorer's "Install" does it. Copy into
//!   %LOCALAPPDATA%\Microsoft\Windows\Fonts, register the file under HKCU\...\Fonts,
//!   load it into the running session and tell open apps.
//! - macOS: copy into ~/Library/Fonts. The system picks new files up on its own; the
//!   folder itself is the list of what's installed.

use crate::fontmeta::{is_font_ext, FontInfo};
use crate::util::{ext_lower, hash_file, Hash};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    User,
    System,
}

/// Where fonts go. `sandbox` installs into a plain folder (and on Windows a private
/// registry key) without touching the real font list; the tests and
/// `FONTDROPPER_SANDBOX` use it.
#[derive(Clone, Debug)]
pub struct Target {
    pub font_dir: PathBuf,
    #[cfg(windows)]
    reg_key: String,
    pub sandbox: bool,
}

impl Target {
    pub fn current_user() -> Result<Self, String> {
        #[cfg(windows)]
        {
            let local = dirs::data_local_dir().ok_or("couldn't find your AppData\\Local folder")?;
            Ok(Self {
                font_dir: local.join("Microsoft").join("Windows").join("Fonts"),
                reg_key: sys::FONTS_KEY.to_string(),
                sandbox: false,
            })
        }
        #[cfg(not(windows))]
        {
            // ~/Library/Fonts on macOS, ~/.local/share/fonts elsewhere.
            let font_dir = dirs::font_dir().ok_or("couldn't find your fonts folder")?;
            Ok(Self { font_dir, sandbox: false })
        }
    }

    pub fn sandbox(dir: &Path) -> Self {
        Self {
            font_dir: dir.join("fonts"),
            #[cfg(windows)]
            reg_key: format!(
                r"{}\{}",
                sys::SANDBOX_KEY,
                crate::util::hex_prefix(&crate::util::hash_bytes(dir.to_string_lossy().as_bytes()), 6)
            ),
            sandbox: true,
        }
    }

    /// The real per-user target, unless `FONTDROPPER_SANDBOX` names a folder to use instead.
    pub fn from_env() -> Result<Self, String> {
        match std::env::var_os("FONTDROPPER_SANDBOX") {
            Some(dir) if !dir.is_empty() => Ok(Self::sandbox(Path::new(&dir))),
            _ => Self::current_user(),
        }
    }

    /// Removes the sandbox's private registry key (sandbox targets on Windows only).
    pub fn clear_sandbox_registry(&self) {
        #[cfg(windows)]
        if self.sandbox {
            sys::clear_key(&self.reg_key);
        }
    }

    /// Folders holding fonts installed for every user (and, on macOS, the system's own).
    fn system_font_dirs() -> Vec<PathBuf> {
        #[cfg(windows)]
        {
            let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
            vec![PathBuf::from(windir).join("Fonts")]
        }
        #[cfg(target_os = "macos")]
        {
            ["/Library/Fonts", "/System/Library/Fonts", "/System/Library/Fonts/Supplemental"]
                .iter()
                .map(PathBuf::from)
                .collect()
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            Vec::new()
        }
    }
}

#[derive(Clone, Debug)]
pub struct InstalledEntry {
    pub value_name: String,
    pub path: PathBuf,
    pub scope: Scope,
}

/// What's already installed, by registered name and by file size (for exact-copy checks).
pub struct InstalledIndex {
    by_name: HashMap<String, InstalledEntry>,
    by_size: HashMap<u64, Vec<PathBuf>>,
    hashes: RefCell<HashMap<PathBuf, Option<Hash>>>,
}

/// "Inter Bold (TrueType)" -> "Inter Bold".
fn strip_suffix(value_name: &str) -> &str {
    let t = value_name.trim();
    if t.ends_with(')')
        && let Some(open) = t.rfind(" (")
    {
        return t[..open].trim();
    }
    t
}

/// The name a font is listed under: "Inter Bold (TrueType)".
fn value_name(info: &FontInfo) -> String {
    format!("{} {}", info.registry_name(), info.registry_suffix())
}

impl InstalledIndex {
    pub fn load(target: &Target) -> Self {
        let mut index = Self {
            by_name: HashMap::new(),
            by_size: HashMap::new(),
            hashes: RefCell::new(HashMap::new()),
        };
        // System entries first, so user fonts win when a name is installed in both places.
        let mut entries = sys::installed(target);
        entries.sort_by_key(|e| e.scope == Scope::User);
        for entry in entries {
            let base = strip_suffix(&entry.value_name).to_string();
            index.by_name.insert(base.to_lowercase(), entry.clone());
            for part in base.split(" & ") {
                index.by_name.insert(part.trim().to_lowercase(), entry.clone());
            }
        }
        let mut dirs = vec![target.font_dir.clone()];
        if !target.sandbox {
            dirs.extend(Target::system_font_dirs());
        }
        for dir in dirs {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if !is_font_ext(&ext_lower(&path)) {
                    continue;
                }
                if let Ok(meta) = entry.metadata()
                    && meta.is_file()
                {
                    index.by_size.entry(meta.len()).or_default().push(path);
                }
            }
        }
        index
    }

    pub fn find_by_name(&self, name: &str) -> Option<&InstalledEntry> {
        self.by_name.get(&name.to_lowercase())
    }

    /// An installed file with exactly these bytes, if any.
    pub fn find_identical(&self, size: u64, hash: &Hash) -> Option<PathBuf> {
        let paths = self.by_size.get(&size)?;
        let mut cache = self.hashes.borrow_mut();
        paths
            .iter()
            .find(|p| {
                cache
                    .entry((*p).clone())
                    .or_insert_with(|| hash_file(p).ok())
                    .as_ref()
                    == Some(hash)
            })
            .cloned()
    }

    fn record(&mut self, value_name: &str, path: &Path, size: u64, hash: Hash) {
        let entry = InstalledEntry { value_name: value_name.to_string(), path: path.to_path_buf(), scope: Scope::User };
        self.by_name.insert(strip_suffix(value_name).to_lowercase(), entry);
        self.by_size.entry(size).or_default().push(path.to_path_buf());
        self.hashes.borrow_mut().insert(path.to_path_buf(), Some(hash));
    }

    fn is_registered_path(&self, path: &Path) -> bool {
        self.by_name.values().any(|e| same_path(&e.path, path))
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

#[derive(Clone, Debug)]
pub enum InstallResult {
    Installed(PathBuf),
    /// Replaced a different version the user had installed before.
    Updated { path: PathBuf, previous: PathBuf },
    AlreadyInstalled(PathBuf),
    /// The OS ships (or an admin installed) a different font with this name.
    SystemHasOtherVersion(PathBuf),
}

pub fn install(
    target: &Target,
    index: &mut InstalledIndex,
    bytes: &[u8],
    hash: Hash,
    info: &FontInfo,
    original: &Path,
) -> Result<InstallResult, String> {
    let size = bytes.len() as u64;
    let reg_name = info.registry_name();
    let value_name = value_name(info);

    if let Some(existing) = index.find_identical(size, &hash) {
        // The exact file is already in a fonts folder. If it's sitting in the user folder
        // unregistered (a half-finished install), finish the job.
        if existing.parent().is_some_and(|p| same_path(p, &target.font_dir)) && !index.is_registered_path(&existing) {
            sys::register(target, &value_name, &existing, None)?;
            sys::load_into_session(target, &existing)?;
            index.record(&value_name, &existing, size, hash);
        }
        return Ok(InstallResult::AlreadyInstalled(existing));
    }

    let previous = match index.find_by_name(&reg_name) {
        Some(entry) if entry.scope == Scope::System && entry.path.exists() => {
            return Ok(InstallResult::SystemHasOtherVersion(entry.path.clone()));
        }
        Some(entry) if entry.scope == Scope::User => Some(entry.clone()),
        _ => None,
    };
    // A registry entry whose file is gone is a broken install, not an older version.
    let previous_missing = previous.as_ref().is_some_and(|p| !p.path.exists());

    fs::create_dir_all(&target.font_dir).map_err(|e| format!("couldn't create the fonts folder: {e}"))?;
    let desired = target.font_dir.join(info.install_file_name(original));

    // Updating a font installed under the same file name: move the old copy aside so the
    // new one can take its name, and put it back if anything goes wrong.
    let mut backup: Option<PathBuf> = None;
    if let Some(prev) = &previous
        && same_path(&prev.path, &desired)
        && desired.is_file()
    {
        sys::unload_from_session(target, &desired);
        let mut bak = desired.clone().into_os_string();
        bak.push(".fdbak");
        let bak = PathBuf::from(bak);
        if fs::rename(&desired, &bak).is_ok() {
            backup = Some(bak);
        } else {
            let _ = sys::load_into_session(target, &desired);
        }
    }
    let restore = |dest: &Path| {
        let _ = fs::remove_file(dest);
        if let Some(bak) = &backup
            && fs::rename(bak, &desired).is_ok()
        {
            let _ = sys::load_into_session(target, &desired);
        }
    };

    let dest = unique_path(&target.font_dir, &crate::util::file_name(&desired));
    if let Err(e) = fs::write(&dest, bytes) {
        restore(&dest);
        return Err(format!("couldn't copy into the fonts folder: {e}"));
    }
    if let Err(e) = sys::load_into_session(target, &dest) {
        restore(&dest);
        return Err(e);
    }
    if let Err(e) = sys::register(target, &value_name, &dest, previous.as_ref().map(|p| p.value_name.as_str())) {
        sys::unload_from_session(target, &dest);
        restore(&dest);
        return Err(e);
    }
    index.record(&value_name, &dest, size, hash);
    if let Some(bak) = &backup {
        let _ = fs::remove_file(bak);
    }

    match previous {
        Some(prev) => {
            if !same_path(&prev.path, &dest) {
                sys::unload_from_session(target, &prev.path);
                // Only ever delete the old copy if it lives in our fonts folder; other apps
                // register fonts from their own folders and those aren't ours to remove.
                if prev.path.parent().is_some_and(|p| same_path(p, &target.font_dir)) {
                    let _ = fs::remove_file(&prev.path);
                }
            }
            if previous_missing {
                Ok(InstallResult::Installed(dest))
            } else {
                Ok(InstallResult::Updated { path: dest, previous: prev.path })
            }
        }
        None => Ok(InstallResult::Installed(dest)),
    }
}

/// "Inter-Bold.otf", or "Inter-Bold (2).otf" when that name is taken.
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}).{ext}")))
        .find(|p| !p.exists())
        .expect("unbounded counter")
}

/// Tells running apps the font list changed, so new fonts appear without a restart.
pub fn notify_font_change(target: &Target) {
    if !target.sandbox {
        sys::notify_font_change();
    }
}

#[cfg(windows)]
mod sys {
    use super::{strip_suffix, InstalledEntry, Scope, Target};
    use std::path::{Path, PathBuf};
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    pub const FONTS_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Fonts";
    pub const SANDBOX_KEY: &str = r"Software\FontDropper\SandboxFonts";

    pub fn clear_key(key: &str) {
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(key);
    }

    /// Fonts listed in the registry: the user's own, plus every user's unless sandboxed.
    pub fn installed(target: &Target) -> Vec<InstalledEntry> {
        let system_dir = Target::system_font_dirs().remove(0);
        let mut sources = vec![(RegKey::predef(HKEY_CURRENT_USER), target.reg_key.clone(), Scope::User)];
        if !target.sandbox {
            sources.push((RegKey::predef(HKEY_LOCAL_MACHINE), FONTS_KEY.to_string(), Scope::System));
        }
        let mut out = Vec::new();
        for (root, key, scope) in &sources {
            let Ok(key) = root.open_subkey_with_flags(key, KEY_READ) else { continue };
            for (value_name, _) in key.enum_values().flatten() {
                let Ok(data) = key.get_value::<String, _>(&value_name) else { continue };
                let data = data.trim();
                if data.is_empty() || strip_suffix(&value_name).is_empty() {
                    continue;
                }
                let path = if Path::new(data).is_absolute() { PathBuf::from(data) } else { system_dir.join(data) };
                out.push(InstalledEntry { value_name, path, scope: *scope });
            }
        }
        out
    }

    pub fn register(target: &Target, value_name: &str, path: &Path, replaces: Option<&str>) -> Result<(), String> {
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(&target.reg_key)
            .map_err(|e| format!("couldn't open the font registry key: {e}"))?;
        key.set_value(value_name, &path.to_string_lossy().into_owned())
            .map_err(|e| format!("couldn't register the font: {e}"))?;
        if let Some(old) = replaces
            && old != value_name
        {
            let _ = key.delete_value(old);
        }
        Ok(())
    }

    fn wide(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn load_into_session(target: &Target, path: &Path) -> Result<(), String> {
        if target.sandbox {
            return Ok(());
        }
        let added = unsafe { windows_sys::Win32::Graphics::Gdi::AddFontResourceW(wide(path).as_ptr()) };
        if added == 0 { Err("Windows couldn't load this font file".to_string()) } else { Ok(()) }
    }

    pub fn unload_from_session(target: &Target, path: &Path) {
        if !target.sandbox {
            unsafe {
                windows_sys::Win32::Graphics::Gdi::RemoveFontResourceW(wide(path).as_ptr());
            }
        }
    }

    pub fn notify_font_change() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_FONTCHANGE,
        };
        unsafe {
            SendMessageTimeoutW(HWND_BROADCAST, WM_FONTCHANGE, 0, 0, SMTO_ABORTIFHUNG, 1500, std::ptr::null_mut());
        }
    }
}

/// macOS (and other Unix desktops): a font is installed by being in the user's fonts
/// folder, so the index reads the names out of the files themselves. Names are cached
/// by path, size and modification time, since a designer's fonts folder can hold
/// thousands of files.
#[cfg(not(windows))]
mod sys {
    use super::{value_name, InstalledEntry, Scope, Target};
    use crate::fontmeta::{is_font_ext, parse};
    use crate::util::ext_lower;
    use serde::{Deserialize, Serialize};
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::UNIX_EPOCH;

    /// Files bigger than this (emoji and CJK system fonts) aren't read for their names.
    const MAX_NAME_SCAN_BYTES: u64 = 64 << 20;

    #[derive(Default, Serialize, Deserialize)]
    struct NameCache {
        files: HashMap<String, CachedName>,
    }

    #[derive(Clone, Serialize, Deserialize)]
    struct CachedName {
        size: u64,
        modified: u64,
        name: Option<String>,
    }

    fn cache_path() -> Option<PathBuf> {
        Some(dirs::cache_dir()?.join("FontDropper").join("font-names.json"))
    }

    pub fn installed(target: &Target) -> Vec<InstalledEntry> {
        let mut dirs = vec![(target.font_dir.clone(), Scope::User)];
        if !target.sandbox {
            dirs.extend(Target::system_font_dirs().into_iter().map(|d| (d, Scope::System)));
        }
        // The sandbox never reads or writes the shared cache.
        let cache_file = if target.sandbox { None } else { cache_path() };
        let old: NameCache = cache_file
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut new = NameCache::default();
        let mut out = Vec::new();
        for (dir, scope) in dirs {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let ext = ext_lower(&path);
                if !is_font_ext(&ext) || ext.starts_with("woff") {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let key = path.to_string_lossy().into_owned();
                let cached = old.files.get(&key).filter(|c| c.size == meta.len() && c.modified == modified).cloned();
                let cached = cached.unwrap_or_else(|| CachedName { size: meta.len(), modified, name: read_name(&path, meta.len()) });
                if let Some(name) = &cached.name {
                    out.push(InstalledEntry { value_name: name.clone(), path: path.clone(), scope });
                }
                new.files.insert(key, cached);
            }
        }
        if let Some(file) = cache_file
            && let Ok(json) = serde_json::to_vec(&new)
        {
            if let Some(dir) = file.parent() {
                let _ = fs::create_dir_all(dir);
            }
            let _ = fs::write(file, json);
        }
        out
    }

    fn read_name(path: &Path, size: u64) -> Option<String> {
        if size > MAX_NAME_SCAN_BYTES {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        parse(&bytes).ok().map(|info| value_name(&info))
    }

    pub fn register(_: &Target, _: &str, _: &Path, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }

    pub fn load_into_session(_: &Target, _: &Path) -> Result<(), String> {
        Ok(())
    }

    pub fn unload_from_session(_: &Target, _: &Path) {}

    pub fn notify_font_change() {}
}

#[cfg(test)]
mod tests {
    use super::strip_suffix;

    #[test]
    fn suffixes() {
        assert_eq!(strip_suffix("Inter Bold (TrueType)"), "Inter Bold");
        assert_eq!(strip_suffix("Cambria & Cambria Math (TrueType)"), "Cambria & Cambria Math");
        assert_eq!(strip_suffix("Plain"), "Plain");
    }
}
