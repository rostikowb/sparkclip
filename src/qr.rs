use image::imageops::FilterType;
use image::{GrayImage, Luma, RgbaImage};
use std::path::Path;

/// Maximum dimension kept before running `rqrr` so pathological images stay bounded.
const MAX_QR_DECODE_DIM: u32 = 4096;
/// Maximum dimension used for the inverted-contrast (dark-mode QR) fallback pass.
const MAX_QR_INVERTED_DIM: u32 = 2048;
/// Maximum URL byte length accepted for shell-openable QR web links.
const MAX_SAFE_URL_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiPayload {
    pub ssid: String,
    pub auth_type: String,
    pub password: Option<String>,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrKind {
    /// Safe web URL ONLY (`http://` or `https://` with valid host and no control/whitespace chars).
    Url(String),
    /// Parsed Wi-Fi QR (`WIFI:S:...;T:...;P:...;;`).
    Wifi(WifiPayload),
    /// 2FA / OTP URI (`otpauth://...` or `otpauth-migration://...`).
    /// `display_label` is redacted and never contains `secret=` or `data=` parameters.
    OtpAuth { display_label: String },
    /// Plain text or any non-web URI scheme (including unsafe schemes like `file://`,
    /// `javascript:`, `cmd:`, `ms-msdt:`, which are NEVER launchable via shell open).
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedQr {
    pub raw_text: String,
    pub kind: QrKind,
}

impl DecodedQr {
    pub fn parse(raw: &str) -> Option<Self> {
        let without_bom = raw.trim_start_matches('\u{FEFF}');
        let trimmed = strip_leading_bom_and_trim(without_bom);
        if trimmed.is_empty() {
            return None;
        }

        if let Some(wifi) = parse_wifi_qr(trimmed) {
            return Some(Self {
                raw_text: trimmed.to_string(),
                kind: QrKind::Wifi(wifi),
            });
        }

        if let Some(display_label) = parse_otpauth_label(trimmed) {
            return Some(Self {
                raw_text: trimmed.to_string(),
                kind: QrKind::OtpAuth { display_label },
            });
        }

        if is_safe_web_url(trimmed) {
            return Some(Self {
                raw_text: trimmed.to_string(),
                kind: QrKind::Url(trimmed.to_string()),
            });
        }

        Some(Self {
            raw_text: without_bom.to_string(),
            kind: QrKind::Text,
        })
    }

    /// Returns `true` for payloads containing secrets (Wi-Fi passwords, 2FA/OTP URIs)
    /// that must be marked sensitive on the clipboard and never inserted into history.
    pub fn is_sensitive(&self) -> bool {
        match &self.kind {
            QrKind::Wifi(w) => w.password.is_some(),
            QrKind::OtpAuth { .. } => true,
            QrKind::Url(_) | QrKind::Text => false,
        }
    }

    /// Stable UI discriminator consumed by `PreviewView`.
    pub fn ui_kind(&self) -> &'static str {
        match &self.kind {
            QrKind::Url(_) => "url",
            QrKind::Wifi(w) if w.password.is_some() => "wifi-pass",
            QrKind::Wifi(_) => "wifi-open",
            QrKind::OtpAuth { .. } => "otp",
            QrKind::Text => "text",
        }
    }

    /// Returns the safe `http://` or `https://` URL ONLY when valid for shell opening.
    pub fn safe_open_url(&self) -> Option<&str> {
        match &self.kind {
            QrKind::Url(url) if is_safe_web_url(url) => Some(url.as_str()),
            _ => None,
        }
    }

    /// Returns the text copied when the user clicks the QR Copy / Copy password action.
    pub fn copy_payload(&self) -> &str {
        match &self.kind {
            QrKind::Url(url) => url.as_str(),
            QrKind::Wifi(w) => {
                if let Some(ref pass) = w.password {
                    pass.as_str()
                } else if !w.ssid.is_empty() {
                    w.ssid.as_str()
                } else {
                    self.raw_text.as_str()
                }
            }
            QrKind::OtpAuth { .. } | QrKind::Text => self.raw_text.as_str(),
        }
    }

    /// Compact single-line display string for the Preview QR bar.
    /// Never exposes Wi-Fi passwords or `otpauth://` secrets on screen.
    pub fn preview_text(&self) -> String {
        match &self.kind {
            QrKind::Url(url) => collapse_preview(url, 160),
            QrKind::Wifi(w) => {
                if w.ssid.trim().is_empty() {
                    "Wi-Fi".to_string()
                } else {
                    collapse_preview(&w.ssid, 120)
                }
            }
            QrKind::OtpAuth { display_label } => collapse_preview(display_label, 120),
            QrKind::Text => collapse_preview(&self.raw_text, 160),
        }
    }
}

fn strip_leading_bom_and_trim(s: &str) -> &str {
    s.trim_start_matches(|c: char| c == '\u{FEFF}' || c.is_whitespace())
        .trim_end()
}

fn is_bidi_or_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strictly validates that `s` is a safe web URL (`http://` or `https://` ONLY).
/// Rejects `file://`, `javascript:`, `vbscript:`, `data:`, `cmd:`, `ms-msdt:`,
/// `ms-settings:`, `search-ms:`, UNC paths, embedded whitespace/control/BiDi chars,
/// shell-quoting / RFC-3986-illegal chars (`\`, `"`, `<`, `>`, `{`, `}`, `|`, `^`, `` ` ``),
/// authority credentials (`user@host`), malformed host labels, and oversized URLs.
pub fn is_safe_web_url(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.len() != s.len() || trimmed.is_empty() || trimmed.len() > MAX_SAFE_URL_BYTES {
        return false;
    }
    if trimmed.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || is_bidi_or_invisible_format(c)
            || matches!(c, '\\' | '"' | '<' | '>' | '{' | '}' | '|' | '^' | '`')
    }) {
        return false;
    }

    let rest = if let Some(r) = strip_ascii_prefix_ignore_case(trimmed, "https://") {
        r
    } else if let Some(r) = strip_ascii_prefix_ignore_case(trimmed, "http://") {
        r
    } else {
        return false;
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    // IPv6 literal: `[::1]` or `[::1]:8080`
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return false;
        };
        let ipv6 = &after_open[..close_idx];
        if ipv6.is_empty()
            || !ipv6
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return false;
        }
        let suffix = &after_open[close_idx + 1..];
        if suffix.is_empty() {
            return true;
        }
        let Some(port) = suffix.strip_prefix(':') else {
            return false;
        };
        return is_valid_port(port);
    }

    // Standard host[:port]
    let (host, port_opt) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(port) = port_opt
        && !is_valid_port(port)
    {
        return false;
    }
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    for label in host.split('.') {
        if label.is_empty() || label.starts_with('-') || label.ends_with('-') {
            return false;
        }
    }
    host.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || !c.is_ascii())
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p > 0)
}

pub(crate) fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let (head, tail) = s.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(tail)
}

/// Parses a Wi-Fi QR code string (`WIFI:S:<ssid>;T:<type>;P:<pass>;H:<hidden>;;`)
/// supporting escaped characters (`\;`, `\:`, `\\`, `\,`, `\"`) and arbitrary field order.
pub fn parse_wifi_qr(raw: &str) -> Option<WifiPayload> {
    let body = strip_ascii_prefix_ignore_case(strip_leading_bom_and_trim(raw), "WIFI:")?;

    let mut ssid = String::new();
    let mut auth_type = String::new();
    let mut password: Option<String> = None;
    let mut hidden = false;

    let mut chars = body.chars().peekable();
    while chars.peek().is_some() {
        // Read key up to ':' or ';'
        let mut key = String::new();
        let mut saw_colon = false;
        for c in chars.by_ref() {
            if c == ':' {
                saw_colon = true;
                break;
            }
            if c == ';' {
                break;
            }
            key.push(c);
        }
        if !saw_colon {
            // Trailing `;;` or empty field
            continue;
        }

        // Read value up to unescaped ';'
        let mut val = String::new();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(escaped) = chars.next() {
                    val.push(escaped);
                } else {
                    val.push('\\');
                }
            } else if c == ';' {
                break;
            } else {
                val.push(c);
            }
        }

        match key.trim().to_ascii_uppercase().as_str() {
            "S" => ssid = val,
            "T" => auth_type = val,
            "P" if !val.is_empty() => password = Some(val),
            "H" => {
                hidden = val.trim().eq_ignore_ascii_case("true") || val.trim() == "1";
            }
            _ => {}
        }
    }

    if auth_type.eq_ignore_ascii_case("nopass") {
        password = None;
    }

    if ssid.is_empty() && password.is_none() {
        return None;
    }

    Some(WifiPayload {
        ssid,
        auth_type,
        password,
        hidden,
    })
}

/// Parses a redacted display label for `otpauth://` or `otpauth-migration://` URIs
/// without ever including the `secret=` or `data=` parameters.
fn parse_otpauth_label(raw: &str) -> Option<String> {
    if strip_ascii_prefix_ignore_case(raw, "otpauth-migration://").is_some() {
        return Some("2FA".to_string());
    }
    let rest = strip_ascii_prefix_ignore_case(raw, "otpauth://")?;
    let (path_part, query_part) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };

    // Strip leading `totp/` or `hotp/`
    let raw_label = match path_part.split_once('/') {
        Some((_, lbl)) => lbl,
        None => "",
    };
    let label = percent_decode_lossy(raw_label).trim().to_string();

    let mut issuer = String::new();
    if let Some(q) = query_part {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=')
                && k.eq_ignore_ascii_case("issuer")
            {
                issuer = percent_decode_lossy(v).trim().to_string();
                break;
            }
        }
    }

    if !issuer.is_empty() && !label.is_empty() {
        if label
            .to_ascii_lowercase()
            .starts_with(&format!("{}:", issuer.to_ascii_lowercase()))
        {
            Some(label)
        } else {
            Some(format!("{issuer} · {label}"))
        }
    } else if !label.is_empty() {
        Some(label)
    } else if !issuer.is_empty() {
        Some(issuer)
    } else {
        Some("2FA".to_string())
    }
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn collapse_preview(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = false;
    let mut count = 0usize;
    for ch in s.trim().chars() {
        if is_bidi_or_invisible_format(ch) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
        } else {
            out.push(ch);
            count += 1;
            prev_ws = false;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
    }
    out.trim_end().to_string()
}

/// Decodes the first valid QR code found in an image file on disk (100% offline).
/// Transparent PNGs (such as black or white QR modules on transparent backgrounds) are
/// alpha-composited onto white (and black fallback) before grayscale conversion.
/// Intended to run on a background worker thread only when opening an image in Quick Preview
/// or as a fallback when Windows OCR returns `no_text`.
pub fn decode_qr_from_image_path(path: &Path) -> Option<DecodedQr> {
    let dyn_img = image::open(path).ok()?;
    if dyn_img.color().has_alpha() {
        let rgba = dyn_img.to_rgba8();
        if rgba.pixels().any(|p| p.0[3] < 255) {
            let on_white = composite_rgba_to_luma(&rgba, 255);
            if let Some(decoded) = decode_qr_from_luma(&on_white) {
                return Some(decoded);
            }
            let on_black = composite_rgba_to_luma(&rgba, 0);
            return decode_qr_from_luma(&on_black);
        }
    }
    let gray = dyn_img.to_luma8();
    decode_qr_from_luma(&gray)
}

fn composite_rgba_to_luma(rgba: &RgbaImage, bg_luma: u8) -> GrayImage {
    let bg = bg_luma as u32;
    let mut out = GrayImage::new(rgba.width(), rgba.height());
    for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
        let [r, g, b, a] = src.0;
        // ITU-R BT.601 integer luminance
        let fg = (77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32 + 128) >> 8;
        let alpha = a as u32;
        let blended = (fg * alpha + bg * (255 - alpha) + 127) / 255;
        dst.0[0] = blended as u8;
    }
    out
}

/// Decodes the first valid QR code from an 8-bit grayscale image, handling normal
/// dark-on-light QR codes, tightly cropped (zero quiet-zone) QR codes of any size,
/// and dark-mode light-on-dark QR codes.
pub fn decode_qr_from_luma(gray: &GrayImage) -> Option<DecodedQr> {
    if gray.width() < 16 || gray.height() < 16 {
        return None;
    }

    let bounded = downscale_if_larger(gray, MAX_QR_DECODE_DIM);
    let img_ref = bounded.as_ref().unwrap_or(gray);

    // Pass 1: standard dark-on-light QR decode
    if let Some(decoded) = try_decode_gray(img_ref) {
        return Some(decoded);
    }

    // Pass 2: tightly cropped QR codes (add quiet zone; also 2x upscale when small)
    let padded = pad_quiet_zone(img_ref, 255);
    if let Some(decoded) = try_decode_gray(&padded) {
        return Some(decoded);
    }

    // Pass 3: dark-mode light-on-dark QR codes (invert luminance)
    let inv_source = downscale_if_larger(img_ref, MAX_QR_INVERTED_DIM);
    let inv_ref = inv_source.as_ref().unwrap_or(img_ref);
    let inverted = invert_gray(inv_ref);
    if let Some(decoded) = try_decode_gray(&inverted) {
        return Some(decoded);
    }

    // Pass 4: tightly cropped dark-mode QR codes
    let padded_inv = pad_quiet_zone(&inverted, 255);
    if let Some(decoded) = try_decode_gray(&padded_inv) {
        return Some(decoded);
    }

    None
}

fn downscale_if_larger(gray: &GrayImage, max_dim: u32) -> Option<GrayImage> {
    if gray.width() <= max_dim && gray.height() <= max_dim {
        return None;
    }
    let scale = (max_dim as f64 / gray.width() as f64).min(max_dim as f64 / gray.height() as f64);
    let nw = ((gray.width() as f64 * scale).round() as u32).max(1);
    let nh = ((gray.height() as f64 * scale).round() as u32).max(1);
    Some(image::imageops::resize(gray, nw, nh, FilterType::Triangle))
}

fn invert_gray(gray: &GrayImage) -> GrayImage {
    let mut out = gray.clone();
    for p in out.pixels_mut() {
        p.0[0] = 255 - p.0[0];
    }
    out
}

fn pad_quiet_zone(gray: &GrayImage, border_luma: u8) -> GrayImage {
    let small = gray.width() < 300 && gray.height() < 300;
    let pad = if small {
        16u32
    } else {
        (gray.width().min(gray.height()) / 16).clamp(16, 48)
    };
    let pw = gray.width() + pad * 2;
    let ph = gray.height() + pad * 2;
    let mut canvas = GrayImage::from_pixel(pw, ph, Luma([border_luma]));
    image::imageops::overlay(&mut canvas, gray, pad as i64, pad as i64);
    if small {
        image::imageops::resize(&canvas, pw * 2, ph * 2, FilterType::Nearest)
    } else {
        canvas
    }
}

fn try_decode_gray(gray: &GrayImage) -> Option<DecodedQr> {
    let w = gray.width() as usize;
    let h = gray.height() as usize;
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| {
        gray.get_pixel(x as u32, y as u32).0[0]
    });
    for grid in prepared.detect_grids() {
        if let Ok((_meta, content)) = grid.decode()
            && let Some(decoded) = DecodedQr::parse(&content)
        {
            return Some(decoded);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrcode::{Color as QrColor, QrCode};

    fn render_qr_png(payload: &str, module_px: u32, quiet_modules: u32, invert: bool) -> GrayImage {
        let code = QrCode::new(payload.as_bytes()).expect("encode qr");
        let side = code.width() as u32;
        let total = (side + quiet_modules * 2) * module_px;
        let bg = if invert { 20u8 } else { 255u8 };
        let fg = if invert { 245u8 } else { 0u8 };
        let mut img = GrayImage::from_pixel(total, total, Luma([bg]));
        for y in 0..side {
            for x in 0..side {
                if code[(x as usize, y as usize)] == QrColor::Dark {
                    let bx = (x + quiet_modules) * module_px;
                    let by = (y + quiet_modules) * module_px;
                    for dy in 0..module_px {
                        for dx in 0..module_px {
                            img.put_pixel(bx + dx, by + dy, Luma([fg]));
                        }
                    }
                }
            }
        }
        img
    }

    #[test]
    fn decodes_real_generated_qr_png_for_url_wifi_otp_plain_and_dark_mode() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Safe HTTPS URL
        let url_path = dir.path().join("qr_url.png");
        render_qr_png("https://sparkclip.app/docs?v=2#qr", 6, 4, false)
            .save(&url_path)
            .unwrap();
        let url_qr = decode_qr_from_image_path(&url_path).expect("decode URL QR");
        assert_eq!(url_qr.ui_kind(), "url");
        assert_eq!(
            url_qr.safe_open_url(),
            Some("https://sparkclip.app/docs?v=2#qr")
        );
        assert_eq!(url_qr.copy_payload(), "https://sparkclip.app/docs?v=2#qr");
        assert!(!url_qr.is_sensitive());

        // 2. WPA Wi-Fi QR with escaped characters
        let wifi_path = dir.path().join("qr_wifi.png");
        render_qr_png(
            r"WIFI:T:WPA;S:Cafe\;Guest\:5G;P:p@ss\;w\\ord\,1;;",
            6,
            4,
            false,
        )
        .save(&wifi_path)
        .unwrap();
        let wifi_qr = decode_qr_from_image_path(&wifi_path).expect("decode Wi-Fi QR");
        assert_eq!(wifi_qr.ui_kind(), "wifi-pass");
        assert!(wifi_qr.is_sensitive());
        assert_eq!(wifi_qr.safe_open_url(), None);
        assert_eq!(wifi_qr.preview_text(), "Cafe;Guest:5G");
        assert_eq!(wifi_qr.copy_payload(), r"p@ss;w\ord,1");
        assert!(
            !wifi_qr.preview_text().contains("p@ss"),
            "Wi-Fi password must never be rendered in preview text"
        );

        // 3. Inverted (dark-mode) plain text QR with tight crop (no quiet zone)
        let dark_path = dir.path().join("qr_dark.png");
        render_qr_png("Hello offline SparkClip QR!", 4, 0, true)
            .save(&dark_path)
            .unwrap();
        let dark_qr = decode_qr_from_image_path(&dark_path).expect("decode dark-mode QR");
        assert_eq!(dark_qr.ui_kind(), "text");
        assert_eq!(dark_qr.raw_text, "Hello offline SparkClip QR!");
        assert!(!dark_qr.is_sensitive());

        // 4. otpauth:// 2FA QR redacts secret in preview and marks sensitive
        let otp_uri =
            "otpauth://totp/GitHub:alice%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=GitHub";
        let otp_path = dir.path().join("qr_otp.png");
        render_qr_png(otp_uri, 6, 4, false).save(&otp_path).unwrap();
        let otp_qr = decode_qr_from_image_path(&otp_path).expect("decode otpauth QR");
        assert_eq!(otp_qr.ui_kind(), "otp");
        assert!(otp_qr.is_sensitive());
        assert_eq!(otp_qr.safe_open_url(), None);
        assert_eq!(otp_qr.copy_payload(), otp_uri);
        assert!(
            !otp_qr.preview_text().contains("JBSWY3DPEHPK3PXP"),
            "OTP secret must NEVER be displayed in preview text"
        );
        assert!(otp_qr.preview_text().contains("GitHub"));
        assert!(otp_qr.preview_text().contains("alice@example.com"));

        // 5. Blank image (no QR) returns None cleanly
        let blank_path = dir.path().join("blank.png");
        GrayImage::from_pixel(200, 120, Luma([240]))
            .save(&blank_path)
            .unwrap();
        assert!(decode_qr_from_image_path(&blank_path).is_none());
    }

    #[test]
    fn url_validation_allows_only_safe_http_https_and_rejects_dangerous_schemes() {
        for safe in [
            "https://example.com",
            "http://example.com:8080/path?q=1#frag",
            "HTTPS://GitHub.com/rostikowb/sparkclip",
            "http://192.168.1.1/admin",
            "http://[::1]:3000/test",
            "https://youtube.com/@sparkclip",
        ] {
            assert!(is_safe_web_url(safe), "expected safe URL: {safe}");
            let qr = DecodedQr::parse(safe).unwrap();
            assert_eq!(qr.ui_kind(), "url");
            assert_eq!(qr.safe_open_url(), Some(safe));
        }

        for dangerous in [
            "file:///C:/Windows/System32/calc.exe",
            "FILE://server/share/payload.exe",
            "javascript:alert(1)",
            "JAVASCRIPT:void(0)",
            "vbscript:msgbox(1)",
            "data:text/html,<script>alert(1)</script>",
            "cmd:/c calc.exe",
            "ms-msdt:/id PCWDiagnostic /skip force",
            "ms-settings:windowsupdate",
            "search-ms:query=test",
            "shell:startup",
            "mailto:user@example.com",
            "ftp://example.com/file.zip",
            r"\\server\share\run.bat",
            r"C:\Windows\System32\cmd.exe",
            "https://",
            "http:///no-host",
            "https://google.com@evil.com/phish",
            "https://example.com/a b",
            "https://example.com/\ncmd",
            r"https://example.com\evil",
            "https://example.com:0/badport",
            "https://example.com:99999/badport",
        ] {
            assert!(
                !is_safe_web_url(dangerous),
                "MUST reject dangerous or invalid URL: {dangerous}"
            );
            let qr = DecodedQr::parse(dangerous).unwrap();
            assert_eq!(qr.ui_kind(), "text", "must degrade to plain text: {dangerous}");
            assert_eq!(qr.safe_open_url(), None, "must NEVER open: {dangerous}");
        }
    }

    #[test]
    fn wifi_parser_handles_escaped_chars_arbitrary_order_and_open_vs_wpa() {
        // Escaped special chars & arbitrary field order (P before S before T)
        let wpa = parse_wifi_qr(r"wifi:P:sec\:ret\,\\semi\;;H:true;S:Office\;5G;T:WPA2;;")
            .expect("parse WPA");
        assert_eq!(wpa.ssid, "Office;5G");
        assert_eq!(wpa.auth_type, "WPA2");
        assert_eq!(wpa.password.as_deref(), Some(r"sec:ret,\semi;"));
        assert!(wpa.hidden);

        // Open network with T:nopass -> no password, not sensitive, copies SSID
        let open_qr = DecodedQr::parse("WIFI:S:Airport Free WiFi;T:nopass;;").unwrap();
        assert_eq!(open_qr.ui_kind(), "wifi-open");
        assert!(!open_qr.is_sensitive());
        assert_eq!(open_qr.preview_text(), "Airport Free WiFi");
        assert_eq!(open_qr.copy_payload(), "Airport Free WiFi");

        // Open network with empty P: -> no password
        let open_empty_p = DecodedQr::parse("WIFI:S:GuestNet;T:WPA;P:;;").unwrap();
        assert_eq!(open_empty_p.ui_kind(), "wifi-open");
        assert!(!open_empty_p.is_sensitive());

        // Malformed empty WIFI string degrades to plain text
        let malformed = DecodedQr::parse("WIFI:;;").unwrap();
        assert_eq!(malformed.ui_kind(), "text");
    }

    #[test]
    fn empty_or_whitespace_qr_returns_none() {
        assert!(DecodedQr::parse("").is_none());
        assert!(DecodedQr::parse("   \r\n\t ").is_none());
        assert!(DecodedQr::parse("\u{FEFF}").is_none());
        assert!(DecodedQr::parse("\u{FEFF}   \r\n\t ").is_none());
        assert!(DecodedQr::parse("  \u{FEFF}  ").is_none());
    }

    #[test]
    fn strips_leading_utf8_bom_for_unicode_wifi_otp_and_url_qr_codes() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Unicode Ukrainian Wi-Fi QR prefixed with UTF-8 BOM (as generated by QRCode.js)
        let raw_wifi = "\u{FEFF}WIFI:T:WPA;S:Кав'ярня_Київ_5G;P:секретний_пароль_99;;";
        let wifi = DecodedQr::parse(raw_wifi).expect("parse BOM-prefixed Unicode Wi-Fi");
        assert_eq!(wifi.ui_kind(), "wifi-pass");
        assert!(wifi.is_sensitive());
        assert_eq!(wifi.safe_open_url(), None);
        assert_eq!(wifi.preview_text(), "Кав'ярня_Київ_5G");
        assert_eq!(wifi.copy_payload(), "секретний_пароль_99");
        assert!(
            !wifi.preview_text().contains("секретний"),
            "Wi-Fi password must NEVER be exposed in preview text when BOM is present"
        );
        // Direct parse_wifi_qr also tolerates leading BOM
        let parsed_direct = parse_wifi_qr(raw_wifi).expect("direct parse_wifi_qr with BOM");
        assert_eq!(parsed_direct.ssid, "Кав'ярня_Київ_5G");
        assert_eq!(parsed_direct.password.as_deref(), Some("секретний_пароль_99"));

        // Full PNG encode -> decode roundtrip for BOM-prefixed Unicode Wi-Fi QR
        let wifi_png = dir.path().join("qr_bom_wifi.png");
        render_qr_png(raw_wifi, 6, 4, false).save(&wifi_png).unwrap();
        let wifi_decoded = decode_qr_from_image_path(&wifi_png).expect("decode BOM Wi-Fi PNG");
        assert_eq!(wifi_decoded.ui_kind(), "wifi-pass");
        assert!(wifi_decoded.is_sensitive());
        assert_eq!(wifi_decoded.preview_text(), "Кав'ярня_Київ_5G");
        assert_eq!(wifi_decoded.copy_payload(), "секретний_пароль_99");

        // 2. Unicode otpauth:// QR prefixed with UTF-8 BOM
        let otp_clean =
            "otpauth://totp/Дія:олена%40example.ua?secret=JBSWY3DPEHPK3PXP&issuer=Дія";
        let raw_otp = format!("\u{FEFF}{otp_clean}");
        let otp = DecodedQr::parse(&raw_otp).expect("parse BOM-prefixed Unicode OTP");
        assert_eq!(otp.ui_kind(), "otp");
        assert!(otp.is_sensitive());
        assert_eq!(otp.safe_open_url(), None);
        assert_eq!(otp.copy_payload(), otp_clean);
        assert!(
            !otp.preview_text().contains("JBSWY3DPEHPK3PXP"),
            "OTP secret must NEVER be exposed in preview text when BOM is present"
        );
        assert!(otp.preview_text().contains("Дія"));
        assert!(otp.preview_text().contains("олена@example.ua"));

        // Full PNG roundtrip for BOM-prefixed Unicode OTP QR
        let otp_png = dir.path().join("qr_bom_otp.png");
        render_qr_png(&raw_otp, 6, 4, false).save(&otp_png).unwrap();
        let otp_decoded = decode_qr_from_image_path(&otp_png).expect("decode BOM OTP PNG");
        assert_eq!(otp_decoded.ui_kind(), "otp");
        assert!(otp_decoded.is_sensitive());
        assert_eq!(otp_decoded.copy_payload(), otp_clean);
        assert!(!otp_decoded.preview_text().contains("JBSWY3DPEHPK3PXP"));

        // 3. BOM-prefixed otpauth-migration:// URI
        let mig = DecodedQr::parse("\u{FEFF}otpauth-migration://offline?data=SECRET_BLOB")
            .expect("parse BOM otpauth-migration");
        assert_eq!(mig.ui_kind(), "otp");
        assert!(mig.is_sensitive());
        assert_eq!(mig.preview_text(), "2FA");
        assert!(!mig.preview_text().contains("SECRET_BLOB"));

        // 4. BOM-prefixed Unicode HTTPS URL
        let url_clean = "https://example.ua/привіт";
        let url = DecodedQr::parse(&format!("\u{FEFF}{url_clean}")).expect("parse BOM URL");
        assert_eq!(url.ui_kind(), "url");
        assert_eq!(url.safe_open_url(), Some(url_clean));
        assert_eq!(url.copy_payload(), url_clean);
    }

    #[test]
    fn plain_text_qr_preserves_leading_and_trailing_whitespace_and_newlines() {
        let payload = "  indented line 1\n    indented line 2  \r\n";
        let qr = DecodedQr::parse(payload).expect("parse plain text with whitespace");
        assert_eq!(qr.ui_kind(), "text");
        assert!(!qr.is_sensitive());
        assert_eq!(qr.raw_text, payload);
        assert_eq!(qr.copy_payload(), payload);
        assert_eq!(qr.preview_text(), "indented line 1 indented line 2");

        // Leading UTF-8 BOM is stripped while preserving surrounding spaces and trailing newline
        let bom_payload = "\u{FEFF}  Привіт, світ!  \n";
        let bom_qr = DecodedQr::parse(bom_payload).expect("parse BOM plain text");
        assert_eq!(bom_qr.ui_kind(), "text");
        assert_eq!(bom_qr.raw_text, "  Привіт, світ!  \n");
        assert_eq!(bom_qr.copy_payload(), "  Привіт, світ!  \n");
        assert_eq!(bom_qr.preview_text(), "Привіт, світ!");
    }

    #[test]
    fn decodes_transparent_png_and_large_zero_quiet_zone_qr() {
        use image::{Rgba, RgbaImage};
        let dir = tempfile::tempdir().unwrap();

        // 1. Black QR modules (0,0,0,255) on transparent black (0,0,0,0)
        let code = QrCode::new(b"https://sparkclip.app/transparent").expect("encode qr");
        let side = code.width() as u32;
        let module_px = 6u32;
        let quiet = 4u32;
        let total = (side + quiet * 2) * module_px;
        let mut rgba = RgbaImage::from_pixel(total, total, Rgba([0, 0, 0, 0]));
        for y in 0..side {
            for x in 0..side {
                if code[(x as usize, y as usize)] == QrColor::Dark {
                    let bx = (x + quiet) * module_px;
                    let by = (y + quiet) * module_px;
                    for dy in 0..module_px {
                        for dx in 0..module_px {
                            rgba.put_pixel(bx + dx, by + dy, Rgba([0, 0, 0, 255]));
                        }
                    }
                }
            }
        }
        let trans_dark_path = dir.path().join("qr_trans_dark.png");
        rgba.save(&trans_dark_path).unwrap();
        let decoded = decode_qr_from_image_path(&trans_dark_path)
            .expect("must decode black QR on transparent background");
        assert_eq!(decoded.raw_text, "https://sparkclip.app/transparent");

        // 2. White QR modules (255,255,255,255) on transparent white (255,255,255,0)
        let mut rgba_white = RgbaImage::from_pixel(total, total, Rgba([255, 255, 255, 0]));
        for y in 0..side {
            for x in 0..side {
                if code[(x as usize, y as usize)] == QrColor::Dark {
                    let bx = (x + quiet) * module_px;
                    let by = (y + quiet) * module_px;
                    for dy in 0..module_px {
                        for dx in 0..module_px {
                            rgba_white.put_pixel(bx + dx, by + dy, Rgba([255, 255, 255, 255]));
                        }
                    }
                }
            }
        }
        let trans_white_path = dir.path().join("qr_trans_white.png");
        rgba_white.save(&trans_white_path).unwrap();
        let decoded_w = decode_qr_from_image_path(&trans_white_path)
            .expect("must decode white QR on transparent background");
        assert_eq!(decoded_w.raw_text, "https://sparkclip.app/transparent");

        // 3. Large (>= 300px) tightly cropped QR with 0 quiet zone (common on 150-200% DPI screenshots)
        let large_zero_quiet_path = dir.path().join("qr_large_tight.png");
        let large_img = render_qr_png("https://sparkclip.app/tight-crop", 16, 0, false);
        assert!(large_img.width() >= 300 && large_img.height() >= 300);
        large_img.save(&large_zero_quiet_path).unwrap();
        let decoded_large = decode_qr_from_image_path(&large_zero_quiet_path)
            .expect("must decode >=300px tightly cropped QR with 0 quiet zone");
        assert_eq!(decoded_large.raw_text, "https://sparkclip.app/tight-crop");
    }

    #[test]
    fn url_validation_rejects_shell_quote_bidi_bad_labels_and_oversized_urls() {
        let oversized = format!("https://example.com/{}", "a".repeat(5000));
        for bad in [
            r#"https://example.com/"--gpu-launcher=calc"#,
            "https://example.com/<script>",
            "https://example.com/a>b",
            "https://example.com/a|b",
            "https://example.com/a`b`",
            "https://example.com/\u{202E}moc.elgoog",
            "https://example.com/\u{2066}spoof",
            "https://foo-.example.com",
            "https://example.-com",
            oversized.as_str(),
        ] {
            assert!(!is_safe_web_url(bad), "MUST reject unsafe URL: {bad:?}");
            let qr = DecodedQr::parse(bad).unwrap();
            assert_eq!(qr.safe_open_url(), None);
        }

        // Preview text strips BiDi spoofing characters and falls back on whitespace SSID
        let bidi_qr = DecodedQr::parse("hello\u{202E}world").unwrap();
        assert_eq!(bidi_qr.preview_text(), "helloworld");

        let ws_wifi = DecodedQr::parse("WIFI:S:   ;T:WPA;P:secret;;").unwrap();
        assert_eq!(ws_wifi.preview_text(), "Wi-Fi");
    }
}
