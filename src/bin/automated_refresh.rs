//! Automated course catalog refresh (port of `scripts/automated_refresh.py`), designed for cron.
//!
//! For each configured university: check whether the catalog changed (content hash), and if so
//! scrape it, import the result into the database and update the snapshot.
//!
//! The Python original contained a mis-indented `import json` inside `refresh_university` (a
//! `SyntaxError`), so it could never be run; this port implements the documented behaviour.

use clap::Parser;
use coursecrusader::crawler::{CrawlOptions, Format, crawl};
use coursecrusader::database::{CourseDatabase, import_jsonl_to_db};
use coursecrusader::refresh::{ChangeDetector, RefreshScheduler};
use coursecrusader::scrapers;
use std::io::Write;
use std::path::PathBuf;

const SNAPSHOT_FILE: &str = "catalog_snapshots.json";
const DATABASE_FILE: &str = "courses.db";
const LOG_FILE: &str = "automated_refresh.log";

/// (key, display name, catalog url)
const UNIVERSITIES: [(&str, &str, &str); 3] = [
    (
        "uconn",
        "UConn",
        "https://catalog.uconn.edu/course-descriptions/",
    ),
    ("mit", "MIT", "http://catalog.mit.edu/subjects/"),
    ("yale", "Yale", "https://catalog.yale.edu/courses/"),
];

#[derive(Parser)]
#[command(about = "Automated course catalog refresh")]
struct Args {
    /// Specific university to refresh (e.g., uconn)
    #[arg(short, long)]
    university: Option<String>,
    /// Force refresh even if no changes detected
    #[arg(short, long)]
    force: bool,
    /// Test mode (limit to 10 courses per university)
    #[arg(short, long)]
    test: bool,
    /// Maximum number of universities to refresh
    #[arg(short, long, default_value_t = 5)]
    max_universities: usize,
    /// Verbose logging
    #[arg(short, long)]
    verbose: bool,
    /// Serve pages from saved fixtures (DIR/manifest.json) instead of the network (testing)
    #[arg(long, value_name = "DIR")]
    fixtures: Option<PathBuf>,
}

fn log(level: &str, msg: &str) {
    let line = format!(
        "{} [{level}] {msg}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    println!("{line}");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(LOG_FILE)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn refresh_university(
    key: &str,
    name: &str,
    url: &str,
    detector: &mut ChangeDetector,
    args: &Args,
) -> (bool, usize, String) {
    log("INFO", &format!("Checking {name}..."));
    let checked = if args.fixtures.is_some() {
        // offline: the "catalog content" is the fixture set, identified by a constant hash
        detector.check_with_hash(name, url, "fixtures", args.force)
    } else {
        detector.check_for_changes(name, url, args.force)
    };
    let (changed, reason) = match checked {
        Ok(v) => v,
        Err(e) => return (false, 0, e.to_string()),
    };
    if !changed && !args.force {
        log("INFO", &format!("Skipping {name}: {reason}"));
        return (false, 0, reason);
    }
    log("INFO", &format!("Refreshing {name}: {reason}"));
    let result = (|| -> anyhow::Result<usize> {
        let info =
            scrapers::get(key).ok_or_else(|| anyhow::anyhow!("No scraper found for {key}"))?;
        let output = format!("{key}_courses.jsonl");
        let mut opts = CrawlOptions::new(&output, Format::Jsonl);
        opts.limit = args.test.then_some(10);
        opts.fixtures = args.fixtures.clone();
        let res = crawl(info, &opts)?;
        let count = res.items.len();
        log("INFO", &format!("Scraped {count} courses from {name}"));
        let imported = import_jsonl_to_db(&output, DATABASE_FILE)?;
        log("INFO", &format!("Imported {imported} courses to database"));
        detector.update_snapshot(
            name,
            count as i64,
            &format!(
                "Automated refresh at {}",
                chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.6f")
            ),
        )?;
        let db = CourseDatabase::open(DATABASE_FILE)?;
        db.record_scrape(
            name,
            imported as i64,
            0,
            0,
            coursecrusader::VERSION,
            "Automated refresh",
        )?;
        Ok(count)
    })();
    match result {
        Ok(count) => {
            log("INFO", &format!("✅ Successfully refreshed {name}"));
            (true, count, "Success".into())
        }
        Err(e) => {
            log("ERROR", &format!("❌ Error refreshing {name}: {e}"));
            (false, 0, e.to_string())
        }
    }
}

fn main() {
    let args = Args::parse();
    let rule = "=".repeat(60);
    log("INFO", &rule);
    log("INFO", "Starting automated course catalog refresh");
    log("INFO", &rule);

    let mut detector = match ChangeDetector::new(SNAPSHOT_FILE) {
        Ok(d) => d,
        Err(e) => {
            log("ERROR", &format!("cannot load {SNAPSHOT_FILE}: {e}"));
            std::process::exit(1);
        }
    };
    let priorities = RefreshScheduler::new(
        ChangeDetector::new(SNAPSHOT_FILE).expect("snapshot file readable"),
        24,
    )
    .get_refresh_priority();

    let todo: Vec<(&str, &str, &str)> = match &args.university {
        Some(u) => match UNIVERSITIES.iter().find(|(k, _, _)| k == u) {
            Some(x) => vec![*x],
            None => {
                log("ERROR", &format!("Unknown university: {u}"));
                std::process::exit(1);
            }
        },
        None => {
            let mut v = UNIVERSITIES.to_vec();
            let pri = |name: &str| {
                priorities
                    .iter()
                    .find(|(n, _)| n == name)
                    .map_or(0, |(_, p)| *p)
            };
            v.sort_by_key(|(_, name, _)| std::cmp::Reverse(pri(name)));
            v.truncate(args.max_universities);
            v
        }
    };
    log(
        "INFO",
        &format!("Will attempt to refresh {} universities", todo.len()),
    );

    let mut results = Vec::new();
    for (key, name, url) in todo {
        let (ok, count, msg) = refresh_university(key, name, url, &mut detector, &args);
        results.push((name, ok, count, msg));
    }

    log("INFO", &rule);
    log("INFO", "Refresh Summary");
    log("INFO", &rule);
    let successful = results.iter().filter(|r| r.1).count();
    let total: usize = results.iter().map(|r| r.2).sum();
    log(
        "INFO",
        &format!("Universities refreshed: {successful}/{}", results.len()),
    );
    log("INFO", &format!("Total courses: {total}"));
    for (name, ok, count, msg) in &results {
        let mark = if *ok { "✅" } else { "❌" };
        log("INFO", &format!("{mark} {name}: {count} courses - {msg}"));
    }
    log("INFO", &rule);
    std::process::exit(if successful > 0 { 0 } else { 1 });
}
