//! Course data models (port of `models.py`).

use crate::pyjson::py_repr;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::LazyLock;

static ID_SEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[-\s]+").unwrap());
static ID_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([A-Z]+)(\d)").unwrap());
static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static FIRST_NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
// Python's `$` also matches before a single trailing newline.
static VALID_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z]{2,6}\s*\d{3,4}[A-Z]?\n?\z").unwrap());
static VALID_CREDITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(-\d+)?\n?\z").unwrap());

pub const VALID_LEVELS: [&str; 4] = ["Undergraduate", "Graduate", "Professional", "Unknown"];

/// ISO-8601 UTC timestamp like Python's `datetime.utcnow().isoformat()` (no suffix).
pub fn utcnow_iso() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.6f")
        .to_string()
}

/// Same with the trailing `Z` that `Course.last_updated` carries.
pub fn utcnow_iso_z() -> String {
    format!("{}Z", utcnow_iso())
}

/// Unified course record. Field order matches the original dataclass so
/// serialised output is identical.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Course {
    pub university: String,
    pub course_id: String,
    pub title: String,
    pub description: String,
    /// Number (int/float) or string such as "3-4" / "variable".
    pub credits: Value,
    pub level: String,
    pub department: String,
    #[serde(default)]
    pub prerequisites: Option<Value>,
    #[serde(default)]
    pub prerequisites_text: Option<String>,
    #[serde(default)]
    pub prerequisites_parsed: bool,
    #[serde(default)]
    pub corequisites: Option<Vec<String>>,
    #[serde(default)]
    pub restrictions: Option<String>,
    #[serde(default)]
    pub offerings: Option<Vec<String>>,
    #[serde(default)]
    pub catalog_url: Option<String>,
    #[serde(default)]
    pub last_updated: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

impl Course {
    /// Build a course from required fields, applying the `__post_init__` rules.
    pub fn new(
        university: impl Into<String>,
        course_id: impl Into<String>,
        title: impl Into<String>,
        description: impl Into<String>,
        credits: Value,
        level: impl Into<String>,
        department: impl Into<String>,
    ) -> Self {
        let mut c = Course {
            university: university.into(),
            course_id: course_id.into(),
            title: title.into(),
            description: description.into(),
            credits,
            level: level.into(),
            department: department.into(),
            prerequisites: None,
            prerequisites_text: None,
            prerequisites_parsed: false,
            corequisites: None,
            restrictions: None,
            offerings: None,
            catalog_url: None,
            last_updated: None,
            notes: None,
        };
        c.post_init();
        c
    }

    /// Deserialise a JSON object (`Course(**data)` in Python) and normalise.
    pub fn from_value(v: Value) -> Result<Course, serde_json::Error> {
        let mut c: Course = serde_json::from_value(v)?;
        c.post_init();
        Ok(c)
    }

    /// Normalise fields after construction (`__post_init__`).
    pub fn post_init(&mut self) {
        self.course_id = Self::normalize_course_id(&self.course_id);
        if !VALID_LEVELS.contains(&self.level.as_str()) {
            self.level = "Unknown".into();
        }
        if self.last_updated.is_none() {
            self.last_updated = Some(utcnow_iso_z());
        }
    }

    /// "CSE2100" -> "CSE 2100", "MATH-2410Q" -> "MATH 2410Q" (Python-identical order of operations).
    pub fn normalize_course_id(course_id: &str) -> String {
        let s = ID_SEP.replace_all(course_id.trim(), " ");
        let s = ID_SPLIT.replace_all(&s, "$1 $2");
        let s = WS.replace_all(&s, " ");
        s.to_uppercase()
    }

    /// <5000 Undergraduate, otherwise Graduate; Unknown if there are no digits.
    pub fn infer_level(course_id: &str) -> &'static str {
        match FIRST_NUM.find(course_id) {
            Some(m) => match m.as_str().parse::<u64>() {
                Ok(n) if n < 5000 => "Undergraduate",
                _ => "Graduate",
            },
            None => "Unknown",
        }
    }

    /// Dict form excluding `None` values (`to_dict`).
    pub fn to_dict(&self) -> Value {
        let mut m = Map::new();
        for (k, v) in self.to_full_map() {
            if !v.is_null() {
                m.insert(k, v);
            }
        }
        Value::Object(m)
    }

    /// Every field including nulls, in dataclass order (`dataclasses.asdict`).
    pub fn to_full_value(&self) -> Value {
        Value::Object(self.to_full_map())
    }

    fn to_full_map(&self) -> Map<String, Value> {
        match serde_json::to_value(self).expect("course serialises") {
            Value::Object(m) => m,
            _ => unreachable!(),
        }
    }

    fn truthy_str(s: &str) -> bool {
        !s.trim().is_empty()
    }

    /// Validate against schema requirements: `(is_valid, error_messages)`.
    pub fn validate(&self) -> (bool, Vec<String>) {
        let mut errors = Vec::new();
        let required: [(&str, bool); 7] = [
            ("university", Self::truthy_str(&self.university)),
            ("course_id", Self::truthy_str(&self.course_id)),
            ("title", Self::truthy_str(&self.title)),
            ("description", Self::truthy_str(&self.description)),
            ("credits", credits_truthy(&self.credits)),
            ("level", Self::truthy_str(&self.level)),
            ("department", Self::truthy_str(&self.department)),
        ];
        for (name, ok) in required {
            if !ok {
                errors.push(format!("Missing required field: {name}"));
            }
        }
        if !VALID_ID.is_match(&self.course_id) {
            errors.push(format!("Invalid course_id format: {}", self.course_id));
        }
        match &self.credits {
            Value::String(s) => {
                if !VALID_CREDITS.is_match(s) {
                    errors.push(format!("Invalid credits format: {s}"));
                }
            }
            Value::Number(_) | Value::Bool(_) => {}
            other => errors.push(format!(
                "Credits must be number or string: {}",
                py_repr(other)
            )),
        }
        (errors.is_empty(), errors)
    }
}

fn credits_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python `str(credits)` for the SQLite `credits` column.
pub fn credits_to_py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => {
                if f.fract() == 0.0 && f.abs() < 1e16 {
                    format!("{f:.1}")
                } else {
                    format!("{f}")
                }
            }
            _ => n.to_string(),
        },
        other => py_repr(other),
    }
}

/// Metadata about a scraped catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogMetadata {
    pub university: String,
    pub scrape_date: String,
    pub total_courses: i64,
    pub successful_parses: i64,
    pub failed_parses: i64,
    pub catalog_url: String,
    pub scraper_version: String,
}

impl CatalogMetadata {
    pub fn success_rate(&self) -> f64 {
        let total = self.successful_parses + self.failed_parses;
        if total == 0 {
            0.0
        } else {
            self.successful_parses as f64 / total as f64 * 100.0
        }
    }

    pub fn to_dict(&self) -> Value {
        let mut v = serde_json::to_value(self).expect("metadata serialises");
        v.as_object_mut().unwrap().insert(
            "success_rate".into(),
            serde_json::json!(self.success_rate()),
        );
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn c(id: &str) -> Course {
        Course::new(
            "UConn",
            id,
            "Data Structures",
            "Intro",
            json!(3),
            "Undergraduate",
            "CSE",
        )
    }

    #[test]
    fn basic_and_normalisation() {
        let course = c("CSE 2100");
        assert_eq!(course.university, "UConn");
        assert_eq!(course.credits, json!(3));
        assert_eq!(c("CSE2100").course_id, "CSE 2100");
        assert_eq!(c("CSE-2100").course_id, "CSE 2100");
        assert_eq!(c("CSE  2100").course_id, "CSE 2100");
        assert_eq!(c("MATH-2410Q").course_id, "MATH 2410Q");
        assert_eq!(c("cse2100").course_id, "CSE2100"); // Python quirk: upper() happens last
    }

    #[test]
    fn infer_level() {
        for (id, lvl) in [
            ("CSE 1010", "Undergraduate"),
            ("CSE 2100", "Undergraduate"),
            ("CSE 4999", "Undergraduate"),
            ("CSE 5100", "Graduate"),
            ("CSE 6000", "Graduate"),
            ("ABC", "Unknown"),
            ("", "Unknown"),
            ("MATH 101", "Undergraduate"),
            ("CSE 9999", "Graduate"),
        ] {
            assert_eq!(Course::infer_level(id), lvl, "{id}");
        }
    }

    #[test]
    fn validation() {
        let (ok, errs) = c("CSE 2100").validate();
        assert!(ok && errs.is_empty());
        let mut bad = c("CSE 2100");
        bad.university = String::new();
        bad.title = String::new();
        let (ok, errs) = bad.validate();
        assert!(!ok && errs.iter().any(|e| e.to_lowercase().contains("university")));
        let (ok, errs) = c("Invalid-123").validate();
        assert!(!ok && errs.iter().any(|e| e.contains("course_id")));
        let mut dept = c("CSE 1010");
        dept.department = String::new();
        assert!(dept.validate().1.iter().any(|e| e.contains("department")));
    }

    #[test]
    fn to_dict_and_last_updated() {
        let mut course = c("CSE 2100");
        course.prerequisites = Some(json!({"and": ["CSE 1010"]}));
        course.prerequisites_text = Some("CSE 1010".into());
        course.prerequisites_parsed = true;
        let d = course.to_dict();
        assert_eq!(d["prerequisites"], json!({"and": ["CSE 1010"]}));
        assert!(d.get("catalog_url").is_none());
        assert!(d["last_updated"].as_str().unwrap().contains('T'));
    }

    #[test]
    fn metadata() {
        let m = CatalogMetadata {
            university: "UConn".into(),
            scrape_date: "x".into(),
            total_courses: 1000,
            successful_parses: 900,
            failed_parses: 100,
            catalog_url: "u".into(),
            scraper_version: "0.1.0".into(),
        };
        assert_eq!(m.success_rate(), 90.0);
        let z = CatalogMetadata {
            successful_parses: 0,
            failed_parses: 0,
            ..m
        };
        assert_eq!(z.success_rate(), 0.0);
    }

    #[test]
    fn credits_str() {
        assert_eq!(credits_to_py_str(&json!(3)), "3");
        assert_eq!(credits_to_py_str(&json!(3.5)), "3.5");
        assert_eq!(credits_to_py_str(&json!(3.0)), "3.0");
        assert_eq!(credits_to_py_str(&json!("3-4")), "3-4");
    }

    #[test]
    fn deserialize_rejects_unknown_and_missing() {
        assert!(Course::from_value(json!({"university":"U"})).is_err());
        assert!(Course::from_value(json!({"university":"U","course_id":"CS 101","title":"t","description":"d","credits":3,"level":"Undergraduate","department":"CS","bogus":1})).is_err());
    }
}
