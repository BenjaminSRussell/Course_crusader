//! SQLite catalog database (port of `database.py`), including FTS5 search,
//! prerequisite-edge graph, JSON/Parquet export.

use crate::models::{Course, credits_to_py_str, utcnow_iso, utcnow_iso_z};
use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params, types::ValueRef};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const VALID_OFFERINGS: [&str; 5] = ["Fall", "Spring", "Summer", "Winter", "Year-round"];

/// A DB row as an ordered JSON object (column order of `SELECT *`).
pub type Row = Map<String, Value>;

pub struct CourseDatabase {
    pub conn: Connection,
}

fn row_to_map(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let mut m = Map::new();
    for (i, name) in row.as_ref().column_names().enumerate() {
        let v = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(f) => json!(f),
            ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
            ValueRef::Blob(b) => json!(String::from_utf8_lossy(b)),
        };
        m.insert((*name).to_string(), v);
    }
    Ok(m)
}

pub fn jstr(row: &Row, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub struct InsertResult {
    pub row_id: i64,
    pub added: i64,
    pub updated: i64,
}

pub struct SearchResult {
    pub rows: Vec<Row>,
    pub total: i64,
    pub truncated: bool,
    pub engine: &'static str,
}

impl SearchResult {
    pub fn to_value(&self) -> Value {
        json!({
            "rows": self.rows.iter().cloned().map(Value::Object).collect::<Vec<_>>(),
            "total": self.total,
            "truncated": self.truncated,
            "engine": self.engine,
        })
    }
}

pub struct ListResult {
    pub rows: Vec<Row>,
    pub skipped_invalid: usize,
}

impl CourseDatabase {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        let db = CourseDatabase { conn };
        db.create_tables()?;
        Ok(db)
    }

    fn create_tables(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS institutions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                slug TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL,
                country TEXT DEFAULT 'US',
                created_at TEXT
            );
            CREATE TABLE IF NOT EXISTS source_urls (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                university TEXT NOT NULL,
                course_id TEXT,
                url TEXT NOT NULL,
                kind TEXT DEFAULT 'catalog',
                last_seen TEXT,
                UNIQUE(university, url)
            );
            CREATE TABLE IF NOT EXISTS courses (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                university TEXT NOT NULL,
                course_id TEXT NOT NULL,
                title TEXT NOT NULL,
                description TEXT,
                credits TEXT,
                level TEXT,
                department TEXT,
                prerequisites_text TEXT,
                prerequisites_json TEXT,  -- Stored as JSON string
                prerequisites_parsed BOOLEAN,
                corequisites_json TEXT,  -- Stored as JSON string
                restrictions TEXT,
                offerings_json TEXT,  -- Stored as JSON string
                catalog_url TEXT,
                last_updated TEXT,
                notes TEXT,
                UNIQUE(university, course_id)
            );
            CREATE INDEX IF NOT EXISTS idx_university ON courses(university);
            CREATE INDEX IF NOT EXISTS idx_course_id ON courses(course_id);
            CREATE INDEX IF NOT EXISTS idx_department ON courses(department);
            CREATE INDEX IF NOT EXISTS idx_level ON courses(level);
            CREATE TABLE IF NOT EXISTS catalog_snapshots (
                university TEXT NOT NULL,
                url TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                etag TEXT,
                fetched_at TEXT NOT NULL,
                course_count INTEGER DEFAULT 0,
                PRIMARY KEY (university, url)
            );
            CREATE TABLE IF NOT EXISTS scrape_metadata (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                university TEXT NOT NULL,
                scrape_date TEXT NOT NULL,
                courses_added INTEGER,
                courses_updated INTEGER,
                courses_removed INTEGER,
                scraper_version TEXT,
                notes TEXT
            );
            CREATE TABLE IF NOT EXISTS course_edges (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                university TEXT NOT NULL,
                from_course_id TEXT NOT NULL,
                to_course_id TEXT NOT NULL,
                edge_type TEXT NOT NULL DEFAULT 'prerequisite',
                UNIQUE(university, from_course_id, to_course_id, edge_type)
            );
            CREATE VIRTUAL TABLE IF NOT EXISTS courses_fts USING fts5(
                university, course_id, title, description, department
            );
            ",
        )?;
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM courses_fts", [], |r| r.get(0))?;
        if n == 0 {
            self.conn.execute(
                "INSERT INTO courses_fts(rowid, university, course_id, title, description, department)
                 SELECT id, university, course_id, title, description, department FROM courses",
                [],
            )?;
        }
        Ok(())
    }

    pub fn upsert_institution(&self, slug: &str, name: &str, country: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO institutions (slug, name, country, created_at) VALUES (?, ?, ?, ?)
             ON CONFLICT(slug) DO UPDATE SET name=excluded.name",
            params![slug, name, country, utcnow_iso_z()],
        )?;
        Ok(self
            .conn
            .query_row("SELECT id FROM institutions WHERE slug = ?", [slug], |r| {
                r.get(0)
            })?)
    }

    pub fn record_source_url(
        &self,
        university: &str,
        url: &str,
        course_id: Option<&str>,
        kind: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO source_urls (university, course_id, url, kind, last_seen) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(university, url) DO UPDATE SET
               course_id=excluded.course_id, kind=excluded.kind, last_seen=excluded.last_seen",
            params![university, course_id, url, kind, utcnow_iso_z()],
        )?;
        Ok(())
    }

    pub fn get_catalog_snapshot(&self, university: &str, url: &str) -> Result<Option<Row>> {
        Ok(self
            .conn
            .query_row(
                "SELECT * FROM catalog_snapshots WHERE university = ? AND url = ?",
                params![university, url],
                row_to_map,
            )
            .optional()?)
    }

    pub fn upsert_catalog_snapshot(
        &self,
        university: &str,
        url: &str,
        content_hash: &str,
        etag: Option<&str>,
        course_count: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO catalog_snapshots (university, url, content_hash, etag, fetched_at, course_count)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(university, url) DO UPDATE SET
               content_hash=excluded.content_hash, etag=excluded.etag,
               fetched_at=excluded.fetched_at, course_count=excluded.course_count",
            params![university, url, content_hash, etag, utcnow_iso_z(), course_count],
        )?;
        Ok(())
    }

    /// Upsert course dicts unless the snapshot hash is unchanged (#6).
    pub fn refresh_courses_from_dicts(
        &self,
        university: &str,
        courses: &[Value],
        content_hash: &str,
        url: &str,
    ) -> Result<Value> {
        let url = if url.is_empty() {
            format!("snapshot://{university}")
        } else {
            url.to_string()
        };
        if let Some(prev) = self.get_catalog_snapshot(university, &url)? {
            if prev.get("content_hash").and_then(Value::as_str) == Some(content_hash) {
                let total = prev
                    .get("course_count")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                return Ok(
                    json!({"skipped": true, "reason": "unchanged", "added": 0, "updated": 0, "total": total}),
                );
            }
        }
        let (mut added, mut updated) = (0, 0);
        for raw in courses {
            let mut data = raw.clone();
            if let Some(o) = data.as_object_mut() {
                o.entry("university").or_insert_with(|| json!(university));
            }
            let course = Course::from_value(data).map_err(|e| anyhow!("{e}"))?;
            let r = self.insert_course(&course)?;
            added += r.added;
            updated += r.updated;
        }
        self.upsert_catalog_snapshot(university, &url, content_hash, None, courses.len() as i64)?;
        Ok(json!({"skipped": false, "added": added, "updated": updated, "total": courses.len()}))
    }

    pub fn insert_course(&self, c: &Course) -> Result<InsertResult> {
        let dumps = |v: &Value| crate::pyjson::dumps(v, true, None);
        let pre_json = c.prerequisites.as_ref().filter(|v| py_truthy(v)).map(dumps);
        let co_json = c
            .corequisites
            .as_ref()
            .filter(|v| !v.is_empty())
            .map(|v| dumps(&json!(v)));
        let off_json = c
            .offerings
            .as_ref()
            .filter(|v| !v.is_empty())
            .map(|v| dumps(&json!(v)));
        let existing = self.get_course(&c.university, &c.course_id)?;
        self.conn.execute(
            "INSERT INTO courses (
                university, course_id, title, description, credits, level,
                department, prerequisites_text, prerequisites_json,
                prerequisites_parsed, corequisites_json, restrictions,
                offerings_json, catalog_url, last_updated, notes
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(university, course_id) DO UPDATE SET
                title=excluded.title, description=excluded.description, credits=excluded.credits,
                level=excluded.level, department=excluded.department,
                prerequisites_text=excluded.prerequisites_text,
                prerequisites_json=excluded.prerequisites_json,
                prerequisites_parsed=excluded.prerequisites_parsed,
                corequisites_json=excluded.corequisites_json, restrictions=excluded.restrictions,
                offerings_json=excluded.offerings_json, catalog_url=excluded.catalog_url,
                last_updated=excluded.last_updated, notes=excluded.notes",
            params![
                c.university,
                c.course_id,
                c.title,
                c.description,
                credits_to_py_str(&c.credits),
                c.level,
                c.department,
                c.prerequisites_text,
                pre_json,
                c.prerequisites_parsed,
                co_json,
                c.restrictions,
                off_json,
                c.catalog_url,
                c.last_updated,
                c.notes
            ],
        )?;
        let row = self.get_course(&c.university, &c.course_id)?;
        let row_id = row
            .as_ref()
            .and_then(|r| r.get("id"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if row_id != 0 {
            self.conn
                .execute("DELETE FROM courses_fts WHERE rowid = ?", [row_id])?;
            self.conn.execute(
                "INSERT INTO courses_fts(rowid, university, course_id, title, description, department)
                 VALUES (?, ?, ?, ?, ?, ?)",
                params![row_id, c.university, c.course_id, c.title, c.description, c.department],
            )?;
        }
        Ok(if existing.is_some() {
            InsertResult {
                row_id,
                added: 0,
                updated: 1,
            }
        } else {
            InsertResult {
                row_id,
                added: 1,
                updated: 0,
            }
        })
    }

    /// Insert many courses in one transaction; returns `(added, updated)`.
    pub fn insert_courses_bulk(&self, courses: &[Course]) -> Result<(i64, i64)> {
        let tx = self.conn.unchecked_transaction()?;
        let (mut a, mut u) = (0, 0);
        for c in courses {
            let r = self.insert_course(c)?;
            a += r.added;
            u += r.updated;
        }
        tx.commit()?;
        Ok((a, u))
    }

    pub fn get_course(&self, university: &str, course_id: &str) -> Result<Option<Row>> {
        Ok(self
            .conn
            .query_row(
                "SELECT * FROM courses WHERE university = ? AND course_id = ?",
                params![university, course_id],
                row_to_map,
            )
            .optional()?)
    }

    fn query_rows(&self, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Row>> {
        let mut st = self.conn.prepare(sql)?;
        let rows = st
            .query_map(p, row_to_map)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_courses_by_university(&self, university: &str) -> Result<Vec<Row>> {
        self.query_rows(
            "SELECT * FROM courses WHERE university = ? ORDER BY course_id",
            [university],
        )
    }

    pub fn get_courses_by_department(
        &self,
        university: &str,
        department: &str,
    ) -> Result<Vec<Row>> {
        self.query_rows(
            "SELECT * FROM courses WHERE university = ? AND department = ? ORDER BY course_id",
            params![university, department],
        )
    }

    pub fn all_courses(&self) -> Result<Vec<Row>> {
        self.query_rows("SELECT * FROM courses ORDER BY university, course_id", [])
    }

    /// Ranked search via FTS5 (falls back to LIKE if the FTS query fails).
    pub fn search_courses(
        &self,
        query: &str,
        university: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<SearchResult> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(SearchResult {
                rows: vec![],
                total: 0,
                truncated: false,
                engine: "fts5",
            });
        }
        let limit = limit.clamp(1, 200);
        let offset = offset.max(0);
        let cleaned = q.replace('"', " ");
        let toks: Vec<&str> = cleaned.split_whitespace().collect();
        let fts_q = if toks.is_empty() {
            q.to_string()
        } else {
            toks.iter()
                .map(|t| format!("\"{t}\""))
                .collect::<Vec<_>>()
                .join(" ")
        };

        let fts = || -> Result<SearchResult> {
            let (total, rows) = if let Some(u) = university {
                let total: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM courses_fts WHERE courses_fts MATCH ? AND university = ?",
                    params![fts_q, u],
                    |r| r.get(0),
                )?;
                let rows = self.query_rows(
                    "SELECT c.* FROM courses c JOIN courses_fts f ON c.id = f.rowid
                     WHERE courses_fts MATCH ? AND c.university = ? ORDER BY bm25(courses_fts) LIMIT ? OFFSET ?",
                    params![fts_q, u, limit, offset],
                )?;
                (total, rows)
            } else {
                let total: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM courses_fts WHERE courses_fts MATCH ?",
                    [&fts_q],
                    |r| r.get(0),
                )?;
                let rows = self.query_rows(
                    "SELECT c.* FROM courses c JOIN courses_fts f ON c.id = f.rowid
                     WHERE courses_fts MATCH ? ORDER BY bm25(courses_fts) LIMIT ? OFFSET ?",
                    params![fts_q, limit, offset],
                )?;
                (total, rows)
            };
            let truncated = total > offset + rows.len() as i64;
            Ok(SearchResult {
                rows,
                total,
                truncated,
                engine: "fts5",
            })
        };
        match fts() {
            Ok(r) => Ok(r),
            Err(_) => {
                let like = format!("%{q}%");
                let (total, rows) = if let Some(u) = university {
                    let total: i64 = self.conn.query_row(
                        "SELECT COUNT(*) FROM courses WHERE university = ? AND (title LIKE ? OR description LIKE ? OR department LIKE ?)",
                        params![u, like, like, like],
                        |r| r.get(0),
                    )?;
                    let rows = self.query_rows(
                        "SELECT * FROM courses WHERE university = ? AND (title LIKE ? OR description LIKE ? OR department LIKE ?)
                         ORDER BY course_id LIMIT ? OFFSET ?",
                        params![u, like, like, like, limit, offset],
                    )?;
                    (total, rows)
                } else {
                    let total: i64 = self.conn.query_row(
                        "SELECT COUNT(*) FROM courses WHERE title LIKE ? OR description LIKE ? OR department LIKE ?",
                        params![like, like, like],
                        |r| r.get(0),
                    )?;
                    let rows = self.query_rows(
                        "SELECT * FROM courses WHERE title LIKE ? OR description LIKE ? OR department LIKE ?
                         ORDER BY university, course_id LIMIT ? OFFSET ?",
                        params![like, like, like, limit, offset],
                    )?;
                    (total, rows)
                };
                let truncated = total > offset + rows.len() as i64;
                Ok(SearchResult {
                    rows,
                    total,
                    truncated,
                    engine: "like",
                })
            }
        }
    }

    fn json_list_filter(&self, rows: Vec<Row>, col: &str, needle: &str) -> ListResult {
        let mut out = Vec::new();
        let mut skipped = 0;
        for row in rows {
            let raw = jstr(&row, col);
            match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Array(items)) => {
                    let set: HashSet<String> = items
                        .iter()
                        .filter(|i| !i.is_null())
                        .map(|i| match i {
                            Value::String(s) => s.trim().to_string(),
                            other => crate::pyjson::py_repr(other).trim().to_string(),
                        })
                        .collect();
                    if set.contains(needle) {
                        out.push(row);
                    }
                }
                _ => skipped += 1,
            }
        }
        ListResult {
            rows: out,
            skipped_invalid: skipped,
        }
    }

    /// Courses whose `corequisites_json` array contains `course_id` exactly.
    pub fn courses_with_corequisite(
        &self,
        course_id: &str,
        university: Option<&str>,
    ) -> Result<ListResult> {
        let needle = course_id.trim();
        if needle.is_empty() {
            return Ok(ListResult {
                rows: vec![],
                skipped_invalid: 0,
            });
        }
        let rows = match university {
            Some(u) => self.query_rows(
                "SELECT * FROM courses WHERE university = ? AND corequisites_json IS NOT NULL
                 AND TRIM(corequisites_json) != '' ORDER BY course_id",
                [u],
            )?,
            None => self.query_rows(
                "SELECT * FROM courses WHERE corequisites_json IS NOT NULL
                 AND TRIM(corequisites_json) != '' ORDER BY university, course_id",
                [],
            )?,
        };
        Ok(self.json_list_filter(rows, "corequisites_json", needle))
    }

    /// Courses whose `offerings_json` contains the exact term. Errors on an invalid term.
    pub fn courses_offered_in(&self, term: &str) -> Result<ListResult> {
        let t = term.trim();
        if !VALID_OFFERINGS.contains(&t) {
            bail!(
                "Invalid term {}; expected one of {}",
                py_repr_str(term),
                py_list_repr(&VALID_OFFERINGS)
            );
        }
        let rows = self.query_rows(
            "SELECT * FROM courses WHERE offerings_json IS NOT NULL AND TRIM(offerings_json) != ''
             ORDER BY university, course_id",
            [],
        )?;
        Ok(self.json_list_filter(rows, "offerings_json", t))
    }

    pub fn get_statistics(&self) -> Result<Value> {
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM courses", [], |r| r.get(0))?;
        let mut by_uni = Map::new();
        let mut st = self.conn.prepare(
            "SELECT university, COUNT(*) as count FROM courses GROUP BY university ORDER BY count DESC",
        )?;
        for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (k, v) = r?;
            by_uni.insert(k, json!(v));
        }
        let mut by_level = Map::new();
        let mut st = self
            .conn
            .prepare("SELECT level, COUNT(*) as count FROM courses GROUP BY level")?;
        for r in st.query_map([], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (k, v) = r?;
            by_level.insert(k.unwrap_or_else(|| "None".into()), json!(v));
        }
        let (parsed, with_text): (i64, i64) = self.conn.query_row(
            "SELECT COUNT(CASE WHEN prerequisites_parsed = 1 THEN 1 END),
                    COUNT(CASE WHEN prerequisites_text IS NOT NULL THEN 1 END) FROM courses",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // Python returns the int 0 (not 0.0) when there is no prerequisite text at all.
        let rate: Value = if with_text > 0 {
            json!((parsed as f64 / with_text as f64 * 100.0 * 100.0).round() / 100.0)
        } else {
            json!(0)
        };
        Ok(json!({
            "total_courses": total,
            "by_university": by_uni,
            "by_level": by_level,
            "prerequisite_parse_rate": rate,
        }))
    }

    pub fn record_scrape(
        &self,
        university: &str,
        added: i64,
        updated: i64,
        removed: i64,
        version: &str,
        notes: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO scrape_metadata (university, scrape_date, courses_added, courses_updated,
                courses_removed, scraper_version, notes) VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![
                university,
                utcnow_iso(),
                added,
                updated,
                removed,
                version,
                notes
            ],
        )?;
        Ok(())
    }

    /// Derive `course_edges` from `prerequisites_json`; returns `(edges_inserted, cycles)`.
    pub fn rebuild_prerequisite_edges(
        &self,
        university: Option<&str>,
    ) -> Result<(i64, Vec<Vec<String>>)> {
        let rows: Vec<(String, String, Option<String>)> = {
            let mut st;

            match university {
                Some(u) => {
                    self.conn
                        .execute("DELETE FROM course_edges WHERE university = ?", [u])?;
                    st = self.conn.prepare(
                        "SELECT university, course_id, prerequisites_json FROM courses WHERE university = ?",
                    )?;
                    st.query_map([u], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                }
                None => {
                    self.conn.execute("DELETE FROM course_edges", [])?;
                    st = self
                        .conn
                        .prepare("SELECT university, course_id, prerequisites_json FROM courses")?;
                    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                }
            }
        };
        let mut inserted = 0i64;
        for (uni, cid, raw) in rows {
            let Some(raw) = raw.filter(|r| !r.is_empty()) else {
                continue;
            };
            let Ok(tree) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            for prereq in flatten_prereq_codes(&tree) {
                if prereq.is_empty() || prereq == cid {
                    continue;
                }
                inserted += self
                    .conn
                    .execute(
                        "INSERT OR IGNORE INTO course_edges (university, from_course_id, to_course_id, edge_type)
                         VALUES (?, ?, ?, 'prerequisite')",
                        params![uni, prereq, cid],
                    )
                    .unwrap_or(0) as i64;
            }
        }
        let cycles = self.detect_edge_cycles(university)?;
        Ok((inserted, cycles))
    }

    pub fn detect_edge_cycles(&self, university: Option<&str>) -> Result<Vec<Vec<String>>> {
        let pairs: Vec<(String, String)> = match university {
            Some(u) => {
                let mut st = self.conn.prepare(
                    "SELECT from_course_id, to_course_id FROM course_edges WHERE university = ?",
                )?;
                st.query_map([u], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?
            }
            None => {
                let mut st = self
                    .conn
                    .prepare("SELECT from_course_id, to_course_id FROM course_edges")?;
                st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?
            }
        };
        let mut order: Vec<String> = Vec::new();
        let mut graph: HashMap<String, Vec<String>> = HashMap::new();
        for (f, t) in pairs {
            if !graph.contains_key(&f) {
                order.push(f.clone());
            }
            graph.entry(f).or_default().push(t);
        }
        struct Dfs<'a> {
            graph: &'a HashMap<String, Vec<String>>,
            visited: HashSet<String>,
            onstack: HashSet<String>,
            stack: Vec<String>,
            cycles: Vec<Vec<String>>,
        }
        impl Dfs<'_> {
            fn go(&mut self, node: &str) {
                self.visited.insert(node.to_string());
                self.onstack.insert(node.to_string());
                self.stack.push(node.to_string());
                if let Some(next) = self.graph.get(node) {
                    for n in next {
                        if !self.visited.contains(n) {
                            self.go(n);
                        } else if self.onstack.contains(n) {
                            if let Some(i) = self.stack.iter().position(|s| s == n) {
                                let mut c: Vec<String> = self.stack[i..].to_vec();
                                c.push(n.clone());
                                self.cycles.push(c);
                            }
                        }
                    }
                }
                self.stack.pop();
                self.onstack.remove(node);
            }
        }
        let mut d = Dfs {
            graph: &graph,
            visited: HashSet::new(),
            onstack: HashSet::new(),
            stack: vec![],
            cycles: vec![],
        };
        for n in &order {
            if !d.visited.contains(n) {
                d.go(n);
            }
        }
        Ok(d.cycles)
    }

    /// Export prerequisite paths into `course_id` as JSON (indent=2) or Graphviz DOT.
    pub fn export_graph(
        &self,
        course_id: &str,
        university: Option<&str>,
        fmt: &str,
    ) -> Result<String> {
        let rows = match university {
            Some(u) => self.query_rows(
                "SELECT from_course_id, to_course_id, edge_type, university FROM course_edges WHERE university = ?",
                [u],
            )?,
            None => self.query_rows(
                "SELECT from_course_id, to_course_id, edge_type, university FROM course_edges",
                [],
            )?,
        };
        let target = course_id.trim().to_string();
        let mut reverse: HashMap<String, Vec<String>> = HashMap::new();
        for e in &rows {
            reverse
                .entry(jstr(e, "to_course_id"))
                .or_default()
                .push(jstr(e, "from_course_id"));
        }
        let mut keep: HashSet<String> = HashSet::new();
        let mut stack = vec![target.clone()];
        while let Some(n) = stack.pop() {
            if !keep.insert(n.clone()) {
                continue;
            }
            if let Some(ps) = reverse.get(&n) {
                stack.extend(ps.iter().cloned());
            }
        }
        let filtered: Vec<&Row> = rows
            .iter()
            .filter(|e| {
                keep.contains(&jstr(e, "from_course_id")) && keep.contains(&jstr(e, "to_course_id"))
            })
            .collect();
        if fmt == "dot" {
            let mut lines = vec!["digraph prereqs {".to_string()];
            for e in filtered {
                lines.push(format!(
                    "  \"{}\" -> \"{}\" [label=\"{}\"];",
                    jstr(e, "from_course_id"),
                    jstr(e, "to_course_id"),
                    jstr(e, "edge_type")
                ));
            }
            lines.push("}".into());
            return Ok(lines.join("\n"));
        }
        let v = json!({
            "course_id": target,
            "edges": filtered.into_iter().cloned().map(Value::Object).collect::<Vec<_>>()
        });
        Ok(crate::pyjson::dumps(&v, true, Some(2)))
    }

    pub fn export_rows(&self, university: Option<&str>) -> Result<Vec<Row>> {
        match university {
            Some(u) => self.get_courses_by_university(u),
            None => self.all_courses(),
        }
    }

    /// Write the courses table as a JSON array with decoded JSON columns.
    pub fn export_to_json(&self, output_path: &str, university: Option<&str>) -> Result<()> {
        let mut courses = self.export_rows(university)?;
        for c in &mut courses {
            for (src, dst) in [
                ("prerequisites_json", "prerequisites"),
                ("corequisites_json", "corequisites"),
                ("offerings_json", "offerings"),
            ] {
                if let Some(raw) = c.get(src).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let v: Value = serde_json::from_str(raw)?;
                    c.insert(dst.into(), v);
                }
            }
            for k in [
                "prerequisites_json",
                "corequisites_json",
                "offerings_json",
                "id",
            ] {
                c.shift_remove(k);
            }
        }
        let v = Value::Array(courses.into_iter().map(Value::Object).collect());
        std::fs::write(output_path, crate::pyjson::dumps(&v, false, Some(2)))?;
        Ok(())
    }

    /// Export to Parquet; returns the number of rows written.
    pub fn export_to_parquet(
        &self,
        output_path: &str,
        university: Option<&str>,
        partition_by_university: bool,
    ) -> Result<usize> {
        crate::parquet_export::export(self, output_path, university, partition_by_university)
    }
}

fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn py_repr_str(s: &str) -> String {
    crate::pyjson::py_repr(&Value::String(s.to_string()))
}

fn py_list_repr(items: &[&str]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|s| py_repr_str(s))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Walk and/or trees or flat lists into course code strings.
pub fn flatten_prereq_codes(node: &Value) -> Vec<String> {
    let mut out = Vec::new();
    match node {
        Value::String(s) => {
            let t = s.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
        Value::Array(a) => a.iter().for_each(|i| out.extend(flatten_prereq_codes(i))),
        Value::Object(m) => {
            for key in ["and", "or", "courses", "all_of", "any_of"] {
                if let Some(v) = m.get(key) {
                    out.extend(flatten_prereq_codes(v));
                }
            }
            if let Some(Value::String(s)) = m.get("course") {
                out.push(s.trim().to_string());
            }
        }
        _ => {}
    }
    out
}

/// Import a JSONL file into the database; returns the number of courses imported.
pub fn import_jsonl_to_db(jsonl_path: &str, db_path: &str) -> Result<usize> {
    let db = CourseDatabase::open(db_path)?;
    let mut n = 0;
    for line in std::fs::read_to_string(jsonl_path)?.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let course = Course::from_value(serde_json::from_str(line)?)?;
        db.insert_course(&course)?;
        n += 1;
    }
    Ok(n)
}
