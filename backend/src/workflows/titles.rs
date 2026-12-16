//! On-screen titles for planned clips: "Part 2: The bank calls back".
//!
//! The burned-in hook title shares `ai.sanitize_hook_title` with highlights
//! (64 characters / 10 words). A prefix such as a localized part label takes
//! its share of that budget, so the title is trimmed again here at a word
//! boundary (a character boundary for languages without spaces).

use regex::Regex;
use std::sync::LazyLock;
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;
use unicode_width::UnicodeWidthChar;

use crate::workflows::language::is_no_space;

pub const HOOK_TITLE_MAX_CHARS: i64 = 64;
pub const HOOK_TITLE_MAX_WORDS: usize = 10;

/// A numbering the model added itself ("Part 3:", "Teil 3 –", "#3",
/// "Episode 2 of 5").
static LEADING_NUMBERING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:part|teil|parte|partie|deel|bagian|bölüm|część|часть|частина|osa|část|episode|episodio|épisode|folge|ep\.?|#)\s*\d+(?:\s*(?:/|of|von|de|sur)\s*\d+)?\s*[:.\-–—|]?\s*",
    )
    .expect("valid leading-numbering regex")
});
/// Scandinavian "Del 2" only with a separator: Spanish "Del 1 al 10" is a title.
static LEADING_DEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^del\s*\d+\s*(?:[:.\-–—|]\s*|$)").expect("valid Del numbering regex")
});
/// A bare list number ("1. The beginning"), stripped only under a part label.
static LEADING_LIST_NUMBER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,2}[.)]\s+").expect("valid list-number regex"));
static LEADING_CJK_NUMBERING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:第\s*\d+\s*(?:部分|集|部|話|话|回)|パート\s*\d+|\d+\s*부)\s*[:：\-–—|]?\s*")
        .expect("valid CJK numbering regex")
});
static TRAILING_NUMBERING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*[\(\[（【]?\s*(?:part|teil|parte|partie|deel|bagian|bölüm|część|часть|episode|folge|ep\.?)\s*\d+(?:\s*(?:/|of|von|de|sur)\s*\d+)?\s*[\)\]）】]?\s*$",
    )
    .expect("valid trailing-numbering regex")
});
static WHITESPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid whitespace regex"));
static HASHTAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#\w+").expect("valid hashtag regex"));

const TRAILING_TRIM: &str = ".,;:-–—、，；：|/ ";
const QUOTE_EDGES: &str = "\"'`“”‘’«»「」『』";
const TITLE_QUOTE_EDGES: &str = "\"'`“”‘’«»「」『』";
const NON_WORD_EDGES: &str = "\"'`“”‘’«»「」『』()[]{},.;:!?¿¡…—–-";

/// Words a budget trim must not leave dangling at the end ("...keeps going and").
const DANGLING_WORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "to", "in", "on", "at", "by", "for", "from",
    "with", "as", "that", "und", "oder", "aber", "der", "die", "das", "den", "dem", "ein", "eine",
    "mit", "für", "von", "zu", "im", "auf", "y", "o", "pero", "el", "la", "los", "las", "de",
    "del", "con", "para", "en", "un", "una", "que", "e", "ou", "mas", "os", "da", "do", "com",
    "em", "um", "uma", "et", "mais", "le", "les", "du", "des", "avec", "pour", "une", "is", "are",
    "was", "were", "will", "never", "not", "your", "his", "her", "their", "my", "ist", "sind",
    "war", "wird", "nicht", "dein", "sein", "ihr", "mein",
];
/// Over budget, a title ends at its last clause mark when this many words stay.
pub const CLAUSE_CUT_MIN_WORDS: usize = 3;
const CLAUSE_MARKS: &[&str] = &[",", ":", ";", "—", "–"];
/// Words that say nothing about what a clip contains ("How the bank ...").
const TITLE_STOPWORDS: &[&str] = &[
    "about", "after", "again", "being", "because", "before", "could", "doesn't", "every", "first",
    "from", "have", "here", "just", "like", "makes", "might", "more", "most", "much", "never",
    "only", "other", "over", "really", "should", "some", "still", "than", "that", "their", "them",
    "then", "there", "these", "they", "thing", "things", "this", "those", "through", "under",
    "very", "want", "were", "what", "when", "where", "which", "while", "will", "with", "without",
    "would", "your", "you're", "aber", "alle", "auch", "dass", "denn", "diese", "dieser", "doch",
    "durch", "eine", "einem", "einen", "einer", "immer", "keine", "nach", "nicht", "noch", "nur",
    "oder", "schon", "sich", "sind", "über", "unter", "warum", "weil", "wenn", "werden", "wieder",
    "wird", "wurde",
];
pub const TITLE_WORD_MIN_LETTERS: usize = 4;

fn is_combining_mark(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

fn char_width(ch: char) -> i64 {
    // Python's east-asian-width helper counts combining marks as one column.
    if is_combining_mark(ch) {
        return 1;
    }
    ch.width().filter(|width| *width > 0).unwrap_or(1) as i64
}

/// The words of a title or sentence worth comparing: casefolded, without edge
/// punctuation or stopwords.
pub fn title_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for token in text.split_whitespace() {
        let word = token
            .nfc()
            .collect::<String>()
            .to_lowercase()
            .trim_matches(|ch| NON_WORD_EDGES.contains(ch))
            .to_string();
        if word.chars().count() >= TITLE_WORD_MIN_LETTERS
            && !TITLE_STOPWORDS.contains(&word.as_str())
        {
            words.push(word);
        }
    }
    words
}

/// Whether a word is said, on its first letters: "habits" counts for "habit",
/// "Frontex'" for "Frontex".
pub fn said_in(word: &str, text_words: &[String]) -> bool {
    // Scripts with vowel signs count more characters per letter and inflect at
    // the end.
    let marked = word.chars().any(is_combining_mark);
    let stem: String = word.chars().take(if marked { 4 } else { 5 }).collect();
    text_words.iter().any(|other| other.starts_with(&stem))
}

/// Share of a title's content words that are said in `text` (1.0 when it has
/// none to check).
pub fn heard_share(title: &str, text: &str) -> f64 {
    let words = title_words(title);
    if words.is_empty() {
        return 1.0;
    }
    let heard = title_words(text);
    let heard_count = words.iter().filter(|word| said_in(word, &heard)).count();
    heard_count as f64 / words.len() as f64
}

/// Drop a part or episode number the model wrote into a title.
///
/// `list_number` also drops a leading "1." or "2)" (only safe when a part label
/// replaces it; "10. Mai" or "1) Pricing" can be a title of its own).
pub fn strip_numbering(title: &str, list_number: bool) -> String {
    let mut stripped = LEADING_NUMBERING_RE.replace(title.trim(), "").to_string();
    stripped = LEADING_DEL_RE.replace(&stripped, "").to_string();
    stripped = LEADING_CJK_NUMBERING_RE.replace(&stripped, "").to_string();
    if list_number {
        stripped = LEADING_LIST_NUMBER_RE.replace(&stripped, "").to_string();
    }
    stripped = TRAILING_NUMBERING_RE.replace(&stripped, "").to_string();
    stripped.trim().to_string()
}

/// At most `limit` columns, never leaving a combining mark without its base.
///
/// With `wide`, full-width characters (Chinese, Japanese) count as two: they
/// take twice the room of a Latin letter on screen.
fn cut_chars(text: &str, limit: i64, wide: bool) -> String {
    let mut used = 0;
    let mut cut = text.len();
    for (position, ch) in text.char_indices() {
        used += if wide { char_width(ch) } else { 1 };
        if used > limit {
            cut = position;
            break;
        }
    }
    while cut > 0 && cut < text.len() {
        let Some(next) = text[cut..].chars().next() else {
            break;
        };
        if !is_combining_mark(next) {
            break;
        }
        let Some(previous) = text[..cut].chars().next_back() else {
            break;
        };
        cut -= previous.len_utf8();
    }
    text[..cut].to_string()
}

fn last_pause(cut: &str) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for mark in ["、", "，", "。", "！", "？", "；", "：", "　", " "] {
        if let Some(byte) = cut.rfind(mark) {
            let char_index = cut[..byte].chars().count();
            if best.is_none_or(|(current, _)| char_index > current) {
                best = Some((char_index, byte + mark.len()));
            }
        }
    }
    best
}

fn trim_title(text: &str, max_chars: i64, max_words: usize, no_space: bool) -> String {
    if max_chars <= 0 {
        return String::new();
    }
    if no_space {
        let mut cut = cut_chars(text, max_chars, true);
        if cut.chars().count() < text.chars().count() {
            // Prefer ending on the writer's own pause (、。，) late in the cut.
            let cut_length = cut.chars().count();
            if let Some((char_index, byte_end)) = last_pause(&cut) {
                if char_index as f64 >= cut_length as f64 * 0.6 {
                    cut = cut[..byte_end].to_string();
                }
            }
        }
        return cut
            .trim_end_matches(|ch: char| TRAILING_TRIM.contains(ch))
            .to_string();
    }

    let words: Vec<&str> = text.split_whitespace().collect();
    if max_words == 0 {
        return String::new();
    }
    let mut kept: Vec<&str> = words.iter().take(max_words).copied().collect();
    while !kept.is_empty() && kept.join(" ").chars().count() as i64 > max_chars {
        kept.pop();
    }
    if kept.is_empty() {
        // One word longer than the whole budget.
        let Some(first) = words.first() else {
            return String::new();
        };
        return cut_chars(first, max_chars, false)
            .trim_end_matches(|ch: char| TRAILING_TRIM.contains(ch))
            .to_string();
    }
    if kept.len() < words.len() {
        let clause = if kept.len() > CLAUSE_CUT_MIN_WORDS - 1 {
            (CLAUSE_CUT_MIN_WORDS - 1..kept.len())
                .rev()
                .find(|position| {
                    CLAUSE_MARKS
                        .iter()
                        .any(|mark| kept[*position].ends_with(mark))
                })
        } else {
            None
        };
        if let Some(clause) = clause {
            kept.truncate(clause + 1);
        }
        while kept.len() > 1 {
            let last = kept[kept.len() - 1].to_lowercase();
            let last = last.trim_matches(|ch| TRAILING_TRIM.contains(ch));
            if !DANGLING_WORDS.contains(&last) {
                break;
            }
            kept.pop();
        }
    }
    kept.join(" ")
        .trim_end_matches(|ch: char| TRAILING_TRIM.contains(ch))
        .to_string()
}

/// Normalize an AI-provided hook title for on-screen rendering.
///
/// Strips wrapping quotes/markdown, collapses whitespace, drops hashtags, and
/// trims to a word-boundary length cap. Returns `None` when nothing usable is
/// left so callers can simply skip the overlay.
pub fn sanitize_hook_title(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let mut title = raw
        .trim()
        .trim_matches(|ch| TITLE_QUOTE_EDGES.contains(ch))
        .to_string();
    title = HASHTAG_RE.replace_all(&title, "").to_string();
    title = WHITESPACE_RE.replace_all(&title, " ").trim().to_string();
    // Drop trailing sentence punctuation but keep ?/! (they carry the hook).
    title = title
        .trim_end_matches(|ch: char| {
            matches!(
                ch,
                '.' | ',' | ';' | ':' | '-' | '\u{2013}' | '\u{2014}' | ' '
            )
        })
        .to_string();
    if title.is_empty() {
        return None;
    }

    let mut words: Vec<&str> = title.split_whitespace().collect();
    if words.len() > HOOK_TITLE_MAX_WORDS {
        words.truncate(HOOK_TITLE_MAX_WORDS);
        title = words.join(" ");
    }
    let characters: Vec<char> = title.chars().collect();
    if characters.len() > HOOK_TITLE_MAX_CHARS as usize {
        let clipped: String = characters
            .iter()
            .take(HOOK_TITLE_MAX_CHARS as usize + 1)
            .collect();
        title = match clipped.rmatch_indices(' ').next() {
            Some((byte, _)) if clipped[..byte].chars().count() > 20 => clipped[..byte].to_string(),
            _ => characters
                .iter()
                .take(HOOK_TITLE_MAX_CHARS as usize)
                .collect(),
        };
        title = title
            .trim_end_matches(|ch: char| {
                matches!(
                    ch,
                    '.' | ',' | ';' | ':' | '-' | '\u{2013}' | '\u{2014}' | ' '
                )
            })
            .to_string();
    }
    if title.is_empty() {
        None
    } else {
        Some(title)
    }
}

/// `"{prefix}: {title}"` within the hook-title budget, or the part that is left.
///
/// The title is sanitized like a highlights hook title, loses any numbering the
/// model added, and is trimmed to the budget left after the prefix. Returns the
/// prefix alone when nothing of the title survives, and `None` when there is
/// neither.
pub fn compose_title(title: &str, prefix: &str) -> Option<String> {
    compose_title_with_budget(title, prefix, HOOK_TITLE_MAX_CHARS, HOOK_TITLE_MAX_WORDS)
}

pub fn compose_title_with_budget(
    title: &str,
    prefix: &str,
    max_chars: i64,
    max_words: usize,
) -> Option<String> {
    let prefix = prefix.trim();
    let joined = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut raw = strip_numbering(&joined, !prefix.is_empty());
    raw = raw
        .trim_matches(|ch| QUOTE_EDGES.contains(ch))
        .trim()
        .to_string();
    let title_no_space = is_no_space(None, &raw);
    let separator = if !prefix.is_empty() && (title_no_space || is_no_space(None, prefix)) {
        "："
    } else {
        ": "
    };
    // Columns when the title is full-width, so the prefix counts as it shows.
    let prefix_width = if title_no_space {
        prefix.chars().map(char_width).sum::<i64>()
    } else {
        prefix.chars().count() as i64
    };
    let char_budget = max_chars - prefix_width - if prefix.is_empty() { 0 } else { 2 };
    let word_budget = max_words.saturating_sub(prefix.split_whitespace().count());
    let trimmed = if raw.is_empty() {
        String::new()
    } else {
        trim_title(&raw, char_budget, word_budget, title_no_space)
    };
    let mut clean = sanitize_hook_title(Some(&trimmed)).unwrap_or_default();
    clean = strip_numbering(&clean, !prefix.is_empty());
    clean = clean
        .trim_matches(|ch| QUOTE_EDGES.contains(ch))
        .trim()
        .to_string();
    if !prefix.is_empty() && !clean.is_empty() {
        return Some(format!("{prefix}{separator}{clean}"));
    }
    if !prefix.is_empty() {
        Some(prefix.to_string())
    } else if !clean.is_empty() {
        Some(clean)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::language::part_label;

    #[test]
    fn compose_title_with_a_part_prefix() {
        assert_eq!(
            compose_title("The bank calls back", "Part 2").as_deref(),
            Some("Part 2: The bank calls back")
        );
        assert_eq!(
            compose_title("The bank calls back", "").as_deref(),
            Some("The bank calls back")
        );
    }

    #[test]
    fn model_numbering_is_stripped() {
        for raw in [
            "Part 3: The bank calls back",
            "part 3 - The bank calls back",
            "Teil 3 – The bank calls back",
            "#3 The bank calls back",
            "Episode 3 of 5: The bank calls back",
            "Part 3/5 | The bank calls back",
            "The bank calls back (Part 3)",
            "The bank calls back – Part 3/5",
            "第3集：The bank calls back",
            "第3部分 The bank calls back",
            "パート3：The bank calls back",
            "3부: The bank calls back",
        ] {
            assert_eq!(
                compose_title(raw, "Part 2").as_deref(),
                Some("Part 2: The bank calls back"),
                "{raw}"
            );
        }
    }

    #[test]
    fn list_numbers_go_under_a_part_label_and_spanish_del_stays() {
        assert_eq!(
            compose_title("1. The beginning", "Part 1").as_deref(),
            Some("Part 1: The beginning")
        );
        assert_eq!(
            compose_title("10. Mai: Der Tag", "").as_deref(),
            Some("10. Mai: Der Tag")
        );
        assert_eq!(
            compose_title("Del 1 al 10: el ranking", "Parte 1").as_deref(),
            Some("Parte 1: Del 1 al 10: el ranking")
        );
        assert_eq!(
            compose_title("Del 2: Banken ringer igen", "Del 2").as_deref(),
            Some("Del 2: Banken ringer igen")
        );
    }

    #[test]
    fn numbering_inside_a_title_is_kept() {
        assert_eq!(
            strip_numbering("Why part 2 of the plan failed", false),
            "Why part 2 of the plan failed"
        );
        assert_eq!(
            strip_numbering("3 habits that changed my art", false),
            "3 habits that changed my art"
        );
    }

    #[test]
    fn budget_shrinks_by_the_prefix() {
        let title =
            "A really long title that keeps going and going way past every budget we have here";
        let composed = compose_title(title, "Part 10").unwrap();
        assert!(composed.starts_with("Part 10: "));
        assert!(composed.chars().count() <= 64);
        assert!(composed.split_whitespace().count() <= 10);
        assert!(!composed.ends_with(" and"));
        assert!(!composed.ends_with(" the"));
        assert!(!composed.ends_with(" of"));
        assert_eq!(composed, "Part 10: A really long title that keeps going");
    }

    #[test]
    fn word_budget_counts_the_prefix_words() {
        let title = "one two three four five six seven eight nine ten";
        assert_eq!(
            compose_title(title, "Part 2").as_deref(),
            Some("Part 2: one two three four five six seven eight")
        );
        assert_eq!(compose_title(title, "").as_deref(), Some(title));
    }

    #[test]
    fn sanitizing_matches_highlights() {
        assert_eq!(
            compose_title("\"Why we almost lost everything?\"", "").as_deref(),
            Some("Why we almost lost everything?")
        );
        assert_eq!(
            compose_title("Big news #startup #money.", "").as_deref(),
            Some("Big news")
        );
        assert_eq!(compose_title("   ", ""), None);
        assert_eq!(compose_title("", "Part 4").as_deref(), Some("Part 4"));
        assert_eq!(compose_title("Part 4", "Part 4").as_deref(), Some("Part 4"));
    }

    #[test]
    fn localized_part_labels() {
        assert_eq!(part_label(Some("en"), 2), "Part 2");
        assert_eq!(part_label(Some("de"), 3), "Teil 3");
        assert_eq!(part_label(Some("es"), 4), "Parte 4");
        assert_eq!(part_label(Some("fr"), 5), "Partie 5");
        assert_eq!(part_label(Some("zh"), 3), "第3部分");
        assert_eq!(part_label(Some("ja"), 2), "パート2");
        assert_eq!(part_label(Some("ko"), 2), "2부");
        assert_eq!(part_label(Some("hi"), 2), "भाग 2");
        assert_eq!(part_label(Some("ar"), 2), "الجزء 2");
        assert_eq!(part_label(Some("pt_BR"), 2), "Parte 2");
        assert_eq!(part_label(None, 7), "Part 7");
        assert_eq!(part_label(Some("xx"), 7), "Part 7");
        assert_eq!(
            compose_title("Die Bank ruft zurück", &part_label(Some("de"), 2)).as_deref(),
            Some("Teil 2: Die Bank ruft zurück")
        );
    }

    #[test]
    fn no_space_titles_trim_by_character_and_use_a_full_width_colon() {
        let title = "银行打来电话的那天晚上发生的一切以及第二天更令人震惊的事情和后来的故事";
        let composed = compose_title(title, &part_label(Some("zh"), 2)).unwrap();
        assert!(composed.starts_with("第2部分：银行打来电话"));
        assert!(composed.chars().count() < 40);
        assert_eq!(
            compose_title("银行打来电话", &part_label(Some("zh"), 2)).as_deref(),
            Some("第2部分：银行打来电话")
        );
        let paused = compose_title(
            "银行打来电话的那天晚上发生的一切以及第二天，更令人震惊的事情和后来的故事",
            "第2部分",
        )
        .unwrap();
        assert!(paused.ends_with("第二天"), "paused={paused}");
    }

    #[test]
    fn trimming_never_orphans_a_combining_mark() {
        let thai = "ธนาคารโทรกลับมาและทุกอย่างก็เปลี่ยนไปตลอดกาลจนไม่มีใครเชื่อเลยว่าจะเกิดขึ้นได้จริงๆ";
        let composed = compose_title(thai, &part_label(Some("th"), 2)).unwrap();
        assert!(composed.starts_with("ตอนที่ 2："));
        let rest = composed.strip_prefix("ตอนที่ 2：").unwrap();
        assert!(!is_combining_mark(rest.chars().next().unwrap()));
        assert!(composed.chars().count() <= 64);
    }

    #[test]
    fn title_over_budget_ends_on_a_clause_or_a_full_word_never_mid_phrase() {
        assert_eq!(
            compose_title(
                "His giveaway money comes from gambling, and greed is a problem for everyone here",
                ""
            )
            .as_deref(),
            Some("His giveaway money comes from gambling")
        );
        assert_eq!(
            compose_title(
                "A teaspoon of sour cream and your eggs will never be the same again today",
                ""
            )
            .as_deref(),
            Some("A teaspoon of sour cream and your eggs")
        );
        assert_eq!(
            compose_title("Short and clean", "").as_deref(),
            Some("Short and clean")
        );
    }

    #[test]
    fn heard_share_uses_word_stems() {
        // With no content words to check, the share is complete.
        assert_eq!(heard_share("of the", ""), 1.0);
        // Title content words are absent from empty text.
        assert_eq!(heard_share("Habits of the bank", ""), 0.0);
        assert_eq!(heard_share("Habits of the bank", "habit bank"), 1.0);
        let heard = heard_share("Habits of the bank", "habit");
        assert!(heard > 0.0 && heard < 1.0);
        assert_eq!(heard_share("Habits", "habit"), 1.0);
    }
}
