//! Locale files are compiled into the executable. Only the locale code is persisted;
//! indices are private to this build (including the Win32 tray thread).
use crate::{AppWindow, I18n, LanguageOption};
use icu_plurals::{PluralCategory, PluralRules};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::OnceCell;
use std::fmt::{Display, Write};

include!(concat!(env!("OUT_DIR"), "/translations.rs"));

struct Locale {
    code: &'static str,
    name: &'static str,
    font: &'static str,
    ui: &'static [&'static str],
    text: Text,
    counts: Counts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language(usize);

impl Language {
    pub const EN: Self = Self(0);

    pub fn all() -> impl Iterator<Item = Self> + Clone {
        (0..LOCALES.len()).map(Self)
    }

    pub fn index(self) -> usize {
        self.0
    }

    pub fn from_index(index: usize) -> Self {
        if index < LOCALES.len() {
            Self(index)
        } else {
            Self::EN
        }
    }

    pub fn as_str(self) -> &'static str {
        LOCALES[self.0].code
    }

    pub fn text(self) -> &'static Text {
        &LOCALES[self.0].text
    }

    pub fn counts(self) -> &'static Counts {
        &LOCALES[self.0].counts
    }

    pub fn lookup(code: &str) -> Option<Self> {
        Self::all().find(|lang| lang.as_str().eq_ignore_ascii_case(code))
    }

    /// Try the most specific tag first, then remove whole subtags. In particular
    /// zh-Hans-CN can use zh-Hans or zh, but "ukrainian" never matches "uk".
    /// Traditional Chinese regional tags (zh-TW, zh-HK, zh-MO) prefer zh-Hant when bundled,
    /// and generic/Nynorsk Norwegian tags (no, nn) fall back to nb when bundled.
    pub fn from_locale_tag(tag: &str) -> Self {
        let mut tag = tag.trim();
        let lower = tag.to_ascii_lowercase();
        if (lower == "zh-tw"
            || lower.starts_with("zh-tw-")
            || lower == "zh-hk"
            || lower.starts_with("zh-hk-")
            || lower == "zh-mo"
            || lower.starts_with("zh-mo-")
            || lower == "zh-hant"
            || lower.starts_with("zh-hant-"))
            && let Some(lang) = Self::lookup("zh-hant")
        {
            return lang;
        }
        loop {
            if let Some(lang) = Self::lookup(tag) {
                return lang;
            }
            match tag.rsplit_once('-') {
                Some((parent, _)) => tag = parent,
                None => {
                    if (matches!(lower.as_str(), "no" | "nn")
                        || lower.starts_with("no-")
                        || lower.starts_with("nn-"))
                        && let Some(lang) = Self::lookup("nb")
                    {
                        return lang;
                    }
                    return Self::EN;
                }
            }
        }
    }

    fn category(self, n: usize) -> PluralCategory {
        // ICU's default provider is thread-local (Rc). Load the built-in CLDR rules
        // only for languages and messages that actually use plural variants.
        thread_local! {
            static RULES: [OnceCell<PluralRules>; LOCALES.len()] = const {
                [const { OnceCell::new() }; LOCALES.len()]
            };
        }
        RULES.with(|rules| {
            let rules = rules[self.0].get_or_init(|| {
                let locale: icu_locale_core::Locale =
                    self.as_str().parse().expect("validated locale");
                PluralRules::try_new_cardinal(locale.into()).expect("bundled CLDR cardinal rules")
            });
            rules.category_for(n)
        })
    }
}

impl Serialize for Language {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Language {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|tag| Self::from_locale_tag(&tag))
    }
}

#[derive(Debug)]
pub struct Label {
    names: [&'static str; LOCALES.len()],
    search: &'static str,
}

impl Label {
    pub fn name(&self, lang: Language) -> &'static str {
        self.names[lang.0]
    }

    pub fn search(&self) -> &'static str {
        self.search
    }
}

pub struct Count {
    lang: Language,
    other: &'static str,
    variants: &'static [(PluralCategory, &'static str)],
}

impl Count {
    pub fn format(&self, count: usize) -> String {
        let template = if self.variants.is_empty() {
            self.other
        } else {
            let category = self.lang.category(count);
            self.variants
                .iter()
                .find(|(c, _)| *c == category)
                .map_or(self.other, |(_, s)| *s)
        };
        format(template, &[("count", &count)])
    }
}

/// Substitute named parameters in a single pass. A file name or error containing
/// braces is data, never another template.
pub fn format(mut template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut result = String::with_capacity(template.len());
    while let Some((prefix, tail)) = template.split_once('{') {
        let (key, rest) = tail.split_once('}').expect("validated template");
        result.push_str(prefix);
        if let Some((_, value)) = args.iter().find(|(name, _)| *name == key) {
            write!(result, "{value}").unwrap();
        } else {
            debug_assert!(false, "missing template argument: {key}");
            result.push('{');
            result.push_str(key);
            result.push('}');
        }
        template = rest;
    }
    result.push_str(template);
    result
}

pub fn apply(app: &AppWindow, lang: Language) {
    let ui = app.global::<I18n>();
    let current = ui.get_language_index();
    if current == lang.index() as i32 {
        return;
    }
    if current < 0 {
        let languages: Vec<_> = LOCALES
            .iter()
            .map(|locale| LanguageOption {
                code: locale.code.into(),
                name: locale.name.into(),
                font: locale.font.into(),
            })
            .collect();
        ui.set_languages(ModelRc::new(VecModel::from(languages)));
        ui.on_format_confirm(|index, n| {
            Language::from_index(index as usize)
                .counts()
                .confirm_clear
                .format(n as usize)
                .into()
        });
        ui.on_format_limit(|index, n| {
            let lang = Language::from_index(index as usize);
            if n == 0 {
                lang.text().unlimited.into()
            } else {
                lang.counts().items.format(n as usize).into()
            }
        });
        ui.on_format_retention(|index, n| {
            let lang = Language::from_index(index as usize);
            if n == 0 {
                lang.text().never.into()
            } else {
                lang.counts().days.format(n as usize).into()
            }
        });
    }
    set_strings(&ui, LOCALES[lang.0].ui);
    ui.set_language_index(lang.index() as i32);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_tags_and_tray_indices_resolve_to_the_same_language() {
        for lang in Language::all() {
            let value = serde_json::to_string(&lang).unwrap();
            assert_eq!(value, format!("\"{}\"", lang.as_str()));
            assert_eq!(serde_json::from_str::<Language>(&value).unwrap(), lang);
            assert_eq!(Language::from_index(lang.index()), lang);
        }
        assert_eq!(Language::from_index(usize::MAX), Language::EN);
        assert_eq!(Language::from_locale_tag(" UK-x-test ").as_str(), "uk");
        assert_eq!(
            Language::from_locale_tag("zh-Hans-CN")
                .as_str()
                .split('-')
                .next(),
            Some("zh")
        );
        assert_eq!(Language::from_locale_tag("ukrainian"), Language::EN);
        assert_eq!(Language::from_locale_tag("zhunknown"), Language::EN);
        assert_eq!(Language::from_locale_tag(""), Language::EN);
    }

    #[test]
    fn message_arguments_can_move_and_never_interpolate_each_other() {
        let text = format(
            "{error}: {path} ({error})",
            &[("path", &"C:\\{error}"), ("error", &"{path}")],
        );
        assert_eq!(text, "{path}: C:\\{error} ({path})");
    }
}
