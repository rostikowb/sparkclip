use image::imageops::FilterType;
use image::{ImageFormat, Rgba};
use std::collections::HashSet;
use std::io::Cursor;
use std::path::Path;
use windows::Globalization::Language as WinRtLanguage;
use windows::Graphics::Imaging::{BitmapDecoder, SoftwareBitmap};
use windows::Media::Ocr::{OcrEngine, OcrResult};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

/// Maximum number of installed Windows OCR packs tried in Automatic mode so
/// systems with many language packs never run every pack at once.
pub const MAX_AUTO_OCR_ATTEMPTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrLanguageInfo {
    pub tag: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrRunOutput {
    pub result: Result<String, String>,
    pub installed_languages: Vec<OcrLanguageInfo>,
    pub had_untested_languages: bool,
}

#[cfg(test)]
pub fn recognize_image_file(png_path: &Path) -> Result<String, String> {
    recognize_image_file_with_options(png_path, "uk", "en-US", None).result
}

/// Runs 100% offline Windows OCR on `png_path` using either Automatic priority
/// (`ui_lang` -> `windows_lang` -> English -> other installed packs, bounded by
/// `MAX_AUTO_OCR_ATTEMPTS`) or a specific installed `manual_lang_tag`.
/// Also enumerates currently installed OCR packs lazily on the worker thread
/// (never at app startup) and releases all WinRT/COM resources before returning.
pub fn recognize_image_file_with_options(
    png_path: &Path,
    ui_lang: &str,
    windows_lang: &str,
    manual_lang_tag: Option<&str>,
) -> OcrRunOutput {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let did_init = hr.is_ok();
        let output = {
            // Inner scope ensures all WinRT OCR/bitmap/stream objects (including
            // OcrEngine::MaxImageDimension) run while COM is initialized and drop
            // BEFORE CoUninitialize.
            let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).clamp(1000, 4096);
            match preprocess_for_ocr(png_path, max_dim) {
                Ok(bytes) => recognize_bytes_inner(&bytes, ui_lang, windows_lang, manual_lang_tag),
                Err(err) => {
                    let installed_languages = enumerate_installed_languages()
                        .into_iter()
                        .map(|(info, _)| info)
                        .collect();
                    OcrRunOutput {
                        result: Err(err),
                        installed_languages,
                        had_untested_languages: false,
                    }
                }
            }
        };
        if did_init {
            CoUninitialize();
        }
        output
    }
}

/// Automatically normalizes dark-mode screenshots (inverts to dark text on white)
/// and upscales smaller UI screenshots 2x so Windows OCR reads crisp glyphs.
fn preprocess_for_ocr(png_path: &Path, max_dim: u32) -> Result<Vec<u8>, String> {
    let dyn_img = image::open(png_path).map_err(|e| format!("open image: {e}"))?;
    let mut rgba = dyn_img.to_rgba8();

    let pixel_count = (rgba.width() as u64) * (rgba.height() as u64);
    if pixel_count > 0 {
        let mut lum_sum: f64 = 0.0;
        let step = ((pixel_count / 4096).max(1)) as usize;
        let mut sampled = 0u64;
        for px in rgba.pixels().step_by(step) {
            let [r, g, b, _] = px.0;
            lum_sum += 0.299 * (r as f64) + 0.587 * (g as f64) + 0.114 * (b as f64);
            sampled += 1;
        }
        let mean_lum = if sampled > 0 {
            lum_sum / (sampled as f64)
        } else {
            255.0
        };

        if mean_lum < 128.0 {
            for px in rgba.pixels_mut() {
                let [r, g, b, _] = px.0;
                *px = Rgba([255 - r, 255 - g, 255 - b, 255]);
            }
        }
    }

    if rgba.width() > max_dim || rgba.height() > max_dim {
        let scale = (max_dim as f64 / rgba.width() as f64)
            .min(max_dim as f64 / rgba.height() as f64);
        let nw = ((rgba.width() as f64 * scale).round() as u32).max(1);
        let nh = ((rgba.height() as f64 * scale).round() as u32).max(1);
        rgba = image::imageops::resize(&rgba, nw, nh, FilterType::Triangle);
    } else if rgba.width() < 1200 && rgba.height() < 1200 {
        let cap = max_dim.min(2400);
        let nw = (rgba.width() * 2).min(cap);
        let nh = (rgba.height() * 2).min(cap);
        rgba = image::imageops::resize(&rgba, nw, nh, FilterType::CatmullRom);
    }

    let mut out = Cursor::new(Vec::new());
    rgba.write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("encode png: {e}"))?;
    Ok(out.into_inner())
}

fn extract_result_text(result: &OcrResult) -> String {
    let mut lines_out = Vec::new();
    if let Ok(lines) = result.Lines() {
        let count = lines.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(line) = lines.GetAt(i)
                && let Ok(txt) = line.Text()
            {
                let s = txt.to_string();
                if !s.trim().is_empty() {
                    lines_out.push(s);
                }
            }
        }
    }

    let joined = if !lines_out.is_empty() {
        lines_out.join("\n")
    } else {
        result
            .Text()
            .map(|h| h.to_string())
            .unwrap_or_default()
    };
    joined.trim().to_string()
}

fn canonical_lang_bucket(tag: &str) -> String {
    let lower = tag.trim().to_ascii_lowercase();
    let mut parts = lower.split('-');
    let primary = parts.next().unwrap_or("");
    if primary == "zh" {
        let is_hant = parts.any(|p| matches!(p, "hant" | "tw" | "hk" | "mo"));
        return if is_hant {
            "zh-hant".to_string()
        } else {
            "zh-hans".to_string()
        };
    }
    if matches!(primary, "no" | "nn") {
        return "nb".to_string();
    }
    primary.to_string()
}

fn tag_match_rank(installed_tag: &str, preferred_tag: &str) -> Option<u8> {
    let pref = preferred_tag.trim();
    if pref.is_empty() {
        return None;
    }
    if installed_tag.eq_ignore_ascii_case(pref) {
        return Some(0);
    }
    if canonical_lang_bucket(installed_tag) == canonical_lang_bucket(pref) {
        return Some(1);
    }
    None
}

/// Pure, deterministic prioritization of installed Windows OCR packs for Automatic mode:
/// (1) SparkClip UI language, (2) Windows language, (3) English, (4) other available packs,
/// deduplicated per language bucket and capped at `max_attempts`.
pub fn select_auto_ocr_languages(
    installed: &[OcrLanguageInfo],
    ui_lang: &str,
    windows_lang: &str,
    max_attempts: usize,
) -> Vec<String> {
    if installed.is_empty() || max_attempts == 0 {
        return Vec::new();
    }

    let mut ranked: Vec<(u8, u8, u8, usize, &OcrLanguageInfo)> = installed
        .iter()
        .enumerate()
        .map(|(idx, info)| {
            let ui_match = tag_match_rank(&info.tag, ui_lang);
            let win_match = tag_match_rank(&info.tag, windows_lang);
            let en_match = tag_match_rank(&info.tag, "en");

            let (tier, sub_rank) = if let Some(r) = ui_match {
                (0u8, r)
            } else if let Some(r) = win_match {
                (1u8, r)
            } else if let Some(r) = en_match {
                (2u8, r)
            } else {
                (3u8, 0u8)
            };

            // Break bucket ties in favor of exact Windows regional tag (e.g. en-US over en-GB)
            let region_tiebreak = if win_match == Some(0) {
                0u8
            } else if info.tag.eq_ignore_ascii_case("en-us") {
                1u8
            } else {
                2u8
            };

            (tier, sub_rank, region_tiebreak, idx, info)
        })
        .collect();

    ranked.sort_by_key(|(tier, sub, tie, idx, _)| (*tier, *sub, *tie, *idx));

    let mut seen_buckets: HashSet<String> = HashSet::new();
    let mut selected = Vec::with_capacity(max_attempts.min(installed.len()));
    for (_, _, _, _, info) in ranked {
        let bucket = canonical_lang_bucket(&info.tag);
        if seen_buckets.insert(bucket) {
            selected.push(info.tag.clone());
            if selected.len() >= max_attempts {
                break;
            }
        }
    }
    selected
}

fn is_cyrillic(c: char) -> bool {
    matches!(c as u32, 0x0400..=0x052F)
}

fn is_latin_base(c: char) -> bool {
    c.is_ascii_alphabetic()
        || matches!(c as u32, 0x00C0..=0x024F | 0x1E00..=0x1EFF)
}

fn is_combining_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F)
}

fn is_armenian(c: char) -> bool {
    matches!(c as u32, 0x0530..=0x058F | 0xFB13..=0xFB17)
}

fn is_georgian(c: char) -> bool {
    matches!(c as u32, 0x10A0..=0x10FF | 0x1C90..=0x1CBF | 0x2D00..=0x2D2F)
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF
            | 0x3005..=0x3007
            | 0x303B
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3130..=0x318F
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9F
    )
}

fn is_ocr_digit(c: char) -> bool {
    c.is_ascii_digit() || matches!(c as u32, 0xFF10..=0xFF19)
}

fn is_junk_char(c: char) -> bool {
    matches!(c, '•' | '~' | '|' | '^' | '\\' | '_' | '¤' | '¦' | '§')
}

fn is_cjk_split_punct(c: char) -> bool {
    matches!(
        c,
        '。' | '、' | '，' | '！' | '？' | '；' | '：' | '「' | '」' | '『' | '』'
            | '（' | '）' | '【' | '】' | '《' | '》' | '・'
    )
}

fn is_edge_punct(c: char) -> bool {
    matches!(
        c,
        ',' | '.' | ';' | ':' | '!' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '"'
            | '\'' | '«' | '»' | '—' | '–' | '-' | '…' | '`' | '’' | '‘' | '“' | '”'
            | '։' | '՝' | '՜'
    ) || is_cjk_split_punct(c)
}

/// Scores OCR output to distinguish real prose across Latin (including Danish/Norwegian
/// `æ`/`Æ` and Vietnamese extended Latin), Cyrillic, CJK (Han/Kana/Hangul), Georgian,
/// and Armenian from cross-script hallucinations and long garbled output.
pub fn score_ocr_readability(text: &str) -> i64 {
    if text.trim().is_empty() {
        return i64::MIN / 2;
    }

    let mut score: i64 = 0;
    let mut clean_tokens: i64 = 0;
    let mut bad_tokens: i64 = 0;

    for raw in text.split(|c: char| c.is_whitespace() || is_cjk_split_punct(c)) {
        if raw.is_empty() {
            continue;
        }
        let token = raw.trim_matches(is_edge_punct);
        if token.is_empty() {
            if raw.chars().any(is_junk_char) {
                score -= 20;
                bad_tokens += 1;
            }
            continue;
        }

        let mut base_chars: Vec<char> = Vec::with_capacity(token.len());
        let mut stray_combining = false;
        let mut prev_was_alpha = false;
        for c in token.chars() {
            if is_combining_mark(c) {
                if !prev_was_alpha {
                    stray_combining = true;
                }
            } else {
                prev_was_alpha = c.is_alphabetic();
                base_chars.push(c);
            }
        }
        if base_chars.is_empty() {
            score -= 18;
            bad_tokens += 1;
            continue;
        }

        let has_junk = stray_combining || base_chars.iter().any(|&c| is_junk_char(c));
        if has_junk {
            score -= 30;
        }

        let mut cyr = 0usize;
        let mut lat = 0usize;
        let mut arm = 0usize;
        let mut geo = 0usize;
        let mut cjk = 0usize;
        let mut other_alpha = 0usize;
        let mut digits = 0usize;
        let mut internal_bad = 0usize;

        for (i, &c) in base_chars.iter().enumerate() {
            if is_cjk(c) {
                cjk += 1;
            } else if is_cyrillic(c) {
                cyr += 1;
            } else if is_latin_base(c) {
                lat += 1;
            } else if is_armenian(c) {
                arm += 1;
            } else if is_georgian(c) {
                geo += 1;
            } else if c.is_alphabetic() {
                other_alpha += 1;
            } else if is_ocr_digit(c) {
                digits += 1;
            } else if matches!(c, '\'' | '’' | '-')
                && i > 0
                && i + 1 < base_chars.len()
                && base_chars[i - 1].is_alphabetic()
                && base_chars[i + 1].is_alphabetic()
            {
                // Allow valid internal apostrophe / hyphen in contractions and compound words
                // (e.g. "don't", "комп'ютер", "полум'я", "co-op").
            } else if matches!(c, ',' | '.')
                && i > 0
                && i + 1 < base_chars.len()
                && is_ocr_digit(base_chars[i - 1])
                && is_ocr_digit(base_chars[i + 1])
            {
                // Allow decimal and thousands separators between digits (e.g. "19,99", "1,234.56").
            } else if matches!(
                c,
                '$' | '€' | '£' | '¥' | '₴' | '₩' | '₹' | '₺' | '₽' | '%' | '+'
            ) && ((i == 0 && base_chars.get(1).is_some_and(|&n| is_ocr_digit(n)))
                || (i + 1 == base_chars.len() && i > 0 && is_ocr_digit(base_chars[i - 1])))
            {
                // Allow currency/percent/sign affixes directly adjacent to numeric tokens
                // (e.g. "$19.99", "19,99€", "15.5%", "+12.50") without relaxing non-numeric garble.
            } else {
                internal_bad += 1;
            }
        }

        let non_cjk_alpha = cyr + lat + arm + geo + other_alpha;

        if cjk > 0 {
            if cyr > 0 || arm > 0 || geo > 0 {
                score -= 30;
                bad_tokens += 1;
            } else if has_junk || internal_bad > 0 {
                score -= 24;
                bad_tokens += 1;
            } else if cjk == 1 && base_chars.len() == 1 {
                // Single isolated CJK character gets modest credit so random 1-char noise
                // doesn't outscore coherent multi-character prose.
                score += 6;
                clean_tokens += 1;
            } else {
                score += (cjk.min(24) as i64) * 16 + ((lat + digits).min(12) as i64) * 6;
                clean_tokens += 1;
            }
            continue;
        }

        if non_cjk_alpha > 0 {
            if base_chars.len() == 1 {
                if !has_junk && internal_bad == 0 {
                    score += 2;
                } else {
                    score -= 12;
                    bad_tokens += 1;
                }
                continue;
            }

            if digits > 0 {
                score -= 35;
                bad_tokens += 1;
                continue;
            }

            let script_kinds = usize::from(cyr > 0)
                + usize::from(lat > 0)
                + usize::from(arm > 0)
                + usize::from(geo > 0)
                + usize::from(other_alpha > 0);
            if script_kinds > 1 {
                score -= 30;
                bad_tokens += 1;
                continue;
            }

            if internal_bad > 0 {
                score -= 20;
                bad_tokens += 1;
                continue;
            }

            // Detect mixed internal case like "BiHAOBC", "cTapa", "yrOUHhTM"
            let mut internal_weird_case = false;
            for w in base_chars.windows(2) {
                if w[0].is_lowercase() && w[1].is_uppercase() {
                    internal_weird_case = true;
                    break;
                }
            }
            if internal_weird_case {
                score -= 28;
                bad_tokens += 1;
            } else if has_junk {
                bad_tokens += 1;
            } else {
                score += (non_cjk_alpha.min(16) as i64) * 12;
                clean_tokens += 1;
            }
            continue;
        }

        if digits > 0 && internal_bad == 0 && !has_junk {
            score += 4;
        } else {
            score -= 18;
            bad_tokens += 1;
        }
    }

    // Prevent long garbled outputs from outscoring shorter clean text purely by length.
    let total_scored = clean_tokens + bad_tokens;
    if total_scored > 0 && bad_tokens > 0 {
        if bad_tokens * 2 >= total_scored {
            score = score.min(0) - bad_tokens * 15;
        } else if bad_tokens * 3 >= total_scored && score > 0 {
            score /= 2;
        }
    }

    score
}

fn enumerate_installed_languages() -> Vec<(OcrLanguageInfo, WinRtLanguage)> {
    let mut out = Vec::new();
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
        let count = langs.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(lang) = langs.GetAt(i) {
                let tag = lang
                    .LanguageTag()
                    .map(|h| h.to_string())
                    .unwrap_or_default();
                if tag.is_empty() {
                    continue;
                }
                let native = lang
                    .NativeName()
                    .map(|h| h.to_string())
                    .unwrap_or_default();
                let display = lang
                    .DisplayName()
                    .map(|h| h.to_string())
                    .unwrap_or_default();
                let base_name = if !native.trim().is_empty() {
                    native.trim()
                } else if !display.trim().is_empty() {
                    display.trim()
                } else {
                    tag.as_str()
                };
                let label = if base_name.eq_ignore_ascii_case(&tag) {
                    tag.clone()
                } else {
                    format!("{base_name} ({tag})")
                };
                out.push((
                    OcrLanguageInfo {
                        tag,
                        display_name: label,
                    },
                    lang,
                ));
            }
        }
    }
    out
}

fn recognize_with_languages(
    bitmap: &SoftwareBitmap,
    ui_lang: &str,
    windows_lang: &str,
    manual_lang_tag: Option<&str>,
) -> OcrRunOutput {
    let available = enumerate_installed_languages();
    let installed_languages: Vec<OcrLanguageInfo> =
        available.iter().map(|(info, _)| info.clone()).collect();

    let manual = manual_lang_tag
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut engines: Vec<OcrEngine> = Vec::new();
    let mut had_untested_languages = false;

    if let Some(tag) = manual {
        if let Some((_, lang)) = available
            .iter()
            .find(|(info, _)| info.tag.eq_ignore_ascii_case(tag))
            && let Ok(eng) = OcrEngine::TryCreateFromLanguage(lang)
        {
            engines.push(eng);
        }
    } else {
        let selected_tags = select_auto_ocr_languages(
            &installed_languages,
            ui_lang,
            windows_lang,
            MAX_AUTO_OCR_ATTEMPTS,
        );
        had_untested_languages = installed_languages.len() > selected_tags.len();
        for tag in selected_tags {
            if let Some((_, lang)) = available
                .iter()
                .find(|(info, _)| info.tag.eq_ignore_ascii_case(&tag))
                && let Ok(eng) = OcrEngine::TryCreateFromLanguage(lang)
            {
                engines.push(eng);
            }
        }
        if engines.is_empty()
            && available.is_empty()
            && let Ok(eng) = OcrEngine::TryCreateFromUserProfileLanguages()
        {
            engines.push(eng);
        }
    }

    if engines.is_empty() {
        return OcrRunOutput {
            result: Err("no_language_pack".to_string()),
            installed_languages,
            had_untested_languages,
        };
    }

    let mut best: Option<(i64, String)> = None;
    let mut succeeded_any = false;
    for eng in engines {
        if let Ok(op) = eng.RecognizeAsync(bitmap)
            && let Ok(res) = op.join()
        {
            succeeded_any = true;
            let text = extract_result_text(&res);
            if !text.is_empty() {
                let s = score_ocr_readability(&text);
                if best.as_ref().is_none_or(|(prev_s, _)| s > *prev_s) {
                    best = Some((s, text));
                }
            }
        }
    }

    let result = if let Some((_, t)) = best {
        Ok(t)
    } else if succeeded_any {
        Err("no_text".to_string())
    } else {
        Err("ocr_failed".to_string())
    };

    OcrRunOutput {
        result,
        installed_languages,
        had_untested_languages,
    }
}

fn recognize_bytes_inner(
    bytes: &[u8],
    ui_lang: &str,
    windows_lang: &str,
    manual_lang_tag: Option<&str>,
) -> OcrRunOutput {
    let decode = || -> Result<SoftwareBitmap, String> {
        let stream = InMemoryRandomAccessStream::new().map_err(|e| format!("stream: {e}"))?;
        let writer = DataWriter::CreateDataWriter(&stream).map_err(|e| format!("writer: {e}"))?;
        writer
            .WriteBytes(bytes)
            .map_err(|e| format!("write bytes: {e}"))?;
        writer
            .StoreAsync()
            .map_err(|e| format!("store async: {e}"))?
            .join()
            .map_err(|e| format!("store join: {e}"))?;
        writer
            .FlushAsync()
            .map_err(|e| format!("flush async: {e}"))?
            .join()
            .map_err(|e| format!("flush join: {e}"))?;
        let _ = writer.DetachStream();

        stream.Seek(0).map_err(|e| format!("seek: {e}"))?;

        let decoder = BitmapDecoder::CreateAsync(&stream)
            .map_err(|e| format!("decoder create: {e}"))?
            .join()
            .map_err(|e| format!("decoder join: {e}"))?;
        decoder
            .GetSoftwareBitmapAsync()
            .map_err(|e| format!("bitmap async: {e}"))?
            .join()
            .map_err(|e| format!("bitmap join: {e}"))
    };

    match decode() {
        Ok(bitmap) => recognize_with_languages(&bitmap, ui_lang, windows_lang, manual_lang_tag),
        Err(err) => {
            let installed_languages = enumerate_installed_languages()
                .into_iter()
                .map(|(info, _)| info)
                .collect();
            OcrRunOutput {
                result: Err(err),
                installed_languages,
                had_untested_languages: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, DeleteDC, DeleteObject,
        GetDIBits, SelectObject, SetBkColor, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY,
        SRCCOPY,
    };

    fn lang_info(tag: &str) -> OcrLanguageInfo {
        OcrLanguageInfo {
            tag: tag.to_string(),
            display_name: tag.to_string(),
        }
    }

    #[test]
    fn prioritizes_ui_then_windows_then_english_then_other_within_budget() {
        let installed = vec![
            lang_info("fr-FR"),
            lang_info("ja-JP"),
            lang_info("en-GB"),
            lang_info("en-US"),
            lang_info("de-DE"),
            lang_info("uk-UA"),
            lang_info("ko-KR"),
        ];

        let picked = select_auto_ocr_languages(&installed, "uk", "de-DE", MAX_AUTO_OCR_ATTEMPTS);
        assert_eq!(picked, vec!["uk-UA", "de-DE", "en-US", "fr-FR"]);

        // Traditional Chinese UI prioritizes zh-Hant over zh-Hans and keeps both buckets distinct
        let cjk_installed = vec![
            lang_info("zh-Hans-CN"),
            lang_info("zh-Hant-TW"),
            lang_info("en-US"),
            lang_info("ja-JP"),
            lang_info("ko-KR"),
        ];
        let picked_hant =
            select_auto_ocr_languages(&cjk_installed, "zh-hant", "en-US", MAX_AUTO_OCR_ATTEMPTS);
        assert_eq!(
            picked_hant,
            vec!["zh-Hant-TW", "en-US", "zh-Hans-CN", "ja-JP"]
        );

        // Never exceeds max_attempts even with many packs installed
        assert_eq!(
            select_auto_ocr_languages(&installed, "pl", "sv-SE", 3).len(),
            3
        );
    }

    #[test]
    fn prefers_readable_script_over_garble() {
        let garble = "Xoqy yrOUHhTM, 40M)' nicng nepe3æamaxeHH9 BiHAOBC B MeHe 6YB cTapa LUTYKY";
        let cyrillic = "Хочу уточнити чому після перезавантаження Віндовс в мене був стара штука";
        assert!(score_ocr_readability(cyrillic) > score_ocr_readability(garble));
        assert!(score_ocr_readability(cyrillic) > 0);
        assert!(score_ocr_readability(garble) < 0);
    }

    #[test]
    fn scores_nordic_vietnamese_cjk_georgian_and_armenian_cleanly() {
        let garble = "X0qy BiHAOBC 6YB cTapa | ~ 40M)' ^ _";

        // Danish / Norwegian with æ and Æ must NOT be penalized as junk
        let nordic = "Kære venner, Æbletræer i København og Ålesund på øen";
        assert!(score_ocr_readability(nordic) > 300);
        assert!(score_ocr_readability(nordic) > score_ocr_readability(garble));

        // Vietnamese extended Latin (both NFC precomposed and NFD decomposed)
        let vietnamese = "Xin chào thế giới, tiếng Việt rất đẹp và rõ ràng";
        let vietnamese_nfd = "tie\u{0302}\u{0301}ng Vie\u{0323}\u{0302}t ra\u{0302}\u{0301}t de\u{0323}p";
        assert!(score_ocr_readability(vietnamese) > 250);
        assert!(score_ocr_readability(vietnamese_nfd) > 100);
        assert!(score_ocr_readability(vietnamese) > score_ocr_readability(garble));

        // Japanese (Kanji + Hiragana + Katakana + iteration mark 々 + fullwidth digits)
        let japanese = "設定を開いて、人々の生活と２０２６年のテキストを認識します。";
        let chinese = "繁體中文與簡體中文文字辨識測試";
        let korean = "한국어 텍스트 인식 테스트입니다";
        assert!(score_ocr_readability(japanese) > 250);
        assert!(score_ocr_readability("人々の生活") > 50);
        assert!(score_ocr_readability("２０２６年") > 20);
        assert!(score_ocr_readability(chinese) > 150);
        assert!(score_ocr_readability(korean) > 150);
        assert!(score_ocr_readability(japanese) > score_ocr_readability(garble));
        assert!(score_ocr_readability(chinese) > score_ocr_readability(garble));
        assert!(score_ocr_readability(korean) > score_ocr_readability(garble));

        // Georgian & Armenian
        let georgian = "გამარჯობა საქართველო, ტექსტის ამოცნობა";
        let armenian = "Բարև Հայաստան, տեքստի ճանաչում";
        assert!(score_ocr_readability(georgian) > 250);
        assert!(score_ocr_readability(armenian) > 200);
        assert!(score_ocr_readability(georgian) > score_ocr_readability(garble));
        assert!(score_ocr_readability(armenian) > score_ocr_readability(garble));
    }

    #[test]
    fn shorter_clean_output_beats_longer_garbled_output() {
        let short_clean = "Hello SparkClip world";
        let long_garble =
            "BiHAOBC 6YB cTapa 40M)' nepe3amaxeHH9 yrOUHhTM | ~ ^ _ \
             BiHAOBC 6YB cTapa 40M)' nepe3amaxeHH9 yrOUHhTM | ~ ^ _ \
             valid one two BiHAOBC 6YB cTapa 40M)' nepe3amaxeHH9";
        assert!(score_ocr_readability(short_clean) > score_ocr_readability(long_garble));
        assert!(score_ocr_readability(short_clean) > 0);
        assert!(score_ocr_readability(long_garble) < 0);
    }

    #[test]
    fn readability_allows_decimal_and_thousands_separators_between_digits() {
        assert!(score_ocr_readability("Total 19,99") > score_ocr_readability("I"));
        assert!(score_ocr_readability("Total 19,99") > 50);
        assert!(score_ocr_readability("Total $19.99") > score_ocr_readability("I"));
        assert!(score_ocr_readability("Total $19.99") > 50);
        assert!(score_ocr_readability("Total 19,99€") > score_ocr_readability("I"));
        assert!(score_ocr_readability("Price: €12,50") > score_ocr_readability("I"));
        assert!(score_ocr_readability("Discount 15.5%") > score_ocr_readability("I"));
        assert!(score_ocr_readability("Price: 12.50") > score_ocr_readability("I"));
        assert!(score_ocr_readability("1,234.56") > score_ocr_readability("I"));
        assert!(score_ocr_readability("19,99") > score_ocr_readability("I"));
        // Malformed double-dot / standalone currency junk / mixed alpha-digit garble remains penalized
        assert!(score_ocr_readability("19..99") < 0);
        assert!(score_ocr_readability("$abc") < 0);
        assert!(score_ocr_readability("$$$") < 0);
        assert!(score_ocr_readability("40M)'") < 0);
    }

    #[test]
    fn recognizes_dark_mode_cyrillic_without_latin_garble() {
        let has_cyrillic_pack = OcrEngine::AvailableRecognizerLanguages()
            .ok()
            .map(|langs| {
                let n = langs.Size().unwrap_or(0);
                (0..n).any(|i| {
                    langs
                        .GetAt(i)
                        .ok()
                        .and_then(|l| l.LanguageTag().ok())
                        .map(|t| {
                            let low = t.to_string().to_ascii_lowercase();
                            low.starts_with("uk") || low.starts_with("ru")
                        })
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false);
        if !has_cyrillic_pack {
            return;
        }

        let w = 680i32;
        let h = 110i32;
        let dir = tempfile::tempdir().unwrap();
        let png_path = dir.path().join("dark_cyr.png");

        let mut rgba = RgbaImage::from_pixel(w as u32, h as u32, Rgba([32, 35, 43, 255]));
        unsafe {
            let hdc = CreateCompatibleDC(None);
            let hbmp = CreateCompatibleBitmap(hdc, w, h);
            let old_bmp = SelectObject(hdc, hbmp.into());

            let dark_bg = windows::Win32::Graphics::Gdi::CreateSolidBrush(
                windows::Win32::Foundation::COLORREF(0x002B2320),
            );
            let rect = windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            windows::Win32::Graphics::Gdi::FillRect(hdc, &rect, dark_bg);
            let _ = DeleteObject(dark_bg.into());

            let font_name: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
            let hfont = CreateFontW(
                28,
                0,
                0,
                0,
                500,
                0,
                0,
                0,
                FONT_CHARSET(0),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(4),
                0,
                windows::core::PCWSTR(font_name.as_ptr()),
            );
            let old_font = SelectObject(hdc, hfont.into());
            SetBkColor(hdc, windows::Win32::Foundation::COLORREF(0x002B2320));
            SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00FBF6F4));

            let txt: Vec<u16> = "Хочу уточнити чому стара система".encode_utf16().collect();
            let _ = windows::Win32::Graphics::Gdi::TextOutW(hdc, 24, 38, &txt);
            let _ = BitBlt(hdc, 0, 0, w, h, Some(hdc), 0, 0, SRCCOPY);

            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut raw = vec![0u8; (w * h * 4) as usize];
            GetDIBits(
                hdc,
                hbmp,
                0,
                h as u32,
                Some(raw.as_mut_ptr() as *mut _),
                &mut bi,
                DIB_RGB_COLORS,
            );
            for y in 0..h as u32 {
                for x in 0..w as u32 {
                    let i = ((y * w as u32 + x) * 4) as usize;
                    rgba.put_pixel(x, y, Rgba([raw[i + 2], raw[i + 1], raw[i], 255]));
                }
            }
            SelectObject(hdc, old_font);
            SelectObject(hdc, old_bmp);
            let _ = DeleteObject(hfont.into());
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc);
        }

        rgba.save(&png_path).unwrap();
        let recognized = recognize_image_file(&png_path).expect("Dark Cyrillic OCR should succeed");
        let cyr_count = recognized.chars().filter(|&c| is_cyrillic(c)).count();
        assert!(
            cyr_count >= 12,
            "Expected Cyrillic characters instead of Latin garble, got: {recognized:?}"
        );
    }

    #[test]
    fn recognizes_rendered_png_text_offline() {
        let w = 520i32;
        let h = 120i32;
        let dir = tempfile::tempdir().unwrap();
        let png_path = dir.path().join("ocr_sample.png");

        let mut rgba = RgbaImage::from_pixel(w as u32, h as u32, Rgba([255, 255, 255, 255]));
        unsafe {
            let hdc = CreateCompatibleDC(None);
            let hbmp = CreateCompatibleBitmap(hdc, w, h);
            let old_bmp = SelectObject(hdc, hbmp.into());

            let white = windows::Win32::Graphics::Gdi::CreateSolidBrush(
                windows::Win32::Foundation::COLORREF(0x00FFFFFF),
            );
            let rect = windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            windows::Win32::Graphics::Gdi::FillRect(hdc, &rect, white);
            let _ = DeleteObject(white.into());

            let font_name: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
            let hfont = CreateFontW(
                36,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                FONT_CHARSET(0),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(4),
                0,
                windows::core::PCWSTR(font_name.as_ptr()),
            );
            let old_font = SelectObject(hdc, hfont.into());
            SetBkColor(hdc, windows::Win32::Foundation::COLORREF(0x00FFFFFF));
            SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00000000));

            let txt: Vec<u16> = "SparkClip Rust OCR 2026".encode_utf16().collect();
            let _ = windows::Win32::Graphics::Gdi::TextOutW(hdc, 24, 38, &txt);

            let _ = BitBlt(hdc, 0, 0, w, h, Some(hdc), 0, 0, SRCCOPY);

            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut raw = vec![0u8; (w * h * 4) as usize];
            GetDIBits(
                hdc,
                hbmp,
                0,
                h as u32,
                Some(raw.as_mut_ptr() as *mut _),
                &mut bi,
                DIB_RGB_COLORS,
            );

            for y in 0..h as u32 {
                for x in 0..w as u32 {
                    let i = ((y * w as u32 + x) * 4) as usize;
                    rgba.put_pixel(x, y, Rgba([raw[i + 2], raw[i + 1], raw[i], 255]));
                }
            }

            SelectObject(hdc, old_font);
            SelectObject(hdc, old_bmp);
            let _ = DeleteObject(hfont.into());
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc);
        }

        rgba.save(&png_path).unwrap();
        let recognized = recognize_image_file(&png_path).expect("Windows OCR should recognize text");
        let lower = recognized.to_ascii_lowercase();
        assert!(
            lower.contains("sparkclip") && lower.contains("ocr") && lower.contains("2026"),
            "Unexpected OCR result: {recognized:?}"
        );

        // Verify manual language selection against an uninstalled tag fails cleanly without fallback
        let missing = recognize_image_file_with_options(&png_path, "en", "en-US", Some("xx-ZZ"));
        assert_eq!(missing.result, Err("no_language_pack".to_string()));
        assert!(!missing.installed_languages.is_empty());

        // Verify manual mode against an installed English pack succeeds offline
        if let Some(en_pack) = missing
            .installed_languages
            .iter()
            .find(|l| l.tag.to_ascii_lowercase().starts_with("en"))
        {
            let manual_out = recognize_image_file_with_options(
                &png_path,
                "uk",
                "uk-UA",
                Some(&en_pack.tag),
            );
            let manual_text = manual_out
                .result
                .expect("Manual English OCR should succeed")
                .to_ascii_lowercase();
            assert!(
                manual_text.contains("sparkclip") && manual_text.contains("ocr"),
                "Unexpected manual OCR result: {manual_text:?}"
            );
        }
    }
}
