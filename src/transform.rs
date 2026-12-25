use std::collections::HashSet;

pub const HEAVY_TRANSFORM_THRESHOLD_BYTES: usize = 32 * 1024;
const MAX_JSON_DEPTH: usize = 512;
/// Maximum output size (bytes) permitted for `JsonPretty` formatting so deeply nested
/// pathological JSON payloads cannot expand into hundreds of megabytes of indentation.
pub const MAX_JSON_PRETTY_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformError {
    InvalidInput,
    OutputTooLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformKind {
    TrimClean,
    RemoveDuplicateLines,
    RemoveEmptyLines,
    SortLinesAsc,
    SortLinesDesc,
    JoinLines,
    Uppercase,
    Lowercase,
    CamelCase,
    PascalCase,
    SnakeCase,
    KebabCase,
    UrlEncode,
    UrlDecode,
    JsonPretty,
    JsonMinify,
}

impl TransformKind {
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "trim" => Some(Self::TrimClean),
            "dedupe_lines" => Some(Self::RemoveDuplicateLines),
            "remove_empty_lines" => Some(Self::RemoveEmptyLines),
            "sort_asc" => Some(Self::SortLinesAsc),
            "sort_desc" => Some(Self::SortLinesDesc),
            "join_lines" => Some(Self::JoinLines),
            "upper" => Some(Self::Uppercase),
            "lower" => Some(Self::Lowercase),
            "camel" => Some(Self::CamelCase),
            "pascal" => Some(Self::PascalCase),
            "snake" => Some(Self::SnakeCase),
            "kebab" => Some(Self::KebabCase),
            "url_encode" => Some(Self::UrlEncode),
            "url_decode" => Some(Self::UrlDecode),
            "json" => Some(Self::JsonPretty),
            "json_minify" => Some(Self::JsonMinify),
            _ => None,
        }
    }

    pub fn is_heavy_for(self, byte_len: usize) -> bool {
        byte_len >= HEAVY_TRANSFORM_THRESHOLD_BYTES
    }
}

/// Detects the line ending style of `text` from its first newline (`\r\n` vs `\n`).
fn detect_eol(text: &str) -> &'static str {
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            return if i > 0 && bytes[i - 1] == b'\r' {
                "\r\n"
            } else {
                "\n"
            };
        }
    }
    "\n"
}

/// Splits `text` into lines while preserving its original line ending style and
/// whether it ended with a trailing line break.
fn split_lines_preserving_eol(text: &str) -> (Vec<&str>, &'static str, bool) {
    if text.is_empty() {
        return (Vec::new(), "\n", false);
    }
    let eol = detect_eol(text);
    let (body, trailing_eol) = if let Some(stripped) = text.strip_suffix("\r\n") {
        (stripped, true)
    } else if let Some(stripped) = text.strip_suffix('\n') {
        (stripped, true)
    } else {
        (text, false)
    };
    let lines: Vec<&str> = body
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    (lines, eol, trailing_eol)
}

fn join_lines_preserving_eol(lines: &[&str], eol: &str, trailing_eol: bool) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join(eol);
    if trailing_eol {
        out.push_str(eol);
    }
    out
}

fn join_owned_lines_preserving_eol(lines: &[String], eol: &str, trailing_eol: bool) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join(eol);
    if trailing_eol {
        out.push_str(eol);
    }
    out
}

fn transform_trim_clean(text: &str) -> String {
    let eol = detect_eol(text);
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0usize;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out.is_empty() {
                out.push_str(eol);
            }
        } else {
            blank_run = 0;
            if !out.is_empty() {
                out.push_str(eol);
            }
            out.push_str(line);
        }
    }
    out.trim().to_string()
}

fn transform_remove_duplicate_lines(text: &str) -> String {
    let (lines, eol, trailing_eol) = split_lines_preserving_eol(text);
    let mut seen: HashSet<&str> = HashSet::with_capacity(lines.len());
    let mut kept = Vec::with_capacity(lines.len());
    for line in lines {
        if seen.insert(line) {
            kept.push(line);
        }
    }
    join_lines_preserving_eol(&kept, eol, trailing_eol)
}

fn transform_remove_empty_lines(text: &str) -> String {
    let (lines, eol, trailing_eol) = split_lines_preserving_eol(text);
    let kept: Vec<&str> = lines
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect();
    join_lines_preserving_eol(&kept, eol, trailing_eol)
}

fn transform_sort_lines(text: &str, descending: bool) -> String {
    let (lines, eol, trailing_eol) = split_lines_preserving_eol(text);
    let mut keyed: Vec<(String, &str)> = lines
        .into_iter()
        .map(|line| (line.to_lowercase(), line))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    if descending {
        keyed.reverse();
    }
    let sorted: Vec<&str> = keyed.into_iter().map(|(_, line)| line).collect();
    join_lines_preserving_eol(&sorted, eol, trailing_eol)
}

fn transform_join_lines(text: &str) -> String {
    let trimmed_end = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .or_else(|| text.strip_suffix('\r'))
        .unwrap_or(text);
    let mut out = String::with_capacity(trimmed_end.len());
    let mut chars = trimmed_end.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push(' ');
        } else if c == '\n' {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

fn url_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for &b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Flushes a contiguous run of percent-decoded bytes into `out`.
/// Valid UTF-8 sequences are decoded; any invalid UTF-8 byte preserves its original
/// `%XX` token verbatim so malformed sequences are handled predictably and safely.
fn flush_pct_run(out: &mut String, decoded: &mut Vec<u8>, raw_tokens: &mut Vec<&str>) {
    if decoded.is_empty() {
        return;
    }
    let mut idx = 0usize;
    while idx < decoded.len() {
        match std::str::from_utf8(&decoded[idx..]) {
            Ok(valid) => {
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    out.push_str(
                        std::str::from_utf8(&decoded[idx..idx + valid_len]).unwrap_or_default(),
                    );
                    idx += valid_len;
                }
                let bad_len = err.error_len().unwrap_or(1);
                for tok in &raw_tokens[idx..idx + bad_len] {
                    out.push_str(tok);
                }
                idx += bad_len;
            }
        }
    }
    decoded.clear();
    raw_tokens.clear();
}

/// Decodes percent-encoded UTF-8 text locally:
/// - `+` is decoded as a single space (`' '`) for query-string compatibility.
/// - Valid `%XX` sequences forming valid UTF-8 are decoded.
/// - `%00` is preserved verbatim so decoding never injects an embedded NUL byte that would
///   silently truncate text on the Windows clipboard (`CF_UNICODETEXT`).
/// - Malformed `%` sequences (incomplete `%`, non-hex `%ZZ`, or invalid UTF-8 bytes like `%FF`)
///   are preserved verbatim without failing or corrupting surrounding text.
fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut decoded: Vec<u8> = Vec::new();
    let mut raw_tokens: Vec<&str> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            let byte = (hi << 4) | lo;
            if byte == 0 {
                flush_pct_run(&mut out, &mut decoded, &mut raw_tokens);
                out.push_str(&text[i..i + 3]);
            } else {
                decoded.push(byte);
                raw_tokens.push(&text[i..i + 3]);
            }
            i += 3;
            continue;
        }

        flush_pct_run(&mut out, &mut decoded, &mut raw_tokens);

        if bytes[i] == b'+' {
            out.push(' ');
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    flush_pct_run(&mut out, &mut decoded, &mut raw_tokens);
    out
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

/// Splits a single line into Unicode-safe identifier words, handling delimiters (`_`, `-`,
/// whitespace, punctuation), `camelCase`/`PascalCase` boundaries, digits, combining diacritical
/// marks (NFD), and acronyms (`HTTPServer` -> `["HTTP", "Server"]`,
/// `getHTTPResponse` -> `["get", "HTTP", "Response"]`).
fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    // Each entry is `(base_char, following_combining_marks)` so NFD accents stay attached
    // to their base letter and never break word boundaries or case transitions.
    let mut run: Vec<(char, Vec<char>)> = Vec::new();

    let flush_run = |run: &mut Vec<(char, Vec<char>)>, words: &mut Vec<String>| {
        if run.is_empty() {
            return;
        }
        let push_slice = |slice: &[(char, Vec<char>)], words: &mut Vec<String>| {
            let mut s = String::with_capacity(slice.len());
            for (base, marks) in slice {
                s.push(*base);
                for &m in marks {
                    s.push(m);
                }
            }
            words.push(s);
        };

        let mut start = 0usize;
        for i in 1..run.len() {
            let prev = run[i - 1].0;
            let curr = run[i].0;
            let next = run.get(i + 1).map(|(c, _)| *c);

            let lower_or_digit_to_upper =
                (prev.is_lowercase() || prev.is_numeric()) && curr.is_uppercase();
            let acronym_to_word = prev.is_uppercase()
                && curr.is_uppercase()
                && next.is_some_and(|n| n.is_lowercase());

            if lower_or_digit_to_upper || acronym_to_word {
                push_slice(&run[start..i], words);
                start = i;
            }
        }
        push_slice(&run[start..], words);
        run.clear();
    };

    for ch in line.chars() {
        if is_combining_mark(ch) {
            if let Some((_, marks)) = run.last_mut() {
                marks.push(ch);
            }
        } else if ch.is_alphanumeric() {
            run.push((ch, Vec::new()));
        } else {
            flush_run(&mut run, &mut words);
        }
    }
    flush_run(&mut run, &mut words);
    words
}

fn capitalize_word(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(word.len());
    for up in first.to_uppercase() {
        out.push(up);
    }
    for ch in chars {
        for lo in ch.to_lowercase() {
            out.push(lo);
        }
    }
    out
}

#[derive(Clone, Copy)]
enum CaseStyle {
    Camel,
    Pascal,
    Snake,
    Kebab,
}

fn convert_case_line(line: &str, style: CaseStyle) -> String {
    let words = split_words(line);
    if words.is_empty() {
        return String::new();
    }
    match style {
        CaseStyle::Camel => {
            let mut out = words[0].to_lowercase();
            for w in &words[1..] {
                out.push_str(&capitalize_word(w));
            }
            out
        }
        CaseStyle::Pascal => {
            let mut out = String::new();
            for w in &words {
                out.push_str(&capitalize_word(w));
            }
            out
        }
        CaseStyle::Snake => words
            .iter()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join("_"),
        CaseStyle::Kebab => words
            .iter()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join("-"),
    }
}

fn transform_case(text: &str, style: CaseStyle) -> String {
    let (lines, eol, trailing_eol) = split_lines_preserving_eol(text);
    let converted: Vec<String> = lines
        .into_iter()
        .map(|l| convert_case_line(l, style))
        .collect();
    join_owned_lines_preserving_eol(&converted, eol, trailing_eol)
}

// === Token-preserving RFC 8259 JSON validator & lossless formatter ===

#[derive(Clone, Copy)]
enum JsonFormatMode {
    ValidateOnly,
    Minify,
    Pretty(&'static str),
}

enum JsonFrame {
    Object,
    Array,
}

enum JsonExpect {
    Value,
    ObjectKeyOrEnd,
    ObjectColon,
    ObjectCommaOrEnd,
    ArrayValueOrEnd,
    ArrayCommaOrEnd,
    Done,
}

fn skip_json_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\r' | b'\n') {
        *pos += 1;
    }
}

fn scan_json_string<'a>(src: &'a str, pos: &mut usize) -> Option<&'a str> {
    let bytes = src.as_bytes();
    let start = *pos;
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                *pos = i + 1;
                return Some(&src[start..*pos]);
            }
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        i += 1;
                    }
                    b'u' => {
                        if i + 4 >= bytes.len() {
                            return None;
                        }
                        for k in 1..=4 {
                            if !bytes[i + k].is_ascii_hexdigit() {
                                return None;
                            }
                        }
                        i += 5;
                    }
                    _ => return None,
                }
            }
            0x00..=0x1F => return None,
            _ => i += 1,
        }
    }
    None
}

fn scan_json_number<'a>(src: &'a str, pos: &mut usize) -> Option<&'a str> {
    let bytes = src.as_bytes();
    let start = *pos;
    let mut i = start;

    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    match bytes.get(i) {
        Some(&b'0') => {
            i += 1;
        }
        Some(b'1'..=b'9') => {
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
        _ => return None,
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }

    *pos = i;
    Some(&src[start..i])
}

fn try_push_char(out: &mut String, ch: char, max_bytes: Option<usize>) -> Result<(), TransformError> {
    if let Some(limit) = max_bytes
        && out.len().saturating_add(ch.len_utf8()) > limit
    {
        return Err(TransformError::OutputTooLarge);
    }
    out.push(ch);
    Ok(())
}

fn try_push_str(out: &mut String, s: &str, max_bytes: Option<usize>) -> Result<(), TransformError> {
    if let Some(limit) = max_bytes
        && out.len().saturating_add(s.len()) > limit
    {
        return Err(TransformError::OutputTooLarge);
    }
    out.push_str(s);
    Ok(())
}

fn try_push_indent(
    out: &mut String,
    depth: usize,
    max_bytes: Option<usize>,
) -> Result<(), TransformError> {
    let indent_bytes = depth.saturating_mul(2);
    if let Some(limit) = max_bytes
        && out.len().saturating_add(indent_bytes) > limit
    {
        return Err(TransformError::OutputTooLarge);
    }
    for _ in 0..depth {
        out.push_str("  ");
    }
    Ok(())
}

/// Validates RFC 8259 JSON (object or array root) and optionally formats it losslessly
/// without altering key order, duplicate keys, numeric literals, escape sequences,
/// or whitespace inside strings. Enforces `max_output_bytes` during pretty formatting
/// so deeply nested payloads cannot expand unboundedly in memory.
fn process_json_lossless(
    text: &str,
    mode: JsonFormatMode,
    max_output_bytes: Option<usize>,
) -> Result<String, TransformError> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    skip_json_ws(bytes, &mut pos);

    // SparkClip treats only JSON objects and arrays as JSON clips.
    if !matches!(bytes.get(pos), Some(b'{' | b'[')) {
        return Err(TransformError::InvalidInput);
    }

    let mut out = match mode {
        JsonFormatMode::ValidateOnly => String::new(),
        JsonFormatMode::Minify => String::with_capacity(text.len()),
        JsonFormatMode::Pretty(_) => {
            let cap = text.len().saturating_add(text.len() / 4);
            String::with_capacity(max_output_bytes.map_or(cap, |lim| cap.min(lim)))
        }
    };
    let mut stack: Vec<JsonFrame> = Vec::with_capacity(16);
    let mut expect = JsonExpect::Value;

    let after_value = |stack: &[JsonFrame]| -> JsonExpect {
        match stack.last() {
            Some(JsonFrame::Object) => JsonExpect::ObjectCommaOrEnd,
            Some(JsonFrame::Array) => JsonExpect::ArrayCommaOrEnd,
            None => JsonExpect::Done,
        }
    };

    loop {
        skip_json_ws(bytes, &mut pos);
        match expect {
            JsonExpect::Done => {
                return if pos == bytes.len() {
                    Ok(out)
                } else {
                    Err(TransformError::InvalidInput)
                };
            }
            JsonExpect::ObjectKeyOrEnd => {
                if bytes.get(pos) == Some(&b'}') {
                    pos += 1;
                    stack.pop().ok_or(TransformError::InvalidInput)?;
                    if !matches!(mode, JsonFormatMode::ValidateOnly) {
                        try_push_char(&mut out, '}', max_output_bytes)?;
                    }
                    expect = after_value(&stack);
                } else if bytes.get(pos) == Some(&b'"') {
                    let key = scan_json_string(text, &mut pos).ok_or(TransformError::InvalidInput)?;
                    match mode {
                        JsonFormatMode::ValidateOnly => {}
                        JsonFormatMode::Minify => try_push_str(&mut out, key, max_output_bytes)?,
                        JsonFormatMode::Pretty(eol) => {
                            try_push_str(&mut out, eol, max_output_bytes)?;
                            try_push_indent(&mut out, stack.len(), max_output_bytes)?;
                            try_push_str(&mut out, key, max_output_bytes)?;
                        }
                    }
                    expect = JsonExpect::ObjectColon;
                } else {
                    return Err(TransformError::InvalidInput);
                }
            }
            JsonExpect::ObjectColon => {
                if bytes.get(pos) != Some(&b':') {
                    return Err(TransformError::InvalidInput);
                }
                pos += 1;
                match mode {
                    JsonFormatMode::ValidateOnly => {}
                    JsonFormatMode::Minify => try_push_char(&mut out, ':', max_output_bytes)?,
                    JsonFormatMode::Pretty(_) => try_push_str(&mut out, ": ", max_output_bytes)?,
                }
                expect = JsonExpect::Value;
            }
            JsonExpect::ObjectCommaOrEnd => {
                if bytes.get(pos) == Some(&b',') {
                    pos += 1;
                    skip_json_ws(bytes, &mut pos);
                    let key = scan_json_string(text, &mut pos).ok_or(TransformError::InvalidInput)?;
                    match mode {
                        JsonFormatMode::ValidateOnly => {}
                        JsonFormatMode::Minify => {
                            try_push_char(&mut out, ',', max_output_bytes)?;
                            try_push_str(&mut out, key, max_output_bytes)?;
                        }
                        JsonFormatMode::Pretty(eol) => {
                            try_push_char(&mut out, ',', max_output_bytes)?;
                            try_push_str(&mut out, eol, max_output_bytes)?;
                            try_push_indent(&mut out, stack.len(), max_output_bytes)?;
                            try_push_str(&mut out, key, max_output_bytes)?;
                        }
                    }
                    expect = JsonExpect::ObjectColon;
                } else if bytes.get(pos) == Some(&b'}') {
                    pos += 1;
                    stack.pop().ok_or(TransformError::InvalidInput)?;
                    match mode {
                        JsonFormatMode::ValidateOnly => {}
                        JsonFormatMode::Minify => try_push_char(&mut out, '}', max_output_bytes)?,
                        JsonFormatMode::Pretty(eol) => {
                            try_push_str(&mut out, eol, max_output_bytes)?;
                            try_push_indent(&mut out, stack.len(), max_output_bytes)?;
                            try_push_char(&mut out, '}', max_output_bytes)?;
                        }
                    }
                    expect = after_value(&stack);
                } else {
                    return Err(TransformError::InvalidInput);
                }
            }
            JsonExpect::ArrayCommaOrEnd => {
                if bytes.get(pos) == Some(&b',') {
                    pos += 1;
                    match mode {
                        JsonFormatMode::ValidateOnly => {}
                        JsonFormatMode::Minify => try_push_char(&mut out, ',', max_output_bytes)?,
                        JsonFormatMode::Pretty(eol) => {
                            try_push_char(&mut out, ',', max_output_bytes)?;
                            try_push_str(&mut out, eol, max_output_bytes)?;
                            try_push_indent(&mut out, stack.len(), max_output_bytes)?;
                        }
                    }
                    expect = JsonExpect::Value;
                } else if bytes.get(pos) == Some(&b']') {
                    pos += 1;
                    stack.pop().ok_or(TransformError::InvalidInput)?;
                    match mode {
                        JsonFormatMode::ValidateOnly => {}
                        JsonFormatMode::Minify => try_push_char(&mut out, ']', max_output_bytes)?,
                        JsonFormatMode::Pretty(eol) => {
                            try_push_str(&mut out, eol, max_output_bytes)?;
                            try_push_indent(&mut out, stack.len(), max_output_bytes)?;
                            try_push_char(&mut out, ']', max_output_bytes)?;
                        }
                    }
                    expect = after_value(&stack);
                } else {
                    return Err(TransformError::InvalidInput);
                }
            }
            JsonExpect::ArrayValueOrEnd | JsonExpect::Value => {
                if matches!(expect, JsonExpect::ArrayValueOrEnd) {
                    if bytes.get(pos) == Some(&b']') {
                        pos += 1;
                        stack.pop().ok_or(TransformError::InvalidInput)?;
                        if !matches!(mode, JsonFormatMode::ValidateOnly) {
                            try_push_char(&mut out, ']', max_output_bytes)?;
                        }
                        expect = after_value(&stack);
                        continue;
                    }
                    if let JsonFormatMode::Pretty(eol) = mode {
                        try_push_str(&mut out, eol, max_output_bytes)?;
                        try_push_indent(&mut out, stack.len(), max_output_bytes)?;
                    }
                }

                match *bytes.get(pos).ok_or(TransformError::InvalidInput)? {
                    b'{' => {
                        if stack.len() >= MAX_JSON_DEPTH {
                            return Err(TransformError::InvalidInput);
                        }
                        pos += 1;
                        if !matches!(mode, JsonFormatMode::ValidateOnly) {
                            try_push_char(&mut out, '{', max_output_bytes)?;
                        }
                        stack.push(JsonFrame::Object);
                        expect = JsonExpect::ObjectKeyOrEnd;
                    }
                    b'[' => {
                        if stack.len() >= MAX_JSON_DEPTH {
                            return Err(TransformError::InvalidInput);
                        }
                        pos += 1;
                        if !matches!(mode, JsonFormatMode::ValidateOnly) {
                            try_push_char(&mut out, '[', max_output_bytes)?;
                        }
                        stack.push(JsonFrame::Array);
                        expect = JsonExpect::ArrayValueOrEnd;
                    }
                    b'"' => {
                        let s = scan_json_string(text, &mut pos).ok_or(TransformError::InvalidInput)?;
                        if !matches!(mode, JsonFormatMode::ValidateOnly) {
                            try_push_str(&mut out, s, max_output_bytes)?;
                        }
                        expect = after_value(&stack);
                    }
                    b'-' | b'0'..=b'9' => {
                        let num = scan_json_number(text, &mut pos).ok_or(TransformError::InvalidInput)?;
                        if !matches!(mode, JsonFormatMode::ValidateOnly) {
                            try_push_str(&mut out, num, max_output_bytes)?;
                        }
                        expect = after_value(&stack);
                    }
                    b't' => {
                        if !text[pos..].starts_with("true") {
                            return Err(TransformError::InvalidInput);
                        }
                        pos += 4;
                        if !matches!(mode, JsonFormatMode::ValidateOnly) {
                            try_push_str(&mut out, "true", max_output_bytes)?;
                        }
                        expect = after_value(&stack);
                    }
                    b'f' => {
                        if !text[pos..].starts_with("false") {
                            return Err(TransformError::InvalidInput);
                        }
                        pos += 5;
                        if !matches!(mode, JsonFormatMode::ValidateOnly) {
                            try_push_str(&mut out, "false", max_output_bytes)?;
                        }
                        expect = after_value(&stack);
                    }
                    b'n' => {
                        if !text[pos..].starts_with("null") {
                            return Err(TransformError::InvalidInput);
                        }
                        pos += 4;
                        if !matches!(mode, JsonFormatMode::ValidateOnly) {
                            try_push_str(&mut out, "null", max_output_bytes)?;
                        }
                        expect = after_value(&stack);
                    }
                    _ => return Err(TransformError::InvalidInput),
                }
            }
        }
    }
}

pub fn is_valid_json(text: &str) -> bool {
    process_json_lossless(text, JsonFormatMode::ValidateOnly, None).is_ok()
}

pub fn apply_transform_checked(text: &str, kind: TransformKind) -> Result<String, TransformError> {
    match kind {
        TransformKind::TrimClean => Ok(transform_trim_clean(text)),
        TransformKind::RemoveDuplicateLines => Ok(transform_remove_duplicate_lines(text)),
        TransformKind::RemoveEmptyLines => Ok(transform_remove_empty_lines(text)),
        TransformKind::SortLinesAsc => Ok(transform_sort_lines(text, false)),
        TransformKind::SortLinesDesc => Ok(transform_sort_lines(text, true)),
        TransformKind::JoinLines => Ok(transform_join_lines(text)),
        TransformKind::Uppercase => Ok(text.to_uppercase()),
        TransformKind::Lowercase => Ok(text.to_lowercase()),
        TransformKind::CamelCase => Ok(transform_case(text, CaseStyle::Camel)),
        TransformKind::PascalCase => Ok(transform_case(text, CaseStyle::Pascal)),
        TransformKind::SnakeCase => Ok(transform_case(text, CaseStyle::Snake)),
        TransformKind::KebabCase => Ok(transform_case(text, CaseStyle::Kebab)),
        TransformKind::UrlEncode => Ok(url_encode(text)),
        TransformKind::UrlDecode => Ok(url_decode(text)),
        TransformKind::JsonPretty => {
            let eol = detect_eol(text);
            process_json_lossless(
                text,
                JsonFormatMode::Pretty(eol),
                Some(MAX_JSON_PRETTY_OUTPUT_BYTES),
            )
        }
        TransformKind::JsonMinify => process_json_lossless(text, JsonFormatMode::Minify, None),
    }
}

#[cfg(test)]
pub fn apply_transform(text: &str, kind: TransformKind) -> Option<String> {
    apply_transform_checked(text, kind).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_formats_json() {
        assert!(is_valid_json(r#"{"a":1,"b":[2,3]}"#));
        assert!(is_valid_json("  [1, 2, 3]  "));
        assert!(!is_valid_json("123"));
        assert!(!is_valid_json("hello {world}"));
        assert!(!is_valid_json(r#"{"a": 1,}"#));
        assert!(!is_valid_json(r#"{"a": 01}"#));
        assert!(!is_valid_json(r#"{"a": [1, 2,]}"#));
        assert!(!is_valid_json(r#"{"a": "unterminated}"#));
        assert!(!is_valid_json("{\"a\": \"bad\nnewline\"}"));

        let pretty = apply_transform(r#"{"a":1,"b":[2,3]}"#, TransformKind::JsonPretty).unwrap();
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("  \"a\": 1"));
    }

    #[test]
    fn json_pretty_and_minify_preserve_order_duplicates_numbers_escapes_and_string_spaces() {
        let tricky = r#"{"z": 1.00, "a": 900719925474099312345, "x": 1.50e+10, "text": "Hello   World", "escaped": "a\\\"b", "duplicate": 1, "duplicate": 2}"#;
        assert!(is_valid_json(tricky));

        let expected_minified = r#"{"z":1.00,"a":900719925474099312345,"x":1.50e+10,"text":"Hello   World","escaped":"a\\\"b","duplicate":1,"duplicate":2}"#;
        let minified = apply_transform(tricky, TransformKind::JsonMinify).unwrap();
        assert_eq!(minified, expected_minified);

        let expected_pretty = concat!(
            "{\n",
            "  \"z\": 1.00,\n",
            "  \"a\": 900719925474099312345,\n",
            "  \"x\": 1.50e+10,\n",
            "  \"text\": \"Hello   World\",\n",
            "  \"escaped\": \"a\\\\\\\"b\",\n",
            "  \"duplicate\": 1,\n",
            "  \"duplicate\": 2\n",
            "}"
        );
        let pretty = apply_transform(tricky, TransformKind::JsonPretty).unwrap();
        assert_eq!(pretty, expected_pretty);

        // Round-trip pretty -> minify stays byte-identical
        assert_eq!(
            apply_transform(&pretty, TransformKind::JsonMinify).unwrap(),
            expected_minified
        );
    }

    #[test]
    fn json_pretty_keeps_empty_containers_compact_and_preserves_crlf() {
        let src = "{\r\n  \"emptyObj\": {},\r\n  \"emptyArr\": [],\r\n  \"nested\": [true, false, null]\r\n}";
        let pretty = apply_transform(src, TransformKind::JsonPretty).unwrap();
        assert!(pretty.contains("\r\n"));
        assert!(pretty.contains("\"emptyObj\": {}"));
        assert!(pretty.contains("\"emptyArr\": []"));
        assert_eq!(
            apply_transform(&pretty, TransformKind::JsonMinify).unwrap(),
            r#"{"emptyObj":{},"emptyArr":[],"nested":[true,false,null]}"#
        );
    }

    #[test]
    fn converts_unicode_case_and_trims() {
        assert_eq!(
            apply_transform("Привіт світ", TransformKind::Uppercase).as_deref(),
            Some("ПРИВІТ СВІТ")
        );
        assert_eq!(
            apply_transform("ПРИВІТ ЇЖАК", TransformKind::Lowercase).as_deref(),
            Some("привіт їжак")
        );
        assert_eq!(
            apply_transform("  hello  \n\n\n\n   world  \r\n", TransformKind::TrimClean).as_deref(),
            Some("hello\n\nworld")
        );
        assert_eq!(
            apply_transform("  hello  \r\n\r\n\r\n   world  \r\n", TransformKind::TrimClean)
                .as_deref(),
            Some("hello\r\n\r\nworld")
        );
    }

    #[test]
    fn line_transforms_preserve_order_and_line_endings() {
        assert_eq!(
            apply_transform("b\r\na\r\nb\r\nc\r\na\r\n", TransformKind::RemoveDuplicateLines)
                .as_deref(),
            Some("b\r\na\r\nc\r\n")
        );
        assert_eq!(
            apply_transform("a\r\n\r\n   \r\nb\r\n", TransformKind::RemoveEmptyLines).as_deref(),
            Some("a\r\nb\r\n")
        );
        assert_eq!(
            apply_transform("\n   \n\t\n", TransformKind::RemoveEmptyLines).as_deref(),
            Some("")
        );
        assert_eq!(
            apply_transform("Banana\r\napple\r\nCherry", TransformKind::SortLinesAsc).as_deref(),
            Some("apple\r\nBanana\r\nCherry")
        );
        assert_eq!(
            apply_transform("Banana\napple\nCherry", TransformKind::SortLinesDesc).as_deref(),
            Some("Cherry\nBanana\napple")
        );
        assert_eq!(
            apply_transform("one\r\ntwo\nthree\r\n", TransformKind::JoinLines).as_deref(),
            Some("one two three")
        );
    }

    #[test]
    fn url_encode_and_decode_handle_unicode_plus_and_malformed_percent() {
        let orig = "Привіт світ! +100% & a=b/c?d=🔥";
        let enc = apply_transform(orig, TransformKind::UrlEncode).unwrap();
        assert!(!enc.contains(' '));
        assert!(enc.contains("%20"));
        assert!(enc.contains("%2B"));
        assert!(enc.contains("%25"));
        assert_eq!(
            apply_transform(&enc, TransformKind::UrlDecode).as_deref(),
            Some(orig)
        );

        // + -> space, valid UTF-8 decoded, malformed % sequences preserved verbatim
        assert_eq!(
            apply_transform("hello+world%21+100%25+%ZZ+%2+%", TransformKind::UrlDecode).as_deref(),
            Some("hello world! 100% %ZZ %2 %")
        );
        // Invalid UTF-8 byte %FF preserved verbatim while surrounding valid UTF-8 decodes
        assert_eq!(
            apply_transform("%D0%9F%FF%D1%80", TransformKind::UrlDecode).as_deref(),
            Some("П%FFр")
        );
    }

    #[test]
    fn case_transforms_handle_acronyms_delimiters_and_unicode() {
        assert_eq!(
            apply_transform("HTTPServer_response-code", TransformKind::CamelCase).as_deref(),
            Some("httpServerResponseCode")
        );
        assert_eq!(
            apply_transform("getHTTPResponseCode", TransformKind::SnakeCase).as_deref(),
            Some("get_http_response_code")
        );
        assert_eq!(
            apply_transform("XMLHttpRequest", TransformKind::KebabCase).as_deref(),
            Some("xml-http-request")
        );
        assert_eq!(
            apply_transform("hello_world-test", TransformKind::PascalCase).as_deref(),
            Some("HelloWorldTest")
        );
        // Unicode & multiline CRLF preservation
        assert_eq!(
            apply_transform("привіт_світ\r\nїжак-туман", TransformKind::PascalCase).as_deref(),
            Some("ПривітСвіт\r\nЇжакТуман")
        );
        assert_eq!(
            apply_transform("ПривітСвіт", TransformKind::SnakeCase).as_deref(),
            Some("привіт_світ")
        );
        // NFD combining marks stay attached to their base letters and respect camelCase transitions
        assert_eq!(
            apply_transform("re\u{0301}sume\u{0301} builder", TransformKind::CamelCase).as_deref(),
            Some("re\u{0301}sume\u{0301}Builder")
        );
        assert_eq!(
            apply_transform("cafe\u{0301}Menu", TransformKind::SnakeCase).as_deref(),
            Some("cafe\u{0301}_menu")
        );
        assert_eq!(
            apply_transform(
                "tie\u{0302}\u{0301}ng vie\u{0323}\u{0302}t",
                TransformKind::KebabCase
            )
            .as_deref(),
            Some("tie\u{0302}\u{0301}ng-vie\u{0323}\u{0302}t")
        );
    }

    #[test]
    fn chained_transforms_compose_cleanly() {
        let raw = "  beta \n\n alpha \n beta \n  gamma \n";
        let s1 = apply_transform(raw, TransformKind::TrimClean).unwrap();
        let s2 = apply_transform(&s1, TransformKind::RemoveEmptyLines).unwrap();
        let s3 = apply_transform(&s2, TransformKind::RemoveDuplicateLines).unwrap();
        let s4 = apply_transform(&s3, TransformKind::SortLinesAsc).unwrap();
        assert_eq!(s4, "alpha\nbeta\ngamma");
    }

    #[test]
    fn heavy_threshold_triggers_async_and_handles_large_multimb_input() {
        assert!(!TransformKind::SortLinesAsc.is_heavy_for(1024));
        assert!(TransformKind::SortLinesAsc.is_heavy_for(HEAVY_TRANSFORM_THRESHOLD_BYTES));

        let mut big = String::with_capacity(2 * 1024 * 1024);
        for i in (0..40_000).rev() {
            big.push_str(&format!("line_{i:05}_payload_text_content_sample\r\n"));
        }
        assert!(TransformKind::SortLinesAsc.is_heavy_for(big.len()));
        let sorted = apply_transform(&big, TransformKind::SortLinesAsc).unwrap();
        assert!(sorted.starts_with("line_00000_"));
        assert!(sorted.contains("\r\n"));
    }

    #[test]
    fn json_pretty_rejects_deep_indentation_memory_bomb_while_minify_and_validation_stay_fast() {
        // ~489 KiB valid JSON with 400 nesting levels and ~240k numbers would expand to ~191 MiB
        let depth = 400usize;
        let count = 240_000usize;
        let mut bomb = String::with_capacity(depth * 2 + count * 2);
        for _ in 0..depth {
            bomb.push('[');
        }
        for i in 0..count {
            if i > 0 {
                bomb.push(',');
            }
            bomb.push('1');
        }
        for _ in 0..depth {
            bomb.push(']');
        }
        assert!(bomb.len() < 512 * 1024);
        assert!(is_valid_json(&bomb));

        assert_eq!(
            apply_transform_checked(&bomb, TransformKind::JsonPretty),
            Err(TransformError::OutputTooLarge)
        );
        // Minify does not expand, so it still succeeds cleanly
        let minified = apply_transform_checked(&bomb, TransformKind::JsonMinify).unwrap();
        assert_eq!(minified.len(), bomb.len());
    }

    #[test]
    fn url_decode_preserves_nul_percent_00_verbatim_without_truncation() {
        assert_eq!(
            apply_transform("hello%00world", TransformKind::UrlDecode).as_deref(),
            Some("hello%00world")
        );
        assert_eq!(
            apply_transform("%00", TransformKind::UrlDecode).as_deref(),
            Some("%00")
        );
        // Valid UTF-8 before and after %00 decodes cleanly while %00 stays literal
        assert_eq!(
            apply_transform("%D0%9F%00%D1%80", TransformKind::UrlDecode).as_deref(),
            Some("П%00р")
        );
        // Incomplete UTF-8 split by %00 stays literal without losing bytes
        assert_eq!(
            apply_transform("%C3%00%A9", TransformKind::UrlDecode).as_deref(),
            Some("%C3%00%A9")
        );
        // Double-encoded %2500 decodes to literal "%00"
        assert_eq!(
            apply_transform("%2500", TransformKind::UrlDecode).as_deref(),
            Some("%00")
        );
        let decoded = apply_transform("a%00b+c%21", TransformKind::UrlDecode).unwrap();
        assert!(!decoded.contains('\0'));
        assert_eq!(decoded, "a%00b c!");
    }
}
