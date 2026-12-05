//! Crawl engine: request scheduling, politeness (robots.txt, delay, HTTP cache),
//! the item pipelines (validate -> dedupe -> SQLite) and feed exporters.
//!
//! Replaces Scrapy's `CrawlerProcess` + `settings.py` + `pipelines.py` +
//! `middlewares.py`.

use crate::database::CourseDatabase;
use crate::models::Course;
use crate::parsers_html::canonical_url;
use crate::pyjson::{dumps, py_repr};
use crate::scrapers::{Out, Request, Response, ScraperInfo, Spider};
use anyhow::{Context, Result};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

pub const USER_AGENT: &str =
    "CourseCrusader/0.1.0 (+https://github.com/BenjaminSRussell/Course_crusader)";
pub const DEFAULT_DOWNLOAD_DELAY: f64 = 1.0;
pub const HTTPCACHE_EXPIRATION_SECS: u64 = 86400;
pub const HTTPCACHE_IGNORE_CODES: [u16; 8] = [500, 502, 503, 504, 400, 403, 404, 408];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Jsonl,
    Json,
    Csv,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        match s.to_lowercase().as_str() {
            "jsonl" => Some(Format::Jsonl),
            "json" => Some(Format::Json),
            "csv" => Some(Format::Csv),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CrawlOptions {
    pub output: PathBuf,
    pub format: Format,
    pub limit: Option<usize>,
    pub db_path: Option<PathBuf>,
    /// Serve pages from `DIR/manifest.json` (URL -> file) instead of the network.
    pub fixtures: Option<PathBuf>,
    /// Send every request to this origin (e.g. `http://127.0.0.1:8080`) keeping the path.
    pub rewrite_origin: Option<String>,
    /// Override the per-school DOWNLOAD_DELAY (seconds).
    pub delay: Option<f64>,
    pub obey_robots: bool,
    pub cache_dir: Option<PathBuf>,
}

impl CrawlOptions {
    pub fn new(output: impl Into<PathBuf>, format: Format) -> Self {
        CrawlOptions {
            output: output.into(),
            format,
            limit: None,
            db_path: None,
            fixtures: None,
            rewrite_origin: None,
            delay: None,
            obey_robots: true,
            cache_dir: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct CrawlResult {
    pub items: Vec<Course>,
    pub added: i64,
    pub updated: i64,
    pub errors: i64,
    pub requests: usize,
    pub dropped_duplicates: usize,
    pub robots_skipped: usize,
    pub callback_errors: usize,
}

// ------------------------------------------------------------------ robots.txt

/// One robots.txt group: its user-agent tokens and its `(allow, path)` rules.
type Group = (Vec<String>, Vec<(bool, String)>);

#[derive(Debug, Default, Clone)]
pub struct Robots {
    groups: Vec<Group>,
}

impl Robots {
    pub fn parse(text: &str) -> Robots {
        let mut groups: Vec<Group> = Vec::new();
        let mut agents: Vec<String> = Vec::new();
        let mut rules: Vec<(bool, String)> = Vec::new();
        let mut in_rules = false;
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let (k, v) = (k.trim().to_lowercase(), v.trim().to_string());
            match k.as_str() {
                "user-agent" => {
                    if in_rules {
                        groups.push((std::mem::take(&mut agents), std::mem::take(&mut rules)));
                        in_rules = false;
                    }
                    agents.push(v.to_lowercase());
                }
                "allow" | "disallow" => {
                    in_rules = true;
                    if !v.is_empty() {
                        rules.push((k == "allow", v));
                    }
                }
                _ => {}
            }
        }
        if !agents.is_empty() {
            groups.push((agents, rules));
        }
        Robots { groups }
    }

    fn pattern_matches(pat: &str, path: &str) -> bool {
        let (body, anchored) = match pat.strip_suffix('$') {
            Some(p) => (p, true),
            None => (pat, false),
        };
        let re = format!(
            "^{}{}",
            regex::escape(body).replace(r"\*", ".*"),
            if anchored { "$" } else { "" }
        );
        regex::Regex::new(&re)
            .map(|r| r.is_match(path))
            .unwrap_or(false)
    }

    /// Protego-style decision: most specific user-agent group, longest matching rule, Allow wins ties.
    pub fn allowed(&self, user_agent: &str, path_and_query: &str) -> bool {
        let ua = user_agent.to_lowercase();
        let specific: Vec<&Group> = self
            .groups
            .iter()
            .filter(|(a, _)| a.iter().any(|t| t != "*" && ua.contains(t.as_str())))
            .collect();
        let chosen: Vec<_> = if specific.is_empty() {
            self.groups
                .iter()
                .filter(|(a, _)| a.iter().any(|t| t == "*"))
                .collect()
        } else {
            specific
        };
        let mut best: Option<(usize, bool)> = None;
        for (_, rules) in chosen {
            for (allow, pat) in rules {
                if Self::pattern_matches(pat, path_and_query) {
                    let len = pat.len();
                    best = match best {
                        Some((l, a)) if l > len || (l == len && a) => Some((l, a)),
                        _ => Some((len, *allow)),
                    };
                }
            }
        }
        best.map(|(_, a)| a).unwrap_or(true)
    }
}

// --------------------------------------------------------------------- fetching

enum Fetcher {
    Fixtures {
        dir: PathBuf,
        map: HashMap<String, String>,
    },
    Http {
        client: reqwest::blocking::Client,
        rewrite: Option<String>,
        cache: Option<PathBuf>,
    },
}

fn origin_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    Some(
        format!("{}://{}", u.scheme(), u.host_str()?)
            + &u.port().map(|p| format!(":{p}")).unwrap_or_default(),
    )
}

impl Fetcher {
    fn new(opts: &CrawlOptions) -> Result<Fetcher> {
        if let Some(dir) = &opts.fixtures {
            let manifest = dir.join("manifest.json");
            let map: HashMap<String, String> = serde_json::from_str(
                &std::fs::read_to_string(&manifest)
                    .with_context(|| format!("reading {}", manifest.display()))?,
            )?;
            return Ok(Fetcher::Fixtures {
                dir: dir.clone(),
                map,
            });
        }
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(180))
            .default_headers({
                let mut h = reqwest::header::HeaderMap::new();
                h.insert(
                    "Accept",
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
                        .parse()
                        .unwrap(),
                );
                h.insert("Accept-Language", "en-US,en;q=0.9".parse().unwrap());
                h
            })
            .build()?;
        Ok(Fetcher::Http {
            client,
            rewrite: opts.rewrite_origin.clone(),
            cache: opts.cache_dir.clone(),
        })
    }

    /// `Some(body)` for HTTP 200, `None` otherwise.
    fn get(&self, url: &str) -> Option<String> {
        match self {
            Fetcher::Fixtures { dir, map } => {
                let f = map.get(url)?;
                std::fs::read_to_string(dir.join(f)).ok()
            }
            Fetcher::Http {
                client,
                rewrite,
                cache,
            } => {
                let key = cache
                    .as_ref()
                    .map(|d| d.join(format!("{:x}.html", Sha1::digest(url.as_bytes()))));
                if let Some(p) = &key {
                    if let Ok(meta) = std::fs::metadata(p) {
                        let fresh = meta
                            .modified()
                            .ok()
                            .and_then(|m| SystemTime::now().duration_since(m).ok())
                            .is_some_and(|age| age.as_secs() < HTTPCACHE_EXPIRATION_SECS);
                        if fresh {
                            if let Ok(b) = std::fs::read_to_string(p) {
                                return Some(b);
                            }
                        }
                    }
                }
                let target = match rewrite {
                    Some(origin) => {
                        let u = url::Url::parse(url).ok()?;
                        let mut t = format!("{}{}", origin.trim_end_matches('/'), u.path());
                        if let Some(q) = u.query() {
                            t.push('?');
                            t.push_str(q);
                        }
                        t
                    }
                    None => url.to_string(),
                };
                let resp = match client.get(&target).send() {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("ERROR: request failed for {url}: {e}");
                        return None;
                    }
                };
                let status = resp.status().as_u16();
                if status != 200 {
                    eprintln!("INFO: ignoring response <{status}> for {url}");
                    return None;
                }
                let body = resp.text().ok()?;
                if let Some(p) = &key {
                    if !HTTPCACHE_IGNORE_CODES.contains(&status) {
                        if let Some(parent) = p.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(p, &body);
                    }
                }
                Some(body)
            }
        }
    }
}

// -------------------------------------------------------------------- pipelines

struct Pipelines {
    db: Option<CourseDatabase>,
    seen: HashSet<(String, String)>,
    result: CrawlResult,
}

impl Pipelines {
    /// ValidationPipeline -> DeduplicationPipeline -> SqlitePipeline. `None` = dropped.
    fn process(&mut self, mut c: Course) -> Option<Course> {
        let (ok, errors) = c.validate();
        if !ok {
            eprintln!(
                "WARNING: Validation failed for {}: {:?}",
                c.course_id, errors
            );
            let msg = format!("Validation warnings: {}", errors.join("; "));
            c.notes = Some(match c.notes.take().filter(|n| !n.is_empty()) {
                Some(n) => format!("{n} | {msg}"),
                None => msg,
            });
        }
        if !self
            .seen
            .insert((c.university.clone(), c.course_id.clone()))
        {
            self.result.dropped_duplicates += 1;
            return None;
        }
        if let Some(db) = &self.db {
            match db.insert_course(&c) {
                Ok(r) => {
                    self.result.added += r.added;
                    self.result.updated += r.updated;
                }
                Err(e) => {
                    self.result.errors += 1;
                    eprintln!("ERROR: SqlitePipeline insert failed: {e}");
                }
            }
        }
        Some(c)
    }
}

// ------------------------------------------------------------------- feeds

fn csv_serialise(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), csv_serialise(v)))
                .collect(),
        ),
        Value::Array(a) if a.iter().all(Value::is_string) => Value::String(
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
        ),
        Value::Array(a) => Value::Array(a.iter().map(csv_serialise).collect()),
        other => other.clone(),
    }
}

fn csv_field(v: &Value) -> String {
    let s = match v {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => py_repr(&csv_serialise(other)),
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// Render items exactly as Scrapy's feed exporters do.
pub fn render_feed(items: &[Course], format: Format) -> String {
    let values: Vec<Value> = items.iter().map(|c| c.to_full_value()).collect();
    match format {
        Format::Jsonl => values
            .iter()
            .map(|v| dumps(v, false, None) + "\n")
            .collect(),
        Format::Json => format!(
            "[{}]",
            values
                .iter()
                .map(|v| dumps(v, false, None))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Format::Csv => {
            let Some(Value::Object(first)) = values.first() else {
                return String::new();
            };
            let mut out = first.keys().cloned().collect::<Vec<_>>().join(",") + "\r\n";
            for v in &values {
                let row: Vec<String> = first
                    .keys()
                    .map(|k| csv_field(v.get(k).unwrap_or(&Value::Null)))
                    .collect();
                out.push_str(&(row.join(",") + "\r\n"));
            }
            out
        }
    }
}

// -------------------------------------------------------------------- crawling

/// Run one scraper to completion.
pub fn crawl(info: &'static ScraperInfo, opts: &CrawlOptions) -> Result<CrawlResult> {
    let fetcher = Fetcher::new(opts)?;
    if let Some(d) = &opts.cache_dir {
        std::fs::create_dir_all(d)?;
    }
    let delay = opts
        .delay
        .or(info.download_delay)
        .unwrap_or(DEFAULT_DOWNLOAD_DELAY);
    let mut spider = Spider::new(info);
    let mut pipes = Pipelines {
        db: match &opts.db_path {
            Some(p) => Some(CourseDatabase::open(p)?),
            None => None,
        },
        seen: HashSet::new(),
        result: CrawlResult::default(),
    };

    // Scrapy's default scheduler is LIFO (depth-first): the most recently queued request runs next.
    let mut queue: VecDeque<Request> = spider.start_requests().into();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut robots: HashMap<String, Robots> = HashMap::new();
    let mut exported: Vec<Course> = Vec::new();
    let mut first_request = true;

    'outer: while let Some(req) = queue.pop_back() {
        let Ok(parsed) = url::Url::parse(&req.url) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            continue;
        }
        if opts.obey_robots {
            if let Some(origin) = origin_of(&req.url) {
                let rb = robots.entry(origin.clone()).or_insert_with(|| {
                    fetcher
                        .get(&format!("{origin}/robots.txt"))
                        .map(|t| Robots::parse(&t))
                        .unwrap_or_default()
                });
                let mut pq = parsed.path().to_string();
                if let Some(q) = parsed.query() {
                    pq.push('?');
                    pq.push_str(q);
                }
                if !rb.allowed(USER_AGENT, &pq) {
                    eprintln!(
                        "INFO: robots.txt skipped {} (school delay={delay})",
                        req.url
                    );
                    pipes.result.robots_skipped += 1;
                    continue;
                }
            }
        }
        if matches!(fetcher, Fetcher::Http { .. }) && !first_request && delay > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(delay));
        }
        first_request = false;
        pipes.result.requests += 1;
        let Some(body) = fetcher.get(&req.url) else {
            continue;
        };
        let resp = Response {
            url: req.url.clone(),
            body,
        };
        match spider.handle(req.callback, &resp, &req.meta) {
            Err(e) => {
                pipes.result.callback_errors += 1;
                eprintln!("ERROR: Spider error processing <GET {}>: {e}", req.url);
            }
            Ok(outs) => {
                for o in outs {
                    match o {
                        Out::Request(r) => {
                            if seen_urls.insert(canonical_url(&r.url)) {
                                queue.push_back(r);
                            }
                        }
                        Out::Item(c) => {
                            if let Some(c) = pipes.process(c) {
                                exported.push(c);
                                if opts.limit.is_some_and(|l| exported.len() >= l) {
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
            }
        }
        // start URLs are dont_filter; remember them so link loops don't refetch them
        seen_urls.insert(canonical_url(&req.url));
    }

    if let Some(db) = pipes.db.take() {
        db.record_scrape(
            &info.university,
            pipes.result.added,
            pipes.result.updated,
            0,
            "0.1.0",
            &format!("errors={}", pipes.result.errors),
        )?;
    }
    if let Some(p) = opts.output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&opts.output, render_feed(&exported, opts.format))?;
    let stats = &spider.stats;
    eprintln!(
        "INFO: Scraping Statistics for {}: Courses Scraped: {}, Successfully Parsed: {}, Parse Failures: {}",
        info.university, stats.courses_scraped, stats.courses_parsed, stats.parse_failures
    );
    let mut result = pipes.result;
    result.items = exported;
    Ok(result)
}
