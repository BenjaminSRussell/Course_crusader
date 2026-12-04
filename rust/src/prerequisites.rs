//! Prerequisite parser.
//!
//! Port of `coursecrusader/parsers/prerequisites.py`. Converts natural-language
//! prerequisite strings into a logical tree of `and`/`or` groups over normalized
//! course codes such as `"CSE 2100"`.

use regex::Regex;
use serde_json::{json, Value};

use crate::text_utils::clean_text;

/// Course code pattern: department letters, optional space or hyphen, then a number.
pub const COURSE_PATTERN: &str = r"(?i)\b([A-Z]{2,6})[\s-]*(\d{3,4}[A-Z]?)\b";

/// Phrases that mark a requirement which is not a course (standing, consent, GPA, ...).
pub const NON_COURSE_KEYWORDS: &[&str] = &[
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

/// A node in a parsed prerequisite expression.
///
/// Serializes to the same shape as the Python dicts: a course is a bare string,
/// and a group is `{"and": [...]}` or `{"or": [...]}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Course(String),
    And(Vec<Node>),
    Or(Vec<Node>),
}

impl Node {
    /// Convert to a `serde_json::Value` with the same layout the Python parser returns.
    pub fn to_json(&self) -> Value {
        match self {
            Node::Course(code) => Value::String(code.clone()),
            Node::And(items) => {
                json!({ "and": items.iter().map(Node::to_json).collect::<Vec<_>>() })
            }
            Node::Or(items) => json!({ "or": items.iter().map(Node::to_json).collect::<Vec<_>>() }),
        }
    }
}

fn to_nodes(codes: Vec<String>) -> Vec<Node> {
    codes.into_iter().map(Node::Course).collect()
}

/// Parser holding precompiled regular expressions.
///
/// Build one and reuse it; compilation happens in [`PrerequisiteParser::new`].
pub struct PrerequisiteParser {
    course_re: Regex,
    paren_re: Regex,
    coreq_re: Regex,
}

impl Default for PrerequisiteParser {
    fn default() -> Self {
        Self::new()
    }
}

impl PrerequisiteParser {
    pub fn new() -> Self {
        Self {
            course_re: Regex::new(COURSE_PATTERN).expect("COURSE_PATTERN is valid"),
            paren_re: Regex::new(r"\(([^)]+)\)").expect("paren pattern is valid"),
            coreq_re: Regex::new(r"(?i)corequisite[s]?\s*:?\s*(.+?)(?:[.;]|$)")
                .expect("corequisite pattern is valid"),
        }
    }

    /// Parse prerequisite text into a structure.
    ///
    /// Returns `(structure, successfully_parsed)`:
    /// - `structure` is `None` when there is nothing to parse or the text cannot be
    ///   structured (for example mixed `and`/`or` without parentheses).
    /// - `successfully_parsed` is `false` when the text contains requirements that
    ///   could not be turned into a structure.
    pub fn parse(&self, prereq_text: &str) -> (Option<Node>, bool) {
        if prereq_text.trim().is_empty() {
            return (None, true);
        }

        let text = clean_text(prereq_text);
        let non_course = self.extract_non_course_requirements(&text);
        let courses = self.extract_courses(&text);

        if courses.is_empty() {
            // No course codes: either text-only requirements we cannot structure, or nothing.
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

    /// Extract normalized course codes, e.g. `["CSE 2100", "MATH 1131Q"]`.
    pub fn extract_courses(&self, text: &str) -> Vec<String> {
        self.course_re
            .captures_iter(text)
            .map(|c| format!("{} {}", c[1].to_uppercase(), c[2].to_uppercase()))
            .collect()
    }

    /// Return the non-course keywords that appear in the text (case-insensitive).
    pub fn extract_non_course_requirements(&self, text: &str) -> Vec<&'static str> {
        let lower = text.to_lowercase();
        NON_COURSE_KEYWORDS
            .iter()
            .copied()
            .filter(|kw| lower.contains(kw))
            .collect()
    }

    /// Extract corequisite course codes from text such as `"Corequisite: CSE 1010"`.
    pub fn extract_corequisites(&self, text: &str) -> Option<Vec<String>> {
        if text.is_empty() {
            return None;
        }
        let caps = self.coreq_re.captures(text)?;
        let courses = self.extract_courses(&caps[1]);
        if courses.is_empty() {
            None
        } else {
            Some(courses)
        }
    }

    fn determine_structure(&self, text: &str, courses: &[String]) -> Option<Node> {
        if text.contains('(') {
            return self.parse_nested(text, courses);
        }

        let lower = text.to_lowercase();
        let has_and = lower.contains(" and ");
        let has_or = lower.contains(" or ");

        if has_and && has_or {
            self.parse_complex(text, courses)
        } else if has_or {
            Some(Node::Or(to_nodes(courses.to_vec())))
        } else {
            // Explicit "and", a single course, or several courses with no connector: AND.
            Some(Node::And(to_nodes(courses.to_vec())))
        }
    }

    /// Handle a single parenthesized group, e.g. `"CSE 2100 and (MATH 2210Q or MATH 2410Q)"`.
    ///
    /// More than one parenthesized group returns `None`, as in the Python original.
    fn parse_nested(&self, text: &str, courses: &[String]) -> Option<Node> {
        let matches: Vec<_> = self.paren_re.captures_iter(text).collect();

        if matches.is_empty() {
            return self.parse_complex(text, courses);
        }
        if matches.len() > 1 {
            return None;
        }

        let whole = matches[0].get(0).expect("group 0 always present");
        let group = matches[0].get(1).expect("group 1 always present").as_str();
        let before = text[..whole.start()].trim();
        let after = text[whole.end()..].trim();

        let paren_courses = self.extract_courses(group);
        let paren_struct = if group.to_lowercase().contains(" or ") {
            Node::Or(to_nodes(paren_courses))
        } else {
            Node::And(to_nodes(paren_courses))
        };

        let outside = self.extract_courses(&format!("{before} {after}"));
        let lower = text.to_lowercase();

        if lower.contains(" and ") {
            let mut items = to_nodes(outside);
            items.push(paren_struct);
            Some(Node::And(items))
        } else if lower.contains(" or ") {
            let mut items = to_nodes(outside);
            items.push(paren_struct);
            Some(Node::Or(items))
        } else {
            Some(paren_struct)
        }
    }

    /// Mixed `and`/`or` without parentheses is ambiguous (no precedence rules), so it
    /// returns `None` and the caller flags it as unparsed.
    fn parse_complex(&self, text: &str, courses: &[String]) -> Option<Node> {
        let lower = text.to_lowercase();
        if lower.contains(" and ") && lower.contains(" or ") {
            return None;
        }
        Some(Node::And(to_nodes(courses.to_vec())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parser() -> PrerequisiteParser {
        PrerequisiteParser::new()
    }

    fn course(code: &str) -> Node {
        Node::Course(code.to_string())
    }

    #[test]
    fn simple_and() {
        let (result, ok) = parser().parse("CSE 1010 and CSE 1729");
        assert!(ok);
        assert_eq!(
            result,
            Some(Node::And(vec![course("CSE 1010"), course("CSE 1729")]))
        );
    }

    #[test]
    fn simple_or() {
        let (result, ok) = parser().parse("MATH 1131Q or MATH 1151Q");
        assert!(ok);
        assert_eq!(
            result,
            Some(Node::Or(vec![course("MATH 1131Q"), course("MATH 1151Q")]))
        );
    }

    #[test]
    fn nested_or_inside_and() {
        let (result, ok) = parser().parse("CSE 2100 and (MATH 2210Q or MATH 2410Q)");
        assert!(ok);
        let expected = Node::And(vec![
            course("CSE 2100"),
            Node::Or(vec![course("MATH 2210Q"), course("MATH 2410Q")]),
        ]);
        assert_eq!(result, Some(expected));
    }

    #[test]
    fn nested_json_layout_matches_python_dict() {
        let (result, _) = parser().parse("CSE 2100 and (MATH 2210Q or MATH 2410Q)");
        let json = result.expect("parsed").to_json();
        assert_eq!(
            json,
            json!({"and": ["CSE 2100", {"or": ["MATH 2210Q", "MATH 2410Q"]}]})
        );
    }

    #[test]
    fn single_course_is_wrapped_in_and() {
        let (result, ok) = parser().parse("CSE 1010");
        assert!(ok);
        assert_eq!(result, Some(Node::And(vec![course("CSE 1010")])));
    }

    #[test]
    fn empty_string_parses_to_nothing_successfully() {
        assert_eq!(parser().parse(""), (None, true));
        assert_eq!(parser().parse("   "), (None, true));
    }

    #[test]
    fn text_without_courses_is_flagged_unparsed() {
        let (result, ok) = parser().parse("Permission of instructor required");
        assert_eq!(result, None);
        assert!(!ok);
    }

    #[test]
    fn extract_courses_normalizes_codes() {
        let courses = parser().extract_courses("CSE 1010 and MATH 2210Q are required");
        assert!(courses.contains(&"CSE 1010".to_string()));
        assert!(courses.contains(&"MATH 2210Q".to_string()));
    }

    #[test]
    fn extract_courses_accepts_all_separator_forms() {
        let p = parser();
        assert_eq!(p.extract_courses("CSE 2100"), vec!["CSE 2100"]);
        assert_eq!(p.extract_courses("CSE2100"), vec!["CSE 2100"]);
        assert_eq!(p.extract_courses("CSE-2100"), vec!["CSE 2100"]);
        assert_eq!(p.extract_courses("cse 2100"), vec!["CSE 2100"]);
        assert!(p.extract_courses("CSE 1010, CSE 1729, MATH 1131Q").len() >= 3);
    }

    #[test]
    fn corequisite_single() {
        let result = parser().extract_corequisites("Corequisite: CSE 1010");
        assert_eq!(result, Some(vec!["CSE 1010".to_string()]));
    }

    #[test]
    fn corequisite_plural_multiple() {
        let result = parser().extract_corequisites("Corequisites: CSE 1010 and CSE 1729");
        assert_eq!(
            result,
            Some(vec!["CSE 1010".to_string(), "CSE 1729".to_string()])
        );
    }

    #[test]
    fn corequisite_absent_or_empty_is_none() {
        assert_eq!(parser().extract_corequisites(""), None);
        assert_eq!(parser().extract_corequisites("No related text here"), None);
    }

    #[test]
    fn non_course_keywords_detected() {
        let p = parser();
        for text in [
            "Junior standing required",
            "Permission of instructor",
            "Minimum GPA of 3.0",
            "Open only to majors",
        ] {
            assert!(
                !p.extract_non_course_requirements(text).is_empty(),
                "expected a non-course keyword in {text:?}"
            );
        }
    }

    #[test]
    fn mixed_and_or_without_parens_is_unstructured() {
        let text = "CSE 1010 and CSE 1729 or MATH 2210Q and junior standing";
        let (result, ok) = parser().parse(text);
        assert_eq!(result, None);
        assert!(!ok);
    }

    #[test]
    fn multiple_paren_groups_are_unstructured() {
        let (result, ok) = parser().parse("(CSE 1010 or CSE 1011) and (MATH 1131Q or MATH 1151Q)");
        assert_eq!(result, None);
        assert!(!ok);
    }

    #[test]
    fn html_artifacts_are_cleaned_before_parsing() {
        let (result, ok) = parser().parse("CSE&nbsp;1010 &amp; CSE 1729");
        assert!(ok);
        assert_eq!(
            result,
            Some(Node::And(vec![course("CSE 1010"), course("CSE 1729")]))
        );
    }
}
