//! Caption template definitions for animated subtitles.
//!
//! The legacy catalogue (`CAPTION_TEMPLATES`) drives ASS captions and is the
//! only one the default `/caption-templates` response lists. The animated
//! catalogue (`FX_CAPTION_TEMPLATES_DICT`) drives dynamic edits; it is kept
//! separate so iterators over the legacy templates never leak FX styles.

use serde_json::{json, Map, Value};

/// Every animation the renderer understands.
pub const ANIMATIONS: [&str; 5] = ["none", "karaoke", "pop", "fade", "bounce"];

/// A caption style. Legacy templates leave the FX-only fields at their `false`
/// / `None` defaults.
#[derive(Debug, Clone, Copy)]
pub struct CaptionTemplate {
    pub name: &'static str,
    pub description: &'static str,
    pub font_family: &'static str,
    pub font_size: i64,
    pub font_color: &'static str,
    pub highlight_color: &'static str,
    pub emphasis_color: Option<&'static str>,
    pub stroke_color: Option<&'static str>,
    pub stroke_width: i64,
    pub background: bool,
    pub background_color: Option<&'static str>,
    pub word_box: bool,
    pub word_box_color: Option<&'static str>,
    pub animation: &'static str,
    pub word_pop: bool,
    pub emoji: bool,
    pub uppercase: bool,
    pub shadow: bool,
    pub glow: bool,
    pub max_words_per_line: i64,
    pub position_y: f64,
    /// Dynamic-edit styles only.
    pub fx: bool,
    /// Legacy template whose ASS captions replace this style without fx-core.
    pub ass_fallback: Option<&'static str>,
    pub needs_face: bool,
    pub needs_matte: bool,
    /// Unlisted FX styles still render for stored tasks but are never offered.
    pub hidden: bool,
}

impl CaptionTemplate {
    #[allow(clippy::too_many_arguments)]
    const fn legacy(
        name: &'static str,
        description: &'static str,
        font_family: &'static str,
        font_size: i64,
        font_color: &'static str,
        highlight_color: &'static str,
        emphasis_color: Option<&'static str>,
        stroke_color: Option<&'static str>,
        stroke_width: i64,
        background: bool,
        background_color: Option<&'static str>,
        word_box: bool,
        word_box_color: Option<&'static str>,
        animation: &'static str,
        word_pop: bool,
        emoji: bool,
        uppercase: bool,
        shadow: bool,
        glow: bool,
        max_words_per_line: i64,
        position_y: f64,
    ) -> Self {
        Self {
            name,
            description,
            font_family,
            font_size,
            font_color,
            highlight_color,
            emphasis_color,
            stroke_color,
            stroke_width,
            background,
            background_color,
            word_box,
            word_box_color,
            animation,
            word_pop,
            emoji,
            uppercase,
            shadow,
            glow,
            max_words_per_line,
            position_y,
            fx: false,
            ass_fallback: None,
            needs_face: false,
            needs_matte: false,
            hidden: false,
        }
    }

    /// Fill the FX-only fields of a dynamic-edit style.
    #[allow(clippy::too_many_arguments)]
    const fn with_fx(
        mut self,
        hidden: bool,
        ass_fallback: &'static str,
        needs_face: bool,
        needs_matte: bool,
    ) -> Self {
        self.fx = true;
        self.hidden = hidden;
        self.ass_fallback = Some(ass_fallback);
        self.needs_face = needs_face;
        self.needs_matte = needs_matte;
        self
    }
}

/// The seven legacy templates, in their public order.
pub const LEGACY_TEMPLATES: [(&str, CaptionTemplate); 7] = [
    (
        "default",
        CaptionTemplate::legacy(
            "Default",
            "Punchy word-by-word captions with a pop highlight and emojis",
            "THEBOLDFONT",
            32,
            "#FFFFFF",
            "#FFE000",
            Some("#FFE000"),
            Some("#000000"),
            3,
            false,
            None,
            false,
            None,
            "karaoke",
            true,
            true,
            false,
            true,
            false,
            4,
            0.80,
        ),
    ),
    (
        "hormozi",
        CaptionTemplate::legacy(
            "Hormozi",
            "Bold green highlight with a pill behind the active word",
            "THEBOLDFONT",
            32,
            "#FFFFFF",
            "#00FF66",
            Some("#FFE000"),
            Some("#000000"),
            4,
            false,
            None,
            true,
            Some("#00BF49"),
            "karaoke",
            true,
            true,
            true,
            true,
            false,
            3,
            0.74,
        ),
    ),
    (
        "mrbeast",
        CaptionTemplate::legacy(
            "MrBeast",
            "Large yellow text with red pop highlights and emojis",
            "THEBOLDFONT",
            34,
            "#FFFF00",
            "#FF2D2D",
            Some("#FFFFFF"),
            Some("#000000"),
            5,
            false,
            None,
            false,
            None,
            "karaoke",
            true,
            true,
            true,
            true,
            false,
            3,
            0.70,
        ),
    ),
    (
        "minimal",
        CaptionTemplate::legacy(
            "Minimal",
            "Clean, subtle captions with a soft background",
            "TikTokSans-Regular",
            26,
            "#FFFFFF",
            "#FFFFFF",
            None,
            None,
            0,
            true,
            Some("#00000080"),
            false,
            None,
            "fade",
            false,
            false,
            false,
            false,
            false,
            6,
            0.82,
        ),
    ),
    (
        "tiktok",
        CaptionTemplate::legacy(
            "TikTok",
            "TikTok-style with pink pop highlights",
            "TikTokSans-Bold",
            28,
            "#FFFFFF",
            "#FE2C55",
            Some("#FE2C55"),
            Some("#000000"),
            3,
            false,
            None,
            false,
            None,
            "karaoke",
            true,
            true,
            false,
            true,
            false,
            4,
            0.78,
        ),
    ),
    (
        "neon",
        CaptionTemplate::legacy(
            "Neon",
            "Glowing neon text with magenta highlights",
            "THEBOLDFONT",
            30,
            "#00FFFF",
            "#FF00FF",
            Some("#FF00FF"),
            Some("#002A6B"),
            2,
            false,
            None,
            false,
            None,
            "karaoke",
            true,
            false,
            false,
            false,
            true,
            4,
            0.76,
        ),
    ),
    (
        "podcast",
        CaptionTemplate::legacy(
            "Podcast",
            "Professional podcast-style captions",
            "TikTokSans-Regular",
            28,
            "#FFFFFF",
            "#FFB800",
            Some("#FFB800"),
            Some("#1A1A1A"),
            2,
            true,
            Some("#1A1A1ACC"),
            false,
            None,
            "karaoke",
            false,
            false,
            false,
            false,
            false,
            5,
            0.80,
        ),
    ),
];

/// The nine animated styles, in contract order.
pub const FX_TEMPLATES: [(&str, CaptionTemplate); 9] = [
    (
        "marker_circle",
        CaptionTemplate::legacy(
            "Marker Circle",
            "Clean captions with hand-drawn circles, underlines and arrows on the key words",
            "TikTokSans-Bold",
            30,
            "#FFFFFF",
            "#FF3B30",
            Some("#FF3B30"),
            Some("#000000"),
            3,
            false,
            None,
            false,
            None,
            "pop",
            true,
            false,
            false,
            true,
            false,
            3,
            0.78,
        )
        .with_fx(true, "default", false, false),
    ),
    (
        "emoji_drop",
        CaptionTemplate::legacy(
            "Emoji Drop",
            "Words appear as they're spoken, with an emoji under the key moments",
            "Poppins-ExtraBold",
            30,
            "#FFFFFF",
            "#FFD23F",
            Some("#FFD23F"),
            Some("#000000"),
            3,
            false,
            None,
            false,
            None,
            "none",
            true,
            false,
            false,
            true,
            false,
            3,
            0.55,
        )
        .with_fx(false, "tiktok", false, false),
    ),
    (
        "slam",
        CaptionTemplate::legacy(
            "Slam",
            "Huge keywords slam onto the screen with a punch",
            "THEBOLDFONT",
            34,
            "#FFFFFF",
            "#FFE000",
            Some("#FFE000"),
            Some("#000000"),
            4,
            false,
            None,
            false,
            None,
            "pop",
            true,
            false,
            true,
            true,
            false,
            3,
            0.74,
        )
        .with_fx(true, "mrbeast", false, false),
    ),
    (
        "behind_head",
        CaptionTemplate::legacy(
            "Behind Head",
            "One giant word appears behind the speaker on the big moments",
            "TikTokSans-Bold",
            28,
            "#FFFFFF",
            "#FFD54A",
            Some("#FFD54A"),
            None,
            0,
            false,
            None,
            false,
            None,
            "fade",
            false,
            false,
            false,
            true,
            false,
            4,
            0.55,
        )
        .with_fx(false, "minimal", true, true),
    ),
    (
        "stat_counter",
        CaptionTemplate::legacy(
            "Stat Counter",
            "Spoken numbers count up on screen and stamp into place",
            "Poppins-ExtraBold",
            30,
            "#FFFFFF",
            "#00E676",
            Some("#00E676"),
            None,
            0,
            false,
            None,
            false,
            None,
            "pop",
            true,
            false,
            false,
            true,
            false,
            4,
            0.78,
        )
        .with_fx(true, "hormozi", false, false),
    ),
    (
        "kinetic_stack",
        CaptionTemplate::legacy(
            "Kinetic Stack",
            "The hook stacks up the screen in bold rows of mixed sizes",
            "THEBOLDFONT",
            32,
            "#FFFFFF",
            "#FFE000",
            Some("#FFE000"),
            Some("#000000"),
            4,
            false,
            None,
            false,
            None,
            "bounce",
            true,
            false,
            true,
            true,
            false,
            3,
            0.74,
        )
        .with_fx(true, "mrbeast", false, false),
    ),
    (
        "decode_glitch",
        CaptionTemplate::legacy(
            "Decode Glitch",
            "Letters scramble and lock into place with a digital glitch",
            "TikTokSans-Bold",
            28,
            "#FFFFFF",
            "#00F0FF",
            Some("#00F0FF"),
            Some("#000000"),
            2,
            false,
            None,
            false,
            None,
            "fade",
            false,
            false,
            true,
            true,
            false,
            3,
            0.78,
        )
        .with_fx(true, "neon", false, false),
    ),
    (
        "highlighter_swipe",
        CaptionTemplate::legacy(
            "Highlighter",
            "Words appear as they're spoken; the key word lands in a solid colour box",
            "Poppins-ExtraBold",
            30,
            "#FFFFFF",
            "#34FD87",
            Some("#34FD87"),
            None,
            0,
            true,
            Some("#170904D9"),
            false,
            None,
            "none",
            false,
            false,
            false,
            false,
            false,
            3,
            0.55,
        )
        .with_fx(false, "minimal", false, false),
    ),
    (
        "face_doodles",
        CaptionTemplate::legacy(
            "Face Doodles",
            "Hand-drawn sparkles, horns and arrows that follow the speaker's face",
            "TikTokSans-Bold",
            30,
            "#FFFFFF",
            "#FFD23F",
            Some("#FFD23F"),
            Some("#000000"),
            3,
            false,
            None,
            false,
            None,
            "karaoke",
            true,
            false,
            false,
            true,
            false,
            3,
            0.78,
        )
        .with_fx(true, "default", true, false),
    ),
];

fn nullable_str(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |value| json!(value))
}

fn template_map(template: &CaptionTemplate) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("name".to_string(), json!(template.name));
    map.insert("description".to_string(), json!(template.description));
    map.insert("font_family".to_string(), json!(template.font_family));
    map.insert("font_size".to_string(), json!(template.font_size));
    map.insert("font_color".to_string(), json!(template.font_color));
    map.insert(
        "highlight_color".to_string(),
        json!(template.highlight_color),
    );
    map.insert(
        "emphasis_color".to_string(),
        nullable_str(template.emphasis_color),
    );
    map.insert(
        "stroke_color".to_string(),
        nullable_str(template.stroke_color),
    );
    map.insert("stroke_width".to_string(), json!(template.stroke_width));
    map.insert("background".to_string(), json!(template.background));
    map.insert(
        "background_color".to_string(),
        nullable_str(template.background_color),
    );
    map.insert("word_box".to_string(), json!(template.word_box));
    map.insert(
        "word_box_color".to_string(),
        nullable_str(template.word_box_color),
    );
    map.insert("animation".to_string(), json!(template.animation));
    map.insert("word_pop".to_string(), json!(template.word_pop));
    map.insert("emoji".to_string(), json!(template.emoji));
    map.insert("uppercase".to_string(), json!(template.uppercase));
    map.insert("shadow".to_string(), json!(template.shadow));
    map.insert("glow".to_string(), json!(template.glow));
    map.insert(
        "max_words_per_line".to_string(),
        json!(template.max_words_per_line),
    );
    map.insert("position_y".to_string(), json!(template.position_y));
    if template.fx {
        map.insert("fx".to_string(), json!(true));
        map.insert(
            "ass_fallback".to_string(),
            nullable_str(template.ass_fallback),
        );
        map.insert("needs_face".to_string(), json!(template.needs_face));
        map.insert("needs_matte".to_string(), json!(template.needs_matte));
        if template.hidden {
            map.insert("hidden".to_string(), json!(true));
        }
    }
    map
}

fn find_legacy(name: &str) -> Option<&'static CaptionTemplate> {
    LEGACY_TEMPLATES
        .iter()
        .find(|(id, _)| *id == name)
        .map(|(_, template)| template)
}

fn find_fx(name: &str) -> Option<&'static CaptionTemplate> {
    FX_TEMPLATES
        .iter()
        .find(|(id, _)| *id == name)
        .map(|(_, template)| template)
}

/// Resolve a template id. Legacy ids win, then animated ids, then default.
pub fn get_template(template_name: &str) -> Map<String, Value> {
    let template = find_legacy(template_name)
        .or_else(|| find_fx(template_name))
        .unwrap_or(&LEGACY_TEMPLATES[0].1);
    template_map(template)
}

/// The legacy catalogue, in display order.
pub fn get_all_templates() -> &'static [(&'static str, CaptionTemplate)] {
    &LEGACY_TEMPLATES
}

/// The legacy template ids, in display order.
pub fn get_template_names() -> Vec<&'static str> {
    LEGACY_TEMPLATES.iter().map(|(id, _)| *id).collect()
}

/// What an animated template needs from the picture.
pub fn template_requires(template: &CaptionTemplate) -> Vec<&'static str> {
    if template.needs_matte {
        vec!["matte"]
    } else if template.needs_face {
        vec!["face"]
    } else {
        Vec::new()
    }
}

fn info_entry(id: &'static str, template: &CaptionTemplate) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("id".to_string(), json!(id));
    entry.insert("name".to_string(), json!(template.name));
    entry.insert("description".to_string(), json!(template.description));
    entry.insert("animation".to_string(), json!(template.animation));
    entry.insert("font_family".to_string(), json!(template.font_family));
    entry.insert("font_size".to_string(), json!(template.font_size));
    entry.insert("font_color".to_string(), json!(template.font_color));
    entry.insert(
        "highlight_color".to_string(),
        json!(template.highlight_color),
    );
    entry
}

/// Template info for the API response.
///
/// The legacy list is unchanged. `include_fx` appends the listed animated
/// templates with their `requires`; unlisted styles are never listed but
/// `get_template` still resolves them for stored tasks.
pub fn get_template_info(include_fx: bool) -> Vec<Value> {
    let mut info: Vec<Value> = LEGACY_TEMPLATES
        .iter()
        .map(|(id, template)| Value::Object(info_entry(id, template)))
        .collect();
    if include_fx {
        info.extend(
            FX_TEMPLATES
                .iter()
                .filter(|(_, template)| !template.hidden)
                .map(|(id, template)| {
                    let mut entry = info_entry(id, template);
                    entry.insert("fx".to_string(), json!(true));
                    entry.insert("requires".to_string(), json!(template_requires(template)));
                    Value::Object(entry)
                }),
        );
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    const FX_ONLY_KEYS: [&str; 4] = ["fx", "ass_fallback", "needs_face", "needs_matte"];

    fn is_hex6(value: &str) -> bool {
        value.len() == 7
            && value.starts_with('#')
            && value[1..].chars().all(|ch| ch.is_ascii_hexdigit())
    }

    fn is_hex6_or_8(value: &str) -> bool {
        (value.len() == 7 || value.len() == 9)
            && value.starts_with('#')
            && value[1..].chars().all(|ch| ch.is_ascii_hexdigit())
    }

    #[test]
    fn fx_catalogue_matches_the_contract_ids_in_order() {
        let ids: Vec<&str> = FX_TEMPLATES.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids,
            vec![
                "marker_circle",
                "emoji_drop",
                "slam",
                "behind_head",
                "stat_counter",
                "kinetic_stack",
                "decode_glitch",
                "highlighter_swipe",
                "face_doodles",
            ]
        );
    }

    #[test]
    fn legacy_catalogue_and_its_iterators_stay_the_seven_legacy_templates() {
        assert_eq!(
            get_template_names(),
            vec!["default", "hormozi", "mrbeast", "minimal", "tiktok", "neon", "podcast",]
        );
        assert_eq!(get_all_templates().len(), 7);
        assert_eq!(get_template_info(false).len(), 7);
        for (id, template) in &LEGACY_TEMPLATES {
            for key in FX_ONLY_KEYS {
                assert!(!get_template(id).contains_key(key), "{id} has {key}");
            }
            assert!(!template.fx);
        }
        for (fx_id, _) in &FX_TEMPLATES {
            assert!(find_legacy(fx_id).is_none(), "{fx_id} leaked into legacy");
        }
    }

    #[test]
    fn each_fx_template_follows_the_design_table() {
        let spec = [
            (
                "marker_circle",
                "default",
                false,
                false,
                "TikTokSans-Bold",
                "pop",
            ),
            (
                "emoji_drop",
                "tiktok",
                false,
                false,
                "Poppins-ExtraBold",
                "none",
            ),
            ("slam", "mrbeast", false, false, "THEBOLDFONT", "pop"),
            (
                "behind_head",
                "minimal",
                true,
                true,
                "TikTokSans-Bold",
                "fade",
            ),
            (
                "stat_counter",
                "hormozi",
                false,
                false,
                "Poppins-ExtraBold",
                "pop",
            ),
            (
                "kinetic_stack",
                "mrbeast",
                false,
                false,
                "THEBOLDFONT",
                "bounce",
            ),
            (
                "decode_glitch",
                "neon",
                false,
                false,
                "TikTokSans-Bold",
                "fade",
            ),
            (
                "highlighter_swipe",
                "minimal",
                false,
                false,
                "Poppins-ExtraBold",
                "none",
            ),
            (
                "face_doodles",
                "default",
                true,
                false,
                "TikTokSans-Bold",
                "karaoke",
            ),
        ];
        for (id, fallback, needs_face, needs_matte, font, animation) in spec {
            let template = find_fx(id).unwrap();
            assert!(template.fx);
            assert_eq!(template.ass_fallback, Some(fallback));
            assert!(find_legacy(fallback).is_some());
            assert_eq!(template.needs_face, needs_face);
            assert_eq!(template.needs_matte, needs_matte);
            assert_eq!(template.font_family, font);
            assert_eq!(template.animation, animation);
            assert!(!template.emoji, "libass never injects emoji for {id}");
        }
    }

    #[test]
    fn each_fx_template_carries_valid_legacy_fields() {
        for (id, template) in &FX_TEMPLATES {
            assert!(!template.name.is_empty());
            assert!(!template.description.is_empty());
            assert!(is_hex6(template.font_color));
            assert!(is_hex6(template.highlight_color));
            assert!(template.emphasis_color.is_none_or(is_hex6));
            match template.stroke_color {
                None => assert_eq!(template.stroke_width, 0),
                Some(color) => {
                    assert!(is_hex6(color));
                    assert!(template.stroke_width > 0);
                }
            }
            if template.background {
                assert!(template.background_color.is_some_and(is_hex6_or_8));
            }
            assert!((1..=8).contains(&template.max_words_per_line));
            assert!((0.5..=0.95).contains(&template.position_y));
            assert!((20..=40).contains(&template.font_size));
            assert!(ANIMATIONS.contains(&template.animation));
            let expected_hidden =
                !matches!(*id, "highlighter_swipe" | "emoji_drop" | "behind_head");
            assert_eq!(template.hidden, expected_hidden);
        }
    }

    #[test]
    fn get_template_for_legacy_ids_is_unchanged() {
        for (id, template) in &LEGACY_TEMPLATES {
            let resolved = get_template(id);
            assert_eq!(resolved["name"], json!(template.name));
            assert_eq!(resolved["animation"], json!(template.animation));
            assert_eq!(resolved["font_size"], json!(template.font_size));
            assert!(!resolved.contains_key("fx"));
        }
    }

    #[test]
    fn get_template_finds_fx_ids() {
        for (id, template) in &FX_TEMPLATES {
            let resolved = get_template(id);
            assert_eq!(resolved["fx"], json!(true));
            assert_eq!(resolved["name"], json!(template.name));
            assert_eq!(resolved["needs_face"], json!(template.needs_face));
        }
    }

    #[test]
    fn unknown_ids_still_fall_back_to_default() {
        assert_eq!(get_template("nope"), get_template("default"));
        assert!(!get_template("nope").contains_key("fx"));
    }

    #[test]
    fn template_info_appends_fx_entries_only_when_asked() {
        let legacy = get_template_info(false);
        let with_fx = get_template_info(true);
        assert_eq!(with_fx[..legacy.len()], legacy[..]);
        let extra = &with_fx[legacy.len()..];
        let ids: Vec<&str> = extra
            .iter()
            .map(|entry| entry["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["emoji_drop", "behind_head", "highlighter_swipe"]);

        for entry in extra {
            assert_eq!(entry["fx"], json!(true));
            let keys: Vec<&str> = entry
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            let mut expected = vec![
                "id",
                "name",
                "description",
                "animation",
                "font_family",
                "font_size",
                "font_color",
                "highlight_color",
                "fx",
                "requires",
            ];
            expected.sort_unstable();
            let mut keys = keys;
            keys.sort_unstable();
            assert_eq!(keys, expected);
        }

        let behind = extra
            .iter()
            .find(|entry| entry["id"] == json!("behind_head"))
            .unwrap();
        assert_eq!(behind["requires"], json!(["matte"]));
        let emoji = extra
            .iter()
            .find(|entry| entry["id"] == json!("emoji_drop"))
            .unwrap();
        assert_eq!(emoji["requires"], json!([]));
    }

    #[test]
    fn template_requires_maps_flags() {
        assert_eq!(
            template_requires(find_fx("behind_head").unwrap()),
            vec!["matte"]
        );
        assert_eq!(
            template_requires(find_fx("face_doodles").unwrap()),
            vec!["face"]
        );
        assert!(template_requires(find_fx("slam").unwrap()).is_empty());
    }
}
