//! Prerequisite text parsing (port of `parsers/prerequisites.py`).

use crate::text_utils::clean_text;
use regex::{Regex, RegexBuilder};
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

static COURSE_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\b([A-Z]{2,6})[\s-]*(\d{3,4}[A-Z]?)\b")
        .case_insensitive(true)
        .build()
        .unwrap()
});
static PAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([^)]+)\)").unwrap());
static COREQ: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"corequisite[s]?\s*:?\s*(.+?)(?:[.;]|\n?\z)")
        .case_insensitive(true)
        .build()
        .unwrap()
});

pub const NON_COURSE_KEYWORDS: [&str; 23] = [
    "permission of instructor",
    "instructor consent",
    "department consent",
    "instructor permission",
    "junior standing",
    "senior standing",
    "sophomore standing",
    "freshman standing",
    "graduate standing",
    "admission to",
    "minimum grade",
    "grade of",
    "gpa",
    "open only to",
    "restricted to",
    "majors only",
    "concurrent enrollment",
    "consent required",
    "departmental approval",
    "by invitation",
    "audition required",
    "portfolio review",
    "prerequisite waiver",
];

fn op(key: &str, items: Vec<Value>) -> Value {
    let mut m = Map::new();
    m.insert(key.to_string(), Value::Array(items));
    Value::Object(m)
}

fn strs(v: &[String]) -> Vec<Value> {
    v.iter().map(|s| json!(s)).collect()
}

#[derive(Debug, Default, Clone)]
pub struct PrerequisiteParser;

impl PrerequisiteParser {
    pub fn new() -> Self {
        PrerequisiteParser
    }

    /// Parse into `(structure, successfully_parsed)`.
    pub fn parse(&self, prereq_text: &str) -> (Option<Value>, bool) {
        if prereq_text.trim().is_empty() {
            return (None, true);
        }
        let text = clean_text(prereq_text);
        let non_course = self.extract_non_course_requirements(&text);
        let courses = self.extract_courses(&text);
        if courses.is_empty() {
            return if non_course.is_empty() {
                (None, true)
            } else {
                (None, false)
            };
        }
        let structure = self.determine_structure(&text, &courses);
        let ok = structure.is_some();
        (structure, ok)
    }

    /// All course codes, normalised like `["CSE 2100", "MATH 1131Q"]`.
    pub fn extract_courses(&self, text: &str) -> Vec<String> {
        COURSE_RE
            .captures_iter(text)
            .map(|c| format!("{} {}", c[1].to_uppercase(), c[2].to_uppercase()))
            .collect()
    }

    pub fn extract_non_course_requirements(&self, text: &str) -> Vec<String> {
        let lower = text.to_lowercase();
        NON_COURSE_KEYWORDS
            .iter()
            .filter(|k| lower.contains(**k))
            .map(|k| k.to_string())
            .collect()
    }

    fn determine_structure(&self, text: &str, courses: &[String]) -> Option<Value> {
        let lower = text.to_lowercase();
        if text.contains('(') {
            return self.parse_nested(text, courses);
        }
        let has_and = lower.contains(" and ");
        let has_or = lower.contains(" or ");
        if has_and && has_or {
            self.parse_complex(text, courses)
        } else if has_or && !has_and {
            Some(op("or", strs(courses)))
        } else {
            Some(op("and", strs(courses)))
        }
    }

    fn parse_nested(&self, text: &str, courses: &[String]) -> Option<Value> {
        let matches: Vec<_> = PAREN.captures_iter(text).collect();
        if matches.is_empty() {
            return self.parse_complex(text, courses);
        }
        if matches.len() != 1 {
            return None;
        }
        let m = &matches[0];
        let whole = m.get(0).unwrap();
        let group = &m[1];
        let before = text[..whole.start()].trim();
        let after = text[whole.end()..].trim();
        let paren_courses = self.extract_courses(group);
        let paren_struct = if group.to_lowercase().contains(" or ") {
            op("or", strs(&paren_courses))
        } else {
            op("and", strs(&paren_courses))
        };
        let outside = self.extract_courses(&format!("{before} {after}"));
        let lower = text.to_lowercase();
        let mut parts = strs(&outside);
        parts.push(paren_struct.clone());
        if lower.contains(" and ") {
            Some(op("and", parts))
        } else if lower.contains(" or ") {
            Some(op("or", parts))
        } else {
            Some(paren_struct)
        }
    }

    fn parse_complex(&self, text: &str, courses: &[String]) -> Option<Value> {
        let lower = text.to_lowercase();
        if lower.contains(" and ") && lower.contains(" or ") {
            return None;
        }
        Some(op("and", strs(courses)))
    }

    /// Corequisite course codes from text like `Corequisite: CSE 1010`.
    pub fn extract_corequisites(&self, text: &str) -> Option<Vec<String>> {
        if text.is_empty() {
            return None;
        }
        let c = COREQ.captures(text)?;
        let courses = self.extract_courses(&c[1]);
        if courses.is_empty() {
            None
        } else {
            Some(courses)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p() -> PrerequisiteParser {
        PrerequisiteParser::new()
    }

    #[test]
    fn simple_and_or_single() {
        assert_eq!(
            p().parse("CSE 1010 and CSE 1729"),
            (Some(json!({"and": ["CSE 1010", "CSE 1729"]})), true)
        );
        assert_eq!(
            p().parse("MATH 1131Q or MATH 1151Q"),
            (Some(json!({"or": ["MATH 1131Q", "MATH 1151Q"]})), true)
        );
        assert_eq!(
            p().parse("CSE 1010"),
            (Some(json!({"and": ["CSE 1010"]})), true)
        );
    }

    #[test]
    fn nested() {
        let (r, ok) = p().parse("CSE 2100 and (MATH 2210Q or MATH 2410Q)");
        assert!(ok);
        assert_eq!(
            r.unwrap(),
            json!({"and": ["CSE 2100", {"or": ["MATH 2210Q", "MATH 2410Q"]}]})
        );
    }

    #[test]
    fn empty_and_no_courses() {
        assert_eq!(p().parse(""), (None, true));
        let (r, ok) = p().parse("Permission of instructor required");
        assert!(!ok || r.is_none());
        assert_eq!(
            p().parse("Permission of instructor required"),
            (None, false)
        );
    }

    #[test]
    fn extract_courses_formats() {
        let c = p().extract_courses("CSE 1010 and MATH 2210Q are required");
        assert!(c.contains(&"CSE 1010".to_string()) && c.contains(&"MATH 2210Q".to_string()));
        assert_eq!(p().extract_courses("CSE 2100"), vec!["CSE 2100"]);
        assert_eq!(p().extract_courses("CSE2100"), vec!["CSE 2100"]);
        assert!(!p().extract_courses("CSE-2100").is_empty());
        assert!(p().extract_courses("CSE 1010, CSE 1729, MATH 1131Q").len() >= 3);
    }

    #[test]
    fn corequisites() {
        assert!(
            p().extract_corequisites("Corequisite: CSE 1010")
                .unwrap()
                .contains(&"CSE 1010".to_string())
        );
        let r = p()
            .extract_corequisites("Corequisites: CSE 1010 and CSE 1729")
            .unwrap();
        assert!(r.contains(&"CSE 1010".to_string()) && r.contains(&"CSE 1729".to_string()));
    }

    #[test]
    fn non_course_requirements() {
        for t in [
            "Junior standing required",
            "Permission of instructor",
            "Minimum GPA of 3.0",
            "Open only to majors",
        ] {
            assert!(!p().extract_non_course_requirements(t).is_empty(), "{t}");
        }
    }

    #[test]
    fn complex_does_not_crash() {
        let (r, ok) = p().parse("CSE 1010 and CSE 1729 or MATH 2210Q and junior standing");
        assert!(r.is_some() || !ok);
        assert_eq!(
            p().parse("CSE 1010 and CSE 1729 or MATH 2210Q"),
            (None, false)
        );
    }
}
