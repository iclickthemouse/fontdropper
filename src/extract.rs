//! Pulling fonts out of archives: zip, 7z, rar and tar(.gz), including archives
//! nested inside archives (font bundles often ship "OTF.zip" and "TTF.zip" inside one zip).
//!
//! Only font files and nested archives are written to disk; licences, specimens
//! and everything else stay inside the archive.

use crate::fontmeta::{is_font_ext, is_legacy_font_ext};
use crate::util::{ext_lower, file_name, has_junk_component, safe_relative};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// Refuse archives that would unpack to more than this (zip bombs).
const MAX_TOTAL_BYTES: u64 = 4 << 30;
/// No single font is anywhere near this large.
const MAX_ENTRY_BYTES: u64 = 512 << 20;
/// Archives inside archives inside archives is as deep as real font bundles go.
const MAX_NESTING: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    SevenZip,
    Rar,
    Tar,
    TarGz,
}

impl ArchiveKind {
    pub fn label(self) -> &'static str {
        match self {
            ArchiveKind::Zip => "ZIP",
            ArchiveKind::SevenZip => "7Z",
            ArchiveKind::Rar => "RAR",
            ArchiveKind::Tar => "TAR",
            ArchiveKind::TarGz => "TAR.GZ",
        }
    }
}

pub fn archive_kind(path: &Path) -> Option<ArchiveKind> {
    let name = file_name(path).to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return Some(ArchiveKind::TarGz);
    }
    match ext_lower(path).as_str() {
        "zip" => Some(ArchiveKind::Zip),
        "7z" => Some(ArchiveKind::SevenZip),
        "rar" => Some(ArchiveKind::Rar),
        "tar" => Some(ArchiveKind::Tar),
        _ => None,
    }
}

/// "Inter.tar.gz" -> "Inter", "Inter.zip" -> "Inter".
pub fn archive_stem(path: &Path) -> String {
    let name = file_name(path);
    let lower = name.to_ascii_lowercase();
    for suffix in [".tar.gz", ".tgz"] {
        if lower.ends_with(suffix) {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(name)
}

fn wanted(rel: &Path) -> bool {
    if has_junk_component(rel) {
        return false;
    }
    let ext = ext_lower(rel);
    is_font_ext(&ext) || is_legacy_font_ext(&ext) || archive_kind(rel).is_some()
}

struct Budget {
    total: u64,
}

impl Budget {
    fn write(&mut self, out: &Path, rel: &Path, reader: &mut dyn Read) -> Result<(), String> {
        let dest = out.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("couldn't create temp folder: {e}"))?;
        }
        let mut file = File::create(&dest).map_err(|e| format!("couldn't write temp file: {e}"))?;
        let written = io::copy(&mut reader.take(MAX_ENTRY_BYTES + 1), &mut file)
            .map_err(|e| format!("couldn't read {}: {e}", rel.display()))?;
        if written > MAX_ENTRY_BYTES {
            return Err(format!("{} is implausibly large for a font", rel.display()));
        }
        self.total += written;
        if self.total > MAX_TOTAL_BYTES {
            return Err("archive unpacks to more than 4 GB; refusing to extract it".to_string());
        }
        Ok(())
    }

    fn write_bytes(&mut self, out: &Path, rel: &Path, bytes: &[u8]) -> Result<(), String> {
        self.write(out, rel, &mut &bytes[..])
    }
}

/// Extracts the fonts in `archive` (and in archives nested inside it) into `out`.
/// Nested archives are replaced by a "<name>.contents" folder so the relative paths
/// still read naturally ("Bundle.zip/OTF.zip.contents/Inter-Bold.otf").
pub fn extract_fonts(archive: &Path, out: &Path) -> Result<(), String> {
    let mut budget = Budget { total: 0 };
    extract_recursive(archive, out, 0, &mut budget)
}

fn extract_recursive(archive: &Path, out: &Path, depth: usize, budget: &mut Budget) -> Result<(), String> {
    let kind = archive_kind(archive).ok_or_else(|| "not an archive".to_string())?;
    fs::create_dir_all(out).map_err(|e| format!("couldn't create temp folder: {e}"))?;
    match kind {
        ArchiveKind::Zip => extract_zip(archive, out, budget)?,
        ArchiveKind::SevenZip => extract_7z(archive, out, budget)?,
        ArchiveKind::Rar => extract_rar(archive, out, budget)?,
        ArchiveKind::Tar | ArchiveKind::TarGz => extract_tar(archive, out, kind, budget)?,
    }
    if depth >= MAX_NESTING {
        return Ok(());
    }
    for nested in list_files(out)? {
        if archive_kind(&nested).is_none() {
            continue;
        }
        let mut contents = nested.clone().into_os_string();
        contents.push(".contents");
        let contents = PathBuf::from(contents);
        let result = extract_recursive(&nested, &contents, depth + 1, budget);
        let _ = fs::remove_file(&nested);
        result.map_err(|e| format!("{}: {e}", file_name(&nested)))?;
    }
    Ok(())
}

fn list_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries = fs::read_dir(&d).map_err(|e| format!("couldn't read temp folder: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push(path),
                Ok(t) if t.is_file() => files.push(path),
                _ => {}
            }
        }
    }
    files.sort();
    Ok(files)
}

fn extract_zip(archive: &Path, out: &Path, budget: &mut Budget) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("couldn't open: {e}"))?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|e| format!("not a valid zip ({e})"))?;
    for i in 0..zip.len() {
        let mut entry = match zip.by_index(i) {
            Ok(entry) => entry,
            Err(zip::result::ZipError::UnsupportedArchive(msg)) if msg.contains("assword") => {
                return Err("the zip is password-protected".to_string())
            }
            Err(e) => return Err(format!("damaged zip entry ({e})")),
        };
        if entry.is_dir() {
            continue;
        }
        let Some(rel) = entry.enclosed_name().and_then(|p| safe_relative(&p)) else {
            continue;
        };
        if !wanted(&rel) {
            continue;
        }
        budget.write(out, &rel, &mut entry)?;
    }
    Ok(())
}

fn extract_7z(archive: &Path, out: &Path, budget: &mut Budget) -> Result<(), String> {
    use sevenz_rust2::{ArchiveReader, EntryDecision, Password};
    let mut reader = ArchiveReader::open(archive, Password::empty()).map_err(|e| {
        let msg = e.to_string();
        if msg.to_lowercase().contains("password") {
            "the 7z is password-protected".to_string()
        } else {
            format!("not a readable 7z ({msg})")
        }
    })?;
    let mut failure: Option<String> = None;
    let result = reader.for_each_entries_with_decision(|entry, data| {
        if entry.is_directory() || !entry.has_stream() {
            return Ok(EntryDecision::Continue);
        }
        let name = entry.name().replace('\\', "/");
        let Some(rel) = safe_relative(Path::new(&name)) else {
            return Ok(EntryDecision::Continue);
        };
        if !wanted(&rel) {
            return Ok(EntryDecision::Continue);
        }
        match budget.write(out, &rel, data) {
            Ok(()) => Ok(EntryDecision::Continue),
            Err(e) => {
                failure = Some(e);
                Ok(EntryDecision::Stop)
            }
        }
    });
    if let Some(e) = failure {
        return Err(e);
    }
    result.map_err(|e| {
        let msg = e.to_string();
        if msg.to_lowercase().contains("password") {
            "the 7z is password-protected".to_string()
        } else {
            format!("couldn't extract 7z ({msg})")
        }
    })
}

fn extract_rar(archive: &Path, out: &Path, budget: &mut Budget) -> Result<(), String> {
    let mut cursor = unrar::Archive::new(archive)
        .open_for_processing()
        .map_err(|e| format!("not a readable rar ({e})"))?;
    loop {
        let header = match cursor.read_header() {
            Ok(Some(header)) => header,
            Ok(None) => break,
            Err(e) => return Err(rar_error(e)),
        };
        let entry = header.entry();
        let rel = if entry.is_file() {
            safe_relative(&entry.filename).filter(|rel| wanted(rel))
        } else {
            None
        };
        cursor = match rel {
            Some(rel) => {
                let (bytes, next) = header.read().map_err(rar_error)?;
                budget.write_bytes(out, &rel, &bytes)?;
                next
            }
            None => header.skip().map_err(rar_error)?,
        };
    }
    Ok(())
}

fn rar_error(e: unrar::error::UnrarError) -> String {
    let msg = e.to_string();
    if msg.to_lowercase().contains("password") {
        "the rar is password-protected".to_string()
    } else {
        format!("couldn't extract rar ({msg})")
    }
}

fn open_tar(archive: &Path, kind: ArchiveKind) -> Result<tar::Archive<Box<dyn Read>>, String> {
    let file = File::open(archive).map_err(|e| format!("couldn't open: {e}"))?;
    let reader: Box<dyn Read> = if kind == ArchiveKind::TarGz {
        Box::new(flate2::read::GzDecoder::new(BufReader::new(file)))
    } else {
        Box::new(BufReader::new(file))
    };
    Ok(tar::Archive::new(reader))
}

fn extract_tar(archive: &Path, out: &Path, kind: ArchiveKind, budget: &mut Budget) -> Result<(), String> {
    let mut tar = open_tar(archive, kind)?;
    let entries = tar.entries().map_err(|e| format!("not a valid tar ({e})"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("damaged tar ({e})"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let Some(rel) = entry.path().ok().and_then(|p| safe_relative(&p)) else {
            continue;
        };
        if !wanted(&rel) {
            continue;
        }
        budget.write(out, &rel, &mut entry)?;
    }
    Ok(())
}

/// One file inside an archive, for recognising a folder that is just an unzipped copy of it.
#[derive(Clone, Debug)]
pub struct ListedEntry {
    pub name: String,
    pub size: u64,
    pub crc32: Option<u32>,
}

/// Lists every file in an archive (not just fonts) without extracting anything.
pub fn list_entries(archive: &Path) -> Result<Vec<ListedEntry>, String> {
    let kind = archive_kind(archive).ok_or_else(|| "not an archive".to_string())?;
    let mut entries = Vec::new();
    let base = |p: &Path| file_name(p).to_lowercase();
    match kind {
        ArchiveKind::Zip => {
            let file = File::open(archive).map_err(|e| e.to_string())?;
            let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|e| e.to_string())?;
            for i in 0..zip.len() {
                let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
                if entry.is_dir() {
                    continue;
                }
                let Some(path) = entry.enclosed_name() else { continue };
                entries.push(ListedEntry { name: base(&path), size: entry.size(), crc32: Some(entry.crc32()) });
            }
        }
        ArchiveKind::SevenZip => {
            let reader = sevenz_rust2::ArchiveReader::open(archive, sevenz_rust2::Password::empty())
                .map_err(|e| e.to_string())?;
            for entry in &reader.archive().files {
                if entry.is_directory() {
                    continue;
                }
                let name = entry.name().replace('\\', "/");
                entries.push(ListedEntry {
                    name: base(Path::new(&name)),
                    size: entry.size(),
                    crc32: entry.has_crc.then_some(entry.crc as u32),
                });
            }
        }
        ArchiveKind::Rar => {
            let listing = unrar::Archive::new(archive).open_for_listing().map_err(|e| e.to_string())?;
            for header in listing {
                let header = header.map_err(|e| e.to_string())?;
                if !header.is_file() {
                    continue;
                }
                entries.push(ListedEntry {
                    name: base(&header.filename),
                    size: header.unpacked_size,
                    crc32: Some(header.file_crc),
                });
            }
        }
        ArchiveKind::Tar | ArchiveKind::TarGz => {
            let mut tar = open_tar(archive, kind)?;
            for entry in tar.entries().map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let Ok(path) = entry.path() else { continue };
                entries.push(ListedEntry { name: base(&path), size: entry.size(), crc32: None });
            }
        }
    }
    Ok(entries)
}

/// True when the archive lists at least one font, so scans can skip unrelated archives.
pub fn archive_has_fonts(archive: &Path) -> bool {
    list_entries(archive)
        .map(|entries| {
            entries.iter().any(|e| {
                let ext = ext_lower(Path::new(&e.name));
                is_font_ext(&ext) || archive_kind(Path::new(&e.name)).is_some()
            })
        })
        .unwrap_or(false)
}

pub fn crc32_file(path: &Path) -> io::Result<u32> {
    let mut file = File::open(path)?;
    let mut hasher = crc32fast::Hasher::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize())
}

/// Builds a zip from in-memory files; used by tests to make fixtures.
#[doc(hidden)]
pub fn write_zip(dest: &Path, files: &[(&str, &[u8])]) -> io::Result<()> {
    let file = File::create(dest)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for (name, bytes) in files {
        zip.start_file(*name, options).map_err(io::Error::other)?;
        zip.write_all(bytes)?;
    }
    zip.finish().map_err(io::Error::other)?;
    Ok(())
}
