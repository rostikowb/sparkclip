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

fn rgb_luminance(r: u8, g: u8, b: u8) -> f64 {
    0.299 * (r as f64) + 0.587 * (g as f64) + 0.114 * (b as f64)
}

/// Normalizes alpha transparency and dark-mode contrast so Windows OCR always receives
/// opaque dark glyphs on a light background.
fn normalize_rgba_for_ocr(rgba: &mut image::RgbaImage) {
    let pixel_count = (rgba.width() as u64) * (rgba.height() as u64);
    if pixel_count == 0 {
        return;
    }

    let has_transparency = rgba.pixels().any(|px| px.0[3] < 255);
    if !has_transparency {
        let mut lum_sum: f64 = 0.0;
        let step = ((pixel_count / 4096).max(1)) as usize;
        let mut sampled = 0u64;
        for px in rgba.pixels().step_by(step) {
            let [r, g, b, _] = px.0;
            lum_sum += rgb_luminance(r, g, b);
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
        return;
    }

    let w = rgba.width() as usize;
    let h = rgba.height() as usize;
    let mut transparent_weight: f64 = 0.0;
    let mut opaque_weight: f64 = 0.0;
    let mut fg_lum_sum: f64 = 0.0;
    let mut solid_count: u64 = 0;
    let mut solid_lum_sum: f64 = 0.0;

    // 2-pass Manhattan distance-to-transparent transform (capped at 16) over solid pixels
    // (a >= 240). Image borders are treated as opaque so rounded window edges touching the
    // canvas border remain deep interior.
    let mut dist = vec![0u8; w * h];
    for y in 0..h {
        let row_off = y * w;
        for x in 0..w {
            let [r, g, b, a] = rgba.get_pixel(x as u32, y as u32).0;
            let af = a as f64;
            transparent_weight += (255 - a) as f64;
            if a > 0 {
                let lum = rgb_luminance(r, g, b);
                opaque_weight += af;
                fg_lum_sum += lum * af;
                if a >= 240 {
                    solid_count += 1;
                    solid_lum_sum += lum;
                    let mut d = 16u8;
                    if x > 0 {
                        d = d.min(dist[row_off + x - 1].saturating_add(1));
                    }
                    if y > 0 {
                        d = d.min(dist[row_off - w + x].saturating_add(1));
                    }
                    dist[row_off + x] = d;
                }
            }
        }
    }
    let mut max_dist = 0u8;
    for y in (0..h).rev() {
        let row_off = y * w;
        for x in (0..w).rev() {
            let idx = row_off + x;
            let mut d = dist[idx];
            if d > 0 {
                if x + 1 < w {
                    d = d.min(dist[idx + 1].saturating_add(1));
                }
                if y + 1 < h {
                    d = d.min(dist[idx + w].saturating_add(1));
                }
                dist[idx] = d;
                if d > max_dist {
                    max_dist = d;
                }
            }
        }
    }

    // Peel up to 3px of exterior outline/halo/drop-shadow from solid silhouettes so 1–3px
    // contrasting outlines never flip polarity and erase glyph fills.
    let core_threshold = max_dist.min(4);
    let mut core_count: u64 = 0;
    let mut core_lum_sum: f64 = 0.0;
    let mut core_dark: u64 = 0;
    let mut core_light: u64 = 0;
    if core_threshold > 0 {
        for y in 0..h {
            let row_off = y * w;
            for x in 0..w {
                if dist[row_off + x] >= core_threshold {
                    let [r, g, b, _] = rgba.get_pixel(x as u32, y as u32).0;
                    let lum = rgb_luminance(r, g, b);
                    core_count += 1;
                    core_lum_sum += lum;
                    if lum < 96.0 {
                        core_dark += 1;
                    } else if lum > 160.0 {
                        core_light += 1;
                    }
                }
            }
        }
    }

    let invert_foreground = if opaque_weight == 0.0 {
        false
    } else {
        let transparent_ratio = transparent_weight / ((pixel_count as f64) * 255.0);
        let fg_mean_lum = fg_lum_sum / opaque_weight;
        if transparent_ratio < 0.10 {
            // Mostly opaque screenshot with small transparent border/rounded corners.
            fg_mean_lum < 128.0
        } else if core_count > 0 {
            let core_mean_lum = core_lum_sum / (core_count as f64);
            let is_large_window_capture = transparent_ratio < 0.35 && max_dist >= 8;
            if core_mean_lum < 128.0 {
                // Dark core: keep dark-on-white unless it's a dark window/card containing
                // contrasting light glyphs inside its deep interior.
                let light_ratio = (core_light as f64) / (core_count as f64);
                light_ratio >= 0.005 || (is_large_window_capture && core_light > 0)
            } else {
                // Light core: invert to dark-on-white unless it's a light window/card
                // containing contrasting dark glyphs inside its deep interior.
                let dark_ratio = (core_dark as f64) / (core_count as f64);
                !(dark_ratio >= 0.005 || (is_large_window_capture && core_dark > 0))
            }
        } else if solid_count > 0 {
            (solid_lum_sum / (solid_count as f64)) >= 128.0
        } else {
            fg_mean_lum >= 128.0
        }
    };

    if invert_foreground {
        for px in rgba.pixels_mut() {
            let [r, g, b, a] = px.0;
            let alpha = a as u32;
            let r_out = 255 - ((r as u32 * alpha + 127) / 255) as u8;
            let g_out = 255 - ((g as u32 * alpha + 127) / 255) as u8;
            let b_out = 255 - ((b as u32 * alpha + 127) / 255) as u8;
            *px = Rgba([r_out, g_out, b_out, 255]);
        }
    } else {
        for px in rgba.pixels_mut() {
            let [r, g, b, a] = px.0;
            let alpha = a as u32;
            let inv_alpha = 255 - alpha;
            let r_out = ((r as u32 * alpha + 255 * inv_alpha + 127) / 255) as u8;
            let g_out = ((g as u32 * alpha + 255 * inv_alpha + 127) / 255) as u8;
            let b_out = ((b as u32 * alpha + 255 * inv_alpha + 127) / 255) as u8;
            *px = Rgba([r_out, g_out, b_out, 255]);
        }
    }
}

/// Automatically normalizes transparent PNGs and dark-mode screenshots (to dark text on white)
/// and upscales smaller UI screenshots 2x so Windows OCR reads crisp glyphs.
fn preprocess_for_ocr(png_path: &Path, max_dim: u32) -> Result<Vec<u8>, String> {
    let dyn_img = image::open(png_path).map_err(|e| format!("open image: {e}"))?;
    let mut rgba = dyn_img.to_rgba8();

    normalize_rgba_for_ocr(&mut rgba);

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

    #[test]
    fn preprocess_for_ocr_handles_transparent_dark_light_and_opaque_images() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Dark text [0,0,0,255] + anti-aliased edge on transparent [0,0,0,0] background
        let mut dark_on_trans = RgbaImage::from_pixel(100, 40, Rgba([0, 0, 0, 0]));
        for y in 10..30 {
            for x in 10..30 {
                dark_on_trans.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        dark_on_trans.put_pixel(9, 15, Rgba([0, 0, 0, 128]));
        let p1 = dir.path().join("dark_on_trans.png");
        dark_on_trans.save(&p1).unwrap();
        let out1 = image::load_from_memory(&preprocess_for_ocr(&p1, 2600).unwrap())
            .unwrap()
            .to_rgba8();
        // Background becomes opaque white; dark glyph interior stays dark (not erased to white!)
        assert_eq!(out1.get_pixel(2, 2).0, [255, 255, 255, 255]);
        let glyph1 = out1.get_pixel(40, 40).0;
        assert!(
            glyph1[0] < 30 && glyph1[1] < 30 && glyph1[2] < 30 && glyph1[3] == 255,
            "dark text on transparent PNG must remain dark after preprocessing, got {glyph1:?}"
        );

        // 2. White text [255,255,255,255] on transparent [0,0,0,0] background
        let mut light_on_trans = RgbaImage::from_pixel(100, 40, Rgba([0, 0, 0, 0]));
        for y in 10..30 {
            for x in 10..30 {
                light_on_trans.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        let p2 = dir.path().join("light_on_trans.png");
        light_on_trans.save(&p2).unwrap();
        let out2 = image::load_from_memory(&preprocess_for_ocr(&p2, 2600).unwrap())
            .unwrap()
            .to_rgba8();
        assert_eq!(out2.get_pixel(2, 2).0, [255, 255, 255, 255]);
        let glyph2 = out2.get_pixel(40, 40).0;
        assert!(
            glyph2[0] < 30 && glyph2[1] < 30 && glyph2[2] < 30 && glyph2[3] == 255,
            "white text on transparent PNG must invert to dark text on white, got {glyph2:?}"
        );

        // 3. Opaque dark-mode screenshot (dark bg + light text) -> inverted to dark on light
        let mut dark_opaque = RgbaImage::from_pixel(100, 40, Rgba([24, 24, 28, 255]));
        for y in 10..30 {
            for x in 10..30 {
                dark_opaque.put_pixel(x, y, Rgba([245, 245, 245, 255]));
            }
        }
        let p3 = dir.path().join("dark_opaque.png");
        dark_opaque.save(&p3).unwrap();
        let out3 = image::load_from_memory(&preprocess_for_ocr(&p3, 2600).unwrap())
            .unwrap()
            .to_rgba8();
        let bg3 = out3.get_pixel(2, 2).0;
        let glyph3 = out3.get_pixel(40, 40).0;
        assert!(bg3[0] > 210 && bg3[1] > 210 && bg3[2] > 210);
        assert!(glyph3[0] < 30 && glyph3[1] < 30 && glyph3[2] < 30);

        // 4. Opaque light-mode screenshot (light bg + dark text) -> preserved as dark on light
        let mut light_opaque = RgbaImage::from_pixel(100, 40, Rgba([250, 250, 250, 255]));
        for y in 10..30 {
            for x in 10..30 {
                light_opaque.put_pixel(x, y, Rgba([15, 15, 15, 255]));
            }
        }
        let p4 = dir.path().join("light_opaque.png");
        light_opaque.save(&p4).unwrap();
        let out4 = image::load_from_memory(&preprocess_for_ocr(&p4, 2600).unwrap())
            .unwrap()
            .to_rgba8();
        let bg4 = out4.get_pixel(2, 2).0;
        let glyph4 = out4.get_pixel(40, 40).0;
        assert!(bg4[0] > 230 && bg4[1] > 230 && bg4[2] > 230);
        assert!(glyph4[0] < 30 && glyph4[1] < 30 && glyph4[2] < 30);

        // 5. Rounded-corner dark-mode window (small transparent corners, opaque dark window + light text)
        let mut rounded_dark = RgbaImage::from_pixel(100, 40, Rgba([25, 28, 34, 255]));
        for y in 0..4 {
            for x in 0..4 {
                rounded_dark.put_pixel(x, y, Rgba([0, 0, 0, 0]));
            }
        }
        for y in 12..28 {
            for x in 20..40 {
                rounded_dark.put_pixel(x, y, Rgba([245, 245, 245, 255]));
            }
        }
        normalize_rgba_for_ocr(&mut rounded_dark);
        assert_eq!(rounded_dark.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert!(rounded_dark.get_pixel(80, 20).0[0] > 210);
        assert!(rounded_dark.get_pixel(30, 20).0[0] < 20);

        // 6. Dark badge with white text on a large transparent canvas
        let mut dark_badge = RgbaImage::from_pixel(100, 40, Rgba([0, 0, 0, 0]));
        for y in 5..35 {
            for x in 10..70 {
                dark_badge.put_pixel(x, y, Rgba([20, 20, 25, 255]));
            }
        }
        for y in 15..25 {
            for x in 20..50 {
                dark_badge.put_pixel(x, y, Rgba([250, 250, 250, 255]));
            }
        }
        normalize_rgba_for_ocr(&mut dark_badge);
        assert_eq!(dark_badge.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert!(dark_badge.get_pixel(12, 10).0[0] > 210);
        assert!(dark_badge.get_pixel(30, 20).0[0] < 20);

        // 7. Light badge/card with dark text on transparent canvas -> keeps dark text on white
        let mut light_badge = RgbaImage::from_pixel(100, 40, Rgba([0, 0, 0, 0]));
        for y in 5..35 {
            for x in 10..70 {
                light_badge.put_pixel(x, y, Rgba([248, 248, 248, 255]));
            }
        }
        for y in 15..25 {
            for x in 20..50 {
                light_badge.put_pixel(x, y, Rgba([15, 15, 15, 255]));
            }
        }
        normalize_rgba_for_ocr(&mut light_badge);
        assert_eq!(light_badge.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert!(light_badge.get_pixel(12, 10).0[0] > 235);
        assert!(light_badge.get_pixel(30, 20).0[0] < 25);

        // 8. White text on transparent with dark semi-transparent drop shadow AND 1px black outline
        //    must STILL invert to dark text on white (not erase white text into white!)
        let mut white_shadowed = RgbaImage::from_pixel(100, 40, Rgba([0, 0, 0, 0]));
        for y in 12..32 {
            for x in 12..32 {
                white_shadowed.put_pixel(x, y, Rgba([0, 0, 0, 170]));
            }
        }
        for y in 9..31 {
            for x in 9..31 {
                white_shadowed.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        for y in 10..30 {
            for x in 10..30 {
                white_shadowed.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        normalize_rgba_for_ocr(&mut white_shadowed);
        assert_eq!(white_shadowed.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(
            white_shadowed.get_pixel(20, 20).0,
            [0, 0, 0, 255],
            "white glyph with dark shadow/outline must invert to black"
        );

        // 9. Dark text on transparent with 1px white outline/halo must STAY dark on white
        let mut dark_outlined = RgbaImage::from_pixel(100, 40, Rgba([0, 0, 0, 0]));
        for y in 9..31 {
            for x in 9..31 {
                dark_outlined.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        for y in 10..30 {
            for x in 10..30 {
                dark_outlined.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        normalize_rgba_for_ocr(&mut dark_outlined);
        assert_eq!(dark_outlined.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(
            dark_outlined.get_pixel(20, 20).0,
            [0, 0, 0, 255],
            "dark glyph with white halo must remain black"
        );

        // 10. Fully transparent PNG does not panic and outputs opaque white
        let mut empty_trans = RgbaImage::from_pixel(16, 16, Rgba([0, 0, 0, 0]));
        normalize_rgba_for_ocr(&mut empty_trans);
        assert_eq!(empty_trans.get_pixel(8, 8).0, [255, 255, 255, 255]);
    }

    #[test]
    fn recognizes_dark_and_light_text_on_transparent_pngs_offline() {
        let w = 520i32;
        let h = 120i32;
        let dir = tempfile::tempdir().unwrap();

        // Render crisp black text on white via GDI, then convert white bg into transparent alpha
        let mut mask = vec![0u8; (w * h) as usize];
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

            let txt: Vec<u16> = "Transparent Alpha OCR 2026".encode_utf16().collect();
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
                    let gray = raw[i + 2];
                    mask[(y * w as u32 + x) as usize] = 255 - gray;
                }
            }
            SelectObject(hdc, old_font);
            SelectObject(hdc, old_bmp);
            let _ = DeleteObject(hfont.into());
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc);
        }

        // Case A: Dark text [0,0,0,alpha] on transparent [0,0,0,0] background
        let mut dark_trans = RgbaImage::new(w as u32, h as u32);
        // Case B: White text [255,255,255,alpha] on transparent [0,0,0,0] background
        let mut light_trans = RgbaImage::new(w as u32, h as u32);
        // Case C: White text with dark semi-transparent drop shadow on transparent background
        let mut light_shadow_trans = RgbaImage::from_pixel(w as u32, h as u32, Rgba([0, 0, 0, 0]));
        for y in 0..h as u32 {
            for x in 0..w as u32 {
                let alpha = mask[(y * w as u32 + x) as usize];
                dark_trans.put_pixel(x, y, Rgba([0, 0, 0, alpha]));
                light_trans.put_pixel(
                    x,
                    y,
                    if alpha == 0 {
                        Rgba([0, 0, 0, 0])
                    } else {
                        Rgba([255, 255, 255, alpha])
                    },
                );
                if alpha > 0 && x + 2 < w as u32 && y + 2 < h as u32 {
                    let shadow_a = ((alpha as u32 * 180) / 255) as u8;
                    light_shadow_trans.put_pixel(x + 2, y + 2, Rgba([0, 0, 0, shadow_a]));
                }
            }
        }
        for y in 0..h as u32 {
            for x in 0..w as u32 {
                let alpha = mask[(y * w as u32 + x) as usize];
                if alpha > 0 {
                    light_shadow_trans.put_pixel(x, y, Rgba([255, 255, 255, alpha]));
                }
            }
        }

        let dark_path = dir.path().join("dark_text_transparent.png");
        let light_path = dir.path().join("light_text_transparent.png");
        let shadow_path = dir.path().join("light_shadow_transparent.png");
        dark_trans.save(&dark_path).unwrap();
        light_trans.save(&light_path).unwrap();
        light_shadow_trans.save(&shadow_path).unwrap();

        let dark_ocr = recognize_image_file(&dark_path)
            .expect("Windows OCR must recognize dark text on transparent PNG")
            .to_ascii_lowercase();
        assert!(
            dark_ocr.contains("transparent") && dark_ocr.contains("alpha") && dark_ocr.contains("2026"),
            "Unexpected dark-on-transparent OCR result: {dark_ocr:?}"
        );

        let light_ocr = recognize_image_file(&light_path)
            .expect("Windows OCR must recognize white text on transparent PNG")
            .to_ascii_lowercase();
        assert!(
            light_ocr.contains("transparent") && light_ocr.contains("alpha") && light_ocr.contains("2026"),
            "Unexpected light-on-transparent OCR result: {light_ocr:?}"
        );

        let shadow_ocr = recognize_image_file(&shadow_path)
            .expect("Windows OCR must recognize drop-shadowed white text on transparent PNG")
            .to_ascii_lowercase();
        assert!(
            shadow_ocr.contains("transparent") && shadow_ocr.contains("alpha") && shadow_ocr.contains("2026"),
            "Unexpected drop-shadowed light-on-transparent OCR result: {shadow_ocr:?}"
        );
    }

    #[test]
    fn normalizes_thick_outlined_transparent_text_and_shadowed_dark_window() {
        // Case 1: 20x20 black glyph with a 2px white sticker halo on transparent background
        let mut dark_with_2px_halo = RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        for y in 8..32 {
            for x in 8..32 {
                dark_with_2px_halo.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        for y in 10..30 {
            for x in 10..30 {
                dark_with_2px_halo.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        normalize_rgba_for_ocr(&mut dark_with_2px_halo);
        assert_eq!(dark_with_2px_halo.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(
            dark_with_2px_halo.get_pixel(20, 20).0,
            [0, 0, 0, 255],
            "2px white halo must not flip polarity and erase black glyph fill"
        );

        // Case 2: 20x20 white glyph with a 2px black outline on transparent background
        let mut white_with_2px_outline = RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        for y in 8..32 {
            for x in 8..32 {
                white_with_2px_outline.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        for y in 10..30 {
            for x in 10..30 {
                white_with_2px_outline.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        normalize_rgba_for_ocr(&mut white_with_2px_outline);
        assert_eq!(white_with_2px_outline.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(
            white_with_2px_outline.get_pixel(20, 20).0,
            [0, 0, 0, 255],
            "2px black outline must not erase white glyph fill into white"
        );

        // Case 3: Thin 3px white stroke with 2px black outline (7px total width)
        let mut thin_white_2px_outline = RgbaImage::from_pixel(40, 40, Rgba([0, 0, 0, 0]));
        for y in 10..30 {
            for x in 10..17 {
                thin_white_2px_outline.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
            for x in 12..15 {
                thin_white_2px_outline.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        normalize_rgba_for_ocr(&mut thin_white_2px_outline);
        assert_eq!(thin_white_2px_outline.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(
            thin_white_2px_outline.get_pixel(13, 20).0,
            [0, 0, 0, 255],
            "thin 3px white stroke with 2px black outline must invert to dark text on white"
        );

        // Case 4: Dark window capture with ~20% transparent drop-shadow padding and sparse white text (<0.5%)
        let mut dark_win = RgbaImage::from_pixel(100, 100, Rgba([0, 0, 0, 0]));
        for y in 6..94 {
            for x in 6..94 {
                dark_win.put_pixel(x, y, Rgba([24, 24, 28, 255]));
            }
        }
        // Only 15 white pixels (<0.2% of dark interior)
        for x in 40..55 {
            dark_win.put_pixel(x, 50, Rgba([245, 245, 245, 255]));
        }
        normalize_rgba_for_ocr(&mut dark_win);
        assert!(
            dark_win.get_pixel(20, 20).0[0] > 200,
            "dark window surface with transparent shadow margin should invert to light background"
        );
        assert!(
            dark_win.get_pixel(47, 50).0[0] < 40,
            "sparse white text on dark shadowed window should invert to dark text"
        );
    }
}
