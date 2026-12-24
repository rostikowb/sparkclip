/// Apply the same case and apostrophe folding as the compiled catalog search labels.
/// Also folds Turkish/Azerbaijani dotted/dotless I (`İ` -> `i`, stripping U+0307, and `ı` -> `i`)
/// so queries like `inek`, `italya`, `inək`, and `ışık` match reliably regardless of case.
pub fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|&c| c != '\u{0307}')
        .map(|c| match c {
            '’' | '`' | 'ʼ' => '\'',
            'ı' => 'i',
            _ => c,
        })
        .collect()
}

/// Plyn's ranking contract: 0 = exact prefix, 1 = contiguous substring,
/// 2+span = bounded subsequence (max gap 4 chars).
pub fn match_score(haystack: &str, normalized_query: &str) -> Option<usize> {
    if normalized_query.is_empty() {
        return Some(0);
    }
    let text = normalize(haystack);
    let mut total = 0usize;

    for term in normalized_query.split_whitespace() {
        let score = single_term_score(&text, term)?;
        total += score;
    }

    Some(total)
}

fn single_term_score(text: &str, term: &str) -> Option<usize> {
    if let Some(byte_pos) = text.find(term) {
        return Some(if byte_pos == 0 { 0 } else { 1 });
    }

    let q_chars: Vec<char> = term.chars().collect();
    if q_chars.len() < 2 {
        return None;
    }
    let t_chars: Vec<char> = text.chars().collect();

    let mut best: Option<usize> = None;
    let first = q_chars[0];

    for (start_idx, &ch) in t_chars.iter().enumerate() {
        if ch != first {
            continue;
        }
        let mut cur = start_idx;
        let mut ok = true;
        for &qc in &q_chars[1..] {
            let max_end = (cur + 4).min(t_chars.len().saturating_sub(1));
            let mut found = None;
            for (idx, &tc) in t_chars.iter().enumerate().take(max_end + 1).skip(cur + 1) {
                if tc == qc {
                    found = Some(idx);
                    break;
                }
            }
            match found {
                Some(idx) => cur = idx,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            let score = 2 + (cur - start_idx);
            best = Some(match best {
                Some(prev) => prev.min(score),
                None => score,
            });
        }
    }

    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_prefix_before_substring_before_fuzzy() {
        let q = normalize("rust");
        let s_prefix = match_score("Rust language", &q).unwrap();
        let s_sub = match_score("Learn Rust fast", &q).unwrap();
        let s_fuzzy = match_score("r_u_s_t", &q).unwrap();
        assert_eq!(s_prefix, 0);
        assert_eq!(s_sub, 1);
        assert!(s_fuzzy > s_sub);
    }

    #[test]
    fn matches_ukrainian_with_apostrophe_normalization() {
        let q = normalize("полум'я");
        assert!(match_score("🔥 Вогонь полум’я гаряче", &q).is_some());
    }

    #[test]
    fn matches_turkish_and_azerbaijani_dotted_and_dotless_i() {
        assert!(match_score("İnek", &normalize("inek")).is_some());
        assert!(match_score("İtalya", &normalize("italya")).is_some());
        assert!(match_score("İnək", &normalize("inək")).is_some());
        assert!(match_score("Işık", &normalize("ışık")).is_some());
    }

    #[test]
    fn rejects_overly_sparse_matches() {
        let q = normalize("abc");
        assert!(match_score("a_______b_______c", &q).is_none());
    }
}
