use crate::search::fuzzy::normalize;
use crate::storage::classifier::ClipKind;
use crate::storage::db::ClipSummary;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    pub free_text: String,
    pub app_filters: Vec<String>,
    pub type_filters: Vec<ClipKind>,
    pub require_pinned: bool,
    pub require_json: bool,
}

impl ParsedQuery {
    pub fn has_free_text(&self) -> bool {
        !self.free_text.is_empty()
    }

    #[cfg(test)]
    pub fn has_filters(&self) -> bool {
        !self.app_filters.is_empty()
            || !self.type_filters.is_empty()
            || self.require_pinned
            || self.require_json
    }

    /// Returns true only when SQLite Deep Search is needed:
    /// - Skipped completely when free text is empty (e.g. filter-only queries).
    /// - Skipped when the active type filter(s) exclude all long-text clip kinds
    ///   or contradict the active UI type filter.
    pub fn should_run_deep_search(&self, ui_type_filter: &str) -> bool {
        if !self.has_free_text() {
            return false;
        }
        if matches!(ui_type_filter, "image" | "color") {
            return false;
        }
        if !self.type_filters.is_empty() {
            if self
                .type_filters
                .iter()
                .all(|k| matches!(k, ClipKind::Image | ClipKind::Color))
            {
                return false;
            }
            if ui_type_filter != "all"
                && !self
                    .type_filters
                    .iter()
                    .any(|k| k.as_str() == ui_type_filter)
            {
                return false;
            }
        }
        true
    }

    pub fn matches_summary(&self, rec: &ClipSummary) -> bool {
        if self.require_pinned && !rec.pinned {
            return false;
        }
        if self.require_json && !rec.is_json {
            return false;
        }
        if !self.type_filters.is_empty() && !self.type_filters.contains(&rec.kind) {
            return false;
        }
        if !self.app_filters.is_empty()
            && !self
                .app_filters
                .iter()
                .all(|f| app_filter_matches_source(f, &rec.source_app))
        {
            return false;
        }
        true
    }
}

/// Equivalence groups between SparkClip's stored friendly app names (`friendly_app_name`)
/// and common full product names users type in `app:...` queries (e.g. `app:"Visual Studio Code"`
/// matching clips stored with `source_app = "VS Code"`).
const APP_ALIAS_GROUPS: &[&[&str]] = &[
    &["vs code", "visual studio code", "vscode"],
    &["chrome", "google chrome"],
    &["edge", "microsoft edge", "msedge"],
    &["firefox", "mozilla firefox"],
    &["terminal", "windows terminal"],
    &["powershell", "windows powershell", "pwsh"],
    &["command prompt", "cmd"],
    &["explorer", "file explorer", "windows explorer"],
    &["word", "microsoft word", "winword"],
    &["excel", "microsoft excel"],
    &["intellij idea", "intellij"],
];

fn app_filter_matches_source(filter_norm: &str, source_app: &str) -> bool {
    let norm_source = normalize(source_app);
    if norm_source.contains(filter_norm) {
        return true;
    }
    if filter_norm.ends_with(".exe") {
        let friendly = normalize(&crate::win32::privacy::friendly_app_name(filter_norm));
        if norm_source == friendly {
            return true;
        }
    }
    for group in APP_ALIAS_GROUPS {
        if group.contains(&norm_source.as_str()) {
            return group.iter().any(|alias| alias.contains(filter_norm));
        }
    }
    false
}

fn parse_type_value(val: &str) -> Option<ClipKind> {
    match val.to_ascii_lowercase().as_str() {
        "text" => Some(ClipKind::Text),
        "image" => Some(ClipKind::Image),
        "code" => Some(ClipKind::Code),
        "url" => Some(ClipKind::Url),
        "color" => Some(ClipKind::Color),
        "file" => Some(ClipKind::File),
        _ => None,
    }
}

/// Scans the next token from `raw[pos..]`.
/// Returns `(token_text, was_fully_quoted)`.
/// - Leading `"..."` produces a fully-quoted literal token (never parsed as an operator).
/// - `op:"..."` (for recognized operator prefixes `app:`, `type:`, `is:`) consumes the
///   quoted argument including spaces as part of a single unquoted operator token.
fn next_token(raw: &str, pos: &mut usize) -> Option<(String, bool)> {
    let bytes = raw.as_bytes();
    while *pos < bytes.len() && raw[*pos..].chars().next().is_some_and(char::is_whitespace) {
        *pos += raw[*pos..].chars().next().unwrap().len_utf8();
    }
    if *pos >= bytes.len() {
        return None;
    }

    // Fully quoted literal token: e.g. `"is:pinned"` or `"app:chrome"`.
    // Only strip outer quotes when the closing quote ends at whitespace or EOF;
    // tokens like `"status":` or `"a":"b"` stay intact as plain-text literals.
    if bytes[*pos] == b'"' {
        let start = *pos;
        let mut scan = start + 1;
        let mut out = String::new();
        while scan < bytes.len() {
            let ch = raw[scan..].chars().next().unwrap();
            scan += ch.len_utf8();
            if ch == '\\' && scan < bytes.len() && bytes[scan] == b'"' {
                out.push('"');
                scan += 1;
            } else if ch == '"' {
                break;
            } else {
                out.push(ch);
            }
        }
        let ends_cleanly = scan >= bytes.len()
            || raw[scan..].chars().next().is_some_and(char::is_whitespace);
        if ends_cleanly {
            *pos = scan;
            return Some((out, true));
        }
        while scan < bytes.len() && !raw[scan..].chars().next().is_some_and(char::is_whitespace) {
            scan += raw[scan..].chars().next().unwrap().len_utf8();
        }
        *pos = scan;
        return Some((raw[start..scan].to_string(), true));
    }

    // Unquoted token (with support for `app:"Visual Studio Code"` quoted value)
    let start = *pos;
    let mut in_quotes = false;
    while *pos < bytes.len() {
        let ch = raw[*pos..].chars().next().unwrap();
        if in_quotes {
            *pos += ch.len_utf8();
            if ch == '\\' && *pos < bytes.len() && bytes[*pos] == b'"' {
                *pos += 1;
            } else if ch == '"' {
                in_quotes = false;
            }
        } else if ch.is_whitespace() {
            break;
        } else if ch == '"' {
            // Enter quoted operator value if preceded immediately by a recognized `op:`
            let prefix = &raw[start..*pos];
            if prefix.eq_ignore_ascii_case("app:")
                || prefix.eq_ignore_ascii_case("type:")
                || prefix.eq_ignore_ascii_case("is:")
            {
                in_quotes = true;
            }
            *pos += 1;
        } else {
            *pos += ch.len_utf8();
        }
    }

    Some((raw[start..*pos].to_string(), false))
}

fn unquote_value(raw_val: &str) -> String {
    let inner = if let Some(s) = raw_val.strip_prefix('"') {
        s.strip_suffix('"').unwrap_or(s)
    } else {
        raw_val
    };
    inner.replace("\\\"", "\"")
}

/// Parses clipboard search input into structured filter operators (`app:`, `type:`,
/// `is:pinned`, `is:json`) plus normalized free text.
/// - Unknown operators and normal colon-containing text (`https://...`, `14:35`, `std::vec`)
///   remain plain text.
/// - Quoted tokens (`"is:pinned"`) are always treated as literal plain text.
pub fn parse_search_query(raw: &str) -> ParsedQuery {
    let mut parsed = ParsedQuery::default();
    let mut free_parts: Vec<String> = Vec::new();
    let mut pos = 0usize;

    while let Some((token, fully_quoted)) = next_token(raw, &mut pos) {
        if fully_quoted {
            let norm = normalize(token.trim());
            if !norm.is_empty() {
                free_parts.push(norm);
            }
            continue;
        }

        if let Some((op, raw_val)) = token.split_once(':')
            && !raw_val.starts_with("//")
            && !raw_val.starts_with(':')
        {
            let val = unquote_value(raw_val);
            if op.eq_ignore_ascii_case("app") {
                let norm = normalize(val.trim());
                if !norm.is_empty() {
                    if !parsed.app_filters.contains(&norm) {
                        parsed.app_filters.push(norm);
                    }
                    continue;
                }
            } else if op.eq_ignore_ascii_case("type") {
                if let Some(kind) = parse_type_value(val.trim()) {
                    if !parsed.type_filters.contains(&kind) {
                        parsed.type_filters.push(kind);
                    }
                    continue;
                }
            } else if op.eq_ignore_ascii_case("is") {
                let lower = val.trim().to_ascii_lowercase();
                if lower == "pinned" {
                    parsed.require_pinned = true;
                    continue;
                }
                if lower == "json" {
                    parsed.require_json = true;
                    continue;
                }
            }
        }

        let norm = normalize(token.trim());
        if !norm.is_empty() {
            free_parts.push(norm);
        }
    }

    parsed.free_text = free_parts.join(" ");
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_summary(
        id: i64,
        kind: ClipKind,
        source_app: &str,
        pinned: bool,
        is_json: bool,
    ) -> ClipSummary {
        ClipSummary {
            id,
            kind,
            preview_text: "sample".into(),
            text_chars: 6,
            line_count: 1,
            source_app: source_app.into(),
            language: None,
            thumb_path: None,
            image_width: 0,
            image_height: 0,
            byte_size: 6,
            file_dir: None,
            files: Vec::new(),
            pinned,
            is_json,
            custom_title: None,
            updated_at: 100,
        }
    }

    #[test]
    fn parses_app_type_pinned_json_and_combinations() {
        let q1 = parse_search_query(r#"app:"Visual Studio Code" type:code SELECT"#);
        assert_eq!(q1.app_filters, vec!["visual studio code"]);
        assert_eq!(q1.type_filters, vec![ClipKind::Code]);
        assert_eq!(q1.free_text, "select");
        assert!(!q1.require_pinned);
        assert!(!q1.require_json);
        assert!(q1.should_run_deep_search("all"));

        let q2 = parse_search_query("app:chrome type:url");
        assert_eq!(q2.app_filters, vec!["chrome"]);
        assert_eq!(q2.type_filters, vec![ClipKind::Url]);
        assert!(q2.free_text.is_empty());
        assert!(!q2.should_run_deep_search("all"));

        let q3 = parse_search_query("IS:PINNED is:JSON");
        assert!(q3.require_pinned);
        assert!(q3.require_json);
        assert!(q3.free_text.is_empty());
        assert!(!q3.should_run_deep_search("all"));
    }

    #[test]
    fn preserves_colons_unknown_operators_and_quoted_literal_operators() {
        let q1 = parse_search_query("https://example.com:8080 14:35 std::vec");
        assert!(!q1.has_filters());
        assert_eq!(q1.free_text, "https://example.com:8080 14:35 std::vec");

        let q2 = parse_search_query(r#""is:pinned" "app:chrome" foo:bar type:string is:active app:"#);
        assert!(!q2.has_filters());
        assert_eq!(q2.free_text, "is:pinned app:chrome foo:bar type:string is:active app:");

        // JSON/code queries with quotes followed by punctuation stay intact without bogus spaces
        let q3 = parse_search_query(r#""status": "ok" "a":"b""#);
        assert!(!q3.has_filters());
        assert_eq!(q3.free_text, r#""status": ok "a":"b""#);

        // URL schemes (://) and Rust/C++ module paths (::) starting with operator names stay plain text
        let q4 = parse_search_query("app://settings app::controller type://mime type::kind is::pinned");
        assert!(!q4.has_filters());
        assert_eq!(
            q4.free_text,
            "app://settings app::controller type://mime type::kind is::pinned"
        );
    }

    #[test]
    fn handles_unclosed_quote_while_typing() {
        let q = parse_search_query(r#"app:"Visual Studio"#);
        assert_eq!(q.app_filters, vec!["visual studio"]);
        assert!(q.free_text.is_empty());
    }

    #[test]
    fn matches_summaries_accurately() {
        let vscode_json = sample_summary(1, ClipKind::Code, "Visual Studio Code", true, true);
        let chrome_url = sample_summary(2, ClipKind::Url, "Google Chrome", false, false);
        let notepad_txt = sample_summary(3, ClipKind::Text, "Notepad", true, false);

        let q_app = parse_search_query(r#"app:"Visual Studio Code""#);
        assert!(q_app.matches_summary(&vscode_json));
        assert!(!q_app.matches_summary(&chrome_url));

        let q_combo = parse_search_query("is:pinned is:json");
        assert!(q_combo.matches_summary(&vscode_json));
        assert!(!q_combo.matches_summary(&chrome_url));
        assert!(!q_combo.matches_summary(&notepad_txt));

        let q_chrome_url = parse_search_query("app:chrome type:url");
        assert!(q_chrome_url.matches_summary(&chrome_url));
        assert!(!q_chrome_url.matches_summary(&vscode_json));

        // Real stored friendly names (from friendly_app_name) match full names, aliases, and .exe filters
        let stored_vscode = sample_summary(4, ClipKind::Code, "VS Code", false, false);
        let stored_chrome = sample_summary(5, ClipKind::Url, "Chrome", false, false);
        let stored_terminal = sample_summary(6, ClipKind::Text, "Terminal", false, false);
        let stored_wordpad = sample_summary(7, ClipKind::Text, "WordPad", false, false);

        assert!(parse_search_query(r#"app:"Visual Studio Code""#).matches_summary(&stored_vscode));
        assert!(parse_search_query(r#"app:"Visual Studio""#).matches_summary(&stored_vscode));
        assert!(parse_search_query("app:vscode").matches_summary(&stored_vscode));
        assert!(parse_search_query("app:code.exe").matches_summary(&stored_vscode));
        assert!(!parse_search_query(r#"app:"Visual Studio Code""#).matches_summary(&stored_chrome));

        assert!(parse_search_query(r#"app:"Google Chrome""#).matches_summary(&stored_chrome));
        assert!(parse_search_query("app:chrome.exe").matches_summary(&stored_chrome));
        assert!(parse_search_query(r#"app:"Windows Terminal""#).matches_summary(&stored_terminal));

        // No false positive on unrelated app names or generic ".exe" substring
        assert!(!parse_search_query(r#"app:"Microsoft Word""#).matches_summary(&stored_wordpad));
        assert!(!parse_search_query("app:exe").matches_summary(&stored_chrome));
    }

    #[test]
    fn skips_deep_search_for_filter_only_and_non_text_type_queries() {
        assert!(!parse_search_query("is:pinned").should_run_deep_search("all"));
        assert!(!parse_search_query("is:json").should_run_deep_search("all"));
        assert!(!parse_search_query("app:chrome type:url").should_run_deep_search("all"));
        assert!(!parse_search_query("type:image logo").should_run_deep_search("all"));
        assert!(!parse_search_query("type:color #ff0000").should_run_deep_search("all"));
        assert!(!parse_search_query("type:code needle").should_run_deep_search("text"));
        assert!(!parse_search_query("needle").should_run_deep_search("image"));
        assert!(parse_search_query("type:code needle").should_run_deep_search("all"));
        assert!(parse_search_query("type:code needle").should_run_deep_search("code"));
        assert!(parse_search_query("app:chrome needle").should_run_deep_search("all"));
    }
}
