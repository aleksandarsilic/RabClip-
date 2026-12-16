//! Opening review for selected clips.
//!
//! The first spoken seconds decide whether a viewer stays, independently of the
//! headline burned over them. A selection can open on lead-in banter, on a lone
//! fragment that answers an unseen question, or on a conjunction that points
//! back at missing context. These helpers are pure so the rules can be tested on
//! real transcript fragments: they move the start to the first self-contained
//! sentence when that stays within limits, and otherwise ask for a ranking
//! penalty.
//!
//! The sentence/timeline helpers below mirror `media.timeline` and
//! `media.common`; they are private here until those modules are ported.

/// A transcript word in source seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

impl Word {
    pub fn new(text: impl Into<String>, start: f64, end: f64) -> Self {
        Self {
            text: text.into(),
            start,
            end,
        }
    }
}

/// A sentence this short is a fragment when it stands alone at the opening or
/// sits in a run of short lines. One short sentence followed by a full one is
/// kept.
pub const OPENING_FRAGMENT_MAX_WORDS: usize = 2;
/// A dangling conjunction is only trimmed with its whole sentence when that
/// sentence is short; a longer one carries the clip's point, so it is penalised.
pub const OPENING_DANGLING_TRIM_MAX_WORDS: usize = 6;
/// Source seconds the start may move. Banter often contains long pauses that
/// pause cleanup later compresses, so this is wider than the audible lead-in.
pub const OPENING_MAX_TRIM_SECONDS: f64 = 15.0;
pub const OPENING_MAX_TRIM_WORDS: usize = 12;
pub const OPENING_MAX_TRIM_SENTENCES: usize = 5;
/// Hook points (of 25) removed from a clip whose opening still depends on
/// missing context.
pub const OPENING_HOOK_PENALTY: i64 = 10;

/// `media.common.CLIP_START_SNAP_WINDOW_SECONDS`.
pub const CLIP_START_SNAP_WINDOW_SECONDS: f64 = 3.0;
/// `media.common.SENTENCE_PAUSE_BOUNDARY_SECONDS`.
const SENTENCE_PAUSE_BOUNDARY_SECONDS: f64 = 0.8;
/// `media.timeline.SENTENCE_CONTINUATION_PAUSE_SECONDS`.
const SENTENCE_CONTINUATION_PAUSE_SECONDS: f64 = 2.5;

/// Disfluencies removed by filler cleanup; not a reason to pull context in.
const FILLER_TOKENS: [&str; 6] = ["um", "uh", "uhh", "uhm", "umm", "hmm"];

/// Openings that need the previous sentence before a new viewer can follow.
const WEAK_OPENERS: [&str; 23] = [
    "like",
    "dude",
    "yeah",
    "yes",
    "yep",
    "yup",
    "well",
    "um",
    "uh",
    "uhh",
    "right",
    "okay",
    "ok",
    "exactly",
    "totally",
    "absolutely",
    "hmm",
    "he",
    "she",
    "they",
    "them",
    "him",
    "her",
];

const BACK_REFERENCES: [&str; 13] = [
    "we mentioned",
    "i mentioned",
    "you mentioned",
    "as i said",
    "like i said",
    "i said",
    "we said",
    "before we started",
    "that point",
    "that sentiment",
    "he made",
    "she made",
    "they made",
];

const DANGLING_CONJUNCTIONS: [&str; 12] = [
    "but", "and", "or", "nor", "because", "cause", "plus", "also", "aber", "und", "oder", "denn",
];

const DANGLING_ES: [&str; 7] = ["pero", "y", "e", "o", "porque", "además", "tampoco"];
const DANGLING_PT: [&str; 6] = ["mas", "e", "ou", "porque", "porém", "também"];
const DANGLING_FR: [&str; 5] = ["mais", "et", "ou", "car", "puis"];
const DANGLING_IT: [&str; 7] = ["ma", "e", "ed", "o", "oppure", "però", "anche"];
const DANGLING_NL: [&str; 4] = ["maar", "en", "of", "want"];
const DANGLING_RO: [&str; 13] = [
    "dar", "și", "şi", "si", "sau", "iar", "însă", "insa", "fiindcă", "fiindca", "deoarece",
    "căci", "caci",
];
const DANGLING_ID: [&str; 6] = ["tapi", "tetapi", "dan", "atau", "karena", "namun"];

/// "So" usually opens a real claim; only these continuations count as dangling.
const DANGLING_PHRASES: [&str; 7] = [
    "so the main reason",
    "so the reason",
    "so that's why",
    "so that is why",
    "that's why",
    "which is why",
    "which means",
];

/// What to do about a clip's opening.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpeningReview {
    /// `"fragment"` or `"dangling"`.
    pub issue: Option<String>,
    /// Whole-second label to store as the new start when the opening is trimmed.
    pub start: Option<i64>,
    /// Where the kept speech begins.
    pub first_word_start: Option<f64>,
    pub skipped_text: String,
    /// Ask for a lower hook score.
    pub penalise: bool,
}

/// Lowercase and drop everything but word characters and apostrophes.
pub fn normalize_token(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '\'')
        .collect()
}

/// `media.timeline` normalization: only ASCII letters, digits, and apostrophe.
fn normalize_opening_token(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '\'')
        .collect()
}

fn content_tokens(words: &[&str]) -> Vec<String> {
    words
        .iter()
        .map(|word| normalize_token(word))
        .filter(|token| !token.is_empty() && !FILLER_TOKENS.contains(&token.as_str()))
        .collect()
}

/// Renderer terminal punctuation: `.`/`!`/`?` optionally followed by closers.
pub fn ends_sentence(text: &str) -> bool {
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b'"' | b'\'' | b')' | b']' | b'}') {
        end -= 1;
    }
    end > 0 && matches!(bytes[end - 1], b'.' | b'!' | b'?')
}

/// Group word indices into sentences on terminal punctuation.
pub fn split_sentences(texts: &[&str]) -> Vec<Vec<usize>> {
    let mut sentences: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        current.push(index);
        if ends_sentence(text) {
            sentences.push(current);
            current = Vec::new();
        }
    }
    if !current.is_empty() {
        sentences.push(current);
    }
    sentences
}

fn base_language(language: Option<&str>) -> Option<String> {
    let language = language?.trim().to_lowercase().replace('-', "_");
    Some(language.split('_').next().unwrap_or("").to_string())
}

fn dangling_conjunctions(language: Option<&str>) -> &'static [&'static str] {
    match base_language(language).as_deref() {
        Some("es") => &DANGLING_ES,
        Some("pt") => &DANGLING_PT,
        Some("fr") => &DANGLING_FR,
        Some("it") => &DANGLING_IT,
        Some("nl") => &DANGLING_NL,
        Some("ro") => &DANGLING_RO,
        Some("id") => &DANGLING_ID,
        _ => &DANGLING_CONJUNCTIONS,
    }
}

/// Whether a sentence opens by continuing something the viewer did not hear.
pub fn is_dangling(tokens: &[String], language: Option<&str>) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    if dangling_conjunctions(language).contains(&first.as_str()) {
        return true;
    }
    let phrase = tokens.iter().take(6).cloned().collect::<Vec<_>>().join(" ");
    DANGLING_PHRASES
        .iter()
        .any(|prefix| phrase.starts_with(prefix))
}

fn leading_fragment_count(sentence_tokens: &[Vec<String>]) -> usize {
    let mut short = 0;
    for tokens in sentence_tokens {
        if tokens.len() > OPENING_FRAGMENT_MAX_WORDS {
            break;
        }
        short += 1;
    }
    if short == 0 || short == sentence_tokens.len() {
        return 0;
    }
    if short == 1 && sentence_tokens[0].len() > 1 {
        // "Here's why." before a full sentence is a hook, not banter.
        return 0;
    }
    short
}

/// `(sentences to skip, issue, whether a long dangling sentence remains)`.
fn classify(
    sentence_tokens: &[Vec<String>],
    language: Option<&str>,
) -> (usize, Option<&'static str>, bool) {
    let mut skip = leading_fragment_count(sentence_tokens);
    let mut issue = if skip > 0 { Some("fragment") } else { None };
    let mut dangling_long = false;
    if skip < sentence_tokens.len() && is_dangling(&sentence_tokens[skip], language) {
        if issue.is_none() {
            issue = Some("dangling");
        }
        if sentence_tokens[skip].len() <= OPENING_DANGLING_TRIM_MAX_WORDS {
            skip += 1;
        } else {
            dangling_long = true;
        }
    }
    (skip, issue, dangling_long)
}

/// Classify an opening from text alone (no word timings available).
pub fn opening_text_issue(text: &str, language: Option<&str>) -> Option<String> {
    let texts: Vec<&str> = text.split_whitespace().collect();
    let sentences = split_sentences(&texts);
    if sentences.is_empty() {
        return None;
    }
    let tokens: Vec<Vec<String>> = sentences
        .iter()
        .map(|sentence| {
            let words: Vec<&str> = sentence.iter().map(|&index| texts[index]).collect();
            content_tokens(&words)
        })
        .collect();
    classify(&tokens, language).1.map(ToOwned::to_owned)
}

fn word_ends_sentence(text: &str) -> bool {
    ends_sentence(text)
}

/// Whether `words[index]` starts a sentence (punctuation or a clear pause).
fn word_starts_sentence(words: &[Word], index: usize, pause_seconds: f64) -> bool {
    if index == 0 {
        return true;
    }
    let previous = &words[index - 1];
    if word_ends_sentence(&previous.text) {
        return true;
    }
    let gap = words[index].start - previous.end;
    if gap < pause_seconds {
        return false;
    }
    if gap < SENTENCE_CONTINUATION_PAUSE_SECONDS && carries_on_in_lower_case(words, index) {
        return false;
    }
    true
}

/// Whether the first letter is lowercase. Scripts without case never are.
fn starts_lowercase(text: &str) -> bool {
    for character in text.trim().chars() {
        if character.is_alphabetic() {
            return character.is_lowercase();
        }
        if character.is_numeric() {
            return false;
        }
    }
    false
}

fn carries_on_in_lower_case(words: &[Word], index: usize) -> bool {
    if !starts_lowercase(&words[index].text) {
        return false;
    }
    let start = index.saturating_sub(40);
    let end = (index + 20).min(words.len());
    words[start..end]
        .iter()
        .any(|word| word_ends_sentence(&word.text))
}

/// Index of the word a clip starting near `position` should open on.
pub fn sentence_start_word_index(
    words: &[Word],
    position: f64,
    window_seconds: f64,
) -> Option<usize> {
    for (index, word) in words.iter().enumerate() {
        let word_start = word.start;
        if word_start < position - 0.02 {
            continue;
        }
        if word_start >= position + 1.0 {
            break;
        }
        if word_starts_sentence(words, index, SENTENCE_PAUSE_BOUNDARY_SECONDS) {
            return Some(index);
        }
    }

    let first_index = words.iter().position(|word| word.end > position + 0.05)?;
    if words[first_index].start > position + window_seconds {
        return None;
    }

    let mut index = first_index;
    while !word_starts_sentence(words, index, SENTENCE_PAUSE_BOUNDARY_SECONDS) {
        if words[index - 1].start < position - window_seconds {
            return Some(first_index);
        }
        index -= 1;
    }
    Some(index)
}

fn opening_phrase(words: &[Word], index: usize) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut cursor = index;
    while cursor < words.len() && tokens.len() < 12 {
        tokens.push(normalize_opening_token(&words[cursor].text));
        if word_ends_sentence(&words[cursor].text) {
            break;
        }
        cursor += 1;
    }
    tokens
        .into_iter()
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn content_word_index(words: &[Word], index: usize) -> usize {
    let mut cursor = index;
    while cursor < words.len() {
        let token = normalize_opening_token(&words[cursor].text);
        if !FILLER_TOKENS.contains(&token.as_str()) || word_ends_sentence(&words[cursor].text) {
            return cursor;
        }
        cursor += 1;
    }
    index
}

/// Whether this sentence starts on an agreement, a pronoun, or a back-reference.
fn opening_is_weak(words: &[Word], index: usize) -> bool {
    if index >= words.len() {
        return false;
    }
    let content = content_word_index(words, index);
    let first = normalize_opening_token(&words[content].text);
    if WEAK_OPENERS.contains(&first.as_str()) {
        return true;
    }
    let phrase = opening_phrase(words, content);
    BACK_REFERENCES
        .iter()
        .any(|reference| phrase.contains(reference))
}

/// Whole-second label the renderer snaps onto `words[target_index]`.
pub fn opening_label_seconds(words: &[Word], target_index: usize) -> Option<i64> {
    let floor = words[target_index].start.floor() as i64;
    [floor, floor + 1].into_iter().find(|&label| {
        sentence_start_word_index(words, label as f64, CLIP_START_SNAP_WINDOW_SECONDS)
            == Some(target_index)
    })
}

/// Decide how to repair the opening of a clip.
pub fn review_opening(
    words: &[Word],
    clip_start: f64,
    clip_end: f64,
    min_duration: f64,
    max_trim_seconds: f64,
    language: Option<&str>,
) -> OpeningReview {
    let Some(opening) =
        sentence_start_word_index(words, clip_start, CLIP_START_SNAP_WINDOW_SECONDS)
    else {
        return OpeningReview::default();
    };

    let body: Vec<usize> = (opening..words.len())
        .filter(|&index| words[index].start < clip_end)
        .collect();
    if body.is_empty() {
        return OpeningReview::default();
    }

    let body_texts: Vec<&str> = body
        .iter()
        .map(|&index| words[index].text.as_str())
        .collect();
    let sentences: Vec<Vec<usize>> = split_sentences(&body_texts)
        .iter()
        .map(|sentence| sentence.iter().map(|&local| body[local]).collect())
        .collect();
    let tokens: Vec<Vec<String>> = sentences
        .iter()
        .map(|sentence| {
            let words: Vec<&str> = sentence
                .iter()
                .map(|&index| words[index].text.as_str())
                .collect();
            content_tokens(&words)
        })
        .collect();

    let (skip, issue, dangling_long) = classify(&tokens, language);
    let Some(issue) = issue else {
        return OpeningReview::default();
    };
    if skip == 0 {
        return OpeningReview {
            issue: Some(issue.to_string()),
            penalise: true,
            ..OpeningReview::default()
        };
    }

    let skipped: Vec<usize> = sentences[..skip]
        .iter()
        .flat_map(|sentence| sentence.iter().copied())
        .collect();
    let skipped_text = skipped
        .iter()
        .map(|&index| words[index].text.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    let mut label = None;
    if skip < sentences.len() && skip <= OPENING_MAX_TRIM_SENTENCES {
        let target = sentences[skip][0];
        let target_start = words[target].start;
        if skipped.len() <= OPENING_MAX_TRIM_WORDS
            && target_start - words[opening].start <= max_trim_seconds
            && clip_end - target_start >= min_duration
            // The renderer would rewind a weak opening straight back into what
            // was skipped.
            && !opening_is_weak(words, target)
            && (dangling_long || !is_dangling(&tokens[skip], language))
        {
            label = opening_label_seconds(words, target);
        }
    }

    match label {
        None => OpeningReview {
            issue: Some(issue.to_string()),
            start: None,
            first_word_start: None,
            skipped_text,
            penalise: true,
        },
        Some(label) => OpeningReview {
            issue: Some(issue.to_string()),
            start: Some(label),
            first_word_start: Some(words[sentences[skip][0]].start),
            skipped_text,
            penalise: dangling_long,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(rows: &[(i64, i64, &str)]) -> Vec<Word> {
        rows.iter()
            .map(|&(start, end, text)| Word::new(text, start as f64 / 1000.0, end as f64 / 1000.0))
            .collect()
    }

    // Gordon Ramsay scrambled eggs, clip "Never season your eggs" (00:05-00:43).
    const EGGS: [(i64, i64, &str); 16] = [
        (4615, 4824, "please."),
        (5001, 5756, "Where's—"),
        (5998, 6416, "Tyler?"),
        (6577, 6770, "No."),
        (7348, 7445, "No?"),
        (14563, 14595, "Ah!"),
        (17215, 17504, "So"),
        (17731, 18021, "never"),
        (18021, 18183, "ever"),
        (18183, 18441, "season"),
        (18441, 18570, "eggs"),
        (18586, 18844, "before"),
        (18844, 18909, "you"),
        (18909, 19006, "cook"),
        (19006, 19135, "them,"),
        (19167, 19506, "okay?"),
    ];

    // Huberman interview, clip opening on "Catharsis." (33:28-34:17).
    const CATHARSIS: [(i64, i64, &str); 8] = [
        (2006960, 2007361, "advice."),
        (2008532, 2009221, "Catharsis."),
        (2009895, 2009959, "You"),
        (2010071, 2010264, "can"),
        (2010777, 2010985, "try"),
        (2011033, 2011130, "to"),
        (2011338, 2011595, "write"),
        (2011675, 2012028, "down"),
    ];

    // Fireship React in 100 Seconds, clip opening "But the main reason..." (01:09-01:50).
    const REACT: [(i64, i64, &str); 20] = [
        (67921, 68242, "common"),
        (68242, 68354, "use"),
        (68402, 68771, "cases."),
        (69044, 69204, "But"),
        (69204, 69269, "the"),
        (69269, 69413, "main"),
        (69461, 69750, "reason"),
        (69750, 69782, "you"),
        (69782, 69926, "might"),
        (69926, 70070, "want"),
        (70070, 70135, "to"),
        (70151, 70247, "use"),
        (70247, 70776, "React"),
        (70808, 70872, "is"),
        (70888, 71033, "not"),
        (71033, 71129, "the"),
        (71129, 71418, "library"),
        (71450, 72075, "itself,"),
        (74321, 74593, "React"),
        (74593, 75074, "itself"),
    ];

    #[test]
    fn lead_in_banter_moves_the_start_to_the_promised_rule() {
        let words = words(&EGGS);
        let review = review_opening(&words, 5.0, 43.0, 15.0, OPENING_MAX_TRIM_SECONDS, None);

        assert_eq!(review.issue.as_deref(), Some("fragment"));
        assert_eq!(review.skipped_text, "Where's— Tyler? No. No? Ah!");
        assert_eq!(review.start, Some(17));
        assert_eq!(review.first_word_start, Some(17.215));
        assert!(!review.penalise);
        let snapped = sentence_start_word_index(&words, review.start.unwrap() as f64, 3.0)
            .expect("renderer snaps the new label");
        assert_eq!(words[snapped].text, "So");
    }

    #[test]
    fn lone_one_word_answer_is_trimmed() {
        let words = words(&CATHARSIS);
        let review = review_opening(
            &words,
            33.0 * 60.0 + 28.0,
            34.0 * 60.0 + 17.0,
            15.0,
            OPENING_MAX_TRIM_SECONDS,
            None,
        );

        assert_eq!(review.issue.as_deref(), Some("fragment"));
        assert_eq!(review.skipped_text, "Catharsis.");
        assert_eq!(review.start, Some(33 * 60 + 29));
        let snapped = sentence_start_word_index(&words, review.start.unwrap() as f64, 3.0)
            .expect("renderer snaps the new label");
        assert_eq!(words[snapped].text, "You");
    }

    #[test]
    fn long_dangling_conjunction_is_penalised_not_cut() {
        let review = review_opening(
            &words(&REACT),
            69.0,
            110.0,
            15.0,
            OPENING_MAX_TRIM_SECONDS,
            None,
        );

        assert_eq!(review.issue.as_deref(), Some("dangling"));
        assert_eq!(review.start, None);
        assert!(review.penalise);
    }

    #[test]
    fn trim_is_refused_when_the_clip_would_get_too_short() {
        let review = review_opening(
            &words(&EGGS),
            5.0,
            30.0,
            15.0,
            OPENING_MAX_TRIM_SECONDS,
            None,
        );

        assert_eq!(review.start, None);
        assert!(review.penalise);
    }

    #[test]
    fn previous_sentence_tail_inside_the_label_second_is_not_a_fragment() {
        let words = words(&[
            (586100, 586900, "of"),
            (587100, 587500, "light."),
            (587600, 587800, "I"),
            (587800, 588000, "had"),
            (588000, 588300, "a"),
            (588300, 588900, "discussion."),
        ]);
        assert_eq!(
            review_opening(&words, 587.0, 626.0, 15.0, OPENING_MAX_TRIM_SECONDS, None).issue,
            None
        );
    }

    #[test]
    fn short_hook_sentence_before_a_full_one_is_kept() {
        let words = words(&[
            (1000, 1300, "Here's"),
            (1300, 1600, "why."),
            (1700, 1900, "Eggs"),
            (1900, 2100, "keep"),
            (2100, 2400, "cooking."),
        ]);
        assert_eq!(
            review_opening(&words, 1.0, 40.0, 15.0, OPENING_MAX_TRIM_SECONDS, None).issue,
            None
        );
    }

    #[test]
    fn label_falls_back_to_the_next_second_when_needed() {
        let words = words(&[
            (10000, 10200, "No."),
            (10400, 10600, "So"),
            (10600, 11400, "listen"),
            (11400, 11800, "closely."),
        ]);
        assert_eq!(opening_label_seconds(&words, 1), Some(11));
    }

    #[test]
    fn text_only_classification() {
        assert_eq!(
            opening_text_issue(
                "Where's— Tyler? No. No? Ah! So never ever season eggs",
                None
            )
            .as_deref(),
            Some("fragment")
        );
        assert_eq!(
            opening_text_issue(
                "But the main reason you might want to use React is the ecosystem.",
                None
            )
            .as_deref(),
            Some("dangling")
        );
        assert_eq!(
            opening_text_issue(
                "So never ever season eggs before you cook them, okay?",
                None
            ),
            None
        );
    }

    /// One earlier sentence, then `text`, from `start` seconds at `pace`.
    fn spoken_words(text: &str, start: f64, pace: f64) -> Vec<Word> {
        let mut words: Vec<Word> = "Antes disso nada."
            .split_whitespace()
            .enumerate()
            .map(|(position, token)| {
                let position = position as f64;
                Word::new(token, 8.0 + position * 0.3, 8.0 + position * 0.3 + 0.25)
            })
            .collect();
        for (position, token) in text.split_whitespace().enumerate() {
            let begin = start + position as f64 * pace;
            words.push(Word::new(token, begin, begin + pace * 0.8));
        }
        words
    }

    fn long_tail() -> String {
        ["Depois vem uma frase completa que fecha a ideia toda."; 8].join(" ")
    }

    #[test]
    fn a_conjunction_opening_is_recognised_in_the_transcripts_language() {
        for (language, opening) in [
            ("pt", "Mas isso muda tudo o que a gente pensava antes."),
            ("es", "Pero eso cambia todo lo que pensábamos antes."),
            ("ro", "Dar asta schimbă tot ce credeam noi înainte."),
            (
                "id",
                "Tapi itu mengubah semua yang kami pikirkan sebelumnya.",
            ),
            ("fr", "Mais cela change tout ce que nous pensions avant."),
        ] {
            let words = spoken_words(&format!("{opening} {}", long_tail()), 10.0, 0.35);
            let end = words.last().unwrap().end;
            assert_eq!(
                review_opening(&words, 10.0, end, 15.0, OPENING_MAX_TRIM_SECONDS, None).issue,
                None,
                "{language}: English and German words apply without a language"
            );
            let review = review_opening(
                &words,
                10.0,
                end,
                15.0,
                OPENING_MAX_TRIM_SECONDS,
                Some(language),
            );
            assert_eq!(review.issue.as_deref(), Some("dangling"), "{language}");
            assert!(review.penalise, "{language}");
            assert_eq!(review.start, None, "{language}");
            assert_eq!(
                opening_text_issue(opening, Some(language)).as_deref(),
                Some("dangling"),
                "{language}"
            );
        }
    }

    #[test]
    fn a_short_conjunction_sentence_is_trimmed_in_the_transcripts_language() {
        let words = spoken_words(&format!("Mas não foi assim. {}", long_tail()), 10.0, 0.35);
        let end = words.last().unwrap().end;
        let review = review_opening(
            &words,
            10.0,
            end,
            15.0,
            OPENING_MAX_TRIM_SECONDS,
            Some("pt_br"),
        );
        assert_eq!(review.issue.as_deref(), Some("dangling"));
        assert_eq!(review.skipped_text, "Mas não foi assim.");
        assert!(review.start.is_some_and(|start| start > 10));
    }

    #[test]
    fn a_word_that_is_a_conjunction_in_another_language_is_left_alone() {
        let portuguese = "O mercado mudou muito depressa neste ano inteiro.";
        assert_eq!(opening_text_issue(portuguese, Some("pt")), None);
        assert_eq!(
            opening_text_issue("O cambiamos el plan entero ahora mismo.", Some("es")).as_deref(),
            Some("dangling")
        );
        let english = "But the main reason you might want to use it is the ecosystem.";
        assert_eq!(
            opening_text_issue(english, Some("en")),
            opening_text_issue(english, None)
        );
        assert_eq!(
            opening_text_issue(english, Some("en")).as_deref(),
            Some("dangling")
        );
        assert_eq!(
            opening_text_issue(
                "Aber der Hauptgrund ist ein ganz anderer gewesen.",
                Some("de")
            )
            .as_deref(),
            Some("dangling")
        );
    }
}
