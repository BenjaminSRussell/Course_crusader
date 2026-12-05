//! End-to-end: the real `coursecrusader` binary crawls a real (local) HTTP server that serves the
//! saved fixture pages and a robots.txt, then the full CLI workflow runs on the result:
//! scrape -> DB -> search/db-stats/export/graph -> explore (HTTP). No live websites are touched.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_coursecrusader"))
}

/// Minimal static HTTP server: path -> file body from the fixture manifest, plus robots.txt.
struct Server {
    port: u16,
    hits: Arc<Mutex<Vec<String>>>,
    /// Requests answered with 404 (never cached by the crawler).
    missing: Arc<Mutex<Vec<String>>>,
}

fn start_server(fixtures: PathBuf, robots: &'static str) -> Server {
    let manifest: HashMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(fixtures.join("manifest.json")).unwrap())
            .unwrap();
    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    for (url, file) in manifest {
        let path = url::Url::parse(&url).unwrap().path().to_string();
        routes.insert(path, std::fs::read(fixtures.join(file)).unwrap());
    }
    routes.insert("/robots.txt".into(), robots.as_bytes().to_vec());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(Mutex::new(Vec::new()));
    let h = hits.clone();
    let missing = Arc::new(Mutex::new(Vec::new()));
    let m = missing.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
            h.lock().unwrap().push(path.clone());
            let (status, body) = match routes.get(&path) {
                Some(b) => ("200 OK", b.clone()),
                None => {
                    m.lock().unwrap().push(path.clone());
                    ("404 Not Found", b"not found".to_vec())
                }
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(&body);
        }
    });
    Server {
        port,
        hits,
        missing,
    }
}

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let o = bin().args(args).current_dir(dir).output().unwrap();
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

fn http_get(port: u16, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status: u16 = out.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        status,
        out.split("\r\n\r\n").nth(1).unwrap_or("").to_string(),
    )
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn real_binary_crawls_local_server_and_full_workflow() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("parity/fixtures/scrape/uconn");
    let srv = start_server(
        fixtures,
        "User-agent: *\nDisallow: /undergraduate/courses/hist/\n",
    );
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let origin = format!("http://127.0.0.1:{}", srv.port);

    // 1. scrape over real HTTP (robots.txt fetched and obeyed, politeness delay disabled for speed)
    let (code, _out, err) = run(
        d,
        &[
            "scrape",
            "-s",
            "uconn",
            "-o",
            "out.jsonl",
            "-f",
            "jsonl",
            "-d",
            "c.db",
            "--rewrite-origin",
            &origin,
            "--delay",
            "0",
            "--no-cache",
        ],
    );
    assert_eq!(code, 0, "scrape failed: {err}");
    let hits = srv.hits.lock().unwrap().clone();
    assert!(
        hits.contains(&"/robots.txt".to_string()),
        "robots.txt must be fetched: {hits:?}"
    );
    assert!(
        !hits.iter().any(|p| p.contains("/hist/")),
        "robots-disallowed page must not be fetched: {hits:?}"
    );
    assert!(hits.iter().any(|p| p.ends_with("/cse/")), "{hits:?}");

    let lines: Vec<Value> = std::fs::read_to_string(d.join("out.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(
        lines.len() >= 3,
        "expected scraped courses, got {}",
        lines.len()
    );
    assert!(
        lines
            .iter()
            .all(|c| c["university"] == "University of Connecticut")
    );
    assert!(lines.iter().any(|c| c["course_id"] == "CSE 3500"));

    // 2. the database holds what the feed holds
    let (code, out, _) = run(d, &["db-stats", "-d", "c.db"]);
    assert_eq!(code, 0);
    assert!(out.contains("University of Connecticut"), "{out}");
    let (code, out, _) = run(d, &["search", "algorithms", "-d", "c.db"]);
    assert_eq!(code, 0);
    assert!(out.contains("CSE 3500"), "{out}");

    // 3. exports and validation of the feed
    let (code, _, err) = run(d, &["export", "-d", "c.db", "-f", "json", "-o", "all.json"]);
    assert_eq!(code, 0, "{err}");
    let all: Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("all.json")).unwrap()).unwrap();
    assert_eq!(all.as_array().unwrap().len(), lines.len());
    let (code, out, _) = run(d, &["validate", "out.jsonl"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Total courses"), "{out}");
    let (code, out, err) = run(
        d,
        &[
            "graph",
            "-c",
            "CSE 3500",
            "-d",
            "c.db",
            "-u",
            "University of Connecticut",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("CSE 2100"), "{out}");

    // 4. round trip through import-db into a fresh database
    let (code, _, err) = run(d, &["import-db", "out.jsonl", "-d", "fresh.db"]);
    assert_eq!(code, 0, "{err}");
    let (code, out, _) = run(d, &["search", "algorithms", "-d", "fresh.db"]);
    assert_eq!(code, 0);
    assert!(out.contains("CSE 3500"), "{out}");

    // 5. the explorer web UI serves the data
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let child = bin()
        .args([
            "explore",
            "-d",
            "c.db",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ])
        .current_dir(d)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _guard = Kill(child);
    let deadline = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "explorer did not start");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (st, body) = http_get(port, "/api/stats");
    assert_eq!(st, 200);
    let stats: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        stats["total_courses"].as_u64().unwrap() as usize,
        lines.len()
    );
    let (st, body) = http_get(port, "/api/search?q=algorithms");
    assert_eq!(st, 200);
    assert!(body.contains("CSE 3500"), "{body}");
    let (st, body) = http_get(port, "/");
    assert_eq!(st, 200);
    assert!(body.to_lowercase().contains("<html"));
}

#[test]
fn robots_disallow_all_yields_no_courses() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("parity/fixtures/scrape/uconn");
    let srv = start_server(fixtures, "User-agent: *\nDisallow: /\n");
    let tmp = tempfile::tempdir().unwrap();
    let origin = format!("http://127.0.0.1:{}", srv.port);
    let (code, _, err) = run(
        tmp.path(),
        &[
            "scrape",
            "-s",
            "uconn",
            "-o",
            "o.jsonl",
            "-f",
            "jsonl",
            "--rewrite-origin",
            &origin,
            "--delay",
            "0",
            "--no-cache",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let body = std::fs::read_to_string(tmp.path().join("o.jsonl")).unwrap_or_default();
    assert!(
        body.trim().is_empty(),
        "robots Disallow:/ must prevent any course being scraped"
    );
    assert!(
        !srv.hits
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("/courses/"))
    );
}

#[test]
fn http_cache_serves_second_run_without_network() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("parity/fixtures/scrape/uconn");
    let srv = start_server(fixtures, "User-agent: *\nAllow: /\n");
    let tmp = tempfile::tempdir().unwrap();
    let origin = format!("http://127.0.0.1:{}", srv.port);
    let args = [
        "scrape",
        "-s",
        "uconn",
        "-o",
        "o.jsonl",
        "-f",
        "jsonl",
        "--rewrite-origin",
        &origin,
        "--delay",
        "0",
        "--cache-dir",
        "cache",
    ];
    assert_eq!(run(tmp.path(), &args).0, 0);
    let first = srv.hits.lock().unwrap().len();
    let missing = srv.missing.lock().unwrap().len();
    assert!(first > 1);
    assert_eq!(run(tmp.path(), &args).0, 0);
    // Only pages that were 404 on the first run (uncacheable) may be requested again.
    assert_eq!(
        srv.hits.lock().unwrap().len(),
        first + missing,
        "second run must be served from the on-disk cache"
    );
}

#[test]
fn automated_refresh_binary_scrapes_imports_and_snapshots() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("parity/fixtures/scrape/uconn");
    let tmp = tempfile::tempdir().unwrap();
    let run_refresh = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_automated_refresh"))
            .args(args)
            .current_dir(tmp.path())
            .output()
            .unwrap()
    };
    let fx = fixtures.to_str().unwrap();
    let o = run_refresh(&["--university", "uconn", "--force", "--fixtures", fx]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let stdout = String::from_utf8_lossy(&o.stdout);
    assert!(stdout.contains("Successfully refreshed UConn"), "{stdout}");
    let (code, out, _) = run(tmp.path(), &["db-stats", "-d", "courses.db"]);
    assert_eq!(code, 0);
    assert!(out.contains("University of Connecticut"), "{out}");
    let snaps: Value = serde_json::from_str(
        &std::fs::read_to_string(tmp.path().join("catalog_snapshots.json")).unwrap(),
    )
    .unwrap();
    assert!(snaps.to_string().contains("UConn"));
    // without --force an unchanged catalog is skipped, so nothing succeeds
    let o = run_refresh(&["--university", "uconn", "--fixtures", fx]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("Skipping UConn"));
    // unknown university is an error
    assert_eq!(
        run_refresh(&["--university", "nowhere"]).status.code(),
        Some(1)
    );
}

#[test]
fn requests_are_throttled_with_autothrottle_start_delay() {
    // AutoThrottle starts at max(DOWNLOAD_DELAY, 1 s) and randomises each wait in [0.5, 1.5] x delay;
    // on a fast local server the delay then decays towards DOWNLOAD_DELAY (halving each response),
    // so the first wait alone is >= 0.5 s and the sum of waits >= 0.5 x (1 + 0.55 + 0.33 + ...).
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("parity/fixtures/scrape/uconn");
    let srv = start_server(
        fixtures,
        "User-agent: *
Allow: /
",
    );
    let tmp = tempfile::tempdir().unwrap();
    let origin = format!("http://127.0.0.1:{}", srv.port);
    let t = Instant::now();
    let (code, _, err) = run(
        tmp.path(),
        &[
            "scrape",
            "-s",
            "uconn",
            "-o",
            "o.jsonl",
            "-f",
            "jsonl",
            "--rewrite-origin",
            &origin,
            "--delay",
            "0.1",
            "--no-cache",
        ],
    );
    let throttled = t.elapsed();
    assert_eq!(code, 0, "{err}");
    assert!(srv.hits.lock().unwrap().len() >= 5);
    assert!(
        throttled >= Duration::from_millis(900),
        "throttled run took only {throttled:?}"
    );
    // --delay 0 switches politeness throttling off entirely
    let t = Instant::now();
    let (code, _, err) = run(
        tmp.path(),
        &[
            "scrape",
            "-s",
            "uconn",
            "-o",
            "o2.jsonl",
            "-f",
            "jsonl",
            "--rewrite-origin",
            &origin,
            "--delay",
            "0",
            "--no-cache",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        t.elapsed() < throttled,
        "unthrottled {:?} vs throttled {throttled:?}",
        t.elapsed()
    );
}
