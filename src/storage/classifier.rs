#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Code,
    Image,
    Url,
    Color,
    File,
}

impl ClipKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Code => "code",
            Self::Image => "image",
            Self::Url => "url",
            Self::Color => "color",
            Self::File => "file",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "code" => Self::Code,
            "image" => Self::Image,
            "url" => Self::Url,
            "color" => Self::Color,
            "file" => Self::File,
            _ => Self::Text,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    pub kind: ClipKind,
    pub language: Option<String>,
    pub color_rgba: Option<(u8, u8, u8, u8)>,
}

pub fn classify_text(text: &str) -> Classification {
    let trimmed = text.trim();

    if let Some(rgba) = parse_css_color(trimmed) {
        return Classification {
            kind: ClipKind::Color,
            language: None,
            color_rgba: Some(rgba),
        };
    }

    if is_single_url(trimmed) {
        return Classification {
            kind: ClipKind::Url,
            language: None,
            color_rgba: None,
        };
    }

    if let Some(lang) = detect_code_language(trimmed) {
        return Classification {
            kind: ClipKind::Code,
            language: Some(lang.to_string()),
            color_rgba: None,
        };
    }

    Classification {
        kind: ClipKind::Text,
        language: None,
        color_rgba: None,
    }
}

pub fn split_url(url: &str) -> (String, String) {
    let trimmed = url.trim();
    let without_scheme = crate::qr::strip_ascii_prefix_ignore_case(trimmed, "https://")
        .or_else(|| crate::qr::strip_ascii_prefix_ignore_case(trimmed, "http://"))
        .unwrap_or(trimmed);
    match without_scheme.find(['/', '?', '#']) {
        Some(idx) => {
            let host = &without_scheme[..idx];
            let suffix = &without_scheme[idx..];
            if suffix == "/" {
                (host.to_string(), String::new())
            } else {
                (host.to_string(), suffix.to_string())
            }
        }
        None => (without_scheme.to_string(), String::new()),
    }
}

pub fn is_single_url(s: &str) -> bool {
    crate::qr::is_safe_web_url(s)
}

/// Trims `raw` and returns it ONLY if it passes strict `qr::is_safe_web_url` validation.
pub fn safe_web_url_for_open(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    crate::qr::is_safe_web_url(trimmed).then_some(trimmed)
}

pub fn parse_css_color(s: &str) -> Option<(u8, u8, u8, u8)> {
    if s.len() > 48 || s.contains('\n') {
        return None;
    }
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some((r, g, b, 255))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some((r, g, b, 255))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some((r, g, b, a))
            }
            _ => None,
        };
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() == 3 || parts.len() == 4 {
            let r: u8 = parts[0].parse().ok()?;
            let g: u8 = parts[1].parse().ok()?;
            let b: u8 = parts[2].parse().ok()?;
            let a: u8 = if parts.len() == 4 {
                let af: f32 = parts[3].parse().ok()?;
                (af.clamp(0.0, 1.0) * 255.0).round() as u8
            } else {
                255
            };
            return Some((r, g, b, a));
        }
    }

    if let Some(inner) = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() == 3 || parts.len() == 4 {
            let h: f32 = parts[0].trim_end_matches("deg").parse().ok()?;
            let sat: f32 = parts[1].strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
            let light: f32 = parts[2].strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
            let a: u8 = if parts.len() == 4 {
                let af: f32 = parts[3].parse().ok()?;
                (af.clamp(0.0, 1.0) * 255.0).round() as u8
            } else {
                255
            };
            let (r, g, b) = hsl_to_rgb(h, sat.clamp(0.0, 1.0), light.clamp(0.0, 1.0));
            return Some((r, g, b, a));
        }
    }

    None
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r1 + m) * 255.0).round() as u8,
        ((g1 + m) * 255.0).round() as u8,
        ((b1 + m) * 255.0).round() as u8,
    )
}

fn detect_code_language(s: &str) -> Option<&'static str> {
    if s.is_empty() || s.len() > 200_000 {
        return None;
    }
    let first_line = s.lines().next().unwrap_or("").trim();

    // JSON object/array
    if (s.starts_with('{') && s.ends_with('}') && s.contains("\":"))
        || (s.starts_with('[') && s.ends_with(']') && s.contains("\":"))
    {
        return Some("JSON");
    }

    // Rust
    if s.contains("fn ") && (s.contains("->") || s.contains("::") || s.contains("let mut ") || s.contains("pub fn"))
        || s.contains("let mut ")
        || (s.contains("impl ") && s.contains('{'))
        || (s.contains("let ") && s.contains("::") && s.contains(';'))
    {
        return Some("Rust");
    }

    // PowerShell / CLI one-liners
    let cli_prefixes = [
        "cargo ", "git ", "npm ", "pnpm ", "yarn ", "bun ", "docker ", "kubectl ", "pwsh ",
        "powershell ", "winget ", "choco ", "ssh ", "curl ", "python ", "pip ", "uv ",
        "Get-", "Set-", "Remove-", "New-", "Start-", "Stop-",
    ];
    if !s.contains('\n') && cli_prefixes.iter().any(|p| first_line.starts_with(p)) {
        return Some("PowerShell");
    }

    // CSS
    if (s.contains(":root") || s.contains("--") && s.contains(':')) && s.contains('{') && s.contains('}') {
        return Some("CSS");
    }

    // SQL
    let upper = first_line.to_ascii_uppercase();
    if (upper.starts_with("SELECT ") && s.to_ascii_uppercase().contains(" FROM "))
        || upper.starts_with("INSERT INTO ")
        || upper.starts_with("CREATE TABLE ")
        || upper.starts_with("UPDATE ") && s.to_ascii_uppercase().contains(" SET ")
    {
        return Some("SQL");
    }

    // HTML / XML / SVG
    if (first_line.starts_with("<!DOCTYPE") || first_line.starts_with("<html") || first_line.starts_with("<svg") || first_line.starts_with("<div"))
        && s.contains("</")
    {
        return Some("HTML");
    }

    // TypeScript / JavaScript
    if s.contains("const ") && (s.contains("=>") || s.contains("function") || s.contains("import "))
        || s.contains("interface ") && s.contains('{')
        || s.contains("export default ")
        || s.contains("export function ")
        || s.contains("async function ")
    {
        if s.contains(": string") || s.contains(": number") || s.contains("interface ") {
            return Some("TypeScript");
        }
        return Some("JavaScript");
    }

    // Python
    if (s.contains("def ") && s.contains("):") ) || (s.contains("import ") && s.contains("def ")) || first_line.starts_with("from ") && first_line.contains(" import ") {
        return Some("Python");
    }

    // Generic code heuristics (multiple lines with braces + semicolons/arrows)
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() >= 2 {
        let mut score = 0;
        if s.contains('{') && s.contains('}') {
            score += 2;
        }
        if s.contains("();") || s.contains(");") || s.contains("?;") {
            score += 2;
        }
        if s.contains("=>") || s.contains("::") || s.contains("==") || s.contains("!=") {
            score += 1;
        }
        if lines.iter().filter(|l| l.starts_with("  ") || l.starts_with('\t')).count() >= 2 {
            score += 1;
        }
        if score >= 4 {
            return Some("Code");
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_colors() {
        let c = classify_text("#A78BFA");
        assert_eq!(c.kind, ClipKind::Color);
        assert_eq!(c.color_rgba, Some((167, 139, 250, 255)));

        let rgb = classify_text("rgb(67, 189, 155)");
        assert_eq!(rgb.kind, ClipKind::Color);
        assert_eq!(rgb.color_rgba, Some((67, 189, 155, 255)));

        let hsl = classify_text("hsl(25, 92%, 68%)");
        assert_eq!(hsl.kind, ClipKind::Color);
        assert!(hsl.color_rgba.is_some());
    }

    #[test]
    fn detects_urls() {
        let c = classify_text("https://github.com/slint-ui/slint");
        assert_eq!(c.kind, ClipKind::Url);
        assert_eq!(
            split_url("https://github.com/slint-ui/slint"),
            ("github.com".to_string(), "/slint-ui/slint".to_string())
        );

        // Case-insensitive HTTP/HTTPS schemes
        assert_eq!(classify_text("HTTPS://example.com").kind, ClipKind::Url);
        assert_eq!(classify_text("HtTp://localhost:3000/api").kind, ClipKind::Url);
        assert_eq!(
            split_url("HTTPS://Example.COM/docs"),
            ("Example.COM".to_string(), "/docs".to_string())
        );

        // Query '?' and fragment '#' terminate the host in split_url
        assert_eq!(
            split_url("https://example.com?a=b"),
            ("example.com".to_string(), "?a=b".to_string())
        );
        assert_eq!(
            split_url("https://example.com#section"),
            ("example.com".to_string(), "#section".to_string())
        );
        assert_eq!(
            split_url("https://example.com/?a=b"),
            ("example.com".to_string(), "/?a=b".to_string())
        );
        assert_eq!(
            split_url("https://example.com/"),
            ("example.com".to_string(), String::new())
        );
        assert_eq!(
            split_url("HTTPS://example.com:8443?k=1#top"),
            ("example.com:8443".to_string(), "?k=1#top".to_string())
        );
        assert_eq!(
            split_url("http://[::1]:8080#frag"),
            ("[::1]:8080".to_string(), "#frag".to_string())
        );

        // Safe URL helper trims outer whitespace and validates strictly
        assert_eq!(
            safe_web_url_for_open("  HTTPS://example.com?a=b  "),
            Some("HTTPS://example.com?a=b")
        );
    }

    #[test]
    fn rejects_unsafe_urls_in_classification_and_open_url_validation() {
        let oversized = format!("https://example.com/{}", "a".repeat(5000));
        for unsafe_url in [
            "https://google.com@evil.com",
            "https://user:pass@example.com/login",
            "https://example.com/\ttab",
            "https://example.com/\x07ctrl",
            "https://example.com/\u{202E}moc.elgoog",
            "https://example.com/\u{2066}spoof",
            r#"https://example.com/"--gpu-launcher=calc"#,
            r"https://example.com\evil",
            "https://example.com/<script>",
            "https://example.com/a|b",
            "https://example.com/a^b",
            "https://example.com/{x}",
            "https://example.com/`id`",
            "javascript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "ms-msdt:/id PCWDiagnostic",
            "https://example.com:0/bad",
            "https://example.com:99999/bad",
            oversized.as_str(),
        ] {
            assert!(
                !is_single_url(unsafe_url),
                "is_single_url MUST reject: {unsafe_url:?}"
            );
            assert_ne!(
                classify_text(unsafe_url).kind,
                ClipKind::Url,
                "classify_text MUST NOT classify as Url: {unsafe_url:?}"
            );
            assert_eq!(
                safe_web_url_for_open(unsafe_url),
                None,
                "safe_web_url_for_open MUST reject: {unsafe_url:?}"
            );
        }
    }

    #[test]
    fn detects_code() {
        let rust = classify_text("let mut window = AppWindow::new()?;\nwindow.run()?;");
        assert_eq!(rust.kind, ClipKind::Code);
        assert_eq!(rust.language.as_deref(), Some("Rust"));

        let ps = classify_text("cargo run --release");
        assert_eq!(ps.kind, ClipKind::Code);
        assert_eq!(ps.language.as_deref(), Some("PowerShell"));

        let css = classify_text(":root {\n  --surface: #20232b;\n}");
        assert_eq!(css.kind, ClipKind::Code);
        assert_eq!(css.language.as_deref(), Some("CSS"));
    }

    #[test]
    fn keeps_plain_ukrainian_text() {
        let t = classify_text("Оновити макети для світлої теми й надіслати команді до 16:00.");
        assert_eq!(t.kind, ClipKind::Text);
    }

    #[test]
    fn unicode_hashtags_never_panic() {
        for sample in [
            "#я1",
            "#кіт",
            "#їжа",
            "#прив",
            "#фбвг",
            "#🔥",
            "#🔥a",
            "#🎨🎨",
            "#日本語",
            "#aя",
            "#12я34",
            "#",
        ] {
            let cls = classify_text(sample);
            assert_eq!(cls.kind, ClipKind::Text, "unexpected kind for {sample}");
            assert!(parse_css_color(sample).is_none());
        }
    }
}
