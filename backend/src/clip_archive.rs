//! Download-all ZIP naming and entry selection.
//!
//! The streaming/zip-writer and Redis download slot are infrastructure slices
//! ported later; this module covers the pure logic: slugs, per-clip entry
//! names, series ordering, the attachment header and entry resolution.

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

pub const SLUG_MAX_CHARS: usize = 60;
pub const PART_TITLE_MAX_CHARS: usize = 80;

const BUSY_MESSAGE: &str =
    "A ZIP download of your clips is already in progress. Wait for it to finish, then try again.";

/// Characters Python's `quote(filename, safe='')` leaves alone.
const QUOTE_SAFE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'_')
    .remove(b'.')
    .remove(b'-')
    .remove(b'~');

static NON_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w]+").unwrap());
static MULTI_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-{2,}").unwrap());
static PART_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\S{0,12}?\s*(\d+)\s*\S{0,3}?\s*[:：–—\-·|]\s*").unwrap());
static UNSAFE_NAME_CHARS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[\x00-\x1f\x7f<>:"/\\|?*]+"#).unwrap());
static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static ASCII_UNSAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9._-]+").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub name: String,
    pub reference: String,
    pub size: i64,
}

/// Raised when the user already has an archive download running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{BUSY_MESSAGE}")]
pub struct ClipArchiveBusy;

fn string_field(value: &Value, key: &str) -> Option<String> {
    match value.get(key) {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

fn trimmed_hook_title(clip: &Value) -> String {
    string_field(clip, "hook_title")
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Lowercase, filesystem-safe slug that keeps non-Latin letters.
pub fn slugify(text: Option<&str>, max_chars: usize) -> String {
    let normalized: String = text.unwrap_or("").nfkc().collect::<String>().to_lowercase();
    let slug = NON_WORD.replace_all(&normalized, "-").replace('_', "-");
    let slug = MULTI_DASH.replace_all(&slug, "-");
    let slug = slug.trim_matches('-');
    let truncated: String = slug.chars().take(max_chars).collect();
    truncated.trim_end_matches('-').to_string()
}

/// `01-hook-title.mp4` in the given order. The position prefix keeps names
/// unique even when hook titles repeat.
pub fn archive_entry_names(clips: &[Value]) -> Vec<String> {
    let width = 2usize.max(clips.len().to_string().len());
    clips
        .iter()
        .enumerate()
        .map(|(index, clip)| {
            let position = index + 1;
            let mut label = slugify(Some(&trimmed_hook_title(clip)), SLUG_MAX_CHARS);
            if label.is_empty() {
                let id_slug = slugify(string_field(clip, "id").as_deref(), SLUG_MAX_CHARS);
                let short: String = id_slug.chars().take(8).collect();
                label = if short.is_empty() {
                    format!("clip-{position}")
                } else {
                    format!("clip-{short}")
                };
            }
            format!("{position:0width$}-{label}.mp4")
        })
        .collect()
}

/// A part's own title: the planned title, else its hook title without "Part n:".
fn part_title(clip: &Value) -> String {
    let mut title = clip
        .get("workflow_meta")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    if title.is_empty() {
        title = trimmed_hook_title(clip);
        if let Some(captures) = PART_PREFIX.captures(&title) {
            if let Some(number) = captures.get(1) {
                if number.as_str().parse::<i64>().ok()
                    == clip.get("part_number").and_then(Value::as_i64)
                {
                    let matched = captures.get(0).map_or(0, |matched| matched.end());
                    title = title[matched..].to_string();
                }
            }
        }
    }

    let normalized: String = title.nfkc().collect();
    let without_unsafe = UNSAFE_NAME_CHARS.replace_all(&normalized, " ");
    let collapsed = WHITESPACE.replace_all(&without_unsafe, " ");
    title = collapsed.trim().to_string();

    if title.chars().count() > PART_TITLE_MAX_CHARS {
        let truncated: String = title.chars().take(PART_TITLE_MAX_CHARS).collect();
        title = match truncated.rsplit_once(' ') {
            Some((before, _)) if !before.is_empty() => before.to_string(),
            _ => truncated,
        };
    }

    title.trim_end_matches(['.', ' ']).to_string()
}

fn part_order(clip: &Value) -> (bool, i64) {
    match clip.get("part_number").and_then(Value::as_i64) {
        Some(number) => (false, number),
        None => (true, 0),
    }
}

/// Clips in the order they are meant to be watched. A series plays by part
/// number (a split part's halves stay together in clip order); everything else
/// keeps clip order.
pub fn order_for_archive(clips: &[Value], workflow: Option<&str>) -> Vec<Value> {
    let mut ordered = clips.to_vec();
    if workflow == Some("series") {
        ordered.sort_by_key(part_order);
    }
    ordered
}

/// `Part 01 - Title.mp4` for clips already in part order.
pub fn series_entry_names(clips: &[Value]) -> Vec<String> {
    let numbers: Vec<Option<i64>> = clips
        .iter()
        .map(|clip| clip.get("part_number").and_then(Value::as_i64))
        .collect();
    let known: Vec<i64> = numbers.iter().flatten().copied().collect();
    let max_known = known.iter().copied().max().unwrap_or(0);
    let width = 2usize
        .max(max_known.to_string().len())
        .max(clips.len().to_string().len());

    let mut halves: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
    for number in &known {
        *halves.entry(*number).or_insert(0) += 1;
    }
    let mut seen: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();

    clips
        .iter()
        .zip(numbers.iter())
        .enumerate()
        .map(|(index, (clip, number))| {
            let position = index + 1;
            let label = match number {
                Some(number) => {
                    let mut label = format!("Part {number:0width$}");
                    if halves.get(number).copied().unwrap_or(0) > 1 {
                        let count = seen.entry(*number).or_insert(0);
                        *count += 1;
                        label = format!("{label}.{count}");
                    }
                    label
                }
                None => format!("Clip {position:0width$}"),
            };
            let title = part_title(clip);
            if title.is_empty() {
                format!("{label}.mp4")
            } else {
                format!("{label} - {title}.mp4")
            }
        })
        .collect()
}

pub fn archive_filename(title: Option<&str>) -> String {
    let slug = slugify(title, SLUG_MAX_CHARS);
    let base = if slug.is_empty() { "rabclip" } else { &slug };
    format!("{base}-clips.zip")
}

/// Attachment header with an ASCII fallback and an RFC 5987 UTF-8 name.
pub fn content_disposition(filename: &str) -> String {
    let ascii: String = filename.nfkd().filter(char::is_ascii).collect();
    let ascii = ASCII_UNSAFE.replace_all(&ascii, "-");
    let ascii = MULTI_DASH.replace_all(&ascii, "-");
    let mut ascii = ascii.trim_matches(['-', '.']).to_string();
    if ascii.is_empty() || !ascii.ends_with(".zip") {
        ascii = "rabclip-clips.zip".to_string();
    }
    let quoted = utf8_percent_encode(filename, QUOTE_SAFE);
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{quoted}")
}

/// Keep only clips whose file exists, with their size, in watch order.
///
/// `size_of` returns the byte size for a reference (local path or object
/// storage key) or `None` when it is missing.
pub fn resolve_entries<F>(
    clips: &[Value],
    workflow: Option<&str>,
    mut size_of: F,
) -> Vec<ArchiveEntry>
where
    F: FnMut(&str) -> Option<i64>,
{
    let mut present: Vec<(Value, String, i64)> = Vec::new();
    for clip in order_for_archive(clips, workflow) {
        let Some(reference) = string_field(&clip, "file_path").filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Some(size) = size_of(&reference) else {
            continue;
        };
        present.push((clip, reference, size));
    }

    let kept: Vec<Value> = present.iter().map(|(clip, _, _)| clip.clone()).collect();
    let names = if workflow == Some("series") {
        series_entry_names(&kept)
    } else {
        archive_entry_names(&kept)
    };

    names
        .into_iter()
        .zip(present)
        .map(|(name, (_, reference, size))| ArchiveEntry {
            name,
            reference,
            size,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn slugify_lowercases_and_keeps_non_latin_letters() {
        assert_eq!(slugify(Some("Why Sleep Matters!"), 60), "why-sleep-matters");
        assert_eq!(slugify(Some("睡眠が大事な理由"), 60), "睡眠が大事な理由");
        assert_eq!(slugify(Some("  ../../etc/passwd  "), 60), "etc-passwd");
        assert_eq!(slugify(Some("!!!"), 60), "");
        assert_eq!(slugify(Some("a_b__c"), 60), "a-b-c");
        assert_eq!(slugify(Some("abcdefgh"), 4), "abcd");
        assert_eq!(slugify(Some("ab-cdef"), 4), "ab-c");
    }

    #[test]
    fn entry_names_are_ordered_unique_and_keep_non_latin_titles() {
        let names = archive_entry_names(&[
            json!({"id": "1", "hook_title": "Same title"}),
            json!({"id": "2", "hook_title": "Same title"}),
            json!({"id": "3", "hook_title": "睡眠が大事な理由"}),
            json!({"id": "4", "hook_title": "  ../../etc/passwd  "}),
            json!({"id": "5", "hook_title": "!!!"}),
        ]);
        assert_eq!(
            names,
            vec![
                "01-same-title.mp4",
                "02-same-title.mp4",
                "03-睡眠が大事な理由.mp4",
                "04-etc-passwd.mp4",
                "05-clip-5.mp4",
            ]
        );
        let unique: std::collections::HashSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
    }

    #[test]
    fn other_workflows_keep_clip_order_names() {
        let clips = [
            json!({"id": "1", "hook_title": "B", "part_number": null}),
            json!({"id": "2", "hook_title": "A"}),
        ];
        assert_eq!(order_for_archive(&clips, Some("topic")), clips.to_vec());
        assert_eq!(archive_entry_names(&clips), vec!["01-b.mp4", "02-a.mp4"]);
    }

    #[test]
    fn series_parts_are_named_and_ordered_by_part_number() {
        let clips = vec![
            json!({"part_number": 3, "hook_title": "Part 3: The Payoff", "workflow_meta": {"title": "The Payoff"}}),
            json!({"part_number": 1, "hook_title": "Part 1: Why: sleep? matters", "workflow_meta": {}}),
            json!({"part_number": 2, "hook_title": "Part 2: The Turn", "workflow_meta": {"title": "The Turn"}}),
            json!({"part_number": 2, "hook_title": "Part 2: The Turn", "workflow_meta": {"title": "The Turn", "split": 2}}),
            json!({"part_number": 4, "hook_title": "Part 4: Missing", "workflow_meta": {"title": "Missing"}}),
        ];
        let ordered = order_for_archive(&clips, Some("series"));
        assert_eq!(
            series_entry_names(&ordered),
            vec![
                "Part 01 - Why sleep matters.mp4",
                "Part 02.1 - The Turn.mp4",
                "Part 02.2 - The Turn.mp4",
                "Part 03 - The Payoff.mp4",
                "Part 04 - Missing.mp4",
            ]
        );
    }

    #[test]
    fn series_names_keep_part_numbers_and_strip_unsafe_characters() {
        let names = series_entry_names(&[
            json!({"part_number": 1, "hook_title": "Teil 1 – Der Anfang", "workflow_meta": {}}),
            json!({"part_number": 3, "hook_title": "第3部分：结局", "workflow_meta": {}}),
            json!({"part_number": 10, "hook_title": null, "workflow_meta": {"title": " a/b\\c <d>.. "}}),
            json!({"part_number": null, "hook_title": "Extra", "workflow_meta": {}}),
            json!({"part_number": 11, "hook_title": null, "workflow_meta": {}}),
        ]);
        assert_eq!(
            names,
            vec![
                "Part 01 - Der Anfang.mp4",
                "Part 03 - 结局.mp4",
                "Part 10 - a b c d.mp4",
                "Clip 04 - Extra.mp4",
                "Part 11.mp4",
            ]
        );
    }

    #[test]
    fn missing_part_numbers_sort_after_known_parts() {
        let clips = vec![
            json!({"id": "x", "part_number": null}),
            json!({"id": "y", "part_number": 2}),
            json!({"id": "z", "part_number": 1}),
        ];
        let ordered = order_for_archive(&clips, Some("series"));
        let ids: Vec<&str> = ordered
            .iter()
            .map(|clip| clip["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["z", "y", "x"]);
    }

    #[test]
    fn content_disposition_falls_back_to_ascii() {
        let header = content_disposition(&archive_filename(Some("Café über 睡眠")));
        assert_eq!(
            header,
            "attachment; filename=\"cafe-uber-clips.zip\"; \
             filename*=UTF-8''caf%C3%A9-%C3%BCber-%E7%9D%A1%E7%9C%A0-clips.zip"
        );
    }

    #[test]
    fn archive_filename_defaults_when_title_is_empty() {
        assert_eq!(archive_filename(None), "rabclip-clips.zip");
        assert_eq!(archive_filename(Some("!!!")), "rabclip-clips.zip");
        assert_eq!(
            archive_filename(Some("Morning Routine")),
            "morning-routine-clips.zip"
        );
    }

    #[test]
    fn resolve_entries_skips_missing_and_names_in_order() {
        let clips = vec![
            json!({"id": "clip-1", "hook_title": "Why Sleep Matters!", "file_path": "a.mp4"}),
            json!({"id": "clip-2", "hook_title": "Gone", "file_path": "missing.mp4"}),
            json!({"id": "abcdef1234", "hook_title": null, "file_path": "c.mp4"}),
        ];
        let entries = resolve_entries(&clips, None, |reference| match reference {
            "a.mp4" => Some(11_000),
            "c.mp4" => Some(10),
            _ => None,
        });
        assert_eq!(
            entries,
            vec![
                ArchiveEntry {
                    name: "01-why-sleep-matters.mp4".to_string(),
                    reference: "a.mp4".to_string(),
                    size: 11_000,
                },
                ArchiveEntry {
                    name: "02-clip-abcdef12.mp4".to_string(),
                    reference: "c.mp4".to_string(),
                    size: 10,
                },
            ]
        );
    }

    #[test]
    fn resolve_entries_empty_when_every_file_is_gone() {
        let clips = vec![json!({"id": "1", "hook_title": "Gone", "file_path": "missing.mp4"})];
        assert!(resolve_entries(&clips, None, |_| None).is_empty());
    }
}
