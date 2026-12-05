//! University scrapers (port of `coursecrusader/scrapers/**`).
//!
//! The Python package had one Scrapy spider class per university. 31 of them
//! were identical demo stubs and 11 were copies of one `courseblock` template,
//! so those are data-driven here (see `scrapers.json`); the other 8 have their
//! own parsing logic and are ported one-to-one.

use crate::models::{Course, utcnow_iso_z};
use crate::parsers_html::{Sel, follow, regex_findall};
use crate::prerequisites::PrerequisiteParser;
use crate::pyjson::py_repr;
use crate::text_utils::{clean_text, extract_credits};
use regex::{Regex, RegexBuilder};
use scraper::Html;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Debug, Clone, Deserialize)]
pub struct ScraperInfo {
    pub name: String,
    pub university: String,
    pub readiness: String,
    pub start_urls: Vec<String>,
    pub kind: String,
    pub download_delay: Option<f64>,
    pub concurrent_requests: Option<u32>,
    #[serde(default)]
    pub stub_courses: Vec<(String, String, String, i64)>,
}

static REGISTRY: LazyLock<BTreeMap<String, ScraperInfo>> = LazyLock::new(|| {
    let list: Vec<ScraperInfo> =
        serde_json::from_str(include_str!("scrapers.json")).expect("valid scrapers.json");
    list.into_iter().map(|s| (s.name.clone(), s)).collect()
});

/// All registered scrapers keyed by name (sorted).
pub fn registry() -> &'static BTreeMap<String, ScraperInfo> {
    &REGISTRY
}

pub fn get(name: &str) -> Option<&'static ScraperInfo> {
    REGISTRY.get(&name.to_lowercase())
}

pub fn list_scrapers() -> Vec<String> {
    REGISTRY.keys().cloned().collect()
}

/// Sorted `(name, university, readiness)` rows.
pub fn readiness_matrix() -> Vec<(String, String, String)> {
    REGISTRY
        .values()
        .map(|s| (s.name.clone(), s.university.clone(), s.readiness.clone()))
        .collect()
}

/// Markdown for `docs/SCRAPER_STATUS.md`.
pub fn status_markdown() -> String {
    let rows = readiness_matrix();
    let mut lines = vec![
        "# Scraper readiness matrix".to_string(),
        String::new(),
        "Auto-generated from `ScraperRegistry` — run `coursecrusader status --write`".into(),
        "to refresh. Do not hand-edit the table by hand.".into(),
        String::new(),
        "| key | university | status |".into(),
        "|-----|------------|--------|".into(),
    ];
    for (n, u, s) in &rows {
        lines.push(format!("| `{n}` | {u} | **{s}** |"));
    }
    let stub = rows.iter().filter(|r| r.2 == "STUB").count();
    let ready = rows.iter().filter(|r| r.2 == "READY").count();
    lines.push(String::new());
    lines.push(format!(
        "Totals: **{ready} READY**, **{stub} STUB**, {} registered.",
        rows.len()
    ));
    lines.push(String::new());
    lines.join("\n")
}

/// Write the status file (default `docs/SCRAPER_STATUS.md`); returns the path.
pub fn write_status_md(path: Option<&std::path::Path>) -> std::io::Result<std::path::PathBuf> {
    let p = path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| "docs/SCRAPER_STATUS.md".into());
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&p, status_markdown())?;
    Ok(p)
}

// ---------------------------------------------------------------- spider API

#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub dept_name: Option<String>,
    /// Outer HTML of a course block (uconn passes the Selector through `meta`).
    pub block_html: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub url: String,
    pub callback: &'static str,
    pub meta: Meta,
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Out {
    Request(Request),
    Item(Course),
}

#[derive(Debug, Clone)]
pub struct Response {
    pub url: String,
    pub body: String,
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub courses_scraped: u64,
    pub courses_parsed: u64,
    pub parse_failures: u64,
}

pub struct Spider {
    pub info: &'static ScraperInfo,
    pub stats: Stats,
    prereq: PrerequisiteParser,
}

#[derive(Debug, Clone)]
struct PrereqData {
    prerequisites: Option<Value>,
    prerequisites_text: Option<String>,
    prerequisites_parsed: bool,
}

impl PrereqData {
    fn none_parsed() -> Self {
        PrereqData {
            prerequisites: None,
            prerequisites_text: None,
            prerequisites_parsed: true,
        }
    }
}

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

rei!(PREREQ_COLON, r"(?:prerequisite|prereq)[s]?\s*:\s*([^.]+)");
rei!(
    PREREQ_MIT,
    r"(?:prerequisite|prereq)[s]?\s*[:\-]\s*([^.;]+)"
);
re!(
    YALE_TITLE,
    r"\A(?:([A-Z]{2,6})\s+(\d{3,4}[A-Z]?)\.\s+(.+?)(?:\s*\.\s*)?\n?\z)"
);
re!(STANFORD_TITLE, r"\A(?:([A-Z]+)\s+(\d+[A-Z]?):?\s+(.+))");
re!(
    BERKELEY_TITLE,
    r"\A(?:([A-Z]+)\s+(\d+[A-Z]?)\.\s+(.+?)(?:\.\s+(\d+)\s+Units?)?)"
);
re!(HARVARD_TITLE, r"\A(?:([A-Z]+)\s+(\d+))");
re!(SUBJECT_LINK, r"/subjects/[\w-]+/\n?\z");
re!(COURSES_DEPT_LINK, r"/courses/[a-z]+/\n?\z");
re!(MIT_NUM, r"(\d+\.[\dA-Z]+)");
re!(MIT_UNITS, r"(\d+-\d+-\d+)");
re!(MIT_TITLE_TAIL, r"\s*\|.*\n?\z");
re!(MIT_URL, r"/subjects/([\w-]+)/");
re!(WS_PAREN_CODE, r"\s*\([A-Z]+\)\s*");
re!(TRAILING_DOT_URL_DEPT, r"/courses/([a-z]+)/");
re!(YALE_URL_DEPT, r"/courses/([^/]+)/");
re!(UCONN_URL_DEPT, r"/courses/([a-z]+)/");
re!(DEPT_UCONN_PAREN, r"\s*\([A-Z]+\)\s*");

fn rstrip_dots(s: &str) -> &str {
    s.trim_end_matches('.')
}

fn truthy(s: &Option<String>) -> bool {
    s.as_deref().is_some_and(|x| !x.is_empty())
}

fn credits_value(v: Option<Value>) -> Value {
    v.unwrap_or(Value::Null)
}

fn credits_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

impl Spider {
    pub fn new(info: &'static ScraperInfo) -> Self {
        Spider {
            info,
            stats: Stats::default(),
            prereq: PrerequisiteParser::new(),
        }
    }

    pub fn start_requests(&self) -> Vec<Request> {
        self.info
            .start_urls
            .iter()
            .map(|u| Request {
                url: u.clone(),
                callback: "parse",
                meta: Meta::default(),
            })
            .collect()
    }

    // ---- BaseCourseScraper helpers

    #[allow(clippy::too_many_arguments)]
    fn create_course(
        &self,
        course_id: &str,
        title: &str,
        description: &str,
        credits: Value,
        level: &str,
        department: &str,
        catalog_url: &str,
        prereq: Option<PrereqData>,
    ) -> Course {
        let mut c = Course::new(
            self.info.university.clone(),
            course_id,
            title,
            description,
            credits,
            level,
            department,
        );
        c.catalog_url = Some(catalog_url.to_string());
        c.last_updated = Some(utcnow_iso_z());
        if let Some(p) = prereq {
            c.prerequisites = p.prerequisites;
            c.prerequisites_text = p.prerequisites_text;
            c.prerequisites_parsed = p.prerequisites_parsed;
        }
        c
    }

    fn parse_prerequisites(&self, text: &str) -> PrereqData {
        if text.is_empty() {
            return PrereqData::none_parsed();
        }
        let t = clean_text(text);
        let (structured, ok) = self.prereq.parse(&t);
        PrereqData {
            prerequisites: structured,
            prerequisites_text: Some(t),
            prerequisites_parsed: ok,
        }
    }

    fn log_parse_success(&mut self) {
        self.stats.courses_parsed += 1;
    }

    fn log_parse_failure(&mut self, url: &str, reason: &str) {
        self.stats.parse_failures += 1;
        eprintln!("WARNING: Parse failure at {url}: {reason}");
    }

    fn emit(&mut self, course: Option<Course>, url: &str, out: &mut Vec<Out>) {
        match course {
            Some(c) => {
                self.log_parse_success();
                out.push(Out::Item(c));
                self.stats.courses_scraped += 1;
            }
            None => self.log_parse_failure(url, "Course block parsing returned None"),
        }
    }

    fn emit_quiet(&mut self, course: Option<Course>, out: &mut Vec<Out>) {
        if let Some(c) = course {
            self.log_parse_success();
            out.push(Out::Item(c));
            self.stats.courses_scraped += 1;
        }
    }

    /// Run a callback. `Err` mirrors an exception escaping a Scrapy callback.
    pub fn handle(
        &mut self,
        callback: &str,
        resp: &Response,
        meta: &Meta,
    ) -> Result<Vec<Out>, String> {
        let doc = Html::parse_document(&resp.body);
        let root = Sel::root(&doc);
        let mut out = Vec::new();
        match (self.info.kind.as_str(), callback) {
            ("stub", "parse") => self.stub_parse(resp, &mut out),
            ("courseblock", "parse") => self.cb_parse(&root, resp, &mut out),
            ("courseblock", "parse_department") => self.cb_department(&root, resp, &mut out),
            ("uconn", "parse") => self.uconn_parse(&root, resp, &mut out),
            ("uconn", "parse_department") => self.uconn_department(&root, resp, &mut out),
            ("uconn", "parse_course_detail") => self.uconn_detail(&root, resp, meta, &mut out),
            ("mit", "parse") => self.mit_parse(&root, resp, &mut out),
            ("mit", "parse_subject") => self.mit_subject(&root, resp, &mut out)?,
            ("yale", "parse") => self.yale_parse(&root, resp, &mut out),
            ("yale", "parse_department") => self.yale_department(&root, resp, &mut out),
            ("stanford", "parse") => self.stanford_parse(&root, resp, &mut out),
            ("stanford", "parse_department") => self.stanford_department(&root, resp, &mut out),
            ("berkeley", "parse") => self.berkeley_parse(&root, resp, &mut out),
            ("berkeley", "parse_department") => self.berkeley_department(&root, resp, &mut out),
            ("harvard", "parse") => self.harvard_parse(&root, resp, &mut out),
            ("cornell", "parse") => self.cornell_parse(&root, resp, &mut out),
            ("cornell", "parse_department") => self.cornell_department(&root, resp, &mut out),
            ("princeton", "parse") => self.princeton_parse(&root, resp, &mut out),
            (k, c) => return Err(format!("unknown callback {c} for scraper kind {k}")),
        }
        Ok(out)
    }

    fn req(
        &self,
        out: &mut Vec<Out>,
        root: &Sel,
        resp: &Response,
        link: &str,
        cb: &'static str,
        meta: Meta,
    ) {
        if let Some(url) = follow(root, &resp.url, link) {
            out.push(Out::Request(Request {
                url,
                callback: cb,
                meta,
            }));
        }
    }

    // ---- stubs

    fn stub_parse(&mut self, resp: &Response, out: &mut Vec<Out>) {
        for (code, title, desc, credits) in self.info.stub_courses.clone() {
            let dept = code.split_whitespace().next().unwrap_or("").to_string();
            let c = self.create_course(
                &code,
                &title,
                &desc,
                json!(credits),
                Course::infer_level(&code),
                &dept,
                &resp.url,
                None,
            );
            self.log_parse_success();
            out.push(Out::Item(c));
            self.stats.courses_scraped += 1;
        }
    }

    // ---- courseblock template family (11 universities)

    fn cb_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let hrefs = root.css("a").attr_all("href");
        let mut links: Vec<String> = Vec::new();
        for h in &hrefs {
            for m in regex_findall(&TRAILING_DOT_URL_DEPT_FULL, h) {
                if !links.contains(&m) {
                    links.push(m);
                }
            }
        }
        for link in links.iter().take(20) {
            self.req(out, root, resp, link, "parse_department", Meta::default());
        }
    }

    fn cb_department(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let dept = cb_department_name(root, &resp.url);
        for block in root.css("div.courseblock").each() {
            let course = self.cb_block(&block, &dept, &resp.url);
            self.emit_quiet(course, out);
        }
    }

    fn cb_block(&self, block: &Sel, dept: &str, url: &str) -> Option<Course> {
        let code = block.first_text(".detail-code, .courseblocktitle strong");
        let title = block.first_text(".detail-title, .courseblocktitle");
        let credits_elem = block.first_text(".detail-hours_html, .courseblockhours");
        if !truthy(&code) || !truthy(&title) {
            return None;
        }
        let cid_clean = clean_text(&code.unwrap());
        let course_id = rstrip_dots(&cid_clean)
            .split('.')
            .next()
            .unwrap_or("")
            .to_string();
        let t = clean_text(&title.unwrap());
        let course_title = rstrip_dots(&t);
        let credits = match credits_elem.filter(|c| !c.is_empty()) {
            Some(c) => credits_value(extract_credits(&c)),
            None => json!("Unknown"),
        };
        let desc = block.first_text(".courseblockextra, .courseblockdesc");
        let description = desc
            .filter(|d| !d.is_empty())
            .map(|d| clean_text(&d))
            .unwrap_or_default();
        Some(self.create_course(
            &course_id,
            course_title,
            description.trim(),
            credits,
            Course::infer_level(&course_id),
            dept,
            url,
            Some(PrereqData::none_parsed()),
        ))
    }

    // ---- uconn

    fn uconn_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let hrefs = root.css("a").attr_all("href");
        let find = |re: &Regex| -> Vec<String> {
            hrefs.iter().flat_map(|h| regex_findall(re, h)).collect()
        };
        let mut links = find(&UCONN_UG);
        if links.is_empty() {
            links = find(&UCONN_GRAD);
        }
        let mut seen: Vec<String> = Vec::new();
        for l in links {
            if !seen.contains(&l) {
                seen.push(l);
            }
        }
        for link in &seen {
            self.req(out, root, resp, link, "parse_department", Meta::default());
        }
    }

    fn uconn_dept_name(&self, root: &Sel, url: &str) -> String {
        if let Some(title) = root.first_text("h1").filter(|t| !t.is_empty()) {
            return DEPT_UCONN_PAREN.replace_all(&title, "").trim().to_string();
        }
        if let Some(b) = root
            .first_text(".breadcrumb li:last-child")
            .filter(|t| !t.is_empty())
        {
            return b.trim().to_string();
        }
        if let Some(c) = UCONN_URL_DEPT.captures(url) {
            return c[1].to_uppercase();
        }
        "Unknown".into()
    }

    fn uconn_department(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let dept = self.uconn_dept_name(root, &resp.url);
        let mut blocks = root.css("div.courseblock");
        if blocks.is_empty() {
            blocks = root.css("div.course");
        }
        for block in blocks.each() {
            let link = block
                .first_attr("a.bubblelink", "href")
                .filter(|l| !l.is_empty())
                .or_else(|| block.first_attr("a.courseblockcode", "href"));
            match link.filter(|l| !l.is_empty()) {
                Some(l) => {
                    let meta = Meta {
                        dept_name: Some(dept.clone()),
                        block_html: Some(block.outer_html()),
                    };
                    self.req(out, root, resp, &l, "parse_course_detail", meta);
                }
                None => {
                    let course = self.uconn_block(&block, &dept, &resp.url);
                    self.emit_quiet(course, out);
                }
            }
        }
    }

    fn uconn_detail(&mut self, root: &Sel, resp: &Response, meta: &Meta, out: &mut Vec<Out>) {
        let dept = meta.dept_name.clone().unwrap_or_else(|| "Unknown".into());
        let has_block =
            !root.css("div.courseblock").is_empty() || !root.css("div.course").is_empty();
        let course = if has_block {
            self.uconn_block(&root.css("div.courseblock, div.course"), &dept, &resp.url)
        } else if let Some(html) = &meta.block_html {
            let frag = Html::parse_fragment(html);
            let fr = Sel::root(&frag);
            self.uconn_block(&fr, &dept, &resp.url)
        } else {
            eprintln!("WARNING: Could not find course block on {}", resp.url);
            return;
        };
        self.emit_quiet(course, out);
    }

    fn uconn_block(&self, block: &Sel, dept: &str, page_url: &str) -> Option<Course> {
        let code = block.first_text(".detail-code");
        let title = block.first_text(".detail-title");
        let credits_elem = block.first_text(".detail-hours_html");
        if !truthy(&code) || !truthy(&title) {
            eprintln!("WARNING: No course code or title found at {page_url}");
            return None;
        }
        let cc = clean_text(&code.unwrap());
        let course_id = rstrip_dots(&cc).to_string();
        let ct = clean_text(&title.unwrap());
        let course_title = rstrip_dots(&ct).to_string();
        let credits = match credits_elem.filter(|c| !c.is_empty()) {
            Some(c) => credits_value(extract_credits(&c)),
            None => json!("Unknown"),
        };
        let desc = block.first_text(".courseblockextra");
        let description = desc
            .filter(|d| !d.is_empty())
            .map(|d| clean_text(&d))
            .unwrap_or_default();
        let prereq = self.uconn_prereqs(block, &description);
        let credits = if credits_truthy(&credits) {
            credits
        } else {
            json!("Unknown")
        };
        Some(self.create_course(
            &course_id,
            &course_title,
            description.trim(),
            credits,
            Course::infer_level(&course_id),
            dept,
            page_url,
            Some(prereq),
        ))
    }

    fn uconn_prereqs(&self, block: &Sel, description: &str) -> PrereqData {
        let elem = block
            .first_text(".detail-prereqs, .detail-reqs")
            .filter(|t| !t.is_empty());
        let text = match elem {
            Some(e) => Some(clean_text(&e)),
            None => PREREQ_COLON
                .captures(description)
                .map(|c| c[1].trim().to_string()),
        };
        match text.filter(|t| !t.is_empty()) {
            Some(t) => self.parse_prerequisites(&t),
            None => PrereqData::none_parsed(),
        }
    }

    // ---- mit

    fn mit_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let links: Vec<String> = root
            .css("a[href*=\"/subjects/\"]")
            .attr_all("href")
            .into_iter()
            .filter(|l| SUBJECT_LINK.is_match(l))
            .collect();
        for l in &links {
            self.req(out, root, resp, l, "parse_subject", Meta::default());
        }
    }

    fn mit_dept_name(&self, root: &Sel, url: &str) -> String {
        if let Some(t) = root.first_text("h1").filter(|t| !t.is_empty()) {
            return t.trim().to_string();
        }
        if let Some(pt) = root.first_text("title").filter(|t| !t.is_empty()) {
            return MIT_TITLE_TAIL.replace(&pt, "").trim().to_string();
        }
        if let Some(c) = MIT_URL.captures(url) {
            return format!("Course {}", &c[1]);
        }
        "Unknown".into()
    }

    fn mit_subject(
        &mut self,
        root: &Sel,
        resp: &Response,
        out: &mut Vec<Out>,
    ) -> Result<(), String> {
        let dept = self.mit_dept_name(root, &resp.url);
        let blocks = root.css("div.course, div.subject-course");
        if blocks.is_empty() {
            // `//div[contains(., ".") and matches(...)]`: libxml2 only reaches the unknown function
            // `matches` for a div whose text contains a dot, so only then did the original raise.
            if !root.css("div").any_text_contains('.') {
                return Ok(());
            }
            // The original fell back to an XPath using `matches()`, an XPath 2.0 function
            // that lxml (XPath 1.0) rejects: the callback raised and produced no items.
            return Err("XPathEvalError: Unregistered function (matches)".into());
        }
        for block in blocks.each() {
            let c = self.mit_block(&block, &dept, &resp.url);
            self.emit(c, &resp.url, out);
        }
        Ok(())
    }

    pub fn infer_mit_level(num: &str) -> &'static str {
        let parts: Vec<&str> = num.split('.').collect();
        let part = if parts.len() > 1 { parts[1] } else { parts[0] };
        let digits: String = part.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return "Unknown";
        }
        match digits.parse::<u64>() {
            Ok(n) if n >= 500 => "Graduate",
            Ok(_) => "Undergraduate",
            Err(_) => "Graduate",
        }
    }

    fn mit_block(&self, block: &Sel, dept: &str, url: &str) -> Option<Course> {
        let text = clean_text(&block.all_text().join(" "));
        let course_num = MIT_NUM.captures(&text)?[1].to_string();
        let title_re = Regex::new(&format!(
            r"{}\s+(.+?)(?:\.|\n?\z)",
            regex::escape(&course_num)
        ))
        .unwrap();
        let title = title_re
            .captures(&text)
            .map(|c| c[1].trim().to_string())
            .unwrap_or_else(|| "Unknown".into());
        let desc = block
            .first_text("p.description, .course-desc")
            .filter(|d| !d.is_empty());
        let description = desc.map(|d| clean_text(&d)).unwrap_or_else(|| text.clone());
        let mut credits = credits_value(extract_credits(&text));
        if !credits_truthy(&credits) {
            if let Some(c) = MIT_UNITS.captures(&text) {
                let first = c[1].split('-').next().unwrap();
                credits = first
                    .parse::<i64>()
                    .map(|n| json!(n))
                    .unwrap_or(Value::Null);
            }
        }
        let prereq = match PREREQ_MIT.captures(&format!("{text} {description}")) {
            Some(c) => self.parse_prerequisites(&clean_text(&c[1])),
            None => PrereqData::none_parsed(),
        };
        let level = Self::infer_mit_level(&course_num);
        let credits = if credits_truthy(&credits) {
            credits
        } else {
            json!("Unknown")
        };
        Some(self.create_course(
            &course_num,
            &title,
            &description,
            credits,
            level,
            dept,
            url,
            Some(prereq),
        ))
    }

    // ---- yale

    fn yale_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let links: Vec<String> = root
            .css("a[href*=\"/courses/\"]")
            .attr_all("href")
            .into_iter()
            .filter(|l| COURSES_DEPT_LINK.is_match(&l.to_lowercase()))
            .collect();
        for l in &links {
            self.req(out, root, resp, l, "parse_department", Meta::default());
        }
    }

    fn yale_department(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let dept = match root.first_text("h1, h2").filter(|t| !t.is_empty()) {
            Some(t) => t.trim().to_string(),
            None => match YALE_URL_DEPT.captures(&resp.url) {
                Some(c) => c[1].to_uppercase(),
                None => "Unknown".into(),
            },
        };
        let mut blocks = root.css("div.course-block");
        if blocks.is_empty() {
            blocks = root.css("div.courseblock, div[class*=\"course\"]");
        }
        for block in blocks.each() {
            let course = self.yale_block(&block, &dept, &resp.url);
            self.emit_quiet(course, out);
        }
    }

    fn yale_block(&self, block: &Sel, dept: &str, url: &str) -> Option<Course> {
        let mut title_elem = block
            .first_text("h3, .course-title")
            .filter(|t| !t.is_empty());
        if title_elem.is_none() {
            title_elem = block
                .all_text()
                .into_iter()
                .next()
                .filter(|t| !t.is_empty());
        }
        let title_elem = title_elem?;
        let caps = YALE_TITLE.captures(title_elem.trim())?;
        let course_id = format!("{} {}", &caps[1], &caps[2]);
        let title = caps[3].trim().to_string();
        let mut desc = block
            .first_text("p.description, div.description")
            .filter(|d| !d.is_empty());
        if desc.is_none() {
            desc = Some(block.css("p").text_all().join(" "));
        }
        let description = desc
            .filter(|d| !d.is_empty())
            .map(|d| clean_text(&d))
            .unwrap_or_default();
        let repr = py_repr(&Value::Array(
            block.all_text().into_iter().map(Value::String).collect(),
        ));
        let credits = credits_value(extract_credits(&repr));
        let prereq = {
            let elem = block
                .first_text(".prerequisites, .prereq")
                .filter(|t| !t.is_empty());
            match elem {
                Some(e) => self.parse_prerequisites(&clean_text(&e)),
                None => match PREREQ_COLON.captures(&description) {
                    Some(c) => self.parse_prerequisites(c[1].trim()),
                    None => PrereqData::none_parsed(),
                },
            }
        };
        let credits = if credits_truthy(&credits) {
            credits
        } else {
            json!("Unknown")
        };
        Some(self.create_course(
            &course_id,
            &title,
            &description,
            credits,
            Course::infer_level(&course_id),
            dept,
            url,
            Some(prereq),
        ))
    }

    // ---- stanford

    fn stanford_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let links = root.css("a[href*=\"/search\"]").attr_all("href");
        for l in links.iter().take(5) {
            self.req(out, root, resp, l, "parse_department", Meta::default());
        }
    }

    fn stanford_department(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let dept = root
            .first_text("h1")
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Unknown".into());
        for block in root.css(".searchResult").each() {
            let c = self.stanford_block(&block, &dept, &resp.url);
            self.emit(c, &resp.url, out);
        }
    }

    fn stanford_block(&self, block: &Sel, dept: &str, url: &str) -> Option<Course> {
        let title_elem = block.first_text(".courseTitle").filter(|t| !t.is_empty())?;
        let caps = STANFORD_TITLE.captures(&title_elem)?;
        let course_id = format!("{} {}", &caps[1], &caps[2]);
        let title = caps[3].trim().to_string();
        let desc = block
            .first_text(".courseDescription")
            .filter(|d| !d.is_empty());
        let description = desc.map(|d| clean_text(&d)).unwrap_or_default();
        let credits = match block.first_text(".units").filter(|c| !c.is_empty()) {
            Some(c) => credits_value(extract_credits(&c)),
            None => json!(3),
        };
        let prereq = match block.first_text(".prerequisites").filter(|p| !p.is_empty()) {
            Some(p) => self.parse_prerequisites(&p),
            None => PrereqData::none_parsed(),
        };
        Some(self.create_course(
            &course_id,
            &title,
            &description,
            credits,
            Course::infer_level(&course_id),
            dept,
            url,
            Some(prereq),
        ))
    }

    // ---- berkeley

    fn berkeley_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let links: Vec<String> = root
            .css("a[href*=\"/courses/\"]")
            .attr_all("href")
            .into_iter()
            .filter(|l| COURSES_DEPT_LINK.is_match(&l.to_lowercase()))
            .collect();
        for l in &links {
            self.req(out, root, resp, l, "parse_department", Meta::default());
        }
    }

    fn berkeley_department(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let dept = root
            .first_text("h1.page-title")
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Unknown".into());
        for block in root.css(".courseblock").each() {
            let c = self.berkeley_block(&block, &dept, &resp.url);
            self.emit(c, &resp.url, out);
        }
    }

    fn berkeley_block(&self, block: &Sel, dept: &str, url: &str) -> Option<Course> {
        let title_elem = block
            .first_text(".courseblocktitle")
            .filter(|t| !t.is_empty())?;
        let caps = BERKELEY_TITLE.captures(&title_elem)?;
        let course_id = format!("{} {}", &caps[1], &caps[2]);
        let title = caps[3].trim().to_string();
        let credits = match caps.get(4) {
            Some(m) => json!(m.as_str()),
            None => json!(3),
        };
        let desc = block
            .first_text(".courseblockdesc")
            .filter(|d| !d.is_empty());
        let description = desc.map(|d| clean_text(&d)).unwrap_or_default();
        let prereq = match block.first_text(".prereq").filter(|p| !p.is_empty()) {
            Some(p) => self.parse_prerequisites(&p),
            None => PrereqData::none_parsed(),
        };
        Some(self.create_course(
            &course_id,
            &title,
            &description,
            credits,
            Course::infer_level(&course_id),
            dept,
            url,
            Some(prereq),
        ))
    }

    // ---- harvard / cornell / princeton

    fn harvard_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        for block in root.css(".course-block").each() {
            let c = self.simple_block(&block, "Harvard", &resp.url, SimpleKind::Harvard);
            self.emit(c, &resp.url, out);
        }
    }

    fn cornell_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        for link in root.css("a.subject-link").attr_all("href") {
            self.req(out, root, resp, &link, "parse_department", Meta::default());
        }
    }

    fn cornell_department(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        let dept = root
            .first_text("h1")
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Unknown".into());
        for block in root.css(".course-block").each() {
            let c = self.simple_block(&block, &dept, &resp.url, SimpleKind::Cornell);
            if let Some(c) = c {
                out.push(Out::Item(c));
            }
        }
    }

    fn princeton_parse(&mut self, root: &Sel, resp: &Response, out: &mut Vec<Out>) {
        for block in root.css(".course").each() {
            let c = self.simple_block(&block, "Princeton", &resp.url, SimpleKind::Princeton);
            if let Some(c) = c {
                out.push(Out::Item(c));
            }
        }
    }

    fn simple_block(&self, block: &Sel, dept: &str, url: &str, kind: SimpleKind) -> Option<Course> {
        let title_elem = block
            .first_text(".course-title")
            .filter(|t| !t.is_empty())?;
        let caps = HARVARD_TITLE.captures(&title_elem)?;
        let course_id = format!("{} {}", &caps[1], &caps[2]);
        let description = block.first_text(".description").unwrap_or_default();
        let (title, credits) = match kind {
            SimpleKind::Harvard => {
                let t = match title_elem.split_once(':') {
                    Some((_, rest)) => rest.trim().to_string(),
                    None => title_elem.clone(),
                };
                (t, json!(3))
            }
            SimpleKind::Cornell => {
                let c = block
                    .first_text(".credits")
                    .and_then(|c| extract_credits(&c));
                let c = c.filter(credits_truthy).unwrap_or(json!(3));
                (title_elem.clone(), c)
            }
            SimpleKind::Princeton => (title_elem.clone(), json!(3)),
        };
        Some(self.create_course(
            &course_id,
            &title,
            &description,
            credits,
            Course::infer_level(&course_id),
            dept,
            url,
            None,
        ))
    }
}

#[derive(Clone, Copy)]
enum SimpleKind {
    Harvard,
    Cornell,
    Princeton,
}

re!(UCONN_UG, r"/undergraduate/courses/[a-z]+/");
re!(UCONN_GRAD, r"/graduate/courses/[a-z]+/");
re!(TRAILING_DOT_URL_DEPT_FULL, r"/courses/[a-z]+/");

fn cb_department_name(root: &Sel, url: &str) -> String {
    if let Some(title) = root.first_text("h1").filter(|t| !t.is_empty()) {
        return WS_PAREN_CODE.replace_all(&title, "").trim().to_string();
    }
    if let Some(c) = TRAILING_DOT_URL_DEPT.captures(url) {
        return c[1].to_uppercase();
    }
    "Unknown".into()
}
