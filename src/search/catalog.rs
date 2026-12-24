use crate::i18n::{Label, Language, glyphs, groups};

#[derive(Debug, Clone)]
pub struct GlyphItem {
    pub glyph: &'static str,
    pub category: &'static str,
    label: &'static Label,
    pub flag_iso: Option<&'static str>,
}

impl GlyphItem {
    pub fn name(&self, lang: Language) -> &'static str {
        self.label.name(lang)
    }

    pub fn is_kaomoji(&self) -> bool {
        self.category == "kaomoji"
    }

    pub fn unicode_label(&self, lang: Language) -> String {
        if self.is_kaomoji() {
            return groups::KAOMOJI.name(lang).to_string();
        }
        self.glyph
            .chars()
            .filter(|&c| c != '\u{fe0f}')
            .map(|c| format!("U+{:04X}", c as u32))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn matches(&self, normalized_query: &str, group: &GlyphGroup) -> bool {
        normalized_query.split_whitespace().all(|term| {
            self.glyph.contains(term)
                || self.label.search().contains(term)
                || group.label.search().contains(term)
        })
    }
}

#[derive(Debug, Clone)]
pub struct GlyphGroup {
    pub icon: &'static str,
    label: &'static Label,
    pub items: &'static [GlyphItem],
}

impl GlyphGroup {
    pub fn title(&self, lang: Language) -> &'static str {
        self.label.name(lang)
    }
}

macro_rules! g {
    ($glyph:expr, $cat:expr, $label:ident) => {
        GlyphItem {
            glyph: $glyph,
            category: $cat,
            label: &glyphs::$label,
            flag_iso: None,
        }
    };
    ($glyph:expr, $cat:expr, $label:ident, $iso:expr) => {
        GlyphItem {
            flag_iso: Some($iso),
            ..g!($glyph, $cat, $label)
        }
    };
}

static EMOJI_SMILE: &[GlyphItem] = &[
    g!("😀", "smile", GRINNING_FACE),
    g!("😃", "smile", HAPPY_FACE),
    g!("😄", "smile", BIG_SMILE),
    g!("😁", "smile", BEAMING_FACE),
    g!("😆", "smile", LAUGHING),
    g!("😅", "smile", GRINNING_FACE_WITH_SWEAT),
    g!("🤣", "smile", ROLLING_ON_THE_FLOOR_LAUGHING),
    g!("😂", "smile", TEARS_OF_JOY),
    g!("🙂", "smile", SLIGHTLY_SMILING_FACE),
    g!("🙃", "smile", UPSIDE_DOWN_FACE),
    g!("😉", "smile", WINK),
    g!("😊", "smile", SMILING_EYES),
    g!("😇", "smile", ANGEL),
    g!("🥰", "smile", SMILING_FACE_WITH_HEARTS),
    g!("😍", "smile", HEART_EYES),
    g!("🤩", "smile", STAR_STRUCK),
    g!("😘", "smile", BLOWING_A_KISS),
    g!("😗", "smile", KISS),
    g!("☺️", "smile", SMILING_FACE),
    g!("😚", "smile", KISS_WITH_CLOSED_EYES),
    g!("😋", "smile", YUMMY),
    g!("😛", "smile", FACE_WITH_TONGUE),
    g!("😜", "smile", WINKING_FACE_WITH_TONGUE),
    g!("🤪", "smile", ZANY_FACE),
    g!("🤗", "smile", HUG),
    g!("🤭", "smile", HAND_OVER_MOUTH),
    g!("🤫", "smile", SHUSHING_FACE),
    g!("🤔", "smile", THINKING),
    g!("🤐", "smile", ZIPPER_MOUTH_FACE),
    g!("🤨", "smile", RAISED_EYEBROW),
    g!("😐", "smile", NEUTRAL_FACE),
    g!("😶", "smile", SPEECHLESS),
    g!("🙄", "smile", ROLLING_EYES),
    g!("😏", "smile", SMIRK),
    g!("😴", "smile", SLEEPING),
    g!("😷", "smile", MEDICAL_MASK),
    g!("🥳", "smile", PARTY_FACE),
    g!("😎", "smile", SUNGLASSES),
    g!("🤓", "smile", NERD),
    g!("🧐", "smile", MONOCLE),
    g!("😮", "smile", SURPRISE),
    g!("😳", "smile", FLUSHED),
    g!("🥺", "smile", PLEADING_FACE),
    g!("😢", "smile", CRYING),
    g!("😭", "smile", SOBBING),
    g!("😱", "smile", SCREAMING),
    g!("😡", "smile", ANGRY),
    g!("🤯", "smile", MIND_BLOWN),
];

static EMOJI_HAND: &[GlyphItem] = &[
    g!("👋", "hand", WAVING_HAND),
    g!("🤚", "hand", RAISED_BACK_OF_HAND),
    g!("✋", "hand", RAISED_HAND),
    g!("👌", "hand", OK_HAND),
    g!("🤌", "hand", PINCHED_FINGERS),
    g!("✌️", "hand", VICTORY),
    g!("🤞", "hand", FINGERS_CROSSED),
    g!("🤟", "hand", LOVE_YOU_GESTURE),
    g!("🤘", "hand", SIGN_OF_THE_HORNS),
    g!("🤙", "hand", CALL_ME),
    g!("👈", "hand", POINTING_LEFT),
    g!("👉", "hand", POINTING_RIGHT),
    g!("👆", "hand", POINTING_UP),
    g!("👇", "hand", POINTING_DOWN),
    g!("👍", "hand", THUMBS_UP),
    g!("👎", "hand", THUMBS_DOWN),
    g!("👏", "hand", CLAPPING_HANDS),
    g!("🙌", "hand", RAISING_HANDS),
    g!("🤝", "hand", HANDSHAKE),
    g!("🙏", "hand", FOLDED_HANDS),
    g!("💪", "hand", FLEXED_BICEPS),
    g!("👀", "hand", EYES),
    g!("🧑‍💻", "hand", TECHNOLOGIST),
    g!("🤷", "hand", SHRUG),
];

static EMOJI_LEAF: &[GlyphItem] = &[
    g!("🐶", "leaf", DOG),
    g!("🐱", "leaf", CAT),
    g!("🐭", "leaf", MOUSE),
    g!("🐰", "leaf", RABBIT),
    g!("🦊", "leaf", FOX),
    g!("🐻", "leaf", BEAR),
    g!("🐼", "leaf", PANDA),
    g!("🐨", "leaf", KOALA),
    g!("🐯", "leaf", TIGER),
    g!("🦁", "leaf", LION),
    g!("🐮", "leaf", COW),
    g!("🐷", "leaf", PIG),
    g!("🐸", "leaf", FROG),
    g!("🐵", "leaf", MONKEY),
    g!("🐧", "leaf", PENGUIN),
    g!("🦉", "leaf", OWL),
    g!("🦋", "leaf", BUTTERFLY),
    g!("🐝", "leaf", BEE),
    g!("🐬", "leaf", DOLPHIN),
    g!("🌿", "leaf", HERB),
    g!("🌱", "leaf", SEEDLING),
    g!("🍀", "leaf", CLOVER),
    g!("🌻", "leaf", SUNFLOWER),
    g!("🌷", "leaf", TULIP),
    g!("☀️", "leaf", SUN),
    g!("🌙", "leaf", MOON),
    g!("⭐", "leaf", STAR),
    g!("🌈", "leaf", RAINBOW),
    g!("⚡", "leaf", LIGHTNING),
    g!("❄️", "leaf", SNOWFLAKE),
    g!("🔥", "leaf", FIRE),
    g!("🌊", "leaf", WAVE),
];

static EMOJI_APPLE: &[GlyphItem] = &[
    g!("🍏", "apple", GREEN_APPLE),
    g!("🍎", "apple", APPLE),
    g!("🍐", "apple", PEAR),
    g!("🍊", "apple", ORANGE),
    g!("🍋", "apple", LEMON),
    g!("🍌", "apple", BANANA),
    g!("🍉", "apple", WATERMELON),
    g!("🍇", "apple", GRAPES),
    g!("🍓", "apple", STRAWBERRY),
    g!("🍒", "apple", CHERRIES),
    g!("🥑", "apple", AVOCADO),
    g!("🥐", "apple", CROISSANT),
    g!("🍔", "apple", BURGER),
    g!("🍕", "apple", PIZZA),
    g!("🍣", "apple", SUSHI),
    g!("🍜", "apple", NOODLES),
    g!("🍰", "apple", CAKE),
    g!("🍩", "apple", DOUGHNUT),
    g!("🍫", "apple", CHOCOLATE),
    g!("☕", "apple", COFFEE),
    g!("🍵", "apple", TEA),
    g!("🍷", "apple", WINE),
    g!("🍺", "apple", BEER),
    g!("🥂", "apple", CHEERS),
];

static EMOJI_CAR: &[GlyphItem] = &[
    g!("🚗", "car", CAR),
    g!("🚕", "car", TAXI),
    g!("🚌", "car", BUS),
    g!("🚲", "car", BICYCLE),
    g!("🚆", "car", TRAIN),
    g!("✈️", "car", AIRPLANE),
    g!("🚀", "car", ROCKET),
    g!("⛵", "car", SAILBOAT),
    g!("🏠", "car", HOUSE),
    g!("🏙️", "car", CITY),
    g!("🏕️", "car", CAMPING),
    g!("🏔️", "car", MOUNTAINS),
    g!("🏝️", "car", ISLAND),
    g!("🌍", "car", GLOBE),
    g!("🧭", "car", COMPASS),
    g!("🗺️", "car", MAP),
];

static EMOJI_BALL: &[GlyphItem] = &[
    g!("⚽", "ball", FOOTBALL),
    g!("🏀", "ball", BASKETBALL),
    g!("🎾", "ball", TENNIS),
    g!("🏐", "ball", VOLLEYBALL),
    g!("🏆", "ball", TROPHY),
    g!("🥇", "ball", GOLD_MEDAL),
    g!("🎯", "ball", TARGET),
    g!("🎮", "ball", GAMES),
    g!("🎨", "ball", PALETTE),
    g!("🎵", "ball", MUSIC_NOTE),
    g!("🎸", "ball", GUITAR),
    g!("🎤", "ball", MICROPHONE),
    g!("🎂", "ball", BIRTHDAY_CAKE),
    g!("🎁", "ball", GIFT),
    g!("🎈", "ball", BALLOON),
    g!("🎉", "ball", PARTY_POPPER),
];

static EMOJI_BULB: &[GlyphItem] = &[
    g!("💻", "bulb", LAPTOP),
    g!("🖥️", "bulb", MONITOR),
    g!("⌨️", "bulb", KEYBOARD),
    g!("📱", "bulb", PHONE),
    g!("📷", "bulb", CAMERA),
    g!("🎧", "bulb", HEADPHONES),
    g!("💡", "bulb", LIGHT_BULB),
    g!("🔋", "bulb", BATTERY),
    g!("🔑", "bulb", KEY),
    g!("🔒", "bulb", LOCK),
    g!("🔔", "bulb", BELL),
    g!("⏰", "bulb", ALARM_CLOCK),
    g!("📎", "bulb", PAPERCLIP),
    g!("📌", "bulb", PUSHPIN),
    g!("📝", "bulb", MEMO),
    g!("📚", "bulb", BOOKS),
    g!("📁", "bulb", FOLDER),
    g!("📋", "bulb", CLIPBOARD),
    g!("📦", "bulb", PACKAGE),
    g!("📈", "bulb", CHART),
    g!("🛠️", "bulb", TOOLS),
    g!("🔍", "bulb", SEARCH),
    g!("📍", "bulb", LOCATION),
    g!("💬", "bulb", MESSAGE),
];

static EMOJI_HEART: &[GlyphItem] = &[
    g!("❤️", "heart", RED_HEART),
    g!("🧡", "heart", ORANGE_HEART),
    g!("💛", "heart", YELLOW_HEART),
    g!("💚", "heart", GREEN_HEART),
    g!("💙", "heart", BLUE_HEART),
    g!("💜", "heart", PURPLE_HEART),
    g!("🖤", "heart", BLACK_HEART),
    g!("🤍", "heart", WHITE_HEART),
    g!("💔", "heart", BROKEN_HEART),
    g!("💕", "heart", TWO_HEARTS),
    g!("✨", "heart", SPARKLES),
    g!("💯", "heart", HUNDRED_POINTS),
    g!("✅", "heart", CHECK_MARK),
    g!("❌", "heart", CROSS_MARK),
    g!("⚠️", "heart", WARNING),
    g!("❓", "heart", QUESTION_MARK),
];

static EMOJI_FLAGS: &[GlyphItem] = &[
    g!("🇺🇦", "flag", FLAG_UKRAINE, "ua"),
    g!("🇪🇺", "flag", FLAG_EUROPEAN_UNION, "eu"),
    g!("🇵🇱", "flag", FLAG_POLAND, "pl"),
    g!("🇬🇧", "flag", FLAG_UNITED_KINGDOM, "gb"),
    g!("🇺🇸", "flag", FLAG_UNITED_STATES, "us"),
    g!("🇨🇦", "flag", FLAG_CANADA, "ca"),
    g!("🇯🇵", "flag", FLAG_JAPAN, "jp"),
    g!("🇩🇪", "flag", FLAG_GERMANY, "de"),
    g!("🇫🇷", "flag", FLAG_FRANCE, "fr"),
    g!("🇮🇹", "flag", FLAG_ITALY, "it"),
    g!("🇪🇸", "flag", FLAG_SPAIN, "es"),
    g!("🇵🇹", "flag", FLAG_PORTUGAL, "pt"),
    g!("🇦🇺", "flag", FLAG_AUSTRALIA, "au"),
    g!("🇨🇿", "flag", FLAG_CZECHIA, "cz"),
    g!("🇱🇹", "flag", FLAG_LITHUANIA, "lt"),
    g!("🇫🇮", "flag", FLAG_FINLAND, "fi"),
];

pub static EMOJI_GROUPS: &[GlyphGroup] = &[
    GlyphGroup {
        icon: "smile",
        label: &groups::SMILE,
        items: EMOJI_SMILE,
    },
    GlyphGroup {
        icon: "hand",
        label: &groups::HAND,
        items: EMOJI_HAND,
    },
    GlyphGroup {
        icon: "leaf",
        label: &groups::LEAF,
        items: EMOJI_LEAF,
    },
    GlyphGroup {
        icon: "apple",
        label: &groups::APPLE,
        items: EMOJI_APPLE,
    },
    GlyphGroup {
        icon: "car",
        label: &groups::CAR,
        items: EMOJI_CAR,
    },
    GlyphGroup {
        icon: "ball",
        label: &groups::BALL,
        items: EMOJI_BALL,
    },
    GlyphGroup {
        icon: "bulb",
        label: &groups::BULB,
        items: EMOJI_BULB,
    },
    GlyphGroup {
        icon: "heart",
        label: &groups::HEART,
        items: EMOJI_HEART,
    },
    GlyphGroup {
        icon: "flag",
        label: &groups::FLAG,
        items: EMOJI_FLAGS,
    },
];

static SYM_ARROWS: &[GlyphItem] = &[
    g!("→", "arrows", RIGHT_ARROW),
    g!("←", "arrows", LEFT_ARROW),
    g!("↑", "arrows", UP_ARROW),
    g!("↓", "arrows", DOWN_ARROW),
    g!("↔", "arrows", LEFT_RIGHT_ARROW),
    g!("↕", "arrows", UP_DOWN_ARROW),
    g!("↗", "arrows", UP_RIGHT_ARROW),
    g!("↘", "arrows", DOWN_RIGHT_ARROW),
    g!("↖", "arrows", UP_LEFT_ARROW),
    g!("↙", "arrows", DOWN_LEFT_ARROW),
    g!("⇒", "arrows", RIGHT_DOUBLE_ARROW),
    g!("⇐", "arrows", LEFT_DOUBLE_ARROW),
    g!("⇔", "arrows", DOUBLE_ARROW),
    g!("↩", "arrows", RETURN_ARROW),
    g!("↪", "arrows", HOOK_ARROW),
    g!("↻", "arrows", CLOCKWISE_ARROW),
];

static SYM_TYPE: &[GlyphItem] = &[
    g!("—", "type", EM_DASH),
    g!("–", "type", EN_DASH),
    g!("«", "type", LEFT_GUILLEMET),
    g!("»", "type", RIGHT_GUILLEMET),
    g!("“", "type", LEFT_DOUBLE_QUOTE),
    g!("”", "type", RIGHT_DOUBLE_QUOTE),
    g!("„", "type", LOW_DOUBLE_QUOTE),
    g!("’", "type", APOSTROPHE),
    g!("©", "type", COPYRIGHT),
    g!("™", "type", TRADEMARK),
    g!("®", "type", REGISTERED),
    g!("•", "type", BULLET),
    g!("·", "type", MIDDLE_DOT),
    g!("…", "type", ELLIPSIS),
    g!("§", "type", SECTION),
    g!("№", "type", NUMERO),
];

static SYM_DOLLAR: &[GlyphItem] = &[
    g!("₴", "dollar", HRYVNIA),
    g!("€", "dollar", EURO),
    g!("$", "dollar", DOLLAR),
    g!("£", "dollar", POUND),
    g!("¥", "dollar", YEN),
    g!("₿", "dollar", BITCOIN),
    g!("₹", "dollar", RUPEE),
    g!("₩", "dollar", WON),
];

static SYM_MATH: &[GlyphItem] = &[
    g!("±", "math", PLUS_MINUS),
    g!("×", "math", MULTIPLY),
    g!("÷", "math", DIVIDE),
    g!("≈", "math", NEARLY_EQUAL),
    g!("≠", "math", NOT_EQUAL),
    g!("≤", "math", LESS_THAN_OR_EQUAL),
    g!("≥", "math", GREATER_THAN_OR_EQUAL),
    g!("∞", "math", INFINITY),
    g!("√", "math", SQUARE_ROOT),
    g!("π", "math", PI),
    g!("∑", "math", SUM),
    g!("°", "math", DEGREE),
    g!("²", "math", SQUARED),
    g!("³", "math", CUBED),
    g!("½", "math", HALF),
    g!("¼", "math", QUARTER),
];

static SYM_STAR: &[GlyphItem] = &[
    g!("✓", "star", SYMBOL_CHECK_MARK),
    g!("✕", "star", SYMBOL_CROSS),
    g!("★", "star", SYMBOL_STAR),
    g!("☆", "star", SYMBOL_OUTLINED_STAR),
    g!("⌘", "star", SYMBOL_COMMAND),
    g!("⌥", "star", SYMBOL_OPTION),
    g!("⇧", "star", SYMBOL_SHIFT),
    g!("⌃", "star", SYMBOL_CONTROL),
    g!("●", "star", SYMBOL_CIRCLE),
    g!("○", "star", SYMBOL_OUTLINED_CIRCLE),
    g!("◆", "star", SYMBOL_DIAMOND),
    g!("■", "star", SYMBOL_SQUARE),
    g!("▲", "star", SYMBOL_TRIANGLE),
    g!("♥", "star", SYMBOL_HEART),
    g!("☐", "star", SYMBOL_CHECKBOX),
    g!("☑", "star", SYMBOL_CHECKED_BOX),
];

static SYM_KAOMOJI: &[GlyphItem] = &[
    g!(r"¯\_(ツ)_/¯", "kaomoji", KAOMOJI_SHRUG),
    g!("(╯°□°)╯︵ ┻━┻", "kaomoji", KAOMOJI_TABLE_FLIP),
    g!("┬─┬ノ( º _ ºノ)", "kaomoji", KAOMOJI_TABLE_BACK),
    g!("(づ｡◕‿‿◕｡)づ", "kaomoji", KAOMOJI_HUG),
    g!("(⌐■_■)", "kaomoji", KAOMOJI_COOL),
    g!("(≧▽≦)", "kaomoji", KAOMOJI_EXCITED),
    g!("(｡♥‿♥｡)", "kaomoji", KAOMOJI_LOVE),
    g!("(•‿•)", "kaomoji", KAOMOJI_SMILE),
    g!("( ͡° ͜ʖ ͡°)", "kaomoji", KAOMOJI_LENNY_FACE),
    g!("(ง'̀-'́)ง", "kaomoji", KAOMOJI_FIGHT),
    g!("(ﾉ◕ヮ◕)ﾉ*:･ﾟ✧", "kaomoji", KAOMOJI_MAGIC),
    g!("(╥﹏╥)", "kaomoji", KAOMOJI_CRYING),
    g!("ʕ•ᴥ•ʔ", "kaomoji", KAOMOJI_BEAR),
    g!("(=^･ω･^=)", "kaomoji", KAOMOJI_CAT),
    g!("(￣▽￣)ゞ", "kaomoji", KAOMOJI_SALUTE),
];

pub static SYMBOL_GROUPS: &[GlyphGroup] = &[
    GlyphGroup {
        icon: "arrows",
        label: &groups::ARROWS,
        items: SYM_ARROWS,
    },
    GlyphGroup {
        icon: "type",
        label: &groups::TYPE,
        items: SYM_TYPE,
    },
    GlyphGroup {
        icon: "dollar",
        label: &groups::DOLLAR,
        items: SYM_DOLLAR,
    },
    GlyphGroup {
        icon: "math",
        label: &groups::MATH,
        items: SYM_MATH,
    },
    GlyphGroup {
        icon: "star",
        label: &groups::STAR,
        items: SYM_STAR,
    },
    GlyphGroup {
        icon: "kaomoji",
        label: &groups::KAOMOJI,
        items: SYM_KAOMOJI,
    },
];

pub fn find_glyph(groups: &'static [GlyphGroup], glyph: &str) -> Option<&'static GlyphItem> {
    groups
        .iter()
        .flat_map(|g| g.items.iter())
        .find(|item| item.glyph == glyph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::fuzzy::normalize;

    fn search(groups: &'static [GlyphGroup], query: &str) -> Vec<&'static str> {
        let query = normalize(query);
        let q = query.as_str();
        groups
            .iter()
            .flat_map(|group| {
                group
                    .items
                    .iter()
                    .filter(move |item| item.matches(q, group))
                    .map(|item| item.glyph)
            })
            .collect()
    }

    #[test]
    fn multilingual_search_finds_fire_and_hryvnia() {
        for query in ["вогонь", "fire", "火焰", "🔥 полум'я nature 火焰"] {
            assert!(search(EMOJI_GROUPS, query).contains(&"🔥"));
        }
        assert!(!search(EMOJI_GROUPS, "fire currencies").contains(&"🔥"));
        assert!(search(SYMBOL_GROUPS, "грн").contains(&"₴"));
        assert!(search(SYMBOL_GROUPS, "’").contains(&"’"));
    }

    #[test]
    fn flag_has_iso_code_and_real_unicode() {
        let ua = find_glyph(EMOJI_GROUPS, "🇺🇦").unwrap();
        assert_eq!(ua.flag_iso, Some("ua"));
        for lang in Language::all() {
            assert_eq!(ua.unicode_label(lang), "U+1F1FA U+1F1E6");
        }
    }

    #[test]
    fn all_groups_and_items_have_localized_labels() {
        let all_groups = EMOJI_GROUPS.iter().chain(SYMBOL_GROUPS);
        let mut group_count = 0usize;
        let mut item_count = 0usize;

        for group in all_groups {
            group_count += 1;
            item_count += group.items.len();
            for lang in Language::all() {
                assert!(
                    !group.title(lang).trim().is_empty(),
                    "group '{}' has empty {lang:?} title",
                    group.icon
                );
                for item in group.items {
                    assert!(
                        !item.name(lang).trim().is_empty(),
                        "glyph '{}' has empty {lang:?} name",
                        item.glyph
                    );
                    if item.is_kaomoji() {
                        assert_eq!(item.unicode_label(lang), group.title(lang));
                    }
                }
            }
        }

        assert_eq!(group_count, 15);
        assert_eq!(item_count, 303);

        let shrug = find_glyph(SYMBOL_GROUPS, r"¯\_(ツ)_/¯").unwrap();
        let zh = Language::lookup("zh").unwrap();
        assert_eq!(shrug.unicode_label(zh), "颜文字");
        assert_eq!(shrug.name(zh), "摊手");
    }

    #[test]
    fn chinese_and_english_queries_match_expected_glyphs() {
        assert!(search(EMOJI_GROUPS, "笑哭").contains(&"😂"));
        assert!(search(EMOJI_GROUPS, "哈哈").contains(&"😂"));
        assert!(search(EMOJI_GROUPS, "haha").contains(&"😂"));

        assert!(search(EMOJI_GROUPS, "对勾").contains(&"✅"));
        assert!(search(SYMBOL_GROUPS, "对勾").contains(&"✓"));
        assert!(search(SYMBOL_GROUPS, "check mark").contains(&"✓"));

        assert!(search(SYMBOL_GROUPS, "箭头").contains(&"→"));
        assert!(search(SYMBOL_GROUPS, "right arrow").contains(&"→"));

        assert!(search(EMOJI_GROUPS, "摊手").contains(&"🤷"));
        assert!(search(SYMBOL_GROUPS, "摊手").contains(&r"¯\_(ツ)_/¯"));
        assert!(search(SYMBOL_GROUPS, "shrug").contains(&r"¯\_(ツ)_/¯"));

        assert!(search(EMOJI_GROUPS, "动物与自然").contains(&"🐼"));
        assert!(search(SYMBOL_GROUPS, "颜文字").contains(&"(≧▽≦)"));
    }

    #[test]
    fn turkish_and_azerbaijani_queries_match_dotted_i_glyphs() {
        assert!(search(EMOJI_GROUPS, "inek").contains(&"🐮"));
        assert!(search(EMOJI_GROUPS, "İnek").contains(&"🐮"));
        assert!(search(EMOJI_GROUPS, "italya").contains(&"🇮🇹"));
        assert!(search(EMOJI_GROUPS, "İtalya").contains(&"🇮🇹"));
        assert!(search(EMOJI_GROUPS, "inək").contains(&"🐮"));
        assert!(search(EMOJI_GROUPS, "İnək").contains(&"🐮"));
    }
}
