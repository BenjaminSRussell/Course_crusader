//! Golden dataset validation (port of `validation.py`) and performance
//! monitoring (port of `performance.py`).

use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ValidationMetrics {
    pub total: i64,
    pub correct: i64,
    pub incorrect: i64,
    pub missing: i64,
}

impl ValidationMetrics {
    pub fn accuracy(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.correct as f64 / self.total as f64 * 100.0
        }
    }
    pub fn completeness(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.total - self.missing) as f64 / self.total as f64 * 100.0
        }
    }
    pub fn to_dict(&self) -> Value {
        json!({
            "total": self.total, "correct": self.correct, "incorrect": self.incorrect, "missing": self.missing,
            "accuracy": round2(self.accuracy()), "completeness": round2(self.completeness()),
        })
    }
}

#[derive(Debug, Clone)]
pub struct ValidationReport {
    pub university: String,
    pub total_courses: usize,
    pub field_metrics: Vec<(String, ValidationMetrics)>,
    pub errors: Vec<Value>,
}

impl ValidationReport {
    pub fn new(university: &str, total_courses: usize) -> Self {
        ValidationReport {
            university: university.into(),
            total_courses,
            field_metrics: vec![],
            errors: vec![],
        }
    }
    pub fn add_field_metric(&mut self, field: &str, m: ValidationMetrics) {
        match self.field_metrics.iter_mut().find(|(k, _)| k == field) {
            Some(slot) => slot.1 = m,
            None => self.field_metrics.push((field.into(), m)),
        }
    }
    pub fn add_error(
        &mut self,
        course_id: &str,
        field: &str,
        expected: Value,
        actual: Value,
        error_type: &str,
    ) {
        self.errors.push(json!({
            "course_id": course_id, "field": field, "expected": expected, "actual": actual, "error_type": error_type,
        }));
    }
    pub fn overall_accuracy(&self) -> f64 {
        let checks: i64 = self.field_metrics.iter().map(|(_, m)| m.total).sum();
        if checks == 0 {
            return 0.0;
        }
        self.field_metrics
            .iter()
            .map(|(_, m)| m.correct)
            .sum::<i64>() as f64
            / checks as f64
            * 100.0
    }
    pub fn to_dict(&self) -> Value {
        let mut fm = Map::new();
        for (k, m) in &self.field_metrics {
            fm.insert(k.clone(), m.to_dict());
        }
        json!({
            "university": self.university, "total_courses": self.total_courses,
            "overall_accuracy": round2(self.overall_accuracy()), "field_metrics": fm,
            "error_count": self.errors.len(), "errors": self.errors.iter().take(10).collect::<Vec<_>>(),
        })
    }
}

fn load_courses(path: &str) -> Result<Vec<Value>> {
    let text = std::fs::read_to_string(path)?;
    if Path::new(path).extension().is_some_and(|e| e == "jsonl") {
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| Ok(serde_json::from_str(l)?))
            .collect()
    } else {
        match serde_json::from_str::<Value>(&text)? {
            Value::Array(a) => Ok(a),
            other => Ok(vec![other]),
        }
    }
}

fn key_of(c: &Value) -> Result<String> {
    let g = |k: &str| {
        c.get(k)
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .unwrap_or_else(|| v.to_string())
            })
            .ok_or_else(|| anyhow!("KeyError: '{k}'"))
    };
    Ok(format!("{}:{}", g("university")?, g("course_id")?))
}

/// Python `==` for JSON scalars (1 == 1.0).
fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

pub struct GoldenDatasetValidator {
    pub golden_data: BTreeMap<String, Value>,
}

impl GoldenDatasetValidator {
    pub const VALIDATED_FIELDS: [&'static str; 7] = [
        "course_id",
        "title",
        "credits",
        "department",
        "level",
        "description",
        "prerequisites_text",
    ];

    pub fn new(path: &str) -> Result<Self> {
        if !Path::new(path).exists() {
            bail!("Golden dataset not found: {path}");
        }
        let mut golden_data = BTreeMap::new();
        for c in load_courses(path)? {
            golden_data.insert(key_of(&c)?, c);
        }
        Ok(GoldenDatasetValidator { golden_data })
    }

    /// Field name -> correct?, for fields present in the golden record.
    pub fn validate_course(&self, course: &Value, golden: &Value) -> Vec<(&'static str, bool)> {
        let mut out = Vec::new();
        for f in Self::VALIDATED_FIELDS {
            let expected = golden.get(f).unwrap_or(&Value::Null);
            let actual = course.get(f).unwrap_or(&Value::Null);
            if expected.is_null() {
                continue;
            }
            let ok = if actual.is_null() {
                false
            } else if let (Some(e), Some(a)) = (expected.as_str(), actual.as_str()) {
                e.trim().to_lowercase() == a.trim().to_lowercase()
            } else {
                py_eq(expected, actual)
            };
            out.push((f, ok));
        }
        out
    }

    pub fn validate_dataset(
        &self,
        scraped_path: &str,
        university: Option<&str>,
    ) -> Result<ValidationReport> {
        let mut courses = load_courses(scraped_path)?;
        if let Some(u) = university {
            courses.retain(|c| c.get("university").and_then(Value::as_str) == Some(u));
        }
        let mut report = ValidationReport::new(university.unwrap_or("All"), courses.len());
        let mut metrics: Vec<(&str, ValidationMetrics)> = Self::VALIDATED_FIELDS
            .iter()
            .map(|f| (*f, ValidationMetrics::default()))
            .collect();
        for course in &courses {
            let Some(golden) = self.golden_data.get(&key_of(course)?) else {
                continue;
            };
            for (field, ok) in self.validate_course(course, golden) {
                let m = &mut metrics.iter_mut().find(|(k, _)| *k == field).unwrap().1;
                m.total += 1;
                let actual = course.get(field).unwrap_or(&Value::Null);
                if actual.is_null() {
                    m.missing += 1;
                } else if ok {
                    m.correct += 1;
                } else {
                    m.incorrect += 1;
                    report.add_error(
                        course
                            .get("course_id")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        field,
                        golden.get(field).cloned().unwrap_or(Value::Null),
                        actual.clone(),
                        "mismatch",
                    );
                }
            }
        }
        for (f, m) in metrics {
            if m.total > 0 {
                report.add_field_metric(f, m);
            }
        }
        Ok(report)
    }

    pub fn generate_report(
        &self,
        scraped_path: &str,
        output: Option<&str>,
    ) -> Result<ValidationReport> {
        let r = self.validate_dataset(scraped_path, None)?;
        if let Some(o) = output {
            std::fs::write(o, crate::pyjson::dumps(&r.to_dict(), true, Some(2)))?;
        }
        Ok(r)
    }

    pub fn format_report(report: &ValidationReport) -> String {
        let mut s = String::new();
        s += &format!(
            "\n{}\nValidation Report: {}\n{}\n\n",
            "=".repeat(60),
            report.university,
            "=".repeat(60)
        );
        s += &format!(
            "Total Courses: {}\nOverall Accuracy: {:.2}%\n\n",
            report.total_courses,
            report.overall_accuracy()
        );
        s += "Field-by-Field Accuracy:\n";
        s += &format!(
            "{:<20} {:<12} {:<15} {}\n{}\n",
            "Field",
            "Accuracy",
            "Completeness",
            "Errors",
            "-".repeat(60)
        );
        for (f, m) in &report.field_metrics {
            s += &format!(
                "{:<20} {:>6.2}%     {:>6.2}%        {}\n",
                f,
                m.accuracy(),
                m.completeness(),
                m.incorrect
            );
        }
        if !report.errors.is_empty() {
            s += &format!(
                "\n\nTop Errors (showing {}):\n",
                report.errors.len().min(10)
            );
            for (i, e) in report.errors.iter().take(10).enumerate() {
                s += &format!(
                    "\n{}. {} - {}\n   Expected: {}\n   Actual:   {}\n",
                    i + 1,
                    e["course_id"].as_str().unwrap_or(""),
                    e["field"].as_str().unwrap_or(""),
                    crate::pyjson::py_repr(&e["expected"]).trim_matches('\''),
                    crate::pyjson::py_repr(&e["actual"]).trim_matches('\''),
                );
            }
        }
        s += &format!("\n{}\n\n", "=".repeat(60));
        s
    }
}

/// Write a random sample of scraped courses for manual verification.
pub fn create_golden_sample(
    input: &str,
    output: &str,
    sample_size: usize,
    university: Option<&str>,
) -> Result<usize> {
    let mut courses = load_courses(input)?;
    if let Some(u) = university {
        courses.retain(|c| c.get("university").and_then(Value::as_str) == Some(u));
    }
    if courses.len() > sample_size {
        // Fisher-Yates with a time-seeded xorshift (the Python used random.sample: also non-deterministic).
        let mut x = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos() as u64 | 1;
        for i in (1..courses.len()).rev() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            courses.swap(i, (x % (i as u64 + 1)) as usize);
        }
        courses.truncate(sample_size);
    }
    std::fs::write(
        output,
        crate::pyjson::dumps(&Value::Array(courses.clone()), false, Some(2)),
    )?;
    println!("Created golden dataset sample: {} courses", courses.len());
    println!("Saved to: {output}");
    println!("\nManually verify and correct each course, then use this as golden dataset.");
    Ok(courses.len())
}

// ------------------------------------------------------------- performance

#[derive(Debug, Clone)]
pub struct PerformanceMetrics {
    pub university: String,
    start: Instant,
    pub end: Option<Instant>,
    pub courses_scraped: i64,
    pub pages_fetched: i64,
    pub errors: i64,
    pub memory_peak_mb: f64,
}

/// Resident memory in MB (Linux `/proc`; 0.0 where unavailable).
pub fn memory_usage_mb() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| {
                l.split_whitespace()
                    .nth(1)
                    .and_then(|n| n.parse::<f64>().ok())
            })
        })
        .map(|kb| kb / 1024.0)
        .unwrap_or(0.0)
}

impl PerformanceMetrics {
    pub fn duration_seconds(&self) -> f64 {
        self.end
            .unwrap_or_else(Instant::now)
            .duration_since(self.start)
            .as_secs_f64()
    }
    pub fn courses_per_second(&self) -> f64 {
        let d = self.duration_seconds();
        if d == 0.0 {
            0.0
        } else {
            self.courses_scraped as f64 / d
        }
    }
    pub fn to_dict(&self) -> Value {
        json!({
            "university": self.university, "duration_seconds": round2(self.duration_seconds()),
            "courses_scraped": self.courses_scraped, "pages_fetched": self.pages_fetched, "errors": self.errors,
            "memory_peak_mb": round2(self.memory_peak_mb), "courses_per_second": round2(self.courses_per_second()),
        })
    }
}

#[derive(Default)]
pub struct PerformanceMonitor {
    pub metrics: Vec<PerformanceMetrics>,
}

impl PerformanceMonitor {
    pub fn start_monitoring(&mut self, university: &str) {
        self.metrics.retain(|m| m.university != university);
        self.metrics.push(PerformanceMetrics {
            university: university.into(),
            start: Instant::now(),
            end: None,
            courses_scraped: 0,
            pages_fetched: 0,
            errors: 0,
            memory_peak_mb: 0.0,
        });
    }
    pub fn update_metrics(&mut self, university: &str, courses: i64, pages: i64, errors: i64) {
        if let Some(m) = self.metrics.iter_mut().find(|m| m.university == university) {
            m.courses_scraped += courses;
            m.pages_fetched += pages;
            m.errors += errors;
            m.memory_peak_mb = m.memory_peak_mb.max(memory_usage_mb());
        }
    }
    pub fn end_monitoring(&mut self, university: &str) {
        if let Some(m) = self.metrics.iter_mut().find(|m| m.university == university) {
            m.end = Some(Instant::now());
        }
    }
    pub fn get_metrics(&self, university: &str) -> Option<&PerformanceMetrics> {
        self.metrics.iter().find(|m| m.university == university)
    }
    pub fn summary(&self, university: Option<&str>) -> String {
        let selected: Vec<&PerformanceMetrics> = match university.and_then(|u| self.get_metrics(u))
        {
            Some(m) => vec![m],
            None => self.metrics.iter().collect(),
        };
        let mut s = format!(
            "\n{}\nPerformance Summary\n{}\n",
            "=".repeat(70),
            "=".repeat(70)
        );
        for m in selected {
            s += &format!(
                "\n{}:\n  Duration: {:.2}s\n  Courses: {}\n  Pages: {}\n  Rate: {:.2} courses/sec\n  Memory Peak: {:.2} MB\n",
                m.university,
                m.duration_seconds(),
                m.courses_scraped,
                m.pages_fetched,
                m.courses_per_second(),
                m.memory_peak_mb
            );
            if m.errors > 0 {
                s += &format!("  Errors: {}\n", m.errors);
            }
        }
        s + &format!("{}\n\n", "=".repeat(70))
    }
}

/// Time a closure: `(result, seconds)`.
pub fn time_function<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let t = Instant::now();
    let r = f();
    (r, t.elapsed().as_secs_f64())
}

/// Benchmark a function over `iterations` runs (durations in ms, 3 decimals).
pub fn benchmark_parser<T>(mut f: impl FnMut() -> T, iterations: usize) -> Value {
    let d: Vec<f64> = (0..iterations).map(|_| time_function(&mut f).1).collect();
    let avg = d.iter().sum::<f64>() / d.len() as f64;
    let r3 = |x: f64| (x * 1000.0 * 1000.0).round() / 1000.0;
    json!({
        "iterations": iterations,
        "avg_duration_ms": r3(avg),
        "min_duration_ms": r3(d.iter().cloned().fold(f64::INFINITY, f64::min)),
        "max_duration_ms": r3(d.iter().cloned().fold(0.0, f64::max)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_and_report() {
        let m = ValidationMetrics {
            total: 100,
            correct: 95,
            incorrect: 3,
            missing: 2,
        };
        assert_eq!(m.accuracy(), 95.0);
        assert_eq!(m.completeness(), 98.0);
        let mut r = ValidationReport::new("TestU", 50);
        r.add_field_metric(
            "course_id",
            ValidationMetrics {
                total: 50,
                correct: 50,
                incorrect: 0,
                missing: 0,
            },
        );
        r.add_field_metric(
            "title",
            ValidationMetrics {
                total: 50,
                correct: 48,
                incorrect: 2,
                missing: 0,
            },
        );
        assert_eq!(r.overall_accuracy(), 98.0);
        let d = r.to_dict();
        assert_eq!(d["university"], "TestU");
        assert!(d.get("field_metrics").is_some());
    }

    #[test]
    fn golden_validation_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let g = dir.path().join("g.json");
        let s = dir.path().join("s.jsonl");
        std::fs::write(
            &g,
            r#"[{"university":"U","course_id":"CS 101","title":"Intro","credits":3}]"#,
        )
        .unwrap();
        std::fs::write(&s, "{\"university\":\"U\",\"course_id\":\"CS 101\",\"title\":\"intro \",\"credits\":3.0}\n").unwrap();
        let v = GoldenDatasetValidator::new(g.to_str().unwrap()).unwrap();
        let r = v.validate_dataset(s.to_str().unwrap(), None).unwrap();
        assert_eq!(r.overall_accuracy(), 100.0);
        assert!(GoldenDatasetValidator::new("nope.json").is_err());
    }

    #[test]
    fn performance_monitor() {
        let mut p = PerformanceMonitor::default();
        p.start_monitoring("U");
        p.update_metrics("U", 10, 2, 1);
        p.end_monitoring("U");
        let m = p.get_metrics("U").unwrap();
        assert_eq!((m.courses_scraped, m.pages_fetched, m.errors), (10, 2, 1));
        assert!(p.summary(Some("U")).contains("Errors: 1"));
        let b = benchmark_parser(|| 1 + 1, 3);
        assert_eq!(b["iterations"], 3);
    }
}
