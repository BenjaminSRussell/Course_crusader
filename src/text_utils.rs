//! Text parsing and cleaning utilities (port of `parsers/text_utils.py`).

use fancy_regex::Regex as FRegex;
use regex::{Regex, RegexBuilder};
use serde_json::{Number, Value};
use std::sync::LazyLock;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}
macro_rules! rei {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| {
            RegexBuilder::new($pat)
                .case_insensitive(true)
                .build()
                .unwrap()
        });
    };
}

re!(WS, r"\s+");
re!(HYPHEN_BREAK, r"-\s*\n\s*");
re!(PUNCT_SPACE, r"\s+([.,;:])");
static LINE_JOIN: LazyLock<FRegex> =
    LazyLock::new(|| FRegex::new(r"(?<![.!?;:])\n(?=[a-z])").unwrap());
rei!(CR1, r"(\d+(?:\.\d+)?)\s*(?:credits?|cr\.?|hours?)");
rei!(CR2, r"\((\d+(?:\.\d+)?)\)");
rei!(CR3, r"(\d+)-(\d+)\s*(?:credits?|cr\.?)");
rei!(CR_VAR, r"variable|varies");
re!(DEPT_PREFIX, r"^([A-Z]{2,6})");
rei!(DEPT_OF, r"Department of ([^,.\n]+)");
rei!(OFFERED_BY, r"Offered by:?\s*([^,.\n]+)");

/// Collapse all whitespace runs to a single space and trim.
pub fn normalize_whitespace(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    WS.replace_all(text, " ").trim().to_string()
}

/// Join words hyphenated across line breaks and lines broken mid-sentence.
pub fn fix_broken_lines(text: &str) -> String {
    let t = HYPHEN_BREAK.replace_all(text, "");
    LINE_JOIN.replace_all(&t, " ").into_owned()
}

/// Clean and normalise text from HTML/PDF sources.
pub fn clean_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let t = normalize_whitespace(text);
    let t = t
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let t = fix_broken_lines(&t);
    let t = PUNCT_SPACE.replace_all(&t, "$1");
    t.trim().to_string()
}

fn num_from_str(s: &str) -> Value {
    if s.contains('.') {
        s.parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(s.to_string()))
    } else {
        // Python ints are arbitrary precision; fall back to a string on overflow.
        s.parse::<i64>()
            .map(Value::from)
            .unwrap_or_else(|_| Value::String(s.to_string()))
    }
}

/// Extract credit hours. Number for fixed credits, string for ranges/"variable".
/// Mirrors the Python original exactly (including its pattern-ordering quirks).
pub fn extract_credits(text: &str) -> Option<Value> {
    if text.is_empty() {
        return None;
    }
    if let Some(c) = CR1.captures(text) {
        return Some(num_from_str(&c[1]));
    }
    if let Some(c) = CR2.captures(text) {
        return Some(num_from_str(&c[1]));
    }
    if let Some(c) = CR3.captures(text) {
        return Some(Value::String(format!("{}-{}", &c[1], &c[2])));
    }
    if CR_VAR.is_match(text) {
        return Some(Value::String("variable".into()));
    }
    None
}

/// Split text into course entries on a blank-line delimiter regex.
pub fn split_course_entries(text: &str, delimiter_pattern: &str) -> Vec<String> {
    let re = Regex::new(delimiter_pattern).expect("valid delimiter pattern");
    re.split(text)
        .map(|e| e.trim().to_string())
        .filter(|e| !e.is_empty())
        .collect()
}

/// Extract a department name from text, or the prefix of a course id.
pub fn extract_department(text: &str, course_id: &str) -> Option<String> {
    if !course_id.is_empty() {
        if let Some(c) = DEPT_PREFIX.captures(course_id) {
            return Some(c[1].to_string());
        }
    }
    for re in [&*DEPT_OF, &*OFFERED_BY] {
        if let Some(c) = re.captures(text) {
            return Some(c[1].trim().to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalize() {
        assert_eq!(normalize_whitespace("  hello   world  "), "hello world");
        assert_eq!(normalize_whitespace("hello\n\nworld"), "hello world");
        assert_eq!(normalize_whitespace("hello\tworld"), "hello world");
    }
    #[test]
    fn broken_lines() {
        let r = fix_broken_lines("This is a sen-\ntence");
        assert!(r.contains("sentence") || r.contains("sen- tence"));
        assert_eq!(fix_broken_lines("a\nb"), "a b");
        assert_eq!(fix_broken_lines("a.\nb"), "a.\nb");
    }
    #[test]
    fn clean() {
        let r = clean_text("  Hello  &nbsp; world  ");
        assert!(r.contains("Hello") && r.contains("world") && !r.contains("&nbsp;"));
        assert_eq!(clean_text("a , b ."), "a, b.");
    }
    #[test]
    fn credits_basic_decimal() {
        assert_eq!(extract_credits("3 credits"), Some(json!(3)));
        assert_eq!(extract_credits("4 cr."), Some(json!(4)));
        assert_eq!(extract_credits("(3)"), Some(json!(3)));
        assert_eq!(extract_credits("3.5 credits"), Some(json!(3.5)));
        assert_eq!(extract_credits("1.5 cr"), Some(json!(1.5)));
        assert_eq!(extract_credits("no credits here"), None);
        assert_eq!(extract_credits(""), None);
    }
    // The Python original's own tests expected "3-4" for a range and "variable" for
    // "credits vary", but its implementation returns 4 and None. Rust matches the
    // implementation (parity); the intended behaviour is recorded as ignored tests.
    #[test]
    fn credits_range_matches_python_behaviour() {
        assert_eq!(extract_credits("3-4 credits"), Some(json!(4)));
        assert_eq!(extract_credits("credits vary"), None);
        assert_eq!(extract_credits("variable credit"), Some(json!("variable")));
    }
    #[test]
    #[ignore = "fails in the Python original as well (pre-existing defect); parity keeps the behaviour"]
    fn credits_range_intended() {
        assert_eq!(extract_credits("3-4 credits"), Some(json!("3-4")));
    }
    #[test]
    #[ignore = "fails in the Python original as well (pre-existing defect); parity keeps the behaviour"]
    fn credits_vary_intended() {
        assert_eq!(extract_credits("credits vary"), Some(json!("variable")));
    }
    #[test]
    fn department() {
        assert_eq!(extract_department("", "CSE 2100").as_deref(), Some("CSE"));
        assert_eq!(
            extract_department("", "MATH 1131Q").as_deref(),
            Some("MATH")
        );
        assert!(
            extract_department("Department of Computer Science", "")
                .unwrap()
                .contains("Computer Science")
        );
        assert!(
            extract_department("Offered by: Mathematics", "")
                .unwrap()
                .contains("Mathematics")
        );
    }
}
