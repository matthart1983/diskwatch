//! Fitting text into columns, by the width it takes on screen.

/// Terminal columns `ch` takes: 2 for CJK and most emoji, 0 for combining
/// marks. A control or bidi character counts as 1, because the screen
/// scrubber draws it as a `·` of its own, which keeps a right-to-left
/// override visible instead of folding it into its neighbour.
pub fn char_cells(ch: char) -> usize {
    use unicode_width::UnicodeWidthChar;
    if crate::sanitize::unsafe_for_display(ch) {
        return 1;
    }
    ch.width().unwrap_or(1)
}

/// Terminal columns `s` takes. Counting chars instead put a CJK filename
/// at half its width and pushed every column after it off the row.
pub fn cells(s: &str) -> usize {
    s.chars().map(char_cells).sum()
}

/// The longest prefix of `s` that fits in `n` columns, and its width. A wide
/// character that would straddle the edge is left out, not split.
pub fn take_cells(s: &str, n: usize) -> (String, usize) {
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let w = char_cells(ch);
        if used + w > n {
            break;
        }
        out.push(ch);
        used += w;
    }
    (out, used)
}

/// The longest suffix of `s` that fits in `n` columns, and its width.
pub fn take_cells_end(s: &str, n: usize) -> (String, usize) {
    let mut kept = Vec::new();
    let mut used = 0;
    for ch in s.chars().rev() {
        let w = char_cells(ch);
        if used + w > n {
            break;
        }
        kept.push(ch);
        used += w;
    }
    (kept.into_iter().rev().collect(), used)
}

/// `s`, or as much of its start as fits in `n` columns with an ellipsis.
pub fn cut_end(s: &str, n: usize) -> String {
    if cells(s) <= n {
        return s.to_string();
    }
    take_cells(s, n.saturating_sub(1)).0 + "\u{2026}"
}

/// `s`, or as much of its end as fits. For paths, whose last part says
/// which file it is.
pub fn cut_start(s: &str, n: usize) -> String {
    if cells(s) <= n {
        return s.to_string();
    }
    format!("\u{2026}{}", take_cells_end(s, n.saturating_sub(1)).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_characters_count_as_two() {
        assert_eq!(cells("日本.log"), 8);
        assert_eq!(take_cells("日本語", 5), ("日本".to_string(), 4));
        assert_eq!(cells("e\u{301}"), 1);
    }

    #[test]
    fn a_cut_string_fits_and_says_it_was_cut() {
        assert_eq!(cut_end("abcdef", 4), "abc\u{2026}");
        assert_eq!(cut_start("/srv/a/b.log", 6), "\u{2026}b.log");
        assert_eq!(cut_start("abc", 3), "abc");
        assert_eq!(cut_end("日本語", 4), "日\u{2026}");
    }
}
