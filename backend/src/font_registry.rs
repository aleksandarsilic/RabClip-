//! Font discovery, coverage probing and TrueType parsing.
//!
//! Object-storage publishing/fetching is a media-storage slice ported later;
//! everything here works on local files: path resolution, `fc-query` language
//! coverage, internal family names, cmap codepoints and advance metrics.

use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub const SUPPORTED_FONT_EXTENSIONS: [&str; 2] = [".ttf", ".otf"];
const TTF_NAME_ID_FONT_FAMILY: u16 = 1;
const TTF_NAME_ID_FULL_NAME: u16 = 4;
/// Characters that end an ASS override tag (`\fn<name>`), so a family name
/// containing one would silently fall back to another font.
const ASS_UNSAFE_NAME_CHARS: [char; 5] = ['(', ')', '{', '}', '\\'];

static SAFE_USER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9_-]").unwrap());
static SAFE_STEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9_-]").unwrap());
static NORMALIZE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]").unwrap());

#[derive(Debug, thiserror::Error)]
pub enum FontError {
    #[error("Invalid font file name")]
    InvalidFontFileName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AvailableFont {
    pub name: String,
    pub display_name: String,
    pub filename: String,
    pub format: String,
    pub file_path: String,
    pub scope: String,
    pub supported_languages: Option<Vec<String>>,
}

/// Bundled fonts live next to the crate (`backend/fonts`).
pub fn fonts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fonts")
}

pub fn user_fonts_dir() -> PathBuf {
    fonts_dir().join("users")
}

pub(crate) fn display_name(font_stem: &str) -> String {
    let replaced = font_stem.replace(['-', '_'], " ");
    replaced
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    let mut word: String = first.to_uppercase().collect();
                    word.extend(chars.flat_map(char::to_lowercase));
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn sanitize_user_id_for_path(user_id: &str) -> String {
    let safe_value = SAFE_USER.replace_all(user_id, "-");
    let safe_value = safe_value.trim_matches('-');
    if safe_value.is_empty() {
        "user".to_string()
    } else {
        safe_value.to_string()
    }
}

pub fn get_user_fonts_dir(user_id: &str) -> PathBuf {
    user_fonts_dir().join(sanitize_user_id_for_path(user_id))
}

fn has_supported_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_lowercase())
        .is_some_and(|extension| {
            SUPPORTED_FONT_EXTENSIONS.contains(&format!(".{extension}").as_str())
        })
}

fn find_user_font_path_in(user_fonts_dir: &Path, font_name: &str) -> Option<PathBuf> {
    let requested = font_name.trim();
    if requested.is_empty() {
        return None;
    }
    let requested_path = Path::new(requested);
    if requested_path.file_name().and_then(|name| name.to_str()) != Some(requested) {
        return None;
    }

    let exact_file = user_fonts_dir.join(requested);
    if exact_file.is_file() && has_supported_extension(&exact_file) {
        return Some(exact_file);
    }

    if requested_path.extension().is_some() {
        return None;
    }
    for extension in SUPPORTED_FONT_EXTENSIONS {
        let candidate = user_fonts_dir.join(format!("{requested}{extension}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Resolve an exact font name inside one user's upload directory only.
pub fn find_user_font_path(font_name: &str, user_id: &str) -> Option<PathBuf> {
    find_user_font_path_in(&get_user_fonts_dir(user_id), font_name)
}

fn collect_fonts_from_dir(font_dir: &Path, scope: &str) -> Vec<AvailableFont> {
    if !font_dir.exists() {
        return Vec::new();
    }
    let mut fonts = Vec::new();
    for extension in SUPPORTED_FONT_EXTENSIONS {
        let mut paths: Vec<PathBuf> = fs::read_dir(font_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|value| value.to_str())
                        .is_some_and(|value| format!(".{value}") == extension)
            })
            .collect();
        paths.sort();
        for font_path in paths {
            let Some(stem) = font_path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            fonts.push(AvailableFont {
                name: stem.to_string(),
                display_name: display_name(stem),
                filename: font_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_string(),
                format: extension.trim_start_matches('.').to_string(),
                file_path: font_path.to_string_lossy().to_string(),
                scope: scope.to_string(),
                supported_languages: get_font_languages(&font_path),
            });
        }
    }
    fonts
}

pub fn get_available_fonts(user_id: Option<&str>) -> Vec<AvailableFont> {
    let mut fonts = collect_fonts_from_dir(&fonts_dir(), "system");
    if let Some(user_id) = user_id.filter(|value| !value.is_empty()) {
        fonts.extend(collect_fonts_from_dir(&get_user_fonts_dir(user_id), "user"));
    }
    fonts.sort_by(|left, right| left.display_name.cmp(&right.display_name));
    fonts
}

fn normalize_font_name(value: &str) -> String {
    NORMALIZE_NAME
        .replace_all(&value.to_lowercase(), "")
        .to_string()
}

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

pub fn find_font_path(
    font_name: &str,
    user_id: Option<&str>,
    allow_all_user_fonts: bool,
) -> Option<PathBuf> {
    let requested = font_name.trim();
    if requested.is_empty() {
        return None;
    }

    let mut search_dirs = vec![fonts_dir()];
    if let Some(user_id) = user_id.filter(|value| !value.is_empty()) {
        search_dirs.insert(0, get_user_fonts_dir(user_id));
    }

    for search_dir in &search_dirs {
        let exact_file = search_dir.join(requested);
        if exact_file.exists() && has_supported_extension(&exact_file) {
            return Some(exact_file);
        }
        for extension in SUPPORTED_FONT_EXTENSIONS {
            let candidate = search_dir.join(format!("{requested}{extension}"));
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }

    let normalized_requested = normalize_font_name(requested);
    for font in get_available_fonts(user_id) {
        if normalized_requested == normalize_font_name(&font.name) {
            return Some(PathBuf::from(font.file_path));
        }
    }

    if allow_all_user_fonts {
        let prefix = format!("{requested}.");
        let mut files = Vec::new();
        walk_files(&user_fonts_dir(), &mut files);
        for font_path in files {
            let matches_name = font_path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix));
            if matches_name && has_supported_extension(&font_path) {
                return Some(font_path);
            }
        }
    }

    None
}

/// Fontconfig compares a file's glyph coverage with language orthographies.
///
/// `None` means unavailable/invalid; an empty list means no covered
/// orthographies. The intersection over faces keeps variable fonts honest.
pub fn get_font_languages(font_path: &Path) -> Option<Vec<String>> {
    fs::metadata(font_path).ok()?;
    let resolved = fs::canonicalize(font_path).unwrap_or_else(|_| font_path.to_path_buf());
    let mut command = Command::new("fc-query");
    command
        .arg("--format=%{lang}\\n")
        .arg(&resolved)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let stdout = run_with_timeout(&mut command, Duration::from_secs(5))?;

    let faces: Vec<HashSet<String>> = stdout
        .lines()
        .map(|line| {
            line.trim()
                .split('|')
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect()
        })
        .collect();
    if faces.is_empty() {
        return None;
    }
    let mut intersection = faces[0].clone();
    for face in &faces[1..] {
        intersection.retain(|language| face.contains(language));
    }
    let mut languages: Vec<String> = intersection.into_iter().collect();
    languages.sort();
    Some(languages)
}

fn run_with_timeout(command: &mut Command, timeout: Duration) -> Option<String> {
    use std::io::Read;

    let mut child = command.spawn().ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut stdout = String::new();
                child.stdout.take()?.read_to_string(&mut stdout).ok()?;
                return Some(stdout);
            }
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_be_bytes(bytes))
}

fn read_i16(data: &[u8], offset: usize) -> Option<i16> {
    let bytes: [u8; 2] = data.get(offset..offset + 2)?.try_into().ok()?;
    Some(i16::from_be_bytes(bytes))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn table_offsets(data: &[u8]) -> Option<HashMap<[u8; 4], usize>> {
    let num_tables = read_u16(data, 4)? as usize;
    let mut offsets = HashMap::new();
    for index in 0..num_tables {
        let record = 12 + index * 16;
        let tag: [u8; 4] = data.get(record..record + 4)?.try_into().ok()?;
        let offset = read_u32(data, record + 8)? as usize;
        offsets.insert(tag, offset);
    }
    Some(offsets)
}

fn decode_utf16_be(raw: &[u8]) -> Option<String> {
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let (pairs, _) = raw.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    String::from_utf16(&units).ok()
}

fn trim_name(value: String) -> String {
    value.trim_matches('\0').trim().to_string()
}

fn decode_ttf_name(raw: &[u8], platform_id: u16) -> String {
    if matches!(platform_id, 0 | 3) {
        if let Some(decoded) = decode_utf16_be(raw) {
            let decoded = trim_name(decoded);
            if !decoded.is_empty() {
                return decoded;
            }
        }
        return String::new();
    }
    // Mac Roman covers ASCII identically; fall back to Latin-1 for high bytes.
    let decoded = match std::str::from_utf8(raw) {
        Ok(text) => text.to_string(),
        Err(_) => raw.iter().map(|byte| *byte as char).collect(),
    };
    trim_name(decoded)
}

fn dedup_preserving_order(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter(|value| seen.insert(value.clone()))
        .collect()
}

fn shortest(values: &[String]) -> Option<String> {
    values
        .iter()
        .min_by_key(|value| value.chars().count())
        .cloned()
}

/// Read a font's internal family name for renderers that match by metadata.
pub fn get_font_family_name(font_path: &Path) -> Option<String> {
    let data = fs::read(font_path).ok()?;
    if data.len() < 12 {
        return None;
    }
    let num_tables = read_u16(&data, 4)? as usize;

    let mut name_table_offset = None;
    let mut name_table_length = None;
    for index in 0..num_tables {
        let record = 12 + index * 16;
        if record + 16 > data.len() {
            return None;
        }
        let tag = &data[record..record + 4];
        if tag == b"name" {
            name_table_offset = Some(read_u32(&data, record + 8)? as usize);
            name_table_length = Some(read_u32(&data, record + 12)? as usize);
            break;
        }
    }
    let name_offset = name_table_offset?;
    let name_length = name_table_length?;
    if name_offset + name_length.min(6) > data.len() {
        return None;
    }

    let record_count = read_u16(&data, name_offset + 2)? as usize;
    let string_offset = read_u16(&data, name_offset + 4)? as usize;
    let storage_start = name_offset + string_offset;

    let mut family_names: Vec<String> = Vec::new();
    let mut full_names: Vec<String> = Vec::new();
    for index in 0..record_count {
        let record = name_offset + 6 + index * 12;
        if record + 12 > data.len() {
            break;
        }
        let platform_id = read_u16(&data, record)?;
        let _encoding_id = read_u16(&data, record + 2)?;
        let language_id = read_u16(&data, record + 4)?;
        let name_id = read_u16(&data, record + 6)?;
        let value_length = read_u16(&data, record + 8)? as usize;
        let value_offset = read_u16(&data, record + 10)? as usize;
        if name_id != TTF_NAME_ID_FONT_FAMILY && name_id != TTF_NAME_ID_FULL_NAME {
            continue;
        }
        let value_start = storage_start + value_offset;
        let value_end = value_start + value_length;
        if value_start < storage_start || value_end > data.len() {
            continue;
        }
        let decoded = decode_ttf_name(&data[value_start..value_end], platform_id);
        if decoded.is_empty() {
            continue;
        }
        let target = if name_id == TTF_NAME_ID_FONT_FAMILY {
            &mut family_names
        } else {
            &mut full_names
        };
        if matches!(language_id, 0x0409 | 0x0000) {
            target.insert(0, decoded);
        } else {
            target.push(decoded);
        }
    }

    let family_names = dedup_preserving_order(family_names);
    let full_names: Vec<String> = full_names
        .into_iter()
        .filter(|name| !name.is_empty())
        .collect();

    for names in [&family_names, &full_names] {
        let safe: Vec<String> = names
            .iter()
            .filter(|name| !name.chars().any(|ch| ASS_UNSAFE_NAME_CHARS.contains(&ch)))
            .cloned()
            .collect();
        if let Some(name) = shortest(&safe) {
            return Some(name);
        }
    }
    if let Some(name) = shortest(&family_names) {
        return Some(name);
    }
    full_names.first().cloned()
}

fn parse_cmap(data: &[u8]) -> Option<HashMap<u32, u32>> {
    let cmap_offset = *table_offsets(data)?.get(b"cmap")?;

    let subtable_count = read_u16(data, cmap_offset + 2)? as usize;
    let mut subtables: HashMap<u16, usize> = HashMap::new();
    for index in 0..subtable_count {
        let record = cmap_offset + 4 + index * 8;
        let platform_id = read_u16(data, record)?;
        let encoding_id = read_u16(data, record + 2)?;
        let offset = read_u32(data, record + 4)? as usize;
        if platform_id == 0 || (platform_id == 3 && matches!(encoding_id, 1 | 10)) {
            let start = cmap_offset + offset;
            let format = read_u16(data, start)?;
            subtables.entry(format).or_insert(start);
        }
    }

    let mut glyphs: HashMap<u32, u32> = HashMap::new();
    if let Some(start) = subtables.get(&12) {
        let start = *start;
        let group_count = read_u32(data, start + 12)? as usize;
        for group in 0..group_count {
            let offset = start + 16 + group * 12;
            let first = read_u32(data, offset)?;
            let last = read_u32(data, offset + 4)?;
            let first_glyph = read_u32(data, offset + 8)?;
            if first_glyph != 0 {
                for code in first..=last {
                    glyphs.insert(code, first_glyph + code - first);
                }
            }
        }
        return Some(glyphs);
    }

    let start = *subtables.get(&4)?;
    let seg_count = read_u16(data, start + 6)? as usize / 2;
    let ends_at = start + 14;
    let starts_at = ends_at + seg_count * 2 + 2;
    let deltas_at = starts_at + seg_count * 2;
    let range_offsets_at = deltas_at + seg_count * 2;
    for segment in 0..seg_count {
        let end_code = read_u16(data, ends_at + segment * 2)?;
        let start_code = read_u16(data, starts_at + segment * 2)?;
        let delta = read_i16(data, deltas_at + segment * 2)? as i32;
        let range_offset = read_u16(data, range_offsets_at + segment * 2)? as usize;
        for code in start_code..=end_code.min(0xFFFE) {
            let glyph = if range_offset == 0 {
                ((code as i32 + delta) & 0xFFFF) as u32
            } else {
                let glyph_at = range_offsets_at
                    + segment * 2
                    + range_offset
                    + (code - start_code) as usize * 2;
                let raw = read_u16(data, glyph_at)? as u32;
                if raw != 0 {
                    ((raw as i32 + delta) & 0xFFFF) as u32
                } else {
                    0
                }
            };
            if glyph != 0 {
                glyphs.insert(code as u32, glyph);
            }
        }
    }
    Some(glyphs)
}

/// Unicode codepoints the font actually has glyphs for (`None` if unreadable).
pub fn get_font_codepoints(font_path: &Path) -> Option<HashSet<u32>> {
    let data = fs::read(font_path).ok()?;
    parse_cmap(&data).map(|glyphs| glyphs.into_keys().collect())
}

/// Horizontal advances of a font, scaled the way libass sizes ASS fonts.
#[derive(Debug, Clone, PartialEq)]
pub struct FontAdvanceMetrics {
    pub em_per_size: f64,
    pub advances: HashMap<u32, f64>,
    pub fallback: f64,
}

impl FontAdvanceMetrics {
    pub fn text_width(&self, text: &str, size: f64) -> f64 {
        let em: f64 = text
            .chars()
            .map(|ch| {
                self.advances
                    .get(&(ch as u32))
                    .copied()
                    .unwrap_or(self.fallback)
            })
            .sum();
        em * self.em_per_size * size
    }
}

fn parse_advance_metrics(data: &[u8]) -> Option<FontAdvanceMetrics> {
    let tables = table_offsets(data)?;
    let head = *tables.get(b"head")?;
    let hhea = *tables.get(b"hhea")?;
    let hmtx = *tables.get(b"hmtx")?;

    let units_per_em = read_u16(data, head + 18)? as f64;
    let ascender = read_i16(data, hhea + 4)? as i32;
    let descender = read_i16(data, hhea + 6)? as i32;
    let metric_count = read_u16(data, hhea + 34)? as usize;
    if units_per_em == 0.0 || metric_count == 0 {
        return None;
    }
    let mut height = ascender - descender;
    if let Some(os2) = tables.get(b"OS/2") {
        let os2 = *os2;
        let win_ascent = read_u16(data, os2 + 74)? as i32;
        let win_descent = read_u16(data, os2 + 76)? as i32;
        if win_ascent + win_descent != 0 {
            height = win_ascent + win_descent;
        }
    }
    if height <= 0 {
        height = units_per_em as i32;
    }

    let mut glyph_advances = Vec::with_capacity(metric_count);
    for index in 0..metric_count {
        glyph_advances.push(read_u16(data, hmtx + index * 4)? as f64);
    }
    let glyphs = parse_cmap(data).unwrap_or_default();
    let advances: HashMap<u32, f64> = glyphs
        .into_iter()
        .map(|(code, glyph)| {
            let glyph_index = (glyph as usize).min(metric_count - 1);
            (code, glyph_advances[glyph_index] / units_per_em)
        })
        .collect();

    let letters: Vec<f64> = ('a'..='z')
        .filter_map(|ch| advances.get(&(ch as u32)).copied())
        .collect();
    let fallback = if letters.is_empty() {
        0.6
    } else {
        letters.iter().sum::<f64>() / letters.len() as f64
    };

    Some(FontAdvanceMetrics {
        em_per_size: units_per_em / height as f64,
        advances,
        fallback,
    })
}

/// Advance widths for measuring rendered text (`None` if unreadable).
pub fn get_font_advance_metrics(font_path: &Path) -> Option<FontAdvanceMetrics> {
    let data = fs::read(font_path).ok()?;
    parse_advance_metrics(&data)
}

pub fn sanitize_font_stem(file_name: &str) -> Result<String, FontError> {
    let raw_stem = Path::new(file_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let safe_stem = SAFE_STEM.replace_all(raw_stem, "-");
    let safe_stem = safe_stem.trim_matches('-');
    if safe_stem.is_empty() {
        return Err(FontError::InvalidFontFileName);
    }
    Ok(safe_stem.to_string())
}

pub fn build_user_font_stem(user_id: &str, original_stem: &str) -> Result<String, FontError> {
    let safe_stem = sanitize_font_stem(original_stem)?;
    let safe_user = sanitize_user_id_for_path(user_id);
    Ok(format!("usr-{safe_user}-{safe_stem}").to_lowercase())
}

pub fn is_font_accessible(font_name: &str, user_id: &str) -> bool {
    find_font_path(font_name, Some(user_id), false).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled(name: &str) -> PathBuf {
        fonts_dir().join(name)
    }

    #[test]
    fn display_name_title_cases_and_strips_separators() {
        assert_eq!(display_name("TikTokSans-Bold"), "Tiktoksans Bold");
        assert_eq!(display_name("my_font"), "My Font");
        assert_eq!(display_name("THEBOLDFONT"), "Theboldfont");
    }

    #[test]
    fn user_ids_are_sanitized_for_paths() {
        assert_eq!(sanitize_user_id_for_path("owner"), "owner");
        assert_eq!(sanitize_user_id_for_path("../a/b"), "a-b");
        assert_eq!(sanitize_user_id_for_path("!!!"), "user");
    }

    #[test]
    fn font_stems_are_sanitized_and_combined() {
        assert_eq!(sanitize_font_stem("My Font!.ttf").unwrap(), "My-Font");
        assert_eq!(sanitize_font_stem("a/b.ttf").unwrap(), "b");
        assert!(sanitize_font_stem("!!!.ttf").is_err());
        assert_eq!(
            build_user_font_stem("Owner/1", "Brand Font.ttf").unwrap(),
            "usr-owner-1-brand-font"
        );
    }

    #[test]
    fn bundled_fonts_resolve_by_exact_and_normalized_name() {
        let exact = find_font_path("TikTokSans-Bold.ttf", None, false).unwrap();
        assert!(exact.ends_with("TikTokSans-Bold.ttf"));
        let case_insensitive = find_font_path("tiktoksansbold", None, false).unwrap();
        assert!(case_insensitive.ends_with("TikTokSans-Bold.ttf"));
        assert!(find_font_path("does-not-exist", None, false).is_none());
        assert!(find_font_path("  ", None, false).is_none());
    }

    #[test]
    fn available_fonts_lists_bundled_files_sorted() {
        let fonts = get_available_fonts(None);
        assert!(fonts.iter().any(|font| font.name == "THEBOLDFONT"));
        assert!(fonts
            .iter()
            .all(|font| font.scope == "system" && matches!(font.format.as_str(), "ttf" | "otf")));
        let mut sorted = fonts.clone();
        sorted.sort_by(|left, right| left.display_name.cmp(&right.display_name));
        assert_eq!(fonts, sorted);
    }

    #[test]
    fn collect_fonts_from_a_directory_keeps_supported_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("One Font.ttf"), b"").unwrap();
        fs::write(dir.path().join("Two.otf"), b"").unwrap();
        fs::write(dir.path().join("notes.txt"), b"").unwrap();
        let fonts = collect_fonts_from_dir(dir.path(), "user");
        let names: Vec<&str> = fonts.iter().map(|font| font.name.as_str()).collect();
        assert_eq!(names, vec!["One Font", "Two"]);
        assert_eq!(fonts[0].display_name, "One Font");
        assert_eq!(fonts[0].format, "ttf");
        assert_eq!(fonts[0].scope, "user");
        assert_eq!(fonts[1].format, "otf");
    }

    #[test]
    fn find_user_font_path_rejects_paths_and_requires_the_owners_dir() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Brand.ttf"), b"").unwrap();
        assert_eq!(
            find_user_font_path_in(dir.path(), "Brand"),
            Some(dir.path().join("Brand.ttf"))
        );
        assert_eq!(
            find_user_font_path_in(dir.path(), "Brand.ttf"),
            Some(dir.path().join("Brand.ttf"))
        );
        assert!(find_user_font_path_in(dir.path(), "../Brand").is_none());
        assert!(find_user_font_path_in(dir.path(), "Missing").is_none());
    }

    #[test]
    fn font_family_name_reads_the_name_table() {
        let family = get_font_family_name(&bundled("THEBOLDFONT.ttf")).unwrap();
        assert!(!family.is_empty());
        assert!(!family.chars().any(|ch| ASS_UNSAFE_NAME_CHARS.contains(&ch)));
    }

    #[test]
    fn codepoints_come_from_the_cmap() {
        let bold = get_font_codepoints(&bundled("THEBOLDFONT.ttf")).unwrap();
        assert!(bold.contains(&u32::from('A')));
        assert!(bold.contains(&u32::from('a')));
        assert!(!bold.contains(&u32::from('ú')));
        assert!(!bold.contains(&u32::from('Ñ')));

        let fallback = get_font_codepoints(&bundled("TikTokSans-Bold.ttf")).unwrap();
        for ch in "áéíóúÁÉÍÓÚñÑüÜ".chars() {
            assert!(fallback.contains(&u32::from(ch)), "missing {ch}");
        }
    }

    #[test]
    fn advance_metrics_measure_text() {
        let metrics = get_font_advance_metrics(&bundled("THEBOLDFONT.ttf")).unwrap();
        assert!(metrics.em_per_size > 0.0);
        assert!(metrics.fallback > 0.0);
        let width = metrics.text_width("5,000 milliamp-hour battery", 62.0);
        assert!(width > 0.0);
        // Monotonic in text length for ordinary words.
        assert!(metrics.text_width("aaa", 62.0) > metrics.text_width("aa", 62.0));
    }

    #[test]
    fn unreadable_fonts_return_none() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.ttf");
        fs::write(&bad, b"not a font").unwrap();
        assert!(get_font_family_name(&bad).is_none());
        assert!(get_font_codepoints(&bad).is_none());
        assert!(get_font_advance_metrics(&bad).is_none());
        assert!(get_font_languages(&bad).is_none());
    }
}
