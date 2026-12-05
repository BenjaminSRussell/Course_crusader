//! Change detection and refresh scheduling (port of `refresh.py`).

use crate::models::utcnow_iso;
use crate::pyjson::dumps;
use anyhow::Result;
use chrono::{Duration, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogSnapshot {
    pub university: String,
    pub url: String,
    pub content_hash: String,
    pub last_checked: String,
    pub last_updated: String,
    pub course_count: i64,
    #[serde(default)]
    pub notes: String,
}

/// Parse `datetime.isoformat()` output (with or without microseconds).
pub fn parse_iso(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .ok()
}

fn utcnow() -> NaiveDateTime {
    Utc::now().naive_utc()
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct ChangeDetector {
    snapshot_file: PathBuf,
    /// Insertion-ordered like the Python dict.
    pub snapshots: Vec<(String, CatalogSnapshot)>,
}

impl ChangeDetector {
    pub fn new(snapshot_file: impl AsRef<Path>) -> Result<Self> {
        let mut d = ChangeDetector {
            snapshot_file: snapshot_file.as_ref().to_path_buf(),
            snapshots: vec![],
        };
        if d.snapshot_file.exists() {
            let v: serde_json::Map<String, Value> =
                serde_json::from_str(&std::fs::read_to_string(&d.snapshot_file)?)?;
            for (k, v) in v {
                d.snapshots.push((k, serde_json::from_value(v)?));
            }
        }
        Ok(d)
    }

    fn save(&self) -> Result<()> {
        let mut m = serde_json::Map::new();
        for (k, s) in &self.snapshots {
            m.insert(k.clone(), serde_json::to_value(s)?);
        }
        std::fs::write(&self.snapshot_file, dumps(&Value::Object(m), true, Some(2)))?;
        Ok(())
    }

    fn find(&self, university: &str) -> Option<usize> {
        self.snapshots.iter().position(|(k, _)| k == university)
    }

    /// SHA-256 of the page at `url`, or `None` if the fetch fails.
    pub fn compute_content_hash(&self, url: &str) -> Option<String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .ok()?;
        match client
            .get(url)
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.bytes())
        {
            Ok(b) => Some(sha256_hex(&b)),
            Err(e) => {
                println!("Error fetching {url}: {e}");
                None
            }
        }
    }

    pub fn check_for_changes(
        &mut self,
        university: &str,
        url: &str,
        force: bool,
    ) -> Result<(bool, String)> {
        let Some(current) = self.compute_content_hash(url) else {
            return Ok((false, "Failed to fetch catalog".into()));
        };
        self.check_with_hash(university, url, &current, force)
    }

    /// Core of `check_for_changes` with the content hash already computed (testable offline).
    pub fn check_with_hash(
        &mut self,
        university: &str,
        url: &str,
        current: &str,
        force: bool,
    ) -> Result<(bool, String)> {
        let Some(i) = self.find(university) else {
            let now = utcnow_iso();
            self.snapshots.push((
                university.to_string(),
                CatalogSnapshot {
                    university: university.into(),
                    url: url.into(),
                    content_hash: current.into(),
                    last_checked: now.clone(),
                    last_updated: now,
                    course_count: 0,
                    notes: "Initial snapshot".into(),
                },
            ));
            self.save()?;
            return Ok((true, "First snapshot - needs scraping".into()));
        };
        let prev = &mut self.snapshots[i].1;
        let last_checked = parse_iso(&prev.last_checked).unwrap_or_else(utcnow);
        if !force && utcnow() - last_checked < Duration::hours(1) {
            return Ok((false, "Checked recently - skipping".into()));
        }
        prev.last_checked = utcnow_iso();
        if current != prev.content_hash {
            prev.content_hash = current.into();
            prev.last_updated = utcnow_iso();
            prev.notes = "Catalog updated".into();
            self.save()?;
            return Ok((true, "Catalog content changed".into()));
        }
        self.save()?;
        Ok((false, "No changes detected".into()))
    }

    /// Update a *known* snapshot after a scrape (no-op for unknown universities, as in Python).
    pub fn update_snapshot(
        &mut self,
        university: &str,
        course_count: i64,
        notes: &str,
    ) -> Result<()> {
        if let Some(i) = self.find(university) {
            let s = &mut self.snapshots[i].1;
            s.course_count = course_count;
            if !notes.is_empty() {
                s.notes = notes.into();
            }
            self.save()?;
        }
        Ok(())
    }

    pub fn get_snapshot(&self, university: &str) -> Option<&CatalogSnapshot> {
        self.find(university).map(|i| &self.snapshots[i].1)
    }

    pub fn list_all(&self) -> Vec<&CatalogSnapshot> {
        self.snapshots.iter().map(|(_, s)| s).collect()
    }

    pub fn get_stale_catalogs(&self, days: i64) -> Vec<String> {
        let threshold = utcnow() - Duration::days(days);
        self.snapshots
            .iter()
            .filter(|(_, s)| parse_iso(&s.last_updated).is_some_and(|t| t < threshold))
            .map(|(k, _)| k.clone())
            .collect()
    }
}

pub struct RefreshScheduler {
    pub detector: ChangeDetector,
    pub check_interval: Duration,
}

impl RefreshScheduler {
    pub fn new(detector: ChangeDetector, check_interval_hours: i64) -> Self {
        RefreshScheduler {
            detector,
            check_interval: Duration::hours(check_interval_hours),
        }
    }

    pub fn should_refresh(&mut self, university: &str, url: &str) -> Result<(bool, String)> {
        let Some(snapshot) = self.detector.get_snapshot(university) else {
            return Ok((true, "Never scraped before".into()));
        };
        let age = utcnow() - parse_iso(&snapshot.last_updated).unwrap_or_else(utcnow);
        if age > Duration::days(30) {
            return Ok((
                true,
                format!("Stale data (last updated {} days ago)", age.num_days()),
            ));
        }
        self.detector.check_for_changes(university, url, false)
    }

    pub fn get_refresh_priority(&self) -> Vec<(String, i64)> {
        let mut p: Vec<(String, i64)> = self
            .detector
            .list_all()
            .into_iter()
            .map(|s| {
                (
                    s.university.clone(),
                    (utcnow() - parse_iso(&s.last_updated).unwrap_or_else(utcnow)).num_days(),
                )
            })
            .collect();
        p.sort_by_key(|a| std::cmp::Reverse(a.1));
        p
    }

    pub fn generate_refresh_plan(&self, max_universities: usize) -> Vec<Value> {
        self.get_refresh_priority()
            .into_iter()
            .take(max_universities)
            .filter_map(|(u, pri)| {
                self.detector.get_snapshot(&u).map(|s| {
                    serde_json::json!({
                        "university": u, "url": s.url, "priority": pri,
                        "last_updated": s.last_updated, "course_count": s.course_count,
                    })
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_snapshot_and_persistence() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("snap.json");
        let mut det = ChangeDetector::new(&f).unwrap();
        assert!(det.get_snapshot("TestU").is_none());
        let (changed, why) = det
            .check_with_hash("TestU", "http://x", "abc", false)
            .unwrap();
        assert!(changed && why.contains("First snapshot"));
        let det2 = ChangeDetector::new(&f).unwrap();
        assert_eq!(det2.get_snapshot("TestU").unwrap().content_hash, "abc");
        let (c2, w2) = det
            .check_with_hash("TestU", "http://x", "abc", false)
            .unwrap();
        assert!(!c2 && w2.contains("recently"));
        let (c3, w3) = det
            .check_with_hash("TestU", "http://x", "def", true)
            .unwrap();
        assert!(c3 && w3.contains("changed"));
        let (c4, w4) = det
            .check_with_hash("TestU", "http://x", "def", true)
            .unwrap();
        assert!(!c4 && w4.contains("No changes"));
    }

    /// The Python original's `update_snapshot` is a no-op for an unknown university, so its own test
    /// `test_snapshot_persistence` (which expects persistence) fails there; behaviour is kept.
    #[test]
    fn update_snapshot_unknown_is_noop() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("snap.json");
        let mut det = ChangeDetector::new(&f).unwrap();
        det.update_snapshot("TestU", 100, "Test").unwrap();
        assert!(
            ChangeDetector::new(&f)
                .unwrap()
                .get_snapshot("TestU")
                .is_none()
        );
    }

    #[test]
    fn update_snapshot_known_persists_and_plan() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("snap.json");
        let mut det = ChangeDetector::new(&f).unwrap();
        det.check_with_hash("TestU", "http://x", "abc", false)
            .unwrap();
        det.update_snapshot("TestU", 100, "Test").unwrap();
        let s = ChangeDetector::new(&f).unwrap();
        assert_eq!(s.get_snapshot("TestU").unwrap().course_count, 100);
        let sched = RefreshScheduler::new(s, 24);
        let plan = sched.generate_refresh_plan(5);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0]["course_count"], 100);
    }
}
