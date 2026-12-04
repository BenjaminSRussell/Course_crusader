//! Text normalization helpers for catalog text coming from HTML or PDF sources.
//!
//! Port of `coursecrusader/parsers/text_utils.py` (`clean_text`,
//! `normalize_whitespace`, `fix_broken_lines`).

use regex::Regex;
use std::sync::OnceLock;

fn whitespace_run() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").expect("valid regex"))
}

fn hyphen_line_break() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-\s*\n\s*").expect("valid regex"))
}

fn space_before_punct() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+([.,;:])").expect("valid regex"))
}

/// Collapse every run of whitespace (spaces, tabs, newlines) into one space and trim.
pub fn normalize_whitespace(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    whitespace_run().replace_all(text, " ").trim().to_string()
}

/// Repair line breaks that split words or sentences in PDF output.
///
/// A hyphen at the end of a line joins the two halves ("sen-\ntence" becomes
/// "sentence"). A newline is replaced by a space unless the character before it
/// is a sentence terminator (`. ! ? ; :`) and the character after it is a
/// lowercase ASCII letter. The Python original expresses that with a negative
/// lookbehind, which the `regex` crate does not support, so it is done by hand.
pub fn fix_broken_lines(text: &str) -> String {
    let joined = hyphen_line_break().replace_all(text, "");
    let chars: Vec<char> = joined.chars().collect();
    let mut out = String::with_capacity(joined.len());

    for (i, &c) in chars.iter().enumerate() {
        if c == '\n' {
            let prev_is_terminator = i > 0 && matches!(chars[i - 1], '.' | '!' | '?' | ';' | ':');
            let next_is_lower = chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase());
            if !prev_is_terminator && next_is_lower {
                out.push(' ');
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Normalize HTML/PDF artifacts in catalog text.
///
/// Handles extra whitespace, a few HTML entities, broken PDF lines, and stray
/// spaces before punctuation.
pub fn clean_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let text = normalize_whitespace(text);
    let text = text
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let text = fix_broken_lines(&text);
    space_before_punct()
        .replace_all(&text, "$1")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_whitespace_collapses_runs() {
        assert_eq!(normalize_whitespace("  a \n\t b  "), "a b");
        assert_eq!(normalize_whitespace(""), "");
    }

    #[test]
    fn clean_text_decodes_html_entities() {
        assert_eq!(clean_text("Math &amp; Stats&nbsp;I"), "Math & Stats I");
        assert_eq!(clean_text("x &lt; y &gt; z"), "x < y > z");
    }

    #[test]
    fn clean_text_removes_space_before_punctuation() {
        assert_eq!(clean_text("CSE 1010 , CSE 1729 ."), "CSE 1010, CSE 1729.");
    }

    #[test]
    fn clean_text_empty_input() {
        assert_eq!(clean_text(""), "");
    }

    #[test]
    fn fix_broken_lines_joins_hyphenated_words() {
        assert_eq!(
            fix_broken_lines("This is a sen-\ntence."),
            "This is a sentence."
        );
    }

    #[test]
    fn fix_broken_lines_joins_lowercase_continuation() {
        assert_eq!(
            fix_broken_lines("continued\nlowercase"),
            "continued lowercase"
        );
    }

    #[test]
    fn fix_broken_lines_keeps_break_after_terminator() {
        assert_eq!(
            fix_broken_lines("sentence one.\nsentence two"),
            "sentence one.\nsentence two"
        );
    }

    #[test]
    fn fix_broken_lines_keeps_break_before_uppercase() {
        assert_eq!(fix_broken_lines("Heading\nNext"), "Heading\nNext");
    }
}
