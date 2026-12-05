//! Command-line interface (port of `cli.py`). Command names, options, output text and
//! exit codes follow the click implementation.

use crate::crawler::{CrawlOptions, Format, crawl};
use crate::database::{CourseDatabase, Row, jstr};
use crate::models::Course;
use crate::pyjson::{dumps, py_repr};
use crate::{VERSION, pdf_parser, refresh, schema, scrapers};
use clap::{ArgAction, Parser, Subcommand};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;

#[derive(Parser)]
#[command(
    name = "coursecrusader",
    about = "Course Crusader - Unified Course Catalog Scraper\n\nScrape and normalize university course catalogs into a unified JSON format.",
    disable_version_flag = true
)]
struct Cli {
    /// Show the version and exit.
    #[arg(long = "version", action = ArgAction::SetTrue, global = true)]
    version: bool,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scrape course catalog for a specific university.
    Scrape {
        #[arg(short = 's', long)]
        school: String,
        #[arg(short = 'o', long)]
        output: Option<String>,
        #[arg(short = 'f', long, default_value = "jsonl", ignore_case = true, value_parser = ["jsonl", "json", "csv"])]
        format: String,
        #[arg(short = 'l', long)]
        limit: Option<i64>,
        #[arg(short = 'd', long)]
        database: Option<String>,
        /// Serve pages from DIR/manifest.json instead of the network (offline/testing).
        #[arg(long)]
        fixtures: Option<String>,
        /// Send requests to this origin (e.g. http://127.0.0.1:8080), keeping paths.
        #[arg(long)]
        rewrite_origin: Option<String>,
        /// Override DOWNLOAD_DELAY (seconds).
        #[arg(long)]
        delay: Option<f64>,
        /// HTTP cache directory (24h expiry).
        #[arg(long, default_value = "httpcache")]
        cache_dir: String,
        /// Disable the HTTP cache.
        #[arg(long)]
        no_cache: bool,
    },
    /// List university scrapers with READY/STUB status (#7).
    List,
    /// Show or regenerate the scraper readiness matrix (#7).
    Status {
        /// Regenerate docs/SCRAPER_STATUS.md
        #[arg(long = "write")]
        write: bool,
    },
    /// Validate a scraped course catalog file.
    Validate {
        file: String,
        #[arg(short = 'l', long)]
        limit: Option<usize>,
    },
    /// Merge multiple course catalog files into one.
    Merge {
        #[arg(required = true)]
        files: Vec<String>,
        #[arg(short = 'o', long, required = true)]
        output: String,
    },
    /// Export courses.db to Parquet (or JSON) for Data-visualizer handoff (#11).
    Export {
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
        #[arg(short = 'f', long, default_value = "parquet", ignore_case = true, value_parser = ["parquet", "json"])]
        format: String,
        #[arg(short = 'o', long, required = true)]
        output: String,
        #[arg(short = 'u', long)]
        university: Option<String>,
        #[arg(long)]
        partition_by_university: bool,
    },
    /// Incremental catalog refresh via content hash (#6). Skips when unchanged.
    Refresh {
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
        #[arg(short = 'u', long, required = true)]
        university: String,
        #[arg(short = 'i', long = "input", required = true)]
        input: String,
        #[arg(long)]
        url: Option<String>,
    },
    /// Display the JSON schema for course data.
    Schema,
    /// Import course data from JSONL/JSON file into SQLite database.
    ImportDb {
        file: String,
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
    },
    /// Display statistics about the course database.
    DbStats {
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
        #[arg(short = 'u', long)]
        university: Option<String>,
    },
    /// Export prerequisite graph into a course (#5).
    Graph {
        #[arg(short = 'c', long, required = true)]
        course: String,
        #[arg(short = 'u', long)]
        university: Option<String>,
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
        #[arg(short = 'f', long = "format", default_value = "json", value_parser = ["json", "dot"])]
        format: String,
        #[arg(long = "no-rebuild")]
        no_rebuild: bool,
        #[arg(long = "rebuild", overrides_with = "no_rebuild")]
        _rebuild: bool,
    },
    /// Launch the catalog explorer UI (#4).
    Explore {
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8765)]
        port: u16,
    },
    /// Ingest a PDF catalog into Course rows (#10).
    IngestPdf {
        #[arg(short = 'u', long, required = true)]
        university: String,
        #[arg(short = 'f', long = "file", required = true)]
        file: String,
        #[arg(short = 'd', long)]
        database: Option<String>,
        #[arg(short = 'o', long)]
        output: Option<String>,
        #[arg(long, default_value = "Unknown")]
        department: String,
    },
    /// Search courses in the database by title or description.
    Search {
        query: String,
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
        #[arg(short = 'u', long)]
        university: Option<String>,
        #[arg(short = 'l', long, default_value_t = 10)]
        limit: i64,
    },
    /// List courses that list COURSE_ID as a corequisite.
    Corequisite {
        course_id: String,
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
        #[arg(short = 'u', long)]
        university: Option<String>,
    },
    /// List courses offered in TERM (Fall/Spring/Summer/Winter/Year-round).
    Offered {
        term: String,
        #[arg(short = 'd', long, default_value = "courses.db")]
        database: String,
    },
}

/// click's `Path(exists=True)` failure: usage error, exit code 2.
fn require_exists(cmd: &str, flag: &str, path: &str) -> Result<(), i32> {
    if Path::new(path).exists() {
        return Ok(());
    }
    eprintln!(
        "Usage: coursecrusader {cmd} [OPTIONS]\nTry 'coursecrusader {cmd} --help' for help.\n\nError: Invalid value for {flag}: Path '{path}' does not exist."
    );
    Err(2)
}

fn read_courses_file(path: &Path) -> anyhow::Result<Option<Vec<Value>>> {
    let text = std::fs::read_to_string(path)?;
    match path.extension().and_then(|e| e.to_str()) {
        Some("jsonl") => Ok(Some(
            text.lines()
                .filter(|l| !l.trim().is_empty())
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?,
        )),
        Some("json") => Ok(Some(match serde_json::from_str::<Value>(&text)? {
            Value::Array(a) => a,
            other => vec![other],
        })),
        _ => Ok(None),
    }
}

fn suffix(path: &Path) -> String {
    path.extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default()
}

/// Mirror Python's `Course(**data)` TypeError messages for the cases validation reports.
pub fn course_from_json(v: &Value) -> Result<Course, String> {
    const FIELDS: [&str; 16] = [
        "university",
        "course_id",
        "title",
        "description",
        "credits",
        "level",
        "department",
        "prerequisites",
        "prerequisites_text",
        "prerequisites_parsed",
        "corequisites",
        "restrictions",
        "offerings",
        "catalog_url",
        "last_updated",
        "notes",
    ];
    let Some(obj) = v.as_object() else {
        let t = match v {
            Value::Array(_) => "list",
            Value::String(_) => "str",
            Value::Number(n) if n.is_f64() => "float",
            Value::Number(_) => "int",
            Value::Bool(_) => "bool",
            _ => "NoneType",
        };
        return Err(format!(
            "coursecrusader.models.Course() argument after ** must be a mapping, not {t}"
        ));
    };
    if let Some(k) = obj.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!(
            "Course.__init__() got an unexpected keyword argument '{k}'"
        ));
    }
    let missing: Vec<String> = FIELDS[..7]
        .iter()
        .filter(|f| !obj.contains_key(**f))
        .map(|f| format!("'{f}'"))
        .collect();
    if !missing.is_empty() {
        let names = match missing.len() {
            1 => missing[0].clone(),
            2 => format!("{} and {}", missing[0], missing[1]),
            n => format!("{}, and {}", missing[..n - 1].join(", "), missing[n - 1]),
        };
        return Err(format!(
            "Course.__init__() missing {} required positional argument{}: {names}",
            missing.len(),
            if missing.len() > 1 { "s" } else { "" }
        ));
    }
    Course::from_value(v.clone()).map_err(|e| e.to_string())
}

fn fmt_exit(code: i32) -> i32 {
    code
}

pub fn run(args: Vec<OsString>) -> i32 {
    let cli = match Cli::try_parse_from(args) {
        Ok(c) => c,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            return code;
        }
    };
    if cli.version {
        println!("coursecrusader, version {VERSION}");
        return 0;
    }
    let Some(cmd) = cli.command else {
        let _ = <Cli as clap::CommandFactory>::command().print_help();
        println!();
        return 0;
    };
    fmt_exit(dispatch(cmd))
}

fn print_row(r: &Row) {
    println!(
        "  {} {}: {}",
        jstr(r, "university"),
        jstr(r, "course_id"),
        jstr(r, "title")
    );
}

fn dispatch(cmd: Cmd) -> i32 {
    match cmd {
        Cmd::Scrape {
            school,
            output,
            format,
            limit,
            database,
            fixtures,
            rewrite_origin,
            delay,
            cache_dir,
            no_cache,
        } => {
            let Some(info) = scrapers::get(&school) else {
                eprintln!("❌ Error: No scraper found for '{school}'");
                eprintln!("\nAvailable scrapers:");
                for n in scrapers::list_scrapers() {
                    eprintln!("  - {n}");
                }
                return 1;
            };
            let format = format.to_lowercase();
            let output =
                output.unwrap_or_else(|| format!("{}_courses.{format}", school.to_lowercase()));
            println!("🚀 Starting scrape for {}", info.university);
            println!("📁 Output: {output} ({format})");
            let db_path = database
                .or_else(|| std::env::var("COURSECRUSADER_DB_PATH").ok())
                .unwrap_or_else(|| "courses.db".into());
            println!("🗄️  SQLite: {db_path}");
            let mut opts = CrawlOptions::new(&output, Format::parse(&format).unwrap());
            opts.db_path = Some(db_path.into());
            if let Some(l) = limit.filter(|l| *l != 0) {
                println!("⚠️  Limited to {l} courses (testing mode)");
                opts.limit = Some(l.max(0) as usize);
            }
            opts.fixtures = fixtures.map(Into::into);
            opts.rewrite_origin = rewrite_origin;
            opts.delay = delay;
            opts.cache_dir = if no_cache || opts.fixtures.is_some() {
                None
            } else {
                Some(cache_dir.into())
            };
            match crawl(info, &opts) {
                Ok(_) => {
                    println!("\n✅ Scraping complete! Output saved to: {output}");
                    0
                }
                Err(e) => {
                    eprintln!("\n❌ Error during scraping: {e}");
                    1
                }
            }
        }
        Cmd::List => {
            let rows = scrapers::readiness_matrix();
            if rows.is_empty() {
                println!("No scrapers registered.");
                return 0;
            }
            println!("Available University Scrapers:\n");
            println!("  {:<15} {:<6}  university", "key", "status");
            println!("  {} {}  {}", "-".repeat(15), "-".repeat(6), "-".repeat(20));
            for (n, u, s) in &rows {
                println!("  {n:<15} {s:<6}  {u}");
            }
            let ready = rows.iter().filter(|r| r.2 == "READY").count();
            let stub = rows.iter().filter(|r| r.2 == "STUB").count();
            println!(
                "\nTotal: {} scrapers ({ready} READY, {stub} STUB)",
                rows.len()
            );
            println!("Usage: coursecrusader scrape --school <name>");
            println!("Docs:  docs/SCRAPER_STATUS.md (coursecrusader status --write)");
            0
        }
        Cmd::Status { write } => {
            let rows = scrapers::readiness_matrix();
            let ready = rows.iter().filter(|r| r.2 == "READY").count();
            let stub = rows.iter().filter(|r| r.2 == "STUB").count();
            println!("{ready} READY / {stub} STUB / {} total", rows.len());
            if write {
                match scrapers::write_status_md(None) {
                    Ok(p) => println!("Wrote {}", p.display()),
                    Err(e) => {
                        eprintln!("Error: {e}");
                        return 1;
                    }
                }
            }
            0
        }
        Cmd::Validate { file, limit } => cmd_validate(&file, limit),
        Cmd::Merge { files, output } => cmd_merge(&files, &output),
        Cmd::Export {
            database,
            format,
            output,
            university,
            partition_by_university,
        } => {
            if let Err(c) = require_exists("export", "'--database' / '-d'", &database) {
                return c;
            }
            let run = || -> anyhow::Result<()> {
                let db = CourseDatabase::open(&database)?;
                if format.eq_ignore_ascii_case("json") {
                    db.export_to_json(&output, university.as_deref())?;
                    println!("Wrote JSON export to {output}");
                } else {
                    let n = db.export_to_parquet(
                        &output,
                        university.as_deref(),
                        partition_by_university,
                    )?;
                    println!("Wrote {n} rows to {output}");
                }
                Ok(())
            };
            report(run())
        }
        Cmd::Refresh {
            database,
            university,
            input,
            url,
        } => {
            if let Err(c) = require_exists("refresh", "'--input' / '-i'", &input) {
                return c;
            }
            let run = || -> anyhow::Result<()> {
                let path = Path::new(&input);
                let raw = std::fs::read(path)?;
                let hash = refresh::sha256_hex(&raw);
                let text = String::from_utf8(raw)?;
                let courses: Vec<Value> = if path.extension().is_some_and(|e| e == "jsonl") {
                    text.lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(serde_json::from_str)
                        .collect::<Result<_, _>>()?
                } else {
                    match serde_json::from_str::<Value>(&text)? {
                        Value::Array(a) => a,
                        Value::Object(o) => match o.get("courses") {
                            Some(Value::Array(a)) => a.clone(),
                            _ => vec![Value::Object(o)],
                        },
                        other => vec![other],
                    }
                };
                let snap = url.unwrap_or_else(|| {
                    format!("file://{}", path.file_name().unwrap().to_string_lossy())
                });
                let db = CourseDatabase::open(&database)?;
                let r = db.refresh_courses_from_dicts(&university, &courses, &hash, &snap)?;
                if r["skipped"] == true {
                    println!(
                        "Skipped {university}: snapshot unchanged ({} courses)",
                        r["total"]
                    );
                } else {
                    println!(
                        "Refreshed {university}: +{} ~{} (total {})",
                        r["added"], r["updated"], r["total"]
                    );
                }
                Ok(())
            };
            report(run())
        }
        Cmd::Schema => {
            println!("📋 Course Catalog JSON Schema:\n");
            println!("{}", dumps(&schema::COURSE_SCHEMA, true, Some(2)));
            0
        }
        Cmd::ImportDb { file, database } => {
            if let Err(c) = require_exists("import-db", "'FILE'", &file) {
                return c;
            }
            println!("📥 Importing {file} into {database}...");
            let run = || -> Result<usize, String> {
                let db = CourseDatabase::open(&database).map_err(|e| e.to_string())?;
                let items = read_courses_file(Path::new(&file))
                    .map_err(|e| e.to_string())?
                    .unwrap_or_default();
                let mut n = 0;
                for v in &items {
                    let c = course_from_json(v)?;
                    db.insert_course(&c).map_err(|e| e.to_string())?;
                    n += 1;
                }
                Ok(n)
            };
            match run() {
                Ok(n) => {
                    println!("✅ Imported {n} courses into {database}");
                    0
                }
                Err(e) => {
                    eprintln!("❌ Error importing: {e}");
                    1
                }
            }
        }
        Cmd::DbStats {
            database,
            university,
        } => {
            if let Err(c) = require_exists("db-stats", "'--database' / '-d'", &database) {
                return c;
            }
            let run = || -> anyhow::Result<()> {
                let db = CourseDatabase::open(&database)?;
                if let Some(u) = university {
                    let courses = db.get_courses_by_university(&u)?;
                    println!("\n📊 Statistics for {u}:");
                    println!("  Total courses: {}", courses.len());
                } else {
                    let s = db.get_statistics()?;
                    println!("\n📊 Database Statistics:\n");
                    println!("  Total courses: {}", s["total_courses"]);
                    println!("\n  By University:");
                    for (k, v) in s["by_university"].as_object().unwrap() {
                        println!("    {k}: {v}");
                    }
                    println!("\n  By Level:");
                    for (k, v) in s["by_level"].as_object().unwrap() {
                        println!("    {k}: {v}");
                    }
                    println!(
                        "\n  Prerequisite Parse Rate: {}%",
                        s["prerequisite_parse_rate"]
                    );
                }
                Ok(())
            };
            match run() {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("❌ Error: {e}");
                    1
                }
            }
        }
        Cmd::Graph {
            course,
            university,
            database,
            format,
            no_rebuild,
            ..
        } => {
            let run = || -> anyhow::Result<()> {
                let db = CourseDatabase::open(&database)?;
                if !no_rebuild {
                    let (edges, cycles) = db.rebuild_prerequisite_edges(university.as_deref())?;
                    println!("Rebuilt edges: {edges} (cycles={})", cycles.len());
                    for c in cycles.iter().take(5) {
                        println!("  cycle: {}", c.join(" -> "));
                    }
                }
                println!(
                    "{}",
                    db.export_graph(&course, university.as_deref(), &format)?
                );
                Ok(())
            };
            report(run())
        }
        Cmd::Explore {
            database,
            host,
            port,
        } => {
            println!("Opening explorer on http://{host}:{port} (db={database})");
            report(crate::explorer::serve(&database, &host, port))
        }
        Cmd::IngestPdf {
            university,
            file,
            database,
            output,
            department,
        } => {
            if let Err(c) = require_exists("ingest-pdf", "'--file' / '-f'", &file) {
                return c;
            }
            cmd_ingest_pdf(
                &university,
                &file,
                database.as_deref(),
                output.as_deref(),
                &department,
            )
        }
        Cmd::Search {
            query,
            database,
            university,
            limit,
        } => {
            if let Err(c) = require_exists("search", "'--database' / '-d'", &database) {
                return c;
            }
            let run = || -> anyhow::Result<()> {
                let db = CourseDatabase::open(&database)?;
                let r = db.search_courses(&query, university.as_deref(), limit, 0)?;
                if r.rows.is_empty() {
                    println!("No courses found matching '{query}'");
                    return Ok(());
                }
                println!(
                    "\n🔍 Found {} matching courses (showing {}):\n",
                    r.total,
                    r.rows.len()
                );
                for (i, c) in r.rows.iter().enumerate() {
                    println!(
                        "{}. {} {}: {}",
                        i + 1,
                        jstr(c, "university"),
                        jstr(c, "course_id"),
                        jstr(c, "title")
                    );
                    let d = jstr(c, "description");
                    if !d.is_empty() {
                        let short = if d.chars().count() > 100 {
                            format!("{}...", d.chars().take(100).collect::<String>())
                        } else {
                            d
                        };
                        println!("   {short}\n");
                    }
                }
                if r.truncated {
                    println!("... and {} more results", r.total - r.rows.len() as i64);
                }
                Ok(())
            };
            match run() {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("❌ Error: {e}");
                    1
                }
            }
        }
        Cmd::Corequisite {
            course_id,
            database,
            university,
        } => {
            if let Err(c) = require_exists("corequisite", "'--database' / '-d'", &database) {
                return c;
            }
            let run = || -> anyhow::Result<()> {
                let db = CourseDatabase::open(&database)?;
                let r = db.courses_with_corequisite(&course_id, university.as_deref())?;
                if r.rows.is_empty() {
                    println!("No courses list '{course_id}' as a corequisite");
                    return Ok(());
                }
                println!(
                    "Found {} course(s) with corequisite {course_id}:",
                    r.rows.len()
                );
                r.rows.iter().for_each(print_row);
                if r.skipped_invalid > 0 {
                    println!("(skipped {} row(s) with invalid JSON)", r.skipped_invalid);
                }
                Ok(())
            };
            report(run())
        }
        Cmd::Offered { term, database } => {
            if let Err(c) = require_exists("offered", "'--database' / '-d'", &database) {
                return c;
            }
            let db = match CourseDatabase::open(&database) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("Error: {e}");
                    return 1;
                }
            };
            match db.courses_offered_in(&term) {
                Ok(r) => {
                    if r.rows.is_empty() {
                        println!("No courses offered in '{term}'");
                        return 0;
                    }
                    println!("Found {} course(s) offered in {term}:", r.rows.len());
                    r.rows.iter().for_each(print_row);
                    if r.skipped_invalid > 0 {
                        println!("(skipped {} row(s) with invalid JSON)", r.skipped_invalid);
                    }
                    0
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    2
                }
            }
        }
    }
}

fn report(r: anyhow::Result<()>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Error: {e}");
            1
        }
    }
}

fn cmd_validate(file: &str, limit: Option<usize>) -> i32 {
    if let Err(c) = require_exists("validate", "'FILE'", file) {
        return c;
    }
    println!("🔍 Validating: {file}\n");
    let path = Path::new(file);
    let courses = match read_courses_file(path) {
        Ok(Some(c)) => c,
        Ok(None) => {
            eprintln!("❌ Unsupported file format: {}", suffix(path));
            return 1;
        }
        Err(e) => {
            eprintln!("❌ Error reading file: {e}");
            return 1;
        }
    };
    let total = courses.len();
    let display = limit.filter(|l| *l != 0).unwrap_or(total);
    let mut valid = 0usize;
    let mut errors: Vec<(String, Vec<String>)> = Vec::new();
    for (i, v) in courses.iter().take(display).enumerate() {
        match course_from_json(v) {
            Ok(c) => {
                let (ok, errs) = c.validate();
                if ok {
                    valid += 1;
                } else {
                    errors.push((format!("{} {}", c.university, c.course_id), errs));
                }
            }
            Err(e) => errors.push((format!("Course #{}", i + 1), vec![e])),
        }
    }
    println!("📊 Validation Results:");
    println!("  Total courses: {total}");
    println!("  Valid courses: {valid}");
    println!("  Invalid courses: {}", errors.len());
    if total == 0 {
        // Python: `valid / total` raises ZeroDivisionError after the lines above were printed.
        eprintln!("❌ Error reading file: division by zero");
        return 1;
    }
    println!(
        "  Success rate: {:.1}%\n",
        valid as f64 / total as f64 * 100.0
    );
    if !errors.is_empty() {
        println!("⚠️  Validation Errors:\n");
        for (c, errs) in errors.iter().take(10) {
            println!("  {c}:");
            for e in errs {
                println!("    - {e}");
            }
            println!();
        }
        if errors.len() > 10 {
            println!("  ... and {} more errors", errors.len() - 10);
        }
    }
    0
}

fn cmd_merge(files: &[String], output: &str) -> i32 {
    for f in files {
        if let Err(c) = require_exists("merge", "'FILES...'", f) {
            return c;
        }
    }
    println!("🔗 Merging {} files...\n", files.len());
    let mut all: Vec<Value> = Vec::new();
    for f in files {
        println!("  Reading: {f}");
        match read_courses_file(Path::new(f)) {
            Ok(Some(mut c)) => all.append(&mut c),
            Ok(None) => {}
            Err(e) => {
                eprintln!("❌ Error reading {f}: {e}");
                return 1;
            }
        }
    }
    let out = Path::new(output);
    let written = match suffix(out).as_str() {
        ".jsonl" => {
            let body: String = all.iter().map(|c| dumps(c, true, None) + "\n").collect();
            std::fs::write(out, body)
        }
        ".json" => std::fs::write(out, dumps(&Value::Array(all.clone()), false, Some(2))),
        s => {
            eprintln!("❌ Unsupported output format: {s}");
            return 1;
        }
    };
    match written {
        Ok(()) => {
            println!("\n✅ Merged {} courses to: {output}", all.len());
            0
        }
        Err(e) => {
            eprintln!("❌ Error writing output: {e}");
            1
        }
    }
}

fn cmd_ingest_pdf(
    university: &str,
    pdf_path: &str,
    database: Option<&str>,
    output: Option<&str>,
    department: &str,
) -> i32 {
    let parser = pdf_parser::PdfCatalogParser::new();
    let text = match parser.parse_pdf_file(pdf_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Failed to read PDF: {e}");
            return 1;
        }
    };
    if text.trim().is_empty() {
        eprintln!("PDF produced no extractable text");
        return 1;
    }
    let chunks = parser.split_into_courses(&text, None).unwrap_or_default();
    let mut courses: Vec<Course> = Vec::new();
    for chunk in &chunks {
        let Some(d) = parser.extract_course_from_text(chunk) else {
            continue;
        };
        let credits = d
            .credits
            .clone()
            .filter(|c| !matches!(c, Value::Null) && *c != json!(0) && *c != json!(""))
            .unwrap_or(json!(3));
        let description = if d.description.is_empty() {
            chunk.chars().take(500).collect()
        } else {
            d.description.clone()
        };
        let title = if d.title.is_empty() {
            "Untitled".to_string()
        } else {
            d.title.clone()
        };
        let course = Course::new(
            university,
            d.course_id.clone(),
            title,
            description,
            credits,
            Course::infer_level(&d.course_id),
            department,
        );
        let (ok, errs) = course.validate();
        if !ok {
            eprintln!(
                "skip invalid {}: {}",
                course.course_id,
                py_repr(&json!(errs))
            );
            continue;
        }
        courses.push(course);
    }
    if courses.is_empty() {
        eprintln!("No validated courses extracted from PDF");
        return 1;
    }
    println!("Extracted {} courses from {pdf_path}", courses.len());
    if let Some(db) = database {
        let run = || -> anyhow::Result<()> {
            let db = CourseDatabase::open(db)?;
            for c in &courses {
                db.insert_course(c)?;
            }
            Ok(())
        };
        if let Err(e) = run() {
            eprintln!("Error: {e}");
            return 1;
        }
        println!("Upserted into {db}");
    }
    if let Some(o) = output {
        let body: String = courses
            .iter()
            .map(|c| dumps(&c.to_dict(), true, None) + "\n")
            .collect();
        if let Err(e) = std::fs::write(o, body) {
            eprintln!("Error: {e}");
            return 1;
        }
        println!("Wrote {o}");
    }
    for c in courses.iter().take(5) {
        println!("  {}: {}", c.course_id, c.title);
    }
    0
}
