//! Contextual emoji + keyword-emphasis annotation for burned captions.
//!
//! The annotation is deterministic (no randomness) so the same clip always
//! renders identically, and emoji frequency is rate-limited so captions stay
//! tasteful rather than spammy.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

/// Curated keyword -> emoji map. Keys are normalized (lowercase, alphanumeric).
/// Lookup also tries a naive singular form, so "ideas"/"dollars" still match.
const EMOJI_KEYWORD_PAIRS: &[(&str, &str)] = &[
    // money / business
    ("money", "💰"),
    ("cash", "💵"),
    ("dollar", "💵"),
    ("dollars", "💵"),
    ("rich", "🤑"),
    ("wealth", "💰"),
    ("wealthy", "💰"),
    ("millionaire", "🤑"),
    ("billionaire", "🤑"),
    ("million", "💰"),
    ("billion", "💰"),
    ("profit", "📈"),
    ("revenue", "📈"),
    ("income", "💵"),
    ("salary", "💸"),
    ("price", "🏷️"),
    ("cost", "💲"),
    ("free", "🆓"),
    ("invest", "📊"),
    ("investment", "📊"),
    ("investing", "📊"),
    ("stock", "📈"),
    ("stocks", "📈"),
    ("crypto", "🪙"),
    ("bitcoin", "₿"),
    ("business", "💼"),
    ("company", "🏢"),
    ("startup", "🚀"),
    ("deal", "🤝"),
    ("sale", "🛒"),
    ("buy", "🛒"),
    ("sell", "💸"),
    ("bank", "🏦"),
    ("tax", "🧾"),
    ("taxes", "🧾"),
    ("budget", "📒"),
    ("save", "🏦"),
    ("savings", "🏦"),
    ("debt", "💳"),
    ("fund", "💰"),
    // growth / success / winning
    ("growth", "📈"),
    ("grow", "📈"),
    ("growing", "📈"),
    ("scale", "📊"),
    ("success", "🏆"),
    ("successful", "🏆"),
    ("win", "🏆"),
    ("winning", "🏆"),
    ("winner", "🥇"),
    ("won", "🏆"),
    ("goal", "🎯"),
    ("goals", "🎯"),
    ("target", "🎯"),
    ("achieve", "✅"),
    ("result", "✅"),
    ("results", "✅"),
    ("best", "🥇"),
    ("first", "🥇"),
    ("top", "⬆️"),
    ("champion", "🏆"),
    ("level", "🆙"),
    ("upgrade", "⬆️"),
    ("boost", "🚀"),
    ("rocket", "🚀"),
    // ideas / mind / learning
    ("idea", "💡"),
    ("ideas", "💡"),
    ("think", "🤔"),
    ("thinking", "🤔"),
    ("thought", "💭"),
    ("smart", "🧠"),
    ("genius", "🧠"),
    ("brain", "🧠"),
    ("mind", "🧠"),
    ("learn", "📚"),
    ("learning", "📚"),
    ("study", "📚"),
    ("school", "🎓"),
    ("knowledge", "🧠"),
    ("lesson", "📖"),
    ("book", "📖"),
    ("books", "📚"),
    ("read", "📖"),
    ("question", "❓"),
    ("answer", "💡"),
    ("secret", "🤫"),
    ("truth", "💯"),
    ("fact", "📌"),
    ("facts", "💯"),
    ("remember", "🧠"),
    ("focus", "🎯"),
    ("discover", "🔍"),
    ("research", "🔬"),
    // emotion / hype
    ("love", "❤️"),
    ("loved", "❤️"),
    ("heart", "❤️"),
    ("amazing", "🤩"),
    ("incredible", "🤯"),
    ("insane", "🤯"),
    ("crazy", "🤯"),
    ("wow", "😮"),
    ("shocking", "😱"),
    ("scary", "😱"),
    ("fear", "😱"),
    ("happy", "😄"),
    ("happiness", "😄"),
    ("sad", "😢"),
    ("angry", "😡"),
    ("fire", "🔥"),
    ("hot", "🔥"),
    ("lit", "🔥"),
    ("cool", "😎"),
    ("perfect", "👌"),
    ("beautiful", "😍"),
    ("favorite", "⭐"),
    ("epic", "🤩"),
    ("magic", "✨"),
    ("powerful", "💪"),
    ("power", "⚡"),
    ("strong", "💪"),
    ("energy", "⚡"),
    ("stop", "✋"),
    ("warning", "⚠️"),
    ("danger", "⚠️"),
    ("boom", "💥"),
    ("explode", "💥"),
    // time
    ("time", "⏰"),
    ("today", "📅"),
    ("tomorrow", "📅"),
    ("now", "⏰"),
    ("fast", "⚡"),
    ("quick", "⚡"),
    ("quickly", "⚡"),
    ("instantly", "⚡"),
    ("minute", "⏱️"),
    ("minutes", "⏱️"),
    ("hour", "⏰"),
    ("hours", "⏰"),
    ("day", "📅"),
    ("days", "📅"),
    ("year", "📆"),
    ("years", "📆"),
    ("future", "🔮"),
    ("forever", "♾️"),
    ("deadline", "⏳"),
    // people / social
    ("people", "👥"),
    ("team", "🤝"),
    ("family", "👨‍👩‍👧"),
    ("friend", "🫂"),
    ("friends", "🫂"),
    ("everyone", "🙌"),
    ("everybody", "🙌"),
    ("you", "👉"),
    ("audience", "👀"),
    ("followers", "📲"),
    ("subscribe", "🔔"),
    ("viral", "📈"),
    ("famous", "🌟"),
    ("customer", "🛍️"),
    ("customers", "🛍️"),
    ("boss", "💼"),
    ("leader", "🫡"),
    // work / hustle / health
    ("work", "💼"),
    ("working", "💼"),
    ("hustle", "💪"),
    ("grind", "💪"),
    ("effort", "💪"),
    ("hard", "💪"),
    ("build", "🛠️"),
    ("building", "🏗️"),
    ("create", "🎨"),
    ("creating", "🎨"),
    ("health", "🏥"),
    ("healthy", "🥗"),
    ("food", "🍽️"),
    ("eat", "🍴"),
    ("gym", "🏋️"),
    ("workout", "🏋️"),
    ("muscle", "💪"),
    ("sleep", "😴"),
    ("water", "💧"),
    ("run", "🏃"),
    ("running", "🏃"),
    // tech / world
    ("ai", "🤖"),
    ("robot", "🤖"),
    ("tech", "💻"),
    ("technology", "💻"),
    ("computer", "💻"),
    ("phone", "📱"),
    ("internet", "🌐"),
    ("online", "🌐"),
    ("data", "📊"),
    ("code", "👨‍💻"),
    ("world", "🌍"),
    ("earth", "🌍"),
    ("global", "🌍"),
    ("space", "🚀"),
    ("science", "🔬"),
    ("game", "🎮"),
    ("games", "🎮"),
    ("music", "🎵"),
    ("video", "🎬"),
    ("movie", "🎬"),
    ("car", "🚗"),
    ("house", "🏠"),
    ("home", "🏠"),
    ("travel", "✈️"),
    ("light", "💡"),
    ("key", "🔑"),
];

/// Superlatives, absolutes and hype words that anchor a sentence.
const POWER_WORDS: [&str; 59] = [
    "never",
    "always",
    "everything",
    "nothing",
    "everyone",
    "nobody",
    "anyone",
    "best",
    "worst",
    "most",
    "biggest",
    "huge",
    "massive",
    "tiny",
    "every",
    "only",
    "first",
    "last",
    "free",
    "now",
    "today",
    "instantly",
    "forever",
    "guaranteed",
    "proven",
    "secret",
    "truth",
    "fact",
    "literally",
    "actually",
    "exactly",
    "must",
    "need",
    "stop",
    "warning",
    "danger",
    "critical",
    "key",
    "important",
    "remember",
    "mistake",
    "wrong",
    "right",
    "perfect",
    "ultimate",
    "powerful",
    "insane",
    "crazy",
    "incredible",
    "amazing",
    "shocking",
    "viral",
    "million",
    "billion",
    "thousand",
    "percent",
    "double",
    "triple",
    "ten",
];

fn base_map() -> &'static HashMap<&'static str, &'static str> {
    static BASE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    BASE.get_or_init(|| EMOJI_KEYWORD_PAIRS.iter().copied().collect())
}

/// One AI-provided `{"keyword", "emoji"}` cue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmojiCue {
    pub keyword: String,
    pub emoji: String,
}

impl EmojiCue {
    pub fn new(keyword: impl Into<String>, emoji: impl Into<String>) -> Self {
        Self {
            keyword: keyword.into(),
            emoji: emoji.into(),
        }
    }
}

/// Options for [`annotate_caption_words`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmojiOptions {
    pub enable_emoji: bool,
    pub enable_emphasis: bool,
    pub max_emojis: usize,
    pub min_word_gap: i64,
    pub repeat_gap: i64,
}

impl Default for EmojiOptions {
    fn default() -> Self {
        Self {
            enable_emoji: true,
            enable_emphasis: true,
            max_emojis: 8,
            min_word_gap: 3,
            repeat_gap: 8,
        }
    }
}

/// Lowercase a word and strip surrounding punctuation.
pub fn normalize_token(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '%')
        .collect()
}

/// Very small naive singular form for plural keyword matching.
fn singularize(token: &str) -> String {
    let length = token.chars().count();
    if length > 4 && token.ends_with("ies") {
        return format!("{}y", &token[..token.len() - 3]);
    }
    if length > 4 && token.ends_with("es") && !token.ends_with("ses") {
        return token[..token.len() - 2].to_string();
    }
    if length > 3 && token.ends_with('s') && !token.ends_with("ss") {
        return token[..token.len() - 1].to_string();
    }
    token.to_string()
}

fn lookup_emoji(token: &str, lookup: &HashMap<String, String>) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    if let Some(emoji) = lookup.get(token) {
        return Some(emoji.clone());
    }
    let singular = singularize(token);
    if singular != token {
        if let Some(emoji) = lookup.get(&singular) {
            return Some(emoji.clone());
        }
    }
    None
}

/// Merge the built-in emoji map with optional AI-provided cues.
///
/// AI cues take precedence and can introduce contextual emojis the static map
/// doesn't cover.
pub fn build_emoji_lookup(ai_cues: Option<&[EmojiCue]>) -> HashMap<String, String> {
    let mut lookup: HashMap<String, String> = base_map()
        .iter()
        .map(|(keyword, emoji)| ((*keyword).to_string(), (*emoji).to_string()))
        .collect();
    if let Some(ai_cues) = ai_cues {
        for cue in ai_cues {
            let keyword = normalize_token(&cue.keyword);
            let emoji = cue.emoji.trim().to_string();
            if !keyword.is_empty() && !emoji.is_empty() {
                lookup.insert(keyword, emoji);
            }
        }
    }
    lookup
}

/// Annotate a clip's word list with emojis and emphasis flags.
///
/// Returns `(emoji_by_index, emphasis_indices)` keyed by index into `words`.
///
/// - Emoji placement is rate-limited: at most `max_emojis` per clip, no two
///   emojis within `min_word_gap` words, and the same emoji is not reused
///   within `repeat_gap` words.
/// - Emphasis is set for emoji words, recognised power words, and numeric /
///   percentage tokens (e.g. "10x", "90%").
pub fn annotate_caption_words<S: AsRef<str>>(
    words: &[S],
    ai_cues: Option<&[EmojiCue]>,
    options: &EmojiOptions,
) -> (BTreeMap<usize, String>, BTreeSet<usize>) {
    let mut emoji_by_index = BTreeMap::new();
    let mut emphasis_indices = BTreeSet::new();
    if words.is_empty() {
        return (emoji_by_index, emphasis_indices);
    }

    let lookup = if options.enable_emoji {
        build_emoji_lookup(ai_cues)
    } else {
        HashMap::new()
    };

    let mut last_emoji_word = -(options.min_word_gap + 1);
    let mut recent_emoji: HashMap<String, i64> = HashMap::new();
    let mut emoji_count = 0usize;

    for (index, word) in words.iter().enumerate() {
        let token = normalize_token(word.as_ref());
        if token.is_empty() {
            continue;
        }

        let is_number = token.bytes().any(|byte| byte.is_ascii_digit());
        let emoji = if options.enable_emoji {
            lookup_emoji(&token, &lookup)
        } else {
            None
        };

        // Emphasis: emoji words, power words, and numbers/percentages.
        if options.enable_emphasis
            && (emoji.is_some() || POWER_WORDS.contains(&token.as_str()) || is_number)
        {
            emphasis_indices.insert(index);
        }

        let Some(emoji) = emoji else {
            continue;
        };
        if emoji_count >= options.max_emojis {
            continue;
        }
        let index = index as i64;
        if index - last_emoji_word < options.min_word_gap {
            continue;
        }
        let previous = recent_emoji
            .get(&emoji)
            .copied()
            .unwrap_or(-(options.repeat_gap + 1));
        if index - previous < options.repeat_gap {
            continue;
        }

        emoji_by_index.insert(index as usize, emoji.clone());
        emphasis_indices.insert(index as usize);
        last_emoji_word = index;
        recent_emoji.insert(emoji, index);
        emoji_count += 1;
    }

    (emoji_by_index, emphasis_indices)
}

/// Build cues from a JSON array of `{"keyword", "emoji"}` objects.
pub fn cues_from_values(values: Option<&[Value]>) -> Vec<EmojiCue> {
    values
        .unwrap_or(&[])
        .iter()
        .filter_map(|value| {
            let map: &Map<String, Value> = value.as_object()?;
            let keyword = map.get("keyword").map(value_to_text).unwrap_or_default();
            let emoji = map.get("emoji").map(value_to_text).unwrap_or_default();
            Some(EmojiCue { keyword, emoji })
        })
        .collect()
}

fn value_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn annotate(words: &[&str]) -> (BTreeMap<usize, String>, BTreeSet<usize>) {
        annotate_caption_words(words, None, &EmojiOptions::default())
    }

    #[test]
    fn normalize_strips_punctuation_but_keeps_percentages() {
        assert_eq!(normalize_token("Money!"), "money");
        assert_eq!(normalize_token("90%"), "90%");
        assert_eq!(normalize_token("Café"), "caf");
        assert_eq!(normalize_token("..."), "");
    }

    #[test]
    fn lookup_matches_plurals_via_the_singular_form() {
        let lookup = build_emoji_lookup(None);
        assert_eq!(lookup_emoji("ideas", &lookup).as_deref(), Some("💡"));
        assert_eq!(lookup_emoji("dollars", &lookup).as_deref(), Some("💵"));
        assert_eq!(lookup_emoji("money", &lookup).as_deref(), Some("💰"));
        assert_eq!(lookup_emoji("nonsense", &lookup), None);
    }

    #[test]
    fn ai_cues_override_the_static_map() {
        let cues = [EmojiCue::new("Money", "🪙")];
        let lookup = build_emoji_lookup(Some(&cues));
        assert_eq!(lookup.get("money").map(String::as_str), Some("🪙"));
        // Contextual cues can add words the static map does not cover.
        let cues = [EmojiCue::new("sesame", "🥯")];
        let lookup = build_emoji_lookup(Some(&cues));
        assert_eq!(lookup_emoji("sesame", &lookup).as_deref(), Some("🥯"));
    }

    #[test]
    fn emoji_placement_is_rate_limited() {
        let (emojis, emphasis) = annotate(&["money", "time", "money"]);
        assert_eq!(emojis.len(), 1);
        assert_eq!(emojis.get(&0).map(String::as_str), Some("💰"));
        // Every emoji-eligible word is emphasised even when not placed.
        assert_eq!(emphasis.into_iter().collect::<Vec<_>>(), vec![0, 1, 2]);
    }

    #[test]
    fn the_same_emoji_is_not_reused_within_the_repeat_gap() {
        let options = EmojiOptions {
            min_word_gap: 0,
            repeat_gap: 8,
            ..EmojiOptions::default()
        };
        let words = ["money", "cash", "money", "cash", "money"];
        let (emojis, _) = annotate_caption_words(&words, None, &options);
        // 💰 (money) and 💵 (cash) differ, so consecutive repeats alternate.
        assert_eq!(emojis.get(&0).map(String::as_str), Some("💰"));
        assert_eq!(emojis.get(&1).map(String::as_str), Some("💵"));
        // Third "money" is within 8 words of the first.
        assert!(!emojis.contains_key(&2));
        assert!(!emojis.contains_key(&4));
    }

    #[test]
    fn max_emojis_caps_density() {
        let options = EmojiOptions {
            max_emojis: 2,
            min_word_gap: 0,
            repeat_gap: 0,
            ..EmojiOptions::default()
        };
        let words = ["money", "time", "fire", "car"];
        let (emojis, _) = annotate_caption_words(&words, None, &options);
        assert_eq!(emojis.len(), 2);
        assert_eq!(emojis.keys().copied().collect::<Vec<_>>(), vec![0, 1]);
    }

    #[test]
    fn power_words_and_numbers_are_emphasised_without_an_emoji() {
        let (emojis, emphasis) = annotate(&["never", "10x", "90%", "ordinary"]);
        assert!(emojis.is_empty());
        assert_eq!(emphasis.into_iter().collect::<Vec<_>>(), vec![0, 1, 2]);
    }

    #[test]
    fn disabling_emoji_also_drops_emoji_only_emphasis() {
        let options = EmojiOptions {
            enable_emoji: false,
            ..EmojiOptions::default()
        };
        let (emojis, emphasis) = annotate_caption_words(&["money", "never"], None, &options);
        assert!(emojis.is_empty());
        // "money" is only emphasised through its emoji; "never" is a power word.
        assert_eq!(emphasis.into_iter().collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn disabling_emphasis_keeps_the_placed_emojis() {
        let options = EmojiOptions {
            enable_emphasis: false,
            ..EmojiOptions::default()
        };
        let (emojis, emphasis) = annotate_caption_words(&["money", "never"], None, &options);
        assert_eq!(emojis.get(&0).map(String::as_str), Some("💰"));
        // Placed emojis still carry emphasis; the flag only disables word/number emphasis.
        assert_eq!(emphasis.into_iter().collect::<Vec<_>>(), vec![0]);
    }

    #[test]
    fn empty_words_produce_nothing() {
        let (emojis, emphasis) = annotate(&[]);
        assert!(emojis.is_empty());
        assert!(emphasis.is_empty());
    }

    #[test]
    fn cues_can_be_built_from_json() {
        let values = vec![serde_json::json!({"keyword": "Money", "emoji": "🪙"})];
        let cues = cues_from_values(Some(&values));
        assert_eq!(cues, vec![EmojiCue::new("Money", "🪙")]);
        assert!(cues_from_values(None).is_empty());
    }
}
