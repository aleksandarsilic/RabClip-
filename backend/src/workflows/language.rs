//! Language helpers for workflow planning: punctuation, scripts and labels.
//!
//! Sentence punctuation here covers CJK, Arabic, Devanagari, Armenian and
//! Ethiopic marks. The port keeps the Python behaviour, including the lists
//! that decide when an opening leans on something the clip never played.

use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

/// Characters that can trail a terminal mark without changing the sentence end.
static SENTENCE_END_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:[.!?。！？…‼⁇⁈⁉؟۔।॥։።፧\x{037e}]|\.{3})["'”’»)\]}」』）]*$"#)
        .expect("valid sentence-end regex")
});
static CLAUSE_MARK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[,;:—–、，；：،؛፣፤]["'”’»)\]}」』）]*$"#).expect("valid clause-mark regex")
});
static QUESTION_END_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[?？؟፧\x{037e}]["'”’»)\]}」』）]*$"#).expect("valid question-end regex")
});
/// Greek writes its question mark as `;` (U+037E, or often the ASCII semicolon).
static GREEK_QUESTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[;\x{037e}]["'”’»)\]}」』）]*$"#).expect("valid Greek question regex")
});
static ELLIPSIS_END_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:…|\.{3})["'”’»)\]}」』）]*$"#).expect("valid ellipsis regex")
});
static INITIALS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[^\W\d_]\.)+$").expect("valid initials regex"));
static ORDINAL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,2}\.$").expect("valid ordinal regex"));
static LIST_POSITION_EN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(i think |so )?(the )?(\d+(st|nd|rd|th)|first|second|third|fourth|fifth|next|other)\b",
    )
    .expect("valid English list-position regex")
});
static LIST_POSITION_DE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(ich denke |also )?(der |die |das )?(erste\w*|zweite\w*|dritte\w*|vierte\w*|nächste\w*|andere\w*)\b",
    )
    .expect("valid German list-position regex")
});

static FORWARD_HOOKS_EN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^(all right |alright |okay |ok )?(number|step|habit|tip|rule|lesson) \w+",
        r"^(but )?here's",
        r"\bthe question is\b",
        r"^but then\b",
        r"^and that's when\b",
        r"\bwhat happens\b",
        r"\bit turns out\b",
        r"\blet's (see|find out|dig)\b",
        r"\bthe problem is\b",
        r"\byou know (who|what|why)\b",
        r"\bdoesn't feel like\b",
    ]
    .iter()
    .map(|pattern| Regex::new(pattern).expect("valid forward-hook regex"))
    .collect()
});
static FORWARD_HOOKS_DE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\bdie frage ist\b",
        r"^doch dann\b",
        r"^und dann\b",
        r"^warum\b",
    ]
    .iter()
    .map(|pattern| Regex::new(pattern).expect("valid forward-hook regex"))
    .collect()
});
static RESOLUTION_CLOSERS_EN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [r"^so that's\b", r"^that's (it|why|how)\b", r"^in short\b"]
        .iter()
        .map(|pattern| Regex::new(pattern).expect("valid resolution regex"))
        .collect()
});
static RESOLUTION_CLOSERS_DE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [r"^also das\b", r"^das war'?s\b"]
        .iter()
        .map(|pattern| Regex::new(pattern).expect("valid resolution regex"))
        .collect()
});

pub const NO_SPACE_LANGS: &[&str] = &["zh", "ja", "th", "lo", "km", "my", "yue"];

/// Old or regional codes some ASR providers report, mapped to ISO 639-1.
const LANGUAGE_ALIASES: &[(&str, &str)] = &[
    ("iw", "he"),
    ("in", "id"),
    ("ji", "yi"),
    ("jw", "jv"),
    ("nb", "no"),
    ("nn", "no"),
    ("tl", "fil"),
    ("cmn", "zh"),
];

const LANGUAGE_NAMES: &[(&str, &str)] = &[
    ("en", "English"),
    ("de", "German"),
    ("es", "Spanish"),
    ("pt", "Portuguese"),
    ("fr", "French"),
    ("it", "Italian"),
    ("nl", "Dutch"),
    ("id", "Indonesian"),
    ("tr", "Turkish"),
    ("pl", "Polish"),
    ("ru", "Russian"),
    ("hi", "Hindi"),
    ("ja", "Japanese"),
    ("zh", "Chinese"),
    ("ko", "Korean"),
    ("ar", "Arabic"),
    ("uk", "Ukrainian"),
    ("sv", "Swedish"),
    ("da", "Danish"),
    ("no", "Norwegian"),
    ("fi", "Finnish"),
    ("cs", "Czech"),
    ("sk", "Slovak"),
    ("ro", "Romanian"),
    ("hu", "Hungarian"),
    ("el", "Greek"),
    ("he", "Hebrew"),
    ("th", "Thai"),
    ("vi", "Vietnamese"),
    ("ms", "Malay"),
    ("fa", "Persian"),
    ("ur", "Urdu"),
    ("bn", "Bengali"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("mr", "Marathi"),
    ("gu", "Gujarati"),
    ("pa", "Punjabi"),
    ("ca", "Catalan"),
    ("hr", "Croatian"),
    ("sr", "Serbian"),
    ("bg", "Bulgarian"),
    ("sl", "Slovenian"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("et", "Estonian"),
    ("fil", "Filipino"),
    ("sw", "Swahili"),
    ("yue", "Cantonese"),
    ("lo", "Lao"),
    ("km", "Khmer"),
    ("my", "Burmese"),
];

const PART_LABELS: &[(&str, &str)] = &[
    ("en", "Part {n}"),
    ("de", "Teil {n}"),
    ("es", "Parte {n}"),
    ("pt", "Parte {n}"),
    ("it", "Parte {n}"),
    ("fr", "Partie {n}"),
    ("nl", "Deel {n}"),
    ("id", "Bagian {n}"),
    ("tr", "Bölüm {n}"),
    ("pl", "Część {n}"),
    ("ru", "Часть {n}"),
    ("hi", "भाग {n}"),
    ("ja", "パート{n}"),
    ("zh", "第{n}部分"),
    ("ko", "{n}부"),
    ("ar", "الجزء {n}"),
    ("uk", "Частина {n}"),
    ("sv", "Del {n}"),
    ("da", "Del {n}"),
    ("no", "Del {n}"),
    ("fi", "Osa {n}"),
    ("cs", "Část {n}"),
    ("ro", "Partea {n}"),
    ("hu", "{n}. rész"),
    ("el", "Μέρος {n}"),
    ("he", "חלק {n}"),
    ("vi", "Phần {n}"),
    ("th", "ตอนที่ {n}"),
    ("ms", "Bahagian {n}"),
    ("yue", "第{n}部分"),
];

/// Lowercase openers that lean on something said earlier ("he", "that's why").
const BACK_REFERENCE_EN: &[&str] = &[
    "as i said",
    "like i said",
    "that's why",
    "and that",
    "so that",
    "which is why",
    "this is why",
    "he ",
    "she ",
    "they ",
    "it ",
    "that ",
    "this ",
    "these ",
    "those ",
    "at least",
    "so yeah",
    "after that",
    "and then",
    "then ",
    "also ",
    "and the ",
    "but the ",
    "because ",
    "i say it because",
    "which ",
    "how does that",
    "what does that",
    "is that",
    "like this",
    "like that",
    "him ",
    "them ",
    "it's ",
    "that's ",
    "they're ",
    "he's ",
    "she's ",
    "and here ",
    "and instead",
    "we then ",
    "it amounts to",
    "what i mean by that",
    "and really",
    "and the thing is",
    "at the risk of",
];
const BACK_REFERENCE_DE: &[&str] = &[
    "wie gesagt",
    "deshalb",
    "darum",
    "und das",
    "er ",
    "sie ",
    "es ",
    "das ",
    "dies ",
    "diese ",
    "dieser ",
    "dieses ",
    "diesen ",
    "diesem ",
    "vielen dank",
    "danke",
    "solche",
    "solchen",
    "danach",
    "außerdem",
    "dann ",
    "zweitens",
    "und hier ",
    "und stattdessen",
    "wir dann ",
    "das heißt",
    "was ich damit meine",
    "und wirklich",
    "die sache ist",
    "auf die gefahr hin",
];
const BACK_REFERENCE_ES: &[&str] = &[
    "como dije",
    "por eso",
    "y eso",
    "él ",
    "ella ",
    "eso ",
    "esto ",
];
const BACK_REFERENCE_PT: &[&str] = &[
    "como eu disse",
    "por isso",
    "e isso",
    "ele ",
    "ela ",
    "isso ",
    "isto ",
];
const BACK_REFERENCE_FR: &[&str] = &[
    "comme je disais",
    "c'est pour ça",
    "et ça",
    "il ",
    "elle ",
    "ça ",
    "cela ",
];
const BACK_REFERENCE_HI: &[&str] = &[
    "इसलिए",
    "वो ",
    "वह ",
    "उसने",
    "उसे ",
    "उसको",
    "यह ",
    "ये ",
    "तो ",
    "इसमें",
];

/// Openers that only make sense after a list was announced ("The second tip...").
const LIST_ITEM_EN: &[&str] = &[
    "the first",
    "the second",
    "the third",
    "the next",
    "the other",
    "another ",
];
const LIST_ITEM_DE: &[&str] = &[
    "der erste",
    "die erste",
    "das erste",
    "der zweite",
    "die zweite",
    "das zweite",
    "zweitens",
    "drittens",
];

/// Lines that only make sense as a reply or a resumption ("Okay, like", "Dude,").
const DISCOURSE_EN: &[&str] = &["now ", "okay ", "ok ", "dude ", "looking good"];
const DISCOURSE_DE: &[&str] = &["nun ", "okay ", "also gut", "sieht gut aus"];

/// Words that only join a unit to the one before it; removed before matching.
const CONNECTIVES_EN: &[&str] = &[
    "and so", "and", "but", "so", "then", "also", "because", "or",
];
const CONNECTIVES_DE: &[&str] = &["und", "aber", "also", "dann", "auch"];

const ACK_PREFIXES_EN: &[&str] = &["thank you", "thanks"];
const ACK_PREFIXES_DE: &[&str] = &["vielen dank", "danke"];
const ACK_WORDS_EN: &[&str] = &[
    "yeah", "yes", "right", "all", "alright", "okay", "ok", "exactly", "sure", "good", "great",
    "thank", "you", "thanks",
];
const ACK_WORDS_DE: &[&str] = &["ja", "genau", "danke", "gut", "okay", "richtig", "stimmt"];

const HESITATIONS: &[&str] = &[
    "um", "umm", "uh", "uhh", "uhm", "erm", "hmm", "äh", "ähm", "öh", "eh", "euh", "ehm",
];

/// Tokens ending in "." that rarely end a sentence. Lowercase, without closers.
const ABBREVIATIONS: &[&str] = &[
    "mr.", "mrs.", "ms.", "dr.", "prof.", "st.", "jr.", "sr.", "vs.", "e.g.", "i.e.", "approx.",
    "z.b.", "bzw.", "ca.", "d.h.", "u.a.", "evtl.", "ggf.", "inkl.", "sog.", "vgl.", "hr.", "fr.",
    "sra.", "srta.", "dra.", "ud.", "uds.", "p.ej.", "mme.", "mlle.", "env.", "sig.", "dott.",
];
/// "No." and "Nr." abbreviate "number" only before one ("No. 5"); otherwise
/// "No." is the answer that ends a sentence.
const NUMBER_ABBREVIATIONS: &[&str] = &["no.", "nr.", "nos."];
const GERMAN_MONTHS: &[&str] = &[
    "januar",
    "jänner",
    "februar",
    "märz",
    "april",
    "mai",
    "juni",
    "juli",
    "august",
    "september",
    "oktober",
    "november",
    "dezember",
];
/// A word ending in "." directly before a lowercase word, with less silence
/// than this, continues the sentence (an abbreviation or a trailing ellipsis).
const CONTINUATION_MAX_GAP: f64 = 0.3;

const SCRIPT_RANGES: &[(u32, u32, &str)] = &[
    (0x0E00, 0x0E7F, "thai"),
    (0x0E80, 0x0EFF, "lao"),
    (0x1780, 0x17FF, "khmer"),
    (0x1000, 0x109F, "myanmar"),
    (0x0900, 0x097F, "devanagari"),
    (0x0980, 0x09FF, "bengali"),
    (0x0A00, 0x0A7F, "gurmukhi"),
    (0x0A80, 0x0AFF, "gujarati"),
    (0x0B80, 0x0BFF, "tamil"),
    (0x0C00, 0x0C7F, "telugu"),
    (0x0600, 0x06FF, "arabic"),
    (0x0750, 0x077F, "arabic"),
    (0x0590, 0x05FF, "hebrew"),
    (0x0370, 0x03FF, "greek"),
];
const SCRIPT_LANGUAGE: &[(&str, &str)] = &[
    ("hangul", "ko"),
    ("thai", "th"),
    ("lao", "lo"),
    ("khmer", "km"),
    ("myanmar", "my"),
    ("devanagari", "hi"),
    ("bengali", "bn"),
    ("gurmukhi", "pa"),
    ("gujarati", "gu"),
    ("tamil", "ta"),
    ("telugu", "te"),
    ("hebrew", "he"),
    ("greek", "el"),
];
const NO_SPACE_SCRIPTS: &[&str] = &["kana", "han", "thai", "lao", "khmer", "myanmar"];

/// Languages that inflect by appending case suffixes or particles to the word
/// (`투자를`, `yatırımlar`, `talossa`): a search term is found at the start.
pub const SUFFIXING_LANGS: &[&str] = &[
    "ko", "tr", "az", "kk", "ky", "uz", "tk", "tt", "ba", "fi", "et", "hu", "mn", "eu", "ka", "ta",
    "te", "kn", "ml",
];
const URDU_LETTERS: &[char] = &['ٹ', 'ڈ', 'ڑ', 'ں', 'ے', 'ۓ', 'ھ'];
const PERSIAN_LETTERS: &[char] = &['پ', 'چ', 'ژ', 'گ'];

const PRONOUNS_EN: &[&str] = &[
    "he", "she", "they", "him", "her", "them", "his", "their", "it", "it's", "that's", "they're",
    "he's", "she's",
];
const PRONOUNS_DE: &[&str] = &["er", "ihn", "ihm"];
const DEMONSTRATIVES_EN: &[&str] = &["that", "this", "those", "these"];
const DEMONSTRATIVES_DE: &[&str] = &[
    "diese", "dieser", "dieses", "diesen", "diesem", "solche", "solchen",
];
/// After "that" these words mean a conjunction ("I think that we..."), not a reference.
const CONJUNCTION_FOLLOWERS: &[&str] = &[
    "i", "you", "we", "they", "he", "she", "it", "the", "a", "an", "there", "if", "when", "our",
    "your", "my", "his", "her", "their", "people", "everyone", "nobody", "someone",
];
const TIME_NOUNS: &[&str] = &[
    "video", "episode", "week", "year", "month", "morning", "evening", "time", "day", "point",
    "way",
];
const REFERENCE_SCAN_TOKENS: usize = 8;
const PRONOUN_SCAN_TOKENS: usize = 3;

/// ISO 639-1 (or 639-3 where there is no 2-letter code) from an ASR code such
/// as `en_us`.
pub fn normalize_language_code(code: Option<&str>) -> Option<String> {
    let code = code?.trim();
    if code.is_empty() {
        return None;
    }
    let lowered = code.to_lowercase();
    let base = lowered.split(['_', '-']).next().unwrap_or("");
    if base.is_empty() || !base.chars().all(char::is_alphabetic) {
        return None;
    }
    let normalized = LANGUAGE_ALIASES
        .iter()
        .find(|(key, _)| *key == base)
        .map_or(base, |(_, value)| *value);
    Some(normalized.to_string())
}

/// Whether a code names a language prompts can be written in.
pub fn is_known_language(code: Option<&str>) -> bool {
    normalize_language_code(code)
        .is_some_and(|normalized| LANGUAGE_NAMES.iter().any(|(key, _)| *key == normalized))
}

/// English name of a language for prompts; unknown codes get a neutral phrase.
pub fn language_name(code: Option<&str>) -> &'static str {
    normalize_language_code(code)
        .and_then(|normalized| {
            LANGUAGE_NAMES
                .iter()
                .find(|(key, _)| *key == normalized)
                .map(|(_, name)| *name)
        })
        .unwrap_or("the language the speakers mainly use")
}

/// Localized "Part {n}" label. Unknown languages get English.
pub fn part_label(code: Option<&str>, n: i64) -> String {
    let template = normalize_language_code(code)
        .and_then(|normalized| {
            PART_LABELS
                .iter()
                .find(|(key, _)| *key == normalized)
                .map(|(_, template)| *template)
        })
        .unwrap_or("Part {n}");
    template.replace("{n}", &n.to_string())
}

/// Whether the text ends on sentence punctuation alone.
pub fn has_sentence_end(text: &str) -> bool {
    SENTENCE_END_RE.is_match(text.trim())
}

/// Whether the text ends on a clause mark (comma, semicolon, dash).
pub fn has_clause_mark(text: &str) -> bool {
    CLAUSE_MARK_RE.is_match(text.trim())
}

/// Coarse script of one character, for the scripts that identify a language.
fn script_of(ch: char) -> Option<&'static str> {
    let cp = ch as u32;
    if (0x3040..=0x30FF).contains(&cp)
        || (0x31F0..=0x31FF).contains(&cp)
        || (0xFF66..=0xFF9F).contains(&cp)
    {
        return Some("kana");
    }
    if (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x20000..=0x2FA1F).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
    {
        return Some("han");
    }
    if (0xAC00..=0xD7AF).contains(&cp)
        || (0x1100..=0x11FF).contains(&cp)
        || (0x3130..=0x318F).contains(&cp)
    {
        return Some("hangul");
    }
    for (low, high, name) in SCRIPT_RANGES {
        if (*low..=*high).contains(&cp) {
            return Some(name);
        }
    }
    None
}

/// Script counts in first-seen order plus the total number of letters.
fn script_counts(text: &str) -> (Vec<(&'static str, usize)>, usize) {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    let mut letters = 0usize;
    for ch in text.chars().take(6000) {
        if !ch.is_alphabetic() {
            continue;
        }
        letters += 1;
        if let Some(script) = script_of(ch) {
            match counts.iter_mut().find(|(name, _)| *name == script) {
                Some((_, count)) => *count += 1,
                None => counts.push((script, 1)),
            }
        }
    }
    (counts, letters)
}

fn script_count(counts: &[(&'static str, usize)], script: &str) -> usize {
    counts
        .iter()
        .find(|(name, _)| *name == script)
        .map_or(0, |(_, count)| *count)
}

fn script_language(script: &str) -> Option<&'static str> {
    SCRIPT_LANGUAGE
        .iter()
        .find(|(key, _)| *key == script)
        .map(|(_, language)| *language)
}

/// A language code when one script that identifies it makes up most letters.
///
/// Latin and Cyrillic text return `None`: the script alone doesn't say which
/// language it is. Arabic script tells Urdu and Persian apart by their letters.
pub fn detect_script_language(text: &str) -> Option<&'static str> {
    let (counts, letters) = script_counts(text);
    if letters == 0 {
        return None;
    }
    let kana = script_count(&counts, "kana");
    let han = script_count(&counts, "han");
    let cjk = kana + han;
    if cjk * 2 > letters {
        return Some(if kana * 20 >= cjk { "ja" } else { "zh" });
    }

    let mut script: Option<&'static str> = None;
    let mut count = 0usize;
    for (name, value) in &counts {
        if *value > count {
            script = Some(*name);
            count = *value;
        }
    }
    let script = script?;
    if count * 2 <= letters {
        return None;
    }
    if script == "arabic" {
        let sample: HashSet<char> = text.chars().take(6000).collect();
        if sample.iter().any(|ch| URDU_LETTERS.contains(ch)) {
            return Some("ur");
        }
        return Some(if sample.iter().any(|ch| PERSIAN_LETTERS.contains(ch)) {
            "fa"
        } else {
            "ar"
        });
    }
    script_language(script)
}

/// Whether words are written without spaces: the language, or > 50%
/// CJK/Thai letters.
pub fn is_no_space(language: Option<&str>, sample_text: &str) -> bool {
    if normalize_language_code(language).is_some_and(|code| NO_SPACE_LANGS.contains(&code.as_str()))
    {
        return true;
    }
    let (counts, letters) = script_counts(sample_text);
    if letters == 0 {
        return false;
    }
    let no_space: usize = NO_SPACE_SCRIPTS
        .iter()
        .map(|script| script_count(&counts, script))
        .sum();
    no_space * 2 > letters
}

/// Whether words take suffixes or particles: the language, or mostly Hangul text.
pub fn inflects_by_suffix(language: Option<&str>, sample_text: &str) -> bool {
    if let Some(code) = normalize_language_code(language) {
        return SUFFIXING_LANGS.contains(&code.as_str());
    }
    detect_script_language(sample_text).is_some_and(|detected| SUFFIXING_LANGS.contains(&detected))
}

/// Characters that end an ASS-like clause when they trail it.
const CLOSER_CHARS: &[char] = &['"', '\'', '”', '’', '»', ')', ']', '}', '」', '』', '）'];

fn bare_token(text: &str) -> String {
    let trimmed = text.trim();
    let mut end = trimmed.len();
    for (index, ch) in trimmed.char_indices().rev() {
        if CLOSER_CHARS.contains(&ch) {
            end = index;
        } else {
            break;
        }
    }
    trimmed[..end].to_string()
}

/// Whether the first letter is lowercase. Scripts without case never are.
pub fn starts_lowercase(text: Option<&str>) -> bool {
    for ch in text.unwrap_or("").trim().chars() {
        if ch.is_alphabetic() {
            return ch.is_lowercase();
        }
        if ch.is_numeric() {
            return false;
        }
    }
    false
}

fn is_greek_question(text: &str, language: Option<&str>) -> bool {
    normalize_language_code(language).as_deref() == Some("el") && GREEK_QUESTION_RE.is_match(text)
}

/// Whether a word or line ends on a question mark (Greek ";" included).
pub fn ends_question(text: &str, language: Option<&str>) -> bool {
    let stripped = text.trim();
    QUESTION_END_RE.is_match(stripped) || is_greek_question(stripped, language)
}

fn starts_with_digit(text: &str) -> bool {
    let stripped = text.trim().trim_start_matches(['#', '(']);
    stripped.chars().next().is_some_and(char::is_numeric)
}

/// Whether a word ends a sentence.
///
/// `SENTENCE_END_RE` decides, except for tokens that only look final:
/// abbreviations ("Dr.", "z.B.", "No. 5"), initials ("J.", "U.S.") and a
/// trailing ellipsis ("so...") when the next word follows quickly in
/// lowercase, and German ordinals before a month ("3. Oktober").
pub fn ends_sentence(
    text: &str,
    next_text: Option<&str>,
    gap: f64,
    language: Option<&str>,
) -> bool {
    let stripped = text.trim();
    if !SENTENCE_END_RE.is_match(stripped) && !is_greek_question(stripped, language) {
        return false;
    }
    let Some(next_text) = next_text else {
        return true;
    };
    let bare = bare_token(text);
    let lowered = bare.to_lowercase();
    let quick = gap < CONTINUATION_MAX_GAP;
    if quick && ABBREVIATIONS.contains(&lowered.as_str()) {
        return false;
    }
    if quick && NUMBER_ABBREVIATIONS.contains(&lowered.as_str()) && starts_with_digit(next_text) {
        return false;
    }
    if quick && INITIALS_RE.is_match(&bare) && bare == bare.to_uppercase() && bare != "I." {
        return false;
    }
    if quick && ELLIPSIS_END_RE.is_match(stripped) && starts_lowercase(Some(next_text)) {
        return false;
    }
    if normalize_language_code(language).as_deref() == Some("de") && ORDINAL_RE.is_match(&bare) {
        let month = bare_token(next_text).to_lowercase();
        let month = month.trim_matches(['.', ',']);
        if GERMAN_MONTHS.contains(&month) {
            return false;
        }
    }
    true
}

fn is_punctuation_or_symbol(ch: char) -> bool {
    use GeneralCategory::{
        ClosePunctuation, ConnectorPunctuation, CurrencySymbol, DashPunctuation, FinalPunctuation,
        InitialPunctuation, MathSymbol, ModifierSymbol, OpenPunctuation, OtherPunctuation,
        OtherSymbol,
    };
    matches!(
        get_general_category(ch),
        ConnectorPunctuation
            | DashPunctuation
            | OpenPunctuation
            | ClosePunctuation
            | InitialPunctuation
            | FinalPunctuation
            | OtherPunctuation
            | MathSymbol
            | CurrencySymbol
            | ModifierSymbol
            | OtherSymbol
    )
}

/// Casefolded words with punctuation (not inner apostrophes) and leading
/// hesitations removed.
///
/// Combining marks stay: Devanagari vowel signs are part of the word.
fn opening_text(text: &str) -> String {
    let lowered: String = text
        .nfc()
        .collect::<String>()
        .to_lowercase()
        .replace(['’', '‘'], "'");
    let spaced: String = lowered
        .chars()
        .map(|ch| {
            if ch != '\'' && is_punctuation_or_symbol(ch) {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let mut tokens: Vec<&str> = spaced
        .split_whitespace()
        .map(|token| token.trim_matches('\''))
        .filter(|token| !token.is_empty())
        .collect();
    while tokens
        .first()
        .is_some_and(|token| HESITATIONS.contains(token))
    {
        tokens.remove(0);
    }
    format!("{} ", tokens.join(" "))
}

fn connectives_for(code: &str) -> &'static [&'static str] {
    match code {
        "en" => CONNECTIVES_EN,
        "de" => CONNECTIVES_DE,
        _ => &[],
    }
}

fn without_connectives(opening: &str, code: &str) -> String {
    let connectives = connectives_for(code);
    let mut result = opening.to_string();
    loop {
        let mut changed = false;
        for connective in connectives {
            let prefix = format!("{connective} ");
            if result.starts_with(&prefix)
                && result.chars().count() > connective.chars().count() + 1
            {
                result = result[prefix.len()..].to_string();
                changed = true;
                break;
            }
        }
        if !changed {
            return result;
        }
    }
}

fn back_reference_openers(code: &str) -> Option<&'static [&'static str]> {
    match code {
        "en" => Some(BACK_REFERENCE_EN),
        "de" => Some(BACK_REFERENCE_DE),
        "es" => Some(BACK_REFERENCE_ES),
        "pt" => Some(BACK_REFERENCE_PT),
        "fr" => Some(BACK_REFERENCE_FR),
        "hi" => Some(BACK_REFERENCE_HI),
        _ => None,
    }
}

fn list_item_openers(code: &str) -> &'static [&'static str] {
    match code {
        "en" => LIST_ITEM_EN,
        "de" => LIST_ITEM_DE,
        _ => &[],
    }
}

fn list_position_re(code: &str) -> Option<&'static Regex> {
    match code {
        "en" => Some(&LIST_POSITION_EN),
        "de" => Some(&LIST_POSITION_DE),
        _ => None,
    }
}

fn discourse_openers(code: &str) -> &'static [&'static str] {
    match code {
        "en" => DISCOURSE_EN,
        "de" => DISCOURSE_DE,
        _ => &[],
    }
}

/// Whether a unit opens by pointing back at something unheard ("That's why...").
///
/// Only languages with a list; false for others. Openers ending in a space
/// match a whole word ("he " never matches "hello"). Leading connectives
/// ("And so he...") are looked through. `strict` (standalone clips) also
/// counts list-item openers ("The second tip is...").
pub fn opens_with_back_reference(text: &str, code: Option<&str>, strict: bool) -> bool {
    let language = normalize_language_code(code).unwrap_or_default();
    let Some(openers) = back_reference_openers(&language) else {
        return false;
    };
    let opening = opening_text(text);
    let bare = without_connectives(&opening, &language);
    if openers
        .iter()
        .any(|opener| opening.starts_with(opener) || bare.starts_with(opener))
    {
        return true;
    }
    if strict {
        if list_item_openers(&language)
            .iter()
            .any(|opener| opening.starts_with(opener) || bare.starts_with(opener))
        {
            return true;
        }
        return leans_on_a_list_or_reply(text, code);
    }
    false
}

/// A list position ("I think the 4th tip") or a bare reply ("Okay, like"):
/// only a later start fixes these.
pub fn leans_on_a_list_or_reply(text: &str, code: Option<&str>) -> bool {
    let language = normalize_language_code(code).unwrap_or_default();
    let opening = opening_text(text);
    let bare = without_connectives(&opening, &language);
    let list_position = list_position_re(&language)
        .is_some_and(|pattern| pattern.is_match(&opening) || pattern.is_match(&bare));
    if list_position {
        return true;
    }
    discourse_openers(&language)
        .iter()
        .any(|item| opening.starts_with(item) || bare.starts_with(item))
}

fn pronouns(code: &str) -> Option<&'static [&'static str]> {
    match code {
        "en" => Some(PRONOUNS_EN),
        "de" => Some(PRONOUNS_DE),
        _ => None,
    }
}

fn demonstratives(code: &str) -> &'static [&'static str] {
    match code {
        "en" => DEMONSTRATIVES_EN,
        "de" => DEMONSTRATIVES_DE,
        _ => &[],
    }
}

/// Whether a beat's opening leans on something unheard, anywhere in its first
/// words.
///
/// `opens_with_back_reference` only reads the very start; this also finds
/// "And so I asked him", "If you operate in that frame" and "a model like
/// this": a pronoun among the first three words, or a demonstrative
/// (that/this/those/these + noun) among the first eight.
pub fn unresolved_reference(text: &str, code: Option<&str>) -> bool {
    if opens_with_back_reference(text, code, false) {
        return true;
    }
    let language = normalize_language_code(code).unwrap_or_default();
    let Some(pronouns) = pronouns(&language) else {
        return false;
    };
    let demonstratives = demonstratives(&language);
    let opening = without_connectives(&opening_text(text), &language);
    let tokens: Vec<&str> = opening.split_whitespace().collect();

    if tokens
        .iter()
        .take(PRONOUN_SCAN_TOKENS)
        .any(|token| pronouns.contains(token))
    {
        return true;
    }
    if language == "de" && format!(" {opening} ").contains(" wie hier ") {
        return true; // "in solchen Zwischenlagern wie hier": a place only the picture shows
    }
    for (position, token) in tokens.iter().take(REFERENCE_SCAN_TOKENS).enumerate() {
        if !demonstratives.contains(token) {
            continue;
        }
        let following = tokens.get(position + 1).copied().unwrap_or("");
        if TIME_NOUNS.contains(&following) {
            continue;
        }
        if language == "en" && *token == "that" && CONJUNCTION_FOLLOWERS.contains(&following) {
            continue;
        }
        return true;
    }
    false
}

fn forward_hook_patterns(code: &str) -> &'static [Regex] {
    match code {
        "en" => &FORWARD_HOOKS_EN,
        "de" => &FORWARD_HOOKS_DE,
        _ => &[],
    }
}

fn resolution_patterns(code: &str) -> &'static [Regex] {
    match code {
        "en" => &RESOLUTION_CLOSERS_EN,
        "de" => &RESOLUTION_CLOSERS_DE,
        _ => &[],
    }
}

fn matches_any(patterns: &[Regex], text: &str) -> bool {
    patterns.iter().any(|pattern| pattern.is_match(text))
}

/// Whether a unit points ahead ("Number six is feedback.", "But then...").
pub fn forward_hook(text: &str, code: Option<&str>) -> bool {
    let language = normalize_language_code(code).unwrap_or_default();
    let patterns = forward_hook_patterns(&language);
    !patterns.is_empty() && matches_any(patterns, opening_text(text).trim())
}

/// Whether a unit wraps up what came before ("So that's rest.").
pub fn resolution_closer(text: &str, code: Option<&str>) -> bool {
    let language = normalize_language_code(code).unwrap_or_default();
    let patterns = resolution_patterns(&language);
    !patterns.is_empty() && matches_any(patterns, opening_text(text).trim())
}

fn ack_prefixes(code: &str) -> &'static [&'static str] {
    match code {
        "en" => ACK_PREFIXES_EN,
        "de" => ACK_PREFIXES_DE,
        _ => &[],
    }
}

fn ack_words(code: &str) -> Option<&'static [&'static str]> {
    match code {
        "en" => Some(ACK_WORDS_EN),
        "de" => Some(ACK_WORDS_DE),
        _ => None,
    }
}

/// A unit that only thanks or agrees ("Thank you.", "Vielen Dank, Björn.",
/// "Yeah, right.").
pub fn is_acknowledgement(text: &str, code: Option<&str>) -> bool {
    let language = normalize_language_code(code).unwrap_or_default();
    let opening = opening_text(text).trim().to_string();
    if opening.is_empty() {
        return false;
    }
    if ack_prefixes(&language)
        .iter()
        .any(|prefix| opening.starts_with(prefix))
    {
        return true;
    }
    let Some(words) = ack_words(&language) else {
        return false;
    };
    opening
        .split_whitespace()
        .all(|token| words.contains(&token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_names_and_codes() {
        assert_eq!(language_name(Some("de")), "German");
        assert_eq!(language_name(Some("en_us")), "English");
        assert_eq!(language_name(None), "the language the speakers mainly use");
        assert_eq!(normalize_language_code(Some("iw")).as_deref(), Some("he"));
        assert_eq!(
            normalize_language_code(Some("zh-Hant")).as_deref(),
            Some("zh")
        );
        assert_eq!(normalize_language_code(Some("")), None);
        assert_eq!(normalize_language_code(Some("__")), None);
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
    }

    #[test]
    fn script_detection() {
        assert_eq!(detect_script_language("我们昨天去了银行"), Some("zh"));
        assert_eq!(detect_script_language("銀行に行きました"), Some("ja"));
        assert_eq!(detect_script_language("은행에 갔어요"), Some("ko"));
        assert_eq!(detect_script_language("मुझे नहीं पता"), Some("hi"));
        assert_eq!(detect_script_language("ذهبنا إلى البنك"), Some("ar"));
        assert_eq!(detect_script_language("ہم بینک گئے تھے"), Some("ur"));
        assert_eq!(detect_script_language("We went to the bank"), None);
        assert_eq!(detect_script_language("Мы пошли в банк"), None);
    }

    #[test]
    fn no_space_and_suffixing_languages() {
        assert!(is_no_space(Some("ja"), ""));
        assert!(is_no_space(None, "我们昨天去了银行 ok"));
        assert!(!is_no_space(Some("ko"), "은행에 갔어요"));
        assert!(!is_no_space(None, "plain english"));

        assert!(inflects_by_suffix(Some("ko"), ""));
        assert!(inflects_by_suffix(Some("tr_tr"), ""));
        assert!(inflects_by_suffix(Some("fi"), ""));
        assert!(!inflects_by_suffix(Some("en"), "투자를 시작했어요"));
        assert!(!inflects_by_suffix(Some("pt"), ""));
        assert!(inflects_by_suffix(None, "저는 투자를 시작했어요"));
        assert!(!inflects_by_suffix(None, "plain words"));
    }

    #[test]
    fn back_references() {
        assert!(opens_with_back_reference(
            "That's why we left.",
            Some("en"),
            false
        ));
        assert!(opens_with_back_reference(
            "Um, he said no.",
            Some("en_us"),
            false
        ));
        assert!(opens_with_back_reference(
            "And that changed everything.",
            Some("en"),
            false
        ));
        assert!(opens_with_back_reference(
            "“As I said, the bank...”",
            Some("en"),
            false
        ));
        assert!(!opens_with_back_reference(
            "Hello there, everyone.",
            Some("en"),
            false
        ));
        assert!(!opens_with_back_reference(
            "Thermal paste matters.",
            Some("en"),
            false
        ));
        assert!(opens_with_back_reference(
            "Deshalb sind wir gegangen.",
            Some("de"),
            false
        ));
        assert!(opens_with_back_reference(
            "Wie gesagt, die Bank.",
            Some("de"),
            false
        ));
        assert!(opens_with_back_reference(
            "Diese Frist ließ Bolsonaro aber verstreichen.",
            Some("de"),
            false
        ));
        assert!(opens_with_back_reference(
            "Dieser Vorschlag kam zu spät.",
            Some("de"),
            false
        ));
        assert!(opens_with_back_reference(
            "These numbers are wrong.",
            Some("en"),
            false
        ));
        assert!(!opens_with_back_reference(
            "Dienstag beginnt die Wahl.",
            Some("de"),
            false
        ));
        assert!(opens_with_back_reference(
            "Por eso nos fuimos.",
            Some("es"),
            false
        ));
        assert!(opens_with_back_reference(
            "Comme je disais, la banque.",
            Some("fr"),
            false
        ));
        assert!(opens_with_back_reference(
            "C’est pour ça qu'on est partis.",
            Some("fr"),
            false
        ));
        assert!(!opens_with_back_reference(
            "That's why we left.",
            Some("ja"),
            false
        ));
        assert!(!opens_with_back_reference(
            "That's why we left.",
            None,
            false
        ));
        assert!(opens_with_back_reference(
            "उसने कहा कि वो आएगा।",
            Some("hi"),
            false
        ));
    }

    #[test]
    fn strict_back_references_also_count_list_items() {
        assert!(opens_with_back_reference(
            "The second tip is simple.",
            Some("en"),
            true
        ));
        assert!(!opens_with_back_reference(
            "The second tip is simple.",
            Some("en"),
            false
        ));
        assert!(opens_with_back_reference(
            "And so he left.",
            Some("en"),
            true
        ));
        assert!(!opens_with_back_reference(
            "Sleep is the best medicine.",
            Some("en"),
            true
        ));
    }

    #[test]
    fn sentence_end_detection() {
        assert!(ends_sentence("done.", Some("Next"), 0.0, None));
        assert!(ends_sentence("done?”", Some("Next"), 0.0, None));
        assert!(ends_sentence("完了。", Some("次"), 0.0, None));
        assert!(ends_sentence("है।", Some("फिर"), 0.0, None));
        assert!(ends_sentence("end.", None, 0.0, None));
        assert!(!ends_sentence("Dr.", Some("Smith"), 0.0, None));
        assert!(ends_sentence("Dr.", Some("Smith"), 1.0, None));
        assert!(!ends_sentence("U.S.", Some("economy"), 0.0, None));
        assert!(!ends_sentence("so...", Some("maybe"), 0.0, None));
        assert!(ends_sentence("so...", Some("Maybe"), 0.0, None));
        assert!(!ends_sentence("3.", Some("Oktober"), 0.0, Some("de")));
        assert!(ends_sentence("2019.", Some("Dann"), 0.0, Some("de")));
        assert!(!ends_sentence("well,", Some("then"), 0.0, None));
        // "No." and "I." are words that end sentences, not abbreviations or initials.
        assert!(ends_sentence("No.", Some("We"), 0.0, None));
        assert!(ends_sentence("no.", Some("Then"), 0.0, None));
        assert!(!ends_sentence("No.", Some("5"), 0.0, None));
        assert!(!ends_sentence("Nr.", Some("12"), 0.0, Some("de")));
        assert!(ends_sentence("I.", Some("Then"), 0.0, None));
        assert!(!ends_sentence("J.", Some("Doe"), 0.0, None));
        // Greek asks with ";" (U+037E or ASCII); elsewhere ";" only marks a clause.
        assert!(ends_sentence("γιατί;", Some("Και"), 0.0, Some("el")));
        assert!(ends_question("γιατί;", Some("el")));
        assert!(ends_question("γιατί\u{037e}", None));
        assert!(!ends_sentence("first;", Some("then"), 0.0, None));
        assert!(!ends_question("first;", Some("en")));
        // Arabic and Ethiopic commas are clause marks.
        assert!(has_clause_mark("قال،"));
        assert!(has_clause_mark("ሰላም፣"));
        assert!(has_sentence_end("done."));
    }

    #[test]
    fn helpers_read_through_connectives_and_scripts() {
        for text in [
            "And so I asked him, I said",
            "If you operate in that frame",
            "But once you have a model like this",
        ] {
            assert!(unresolved_reference(text, Some("en")), "{text}");
        }
        assert!(!unresolved_reference(
            "I think that we should sleep more.",
            Some("en")
        ));
        assert!(forward_hook(
            "All right. Number six is feedback.",
            Some("en")
        ));
        assert!(resolution_closer("So that's rest.", Some("en")));
        assert!(is_acknowledgement(
            "Vielen Dank, Björn Daake in Tel Aviv.",
            Some("de")
        ));
        assert!(is_acknowledgement("Yeah, right.", Some("en")));
        assert!(!is_acknowledgement(
            "Right, so the next thing is sleep.",
            Some("en")
        ));
    }

    #[test]
    fn list_and_reply_openers() {
        assert!(leans_on_a_list_or_reply(
            "I think the 4th tip is simple.",
            Some("en")
        ));
        assert!(leans_on_a_list_or_reply(
            "Okay, like, here we go.",
            Some("en")
        ));
        assert!(!leans_on_a_list_or_reply(
            "Those journals cut the time in half.",
            Some("en")
        ));
        assert!(unresolved_reference(
            "Bis ein Endlager gefunden ist, bleibt alles in Lagern wie hier so stehen.",
            Some("de")
        ));
        assert!(opens_with_back_reference(
            "इसमें जो भी है वो सब ठीक है",
            Some("hi"),
            false
        ));
    }

    #[test]
    fn starts_lowercase_reads_the_first_letter() {
        assert!(starts_lowercase(Some("maybe")));
        assert!(!starts_lowercase(Some("Maybe")));
        assert!(!starts_lowercase(Some("3 things")));
        assert!(!starts_lowercase(Some("银行")));
        assert!(!starts_lowercase(None));
    }
}
