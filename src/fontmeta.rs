//! Reading font files: format sniffing and the names Windows registers them under.

use crate::util::sanitize_file_name;
use std::path::Path;
use std::sync::Arc;
use ttf_parser::{name_id, Face, PlatformId, Tag};

/// Desktop font formats Windows can install, plus web formats we recognise and skip.
pub const FONT_EXTS: &[&str] = &["ttf", "otf", "ttc", "otc", "woff", "woff2"];

/// Font formats that exist but that current Windows can't install (Type 1, bitmap, web).
pub const LEGACY_FONT_EXTS: &[&str] = &["pfb", "pfm", "afm", "fon", "fnt", "eot", "dfont"];

pub fn is_font_ext(ext: &str) -> bool {
    FONT_EXTS.contains(&ext)
}

pub fn is_legacy_font_ext(ext: &str) -> bool {
    LEGACY_FONT_EXTS.contains(&ext)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontFormat {
    TrueType,
    OpenTypeCff,
    Collection,
    Woff,
    Woff2,
}

impl FontFormat {
    pub fn label(self) -> &'static str {
        match self {
            FontFormat::TrueType => "TTF",
            FontFormat::OpenTypeCff => "OTF",
            FontFormat::Collection => "TTC",
            FontFormat::Woff => "WOFF",
            FontFormat::Woff2 => "WOFF2",
        }
    }

    pub fn is_web(self) -> bool {
        matches!(self, FontFormat::Woff | FontFormat::Woff2)
    }
}

/// Identifies a font by its first four bytes rather than trusting the extension.
pub fn sniff(bytes: &[u8]) -> Option<FontFormat> {
    match bytes.get(..4)? {
        [0, 1, 0, 0] | b"true" => Some(FontFormat::TrueType),
        b"OTTO" => Some(FontFormat::OpenTypeCff),
        b"ttcf" => Some(FontFormat::Collection),
        b"wOFF" => Some(FontFormat::Woff),
        b"wOF2" => Some(FontFormat::Woff2),
        _ => None,
    }
}

#[derive(Clone, Debug, Default)]
pub struct FaceInfo {
    pub family: String,
    pub subfamily: String,
    pub full_name: String,
    pub postscript: String,
    pub revision: f64,
    pub is_variable: bool,
    pub is_cff: bool,
}

impl FaceInfo {
    /// The face's full name, as Windows shows it ("Inter Bold").
    pub fn display_name(&self) -> String {
        let base = if !self.full_name.is_empty() {
            self.full_name.clone()
        } else if !self.family.is_empty() {
            format!("{} {}", self.family, self.subfamily).trim().to_string()
        } else {
            self.postscript.clone()
        };
        // A variable font's default instance often shares the static Regular's full name;
        // keep them apart so installing one never replaces the other.
        if self.is_variable && !base.to_lowercase().contains("variable") {
            format!("{base} Variable")
        } else {
            base
        }
    }
}

#[derive(Clone, Debug)]
pub struct FontInfo {
    pub format: FontFormat,
    pub faces: Vec<FaceInfo>,
}

impl FontInfo {
    /// Name used for the registry value, without the "(TrueType)" suffix.
    /// Collections join their faces with " & ", as Windows does.
    pub fn registry_name(&self) -> String {
        let mut names: Vec<String> = Vec::new();
        for face in &self.faces {
            let name = face.display_name();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        names.join(" & ")
    }

    pub fn registry_suffix(&self) -> &'static str {
        if !self.faces.is_empty() && self.faces.iter().all(|f| f.is_cff) {
            "(OpenType)"
        } else {
            "(TrueType)"
        }
    }

    pub fn family(&self) -> String {
        self.faces.first().map(|f| f.family.clone()).unwrap_or_default()
    }

    pub fn revision(&self) -> f64 {
        self.faces.iter().map(|f| f.revision).fold(0.0, f64::max)
    }

    pub fn is_variable(&self) -> bool {
        self.faces.iter().any(|f| f.is_variable)
    }

    /// A tidy file name for the installed copy: "Inter-Bold.otf" rather than
    /// "Inter_Bold_v3.002 (1).otf". Variable fonts and collections keep their own name,
    /// because their PostScript name only describes one instance.
    pub fn install_file_name(&self, original: &Path) -> String {
        let ext = match self.format {
            FontFormat::TrueType => "ttf",
            FontFormat::OpenTypeCff => "otf",
            _ => {
                let e = crate::util::ext_lower(original);
                if e == "otc" {
                    "otc"
                } else {
                    "ttc"
                }
            }
        };
        let stem = match self.faces.as_slice() {
            [face] if !face.is_variable && !face.postscript.is_empty() => face.postscript.clone(),
            _ => original
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "font".to_string()),
        };
        sanitize_file_name(&format!("{stem}.{ext}"))
    }
}

/// Parses an installable (non-web) font. Errors describe why the file is unusable.
pub fn parse(bytes: &[u8]) -> Result<FontInfo, String> {
    let format = sniff(bytes).ok_or_else(|| "not a recognised font file".to_string())?;
    if format.is_web() {
        return Err("web font".to_string());
    }
    let count = if format == FontFormat::Collection {
        ttf_parser::fonts_in_collection(bytes).unwrap_or(0)
    } else {
        1
    };
    if count == 0 {
        return Err("empty font collection".to_string());
    }
    let mut faces = Vec::new();
    for index in 0..count {
        let face = Face::parse(bytes, index).map_err(|e| format!("damaged font ({e})"))?;
        faces.push(face_info(&face));
    }
    if faces.iter().all(|f| f.display_name().is_empty()) {
        return Err("font has no name".to_string());
    }
    Ok(FontInfo { format, faces })
}

fn face_info(face: &Face) -> FaceInfo {
    let raw = face.raw_face();
    let revision = raw
        .table(Tag::from_bytes(b"head"))
        .and_then(|head| head.get(4..8))
        .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64 / 65536.0)
        .unwrap_or(0.0);
    let is_cff = raw.table(Tag::from_bytes(b"CFF ")).is_some()
        || raw.table(Tag::from_bytes(b"CFF2")).is_some();
    FaceInfo {
        family: best_name(face, name_id::FAMILY).unwrap_or_default(),
        subfamily: best_name(face, name_id::SUBFAMILY).unwrap_or_default(),
        full_name: best_name(face, name_id::FULL_NAME).unwrap_or_default(),
        postscript: best_name(face, name_id::POST_SCRIPT_NAME).unwrap_or_default(),
        revision,
        is_variable: face.is_variable(),
        is_cff,
    }
}

/// Picks the English Windows-platform name when present, else the most portable one.
fn best_name(face: &Face, id: u16) -> Option<String> {
    let mut best: Option<(u8, String)> = None;
    for name in face.names() {
        if name.name_id != id {
            continue;
        }
        let Some(text) = name.to_string().or_else(|| mac_roman_name(&name)) else {
            continue;
        };
        let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
        if text.is_empty() {
            continue;
        }
        let score = match (name.platform_id, name.language_id) {
            (PlatformId::Windows, 0x0409) => 0,
            (PlatformId::Unicode, _) => 1,
            (PlatformId::Macintosh, 0) => 2,
            (PlatformId::Windows, _) => 3,
            _ => 4,
        };
        if best.as_ref().is_none_or(|(b, _)| score < *b) {
            best = Some((score, text));
        }
    }
    best.map(|(_, text)| text)
}

/// Mac Roman, the encoding of the Macintosh-platform names that many Apple and older Mac
/// fonts carry instead of Unicode ones (ttf-parser only decodes Unicode names).
fn mac_roman_name(name: &ttf_parser::name::Name) -> Option<String> {
    (name.platform_id == PlatformId::Macintosh && name.encoding_id == 0).then(|| decode_mac_roman(name.name))
}

fn decode_mac_roman(bytes: &[u8]) -> String {
    const HIGH: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü\u{2020}°¢£§\u{2022}¶ß®©\u{2122}´¨\u{2260}ÆØ\u{221E}±\u{2264}\u{2265}¥µ\u{2202}\u{2211}\u{220F}π\u{222B}ªºΩæø¿¡¬\u{221A}ƒ\u{2248}\u{2206}«»\u{2026}\u{A0}ÀÃÕŒœ\u{2013}\u{2014}\u{201C}\u{201D}\u{2018}\u{2019}÷\u{25CA}ÿŸ\u{2044}\u{20AC}\u{2039}\u{203A}\u{FB01}\u{FB02}\u{2021}·\u{201A}\u{201E}\u{2030}ÂÊÁËÈÍÎÏÌÓÔ\u{F8FF}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
    bytes
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { HIGH.chars().nth((b - 0x80) as usize).unwrap_or('?') })
        .collect()
}

/// The UI renders previews with skrifa and harfrust, which panic on fonts they can't read,
/// so check with the same parsers first.
pub fn preview_ok(bytes: &Arc<Vec<u8>>, index: u32) -> bool {
    if skrifa::FontRef::from_index(bytes.as_slice(), index).is_err() {
        return false;
    }
    let blob: Arc<dyn AsRef<[u8]> + Send + Sync> = bytes.clone();
    harfrust::Font::new(harfrust::font::Blob::from(blob), index).is_some()
}

#[cfg(test)]
mod tests {
    #[test]
    fn mac_roman() {
        assert_eq!(super::decode_mac_roman(b"Menlo"), "Menlo");
        assert_eq!(super::decode_mac_roman(b"Caf\x8e \xa5 \xd2x\xd3"), "Caf\u{e9} \u{2022} \u{201c}x\u{201d}");
    }
}
