//! Dynamic edits contracts (`edit_fx/contracts.py` + `edit_fx/settings.py`).
//!
//! What the user picked for a clip: a stored `EditStyle` (tasks.edit_style),
//! the menu `GET /tasks/edit-styles` publishes, and the two readers. API input
//! is strict (a bad value is a 422 before any charge); persisted data is read
//! leniently so a value written by a newer deploy never breaks a page.

use serde_json::{json, Map, Value};

pub const EDIT_FX_VERSION: &str = "fx-v2";
pub const INTENSITIES: [&str; 4] = ["off", "subtle", "bold", "max"];
pub const MOODS: [&str; 7] = [
    "hype",
    "chill",
    "dramatic",
    "funny",
    "inspiring",
    "dark",
    "aggressive",
];
/// `auto` plus every mood, for the music bed.
pub const MUSIC_MOODS: [&str; 8] = [
    "auto",
    "hype",
    "chill",
    "dramatic",
    "funny",
    "inspiring",
    "dark",
    "aggressive",
];
pub const GRADES: [&str; 7] = [
    "none",
    "punchy",
    "warm",
    "teal_orange",
    "noir",
    "vhs",
    "dream",
];
pub const GRADES_WITH_AUTO: [&str; 8] = [
    "auto",
    "none",
    "punchy",
    "warm",
    "teal_orange",
    "noir",
    "vhs",
    "dream",
];
pub const CENSORS: [&str; 4] = ["off", "bleep", "bleep_bar", "bleep_pixelate"];
/// The animated styles offered in catalogues and pickers. Unlisted ids stay
/// valid for stored tasks and API callers but are never offered.
pub const LISTED_FX_CAPTION_TEMPLATES: [&str; 3] =
    ["highlighter_swipe", "emoji_drop", "behind_head"];

/// What the user picked. Stored in `tasks.edit_style` as only the non-default
/// keys; `NULL`/`{}` is off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditStyle {
    pub intensity: String,
    pub sfx: bool,
    pub music: bool,
    pub music_mood: String,
    pub zooms: bool,
    pub shake: bool,
    pub transitions: bool,
    pub speed: bool,
    pub censor: String,
    pub grade: String,
    pub grain: bool,
    pub progress_bar: bool,
    pub loop_ending: bool,
    pub wait_for_it: bool,
    pub reactions: bool,
}

impl Default for EditStyle {
    fn default() -> Self {
        Self {
            intensity: "off".to_string(),
            sfx: true,
            music: true,
            music_mood: "auto".to_string(),
            zooms: true,
            shake: true,
            transitions: true,
            speed: true,
            censor: "bleep_bar".to_string(),
            grade: "auto".to_string(),
            grain: false,
            progress_bar: false,
            loop_ending: false,
            wait_for_it: true,
            reactions: false,
        }
    }
}

impl EditStyle {
    pub fn active(&self) -> bool {
        self.intensity != "off"
    }

    /// Canonical stored form: sorted, only non-default keys, `intensity`
    /// always present when active. `{}` when off.
    pub fn to_json(&self) -> Map<String, Value> {
        let mut payload = Map::new();
        if !self.active() {
            return payload;
        }
        let defaults = EditStyle::default();
        let pairs: [(&str, Value); 15] = [
            ("censor", json!(self.censor)),
            ("grade", json!(self.grade)),
            ("grain", json!(self.grain)),
            ("intensity", json!(self.intensity)),
            ("loop_ending", json!(self.loop_ending)),
            ("music", json!(self.music)),
            ("music_mood", json!(self.music_mood)),
            ("progress_bar", json!(self.progress_bar)),
            ("reactions", json!(self.reactions)),
            ("sfx", json!(self.sfx)),
            ("shake", json!(self.shake)),
            ("speed", json!(self.speed)),
            ("transitions", json!(self.transitions)),
            ("wait_for_it", json!(self.wait_for_it)),
            ("zooms", json!(self.zooms)),
        ];
        for (key, value) in pairs {
            let is_default = match key {
                "censor" => self.censor == defaults.censor,
                "grain" => self.grain == defaults.grain,
                "grade" => self.grade == defaults.grade,
                "loop_ending" => self.loop_ending == defaults.loop_ending,
                "music" => self.music == defaults.music,
                "music_mood" => self.music_mood == defaults.music_mood,
                "progress_bar" => self.progress_bar == defaults.progress_bar,
                "reactions" => self.reactions == defaults.reactions,
                "sfx" => self.sfx == defaults.sfx,
                "shake" => self.shake == defaults.shake,
                "speed" => self.speed == defaults.speed,
                "transitions" => self.transitions == defaults.transitions,
                "wait_for_it" => self.wait_for_it == defaults.wait_for_it,
                "zooms" => self.zooms == defaults.zooms,
                "intensity" => false,
                _ => false,
            };
            if !is_default {
                payload.insert(key.to_string(), value);
            }
        }
        payload
    }

    /// The settings menu for `GET /tasks/edit-styles`, in declaration order.
    pub fn schema() -> Vec<Value> {
        vec![
            json!({"key": "sfx", "type": "bool", "default": true}),
            json!({"key": "music", "type": "bool", "default": true}),
            json!({"key": "music_mood", "type": "enum", "default": "auto", "choices": MUSIC_MOODS}),
            json!({"key": "zooms", "type": "bool", "default": true}),
            json!({"key": "shake", "type": "bool", "default": true}),
            json!({"key": "transitions", "type": "bool", "default": true}),
            json!({"key": "speed", "type": "bool", "default": true}),
            json!({"key": "censor", "type": "enum", "default": "bleep_bar", "choices": CENSORS}),
            json!({"key": "grade", "type": "enum", "default": "auto", "choices": GRADES_WITH_AUTO}),
            json!({"key": "grain", "type": "bool", "default": false}),
            json!({"key": "progress_bar", "type": "bool", "default": false}),
            json!({"key": "loop_ending", "type": "bool", "default": false}),
            json!({"key": "wait_for_it", "type": "bool", "default": true}),
            json!({"key": "reactions", "type": "bool", "default": false}),
        ]
    }

    /// Every default except `intensity`, as `GET /tasks/edit-styles` returns it.
    pub fn defaults_json() -> Map<String, Value> {
        json!({
            "sfx": true,
            "music": true,
            "music_mood": "auto",
            "zooms": true,
            "shake": true,
            "transitions": true,
            "speed": true,
            "censor": "bleep_bar",
            "grade": "auto",
            "grain": false,
            "progress_bar": false,
            "loop_ending": false,
            "wait_for_it": true,
            "reactions": false,
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }
}

/// An `edit_style` request value the API rejects (422 `INVALID_EDIT_STYLE`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EditStyleError(pub String);

/// Strict API reader: `None`/`{}` is off; a non-object, unknown key or bad
/// type/value is an error.
pub fn parse_edit_style(raw: Option<&Value>) -> Result<EditStyle, EditStyleError> {
    let Value::Object(raw) = (match raw {
        None | Some(Value::Null) => return Ok(EditStyle::default()),
        Some(value) => value,
    }) else {
        return Err(EditStyleError("edit_style must be an object".to_string()));
    };
    if raw.is_empty() {
        return Ok(EditStyle::default());
    }

    let known = KNOWN_KEYS;
    let mut unknown: Vec<String> = raw
        .keys()
        .filter(|key| !known.contains(&key.as_str()))
        .cloned()
        .collect();
    unknown.sort();
    if !unknown.is_empty() {
        return Err(EditStyleError(format!(
            "Unknown edit_style setting: {}",
            unknown.join(", ")
        )));
    }

    let mut style = EditStyle::default();
    let mut problems: Vec<&str> = Vec::new();
    for (key, value) in raw {
        match apply_field(&mut style, key, value) {
            Ok(()) => {}
            Err(()) => problems.push(key.as_str()),
        }
    }
    if !problems.is_empty() {
        problems.sort_unstable();
        problems.dedup();
        return Err(EditStyleError(format!(
            "Invalid edit_style setting: {}",
            problems.join(", ")
        )));
    }
    Ok(style)
}

/// Lenient reader for persisted data. Never fails: unknown keys are dropped
/// and an invalid value falls back to that key's default.
pub fn read_edit_style(raw: Option<&Value>) -> EditStyle {
    let parsed = match raw {
        None | Some(Value::Null) => return EditStyle::default(),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(value) => value,
            Err(_) => return EditStyle::default(),
        },
        Some(value) => value.clone(),
    };
    let Value::Object(map) = parsed else {
        return EditStyle::default();
    };
    let mut style = EditStyle::default();
    for (key, value) in &map {
        if KNOWN_KEYS.contains(&key.as_str()) {
            let _ = apply_field(&mut style, key, value);
        }
    }
    style
}

/// True when reactions can be resolved here: `REACTIONS_PROVIDER=giphy` and a
/// GIPHY key.
pub fn reactions_available(reactions_provider: &str, giphy_api_key: Option<&str>) -> bool {
    reactions_provider.eq_ignore_ascii_case("giphy")
        && giphy_api_key.is_some_and(|key| !key.trim().is_empty())
}

const KNOWN_KEYS: [&str; 15] = [
    "intensity",
    "sfx",
    "music",
    "music_mood",
    "zooms",
    "shake",
    "transitions",
    "speed",
    "censor",
    "grade",
    "grain",
    "progress_bar",
    "loop_ending",
    "wait_for_it",
    "reactions",
];

fn bool_field(value: &Value) -> Result<bool, ()> {
    value.as_bool().ok_or(())
}

fn enum_field(value: &Value, choices: &[&str]) -> Result<String, ()> {
    let text = value.as_str().ok_or(())?;
    if choices.contains(&text) {
        Ok(text.to_string())
    } else {
        Err(())
    }
}

fn apply_field(style: &mut EditStyle, key: &str, value: &Value) -> Result<(), ()> {
    match key {
        "intensity" => style.intensity = enum_field(value, &INTENSITIES)?,
        "sfx" => style.sfx = bool_field(value)?,
        "music" => style.music = bool_field(value)?,
        "music_mood" => style.music_mood = enum_field(value, &MUSIC_MOODS)?,
        "zooms" => style.zooms = bool_field(value)?,
        "shake" => style.shake = bool_field(value)?,
        "transitions" => style.transitions = bool_field(value)?,
        "speed" => style.speed = bool_field(value)?,
        "censor" => style.censor = enum_field(value, &CENSORS)?,
        "grade" => style.grade = enum_field(value, &GRADES_WITH_AUTO)?,
        "grain" => style.grain = bool_field(value)?,
        "progress_bar" => style.progress_bar = bool_field(value)?,
        "loop_ending" => style.loop_ending = bool_field(value)?,
        "wait_for_it" => style.wait_for_it = bool_field(value)?,
        "reactions" => style.reactions = bool_field(value)?,
        _ => return Err(()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_stores_nothing_and_keeps_every_default() {
        assert_eq!(EditStyle::default().to_json(), Map::new());
        assert_eq!(parse_edit_style(None).unwrap(), EditStyle::default());
        assert_eq!(
            parse_edit_style(Some(&json!({}))).unwrap(),
            EditStyle::default()
        );
    }

    #[test]
    fn active_style_stores_only_non_defaults_sorted() {
        let style = parse_edit_style(Some(&json!({
            "intensity": "bold",
            "grain": true,
            "music": false
        })))
        .unwrap();
        let stored = style.to_json();
        let keys: Vec<&String> = stored.keys().collect();
        assert_eq!(keys, vec!["grain", "intensity", "music"]);
        assert_eq!(stored["intensity"], "bold");
        assert_eq!(stored["grain"], true);
        assert_eq!(stored["music"], false);
    }

    #[test]
    fn strict_reader_rejects_unknown_keys_and_bad_values() {
        let unknown = parse_edit_style(Some(&json!({"future_toggle": true}))).unwrap_err();
        assert_eq!(
            unknown.to_string(),
            "Unknown edit_style setting: future_toggle"
        );

        let bad = parse_edit_style(Some(&json!({
            "intensity": "loud",
            "grain": "yes"
        })))
        .unwrap_err();
        assert_eq!(
            bad.to_string(),
            "Invalid edit_style setting: grain, intensity"
        );

        assert_eq!(
            parse_edit_style(Some(&json!("bold")))
                .unwrap_err()
                .to_string(),
            "edit_style must be an object"
        );
    }

    #[test]
    fn lenient_reader_drops_unknown_keys_and_bad_values() {
        let style = read_edit_style(Some(&json!({
            "intensity": "max",
            "future_toggle": true,
            "grain": "yes"
        })));
        assert_eq!(style.intensity, "max");
        assert!(!style.grain);
        assert!(style.sfx);

        let from_text = read_edit_style(Some(&json!(r#"{"intensity":"subtle"}"#)));
        assert_eq!(from_text.intensity, "subtle");
        assert_eq!(
            read_edit_style(Some(&json!("not json"))),
            EditStyle::default()
        );
    }

    #[test]
    fn schema_lists_every_setting_but_intensity() {
        let schema = EditStyle::schema();
        assert_eq!(schema.len(), 14);
        assert_eq!(schema[0]["key"], "sfx");
        assert_eq!(schema[2]["key"], "music_mood");
        assert_eq!(schema[2]["choices"], json!(MUSIC_MOODS));
        assert_eq!(schema[7]["choices"], json!(CENSORS));
        assert!(schema.iter().all(|entry| entry["key"] != "intensity"));

        let defaults = EditStyle::defaults_json();
        assert_eq!(defaults.len(), 14);
        assert_eq!(defaults["censor"], "bleep_bar");
        assert!(defaults.get("intensity").is_none());
    }

    #[test]
    fn reactions_need_a_provider_and_a_key() {
        assert!(!reactions_available("off", Some("key")));
        assert!(!reactions_available("giphy", None));
        assert!(!reactions_available("giphy", Some("  ")));
        assert!(reactions_available("GIPHY", Some("key")));
    }
}
