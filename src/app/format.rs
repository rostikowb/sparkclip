use crate::i18n::{self, Language};
use crate::storage::classifier::{split_url, ClipKind};
use crate::storage::db::{ClipRecord, ClipSummary};

pub fn summary_row_height(rec: &ClipSummary) -> f32 {
    if rec.visible_custom_title().is_some() {
        match rec.kind {
            ClipKind::Text => 100.0,
            ClipKind::Image => 84.0,
            _ => 82.0,
        }
    } else {
        match rec.kind {
            ClipKind::Text => 84.0,
            ClipKind::Image => 80.0,
            _ => 64.0,
        }
    }
}

pub fn time_ago(updated_at: i64, now: i64, lang: Language) -> String {
    let mins = now.saturating_sub(updated_at) / 60;
    if mins < 1 {
        return lang.text().just_now.into();
    }
    let counts = lang.counts();
    if mins < 60 {
        return counts.minutes_ago.format(mins as usize);
    }
    let hours = mins / 60;
    if hours < 24 {
        return counts.hours_ago.format(hours as usize);
    }
    counts.days_ago.format((hours / 24) as usize)
}

pub fn format_size(bytes: u64, lang: Language) -> String {
    if bytes >= 1024 * 1024 {
        let mb = bytes as f64 / (1024.0 * 1024.0);
        i18n::format(lang.text().size_mb, &[("size", &format_args!("{mb:.1}"))])
    } else {
        let kb = bytes.div_ceil(1024).max(1);
        i18n::format(lang.text().size_kb, &[("size", &kb)])
    }
}

pub fn format_file_title_list(files: &[String], lang: Language) -> String {
    if files.len() == 1 {
        files[0].clone()
    } else {
        lang.counts().files.format(files.len())
    }
}

pub fn format_file_title(rec: &ClipRecord, lang: Language) -> String {
    format_file_title_list(&rec.files, lang)
}

pub fn format_summary_title(rec: &ClipSummary, lang: Language) -> (String, String) {
    match rec.kind {
        ClipKind::Image => (lang.text().screenshot.into(), String::new()),
        ClipKind::File => (format_file_title_list(&rec.files, lang), String::new()),
        ClipKind::Color => (rec.preview_text.trim().to_string(), String::new()),
        ClipKind::Code => {
            let first = rec.preview_text.lines().next().unwrap_or("").trim();
            (first.to_string(), String::new())
        }
        ClipKind::Url => split_url(&rec.preview_text),
        ClipKind::Text => (format_text_preview(&rec.preview_text), String::new()),
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        return s.to_string();
    }
    let slice = &chars[..max_chars.saturating_sub(1)];
    let cut = slice
        .iter()
        .rposition(|c| c.is_whitespace())
        .filter(|&pos| pos >= max_chars / 2)
        .unwrap_or(slice.len());
    let mut out: String = slice[..cut].iter().collect();
    out.push('…');
    out
}

pub fn format_text_preview(raw: &str) -> String {
    let non_empty: Vec<&str> = raw
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if non_empty.is_empty() {
        return String::new();
    }
    if non_empty.len() == 1 || non_empty[0].chars().count() > 34 {
        let mut s = truncate_chars(non_empty[0], 58);
        if non_empty.len() > 1 && !s.ends_with('…') {
            s.push('…');
        }
        return s;
    }
    let l1 = truncate_chars(non_empty[0], 30);
    let mut l2 = truncate_chars(non_empty[1], 30);
    if non_empty.len() > 2 && !l2.ends_with('…') {
        l2.push('…');
    }
    format!("{l1}\n{l2}")
}

fn image_meta(width: u32, height: u32, bytes: u64, age: &str, lang: Language) -> String {
    i18n::format(
        lang.text().image_meta,
        &[
            ("width", &width),
            ("height", &height),
            ("size", &format_size(bytes, lang)),
            ("age", &age),
        ],
    )
}

fn source_meta(source: &str, detail: Option<&str>, age: &str, lang: Language) -> String {
    match detail {
        Some(detail) => i18n::format(
            lang.text().source_detail_meta,
            &[("source", &source), ("detail", &detail), ("age", &age)],
        ),
        None => i18n::format(
            lang.text().source_meta,
            &[("source", &source), ("age", &age)],
        ),
    }
}

fn file_meta(dir: Option<&str>, age: String, lang: Language) -> String {
    match dir {
        None | Some("") => age,
        Some(dir) => source_meta(dir, None, &age, lang),
    }
}

pub fn format_summary_meta(rec: &ClipSummary, now: i64, lang: Language) -> String {
    let age = time_ago(rec.updated_at, now, lang);
    match rec.kind {
        ClipKind::Image => image_meta(rec.image_width, rec.image_height, rec.byte_size, &age, lang),
        ClipKind::File => file_meta(rec.file_dir.as_deref(), age, lang),
        ClipKind::Text => {
            let metric = if rec.line_count > 2 {
                lang.counts().lines.format(rec.line_count)
            } else {
                lang.counts().characters.format(rec.text_chars)
            };
            source_meta(&rec.source_app, Some(&metric), &age, lang)
        }
        _ => source_meta(&rec.source_app, rec.language.as_deref(), &age, lang),
    }
}

pub fn format_clip_meta(rec: &ClipRecord, now: i64, lang: Language) -> String {
    let age = time_ago(rec.updated_at, now, lang);
    match rec.kind {
        ClipKind::Image => image_meta(rec.image_width, rec.image_height, rec.byte_size, &age, lang),
        ClipKind::File => file_meta(rec.file_dir.as_deref(), age, lang),
        ClipKind::Text => {
            let lines = rec.text_content.lines().count();
            let metric = if lines > 2 {
                lang.counts().lines.format(lines)
            } else {
                lang.counts()
                    .characters
                    .format(rec.text_content.chars().count())
            };
            source_meta(&rec.source_app, Some(&metric), &age, lang)
        }
        _ => source_meta(&rec.source_app, rec.language.as_deref(), &age, lang),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_preview_stays_within_two_lines_and_never_overflows() {
        let long = "Знайшов декілька багів, це чомусь внизу а не зліва. А це ще що? Завантаження просто слово? Ні скелета ні оптимізацій так на всіх табах. Тут взагалі якийсь текст дуже довгий без переносу рядків.";
        let preview = format_text_preview(long);
        assert_eq!(preview.lines().count(), 1);
        assert!(preview.chars().count() <= 59);
        assert!(preview.ends_with('…'));

        let multi = "Перший короткий рядок\nДругий рядок теж є\nТретій рядок зайвий\nЧетвертий рядок";
        let multi_prev = format_text_preview(multi);
        assert_eq!(multi_prev.lines().count(), 2);
        assert!(multi_prev.ends_with('…'));
    }

    #[test]
    fn chinese_counts_time_size_and_file_titles() {
        let zh = Language::lookup("zh").unwrap();
        let counts = zh.counts();
        assert_eq!(counts.files.format(3), "3 个文件");
        assert_eq!(counts.lines.format(5), "5 行");
        assert_eq!(counts.characters.format(12), "12 个字符");
        assert_eq!(counts.items.format(20), "20 条");

        assert_eq!(time_ago(1_000, 1_030, zh), "刚刚");
        assert_eq!(time_ago(1_000, 1_300, zh), "5 分钟前");
        assert_eq!(time_ago(1_000, 8_200, zh), "2 小时前");
        assert_eq!(time_ago(1_000, 260_200, zh), "3 天前");

        assert_eq!(format_size(512, zh), "1 KB");
        assert_eq!(format_size(2 * 1024 * 1024, zh), "2.0 MB");

        let one = vec!["report.pdf".to_string()];
        assert_eq!(format_file_title_list(&one, zh), "report.pdf");
        let two = vec!["a.txt".to_string(), "b.txt".to_string()];
        assert_eq!(format_file_title_list(&two, zh), "2 个文件");
    }

    #[test]
    fn ukrainian_counts_distinguish_teens_from_last_digits() {
        let uk = Language::lookup("uk").unwrap();
        let counts = uk.counts();
        for (n, expected) in [
            (0, "0 днів"),
            (1, "1 день"),
            (2, "2 дні"),
            (5, "5 днів"),
            (11, "11 днів"),
            (14, "14 днів"),
            (21, "21 день"),
            (24, "24 дні"),
            (112, "112 днів"),
        ] {
            assert_eq!(counts.days.format(n), expected);
        }
        assert_eq!(counts.files.format(101), "101 файл");
        assert_eq!(counts.lines.format(23), "23 рядки");
        assert_eq!(counts.characters.format(13), "13 символів");
        assert_eq!(counts.items.format(111), "111 записів");
        assert_eq!(time_ago(0, 60, uk), "1 хв тому");
        assert_eq!(time_ago(0, 86_400, uk), "1 дн тому");
        assert_eq!(format_size(1025, uk), "2 КБ");
        assert_eq!(format_size(1536 * 1024, uk), "1.5 МБ");
    }

    #[test]
    fn metadata_keeps_placeholders_in_source_names_literal() {
        assert_eq!(
            source_meta("{age}", Some("{source}"), "just now", Language::EN),
            "{age} · {source} · just now"
        );
    }

    #[test]
    fn summary_row_height_grows_only_for_pinned_items_with_custom_title() {
        let base = |kind: ClipKind, pinned: bool, custom_title: Option<&str>| ClipSummary {
            id: 1,
            kind,
            preview_text: "hello".into(),
            text_chars: 5,
            line_count: 1,
            source_app: "App".into(),
            language: None,
            thumb_path: None,
            image_width: 0,
            image_height: 0,
            byte_size: 5,
            file_dir: None,
            files: Vec::new(),
            pinned,
            is_json: false,
            custom_title: custom_title.map(String::from),
            updated_at: 100,
        };

        assert_eq!(summary_row_height(&base(ClipKind::Text, false, None)), 84.0);
        assert_eq!(summary_row_height(&base(ClipKind::Text, false, Some("Hidden"))), 84.0);
        assert_eq!(summary_row_height(&base(ClipKind::Text, true, Some("Named"))), 100.0);

        assert_eq!(summary_row_height(&base(ClipKind::Image, false, Some("Hidden"))), 80.0);
        assert_eq!(summary_row_height(&base(ClipKind::Image, true, Some("Named"))), 84.0);

        for kind in [ClipKind::Code, ClipKind::Url, ClipKind::Color, ClipKind::File] {
            assert_eq!(summary_row_height(&base(kind, false, Some("Hidden"))), 64.0);
            assert_eq!(summary_row_height(&base(kind, true, None)), 64.0);
            assert_eq!(summary_row_height(&base(kind, true, Some("Named"))), 82.0);
        }
    }
}
