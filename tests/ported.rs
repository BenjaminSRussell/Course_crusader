//! Ports of the original Python test-suite files that exercise the database, scraper registry,
//! exporters and pipelines (the pure-logic tests live next to their modules as unit tests).

use coursecrusader::crawler::{CrawlOptions, Format, Robots, USER_AGENT, crawl};
use coursecrusader::database::CourseDatabase;
use coursecrusader::models::Course;
use coursecrusader::scrapers::{self, Spider};
use serde_json::{Value, json};
use std::path::Path;

fn course(cid: &str) -> Course {
    Course::new(
        "TestU",
        cid,
        "T",
        "machine learning",
        json!(3),
        "Undergraduate",
        "CS",
    )
}

fn course_in(uni: &str, cid: &str, title: &str) -> Course {
    Course::new(uni, cid, title, "desc", json!(3), "Undergraduate", "CSE")
}

fn db_in(dir: &Path) -> CourseDatabase {
    CourseDatabase::open(dir.join("t.db")).unwrap()
}

// ---- test_database_search_upsert.py

#[test]
fn search_default_limit_and_empty_query() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    for i in 0..60 {
        db.insert_course(&course(&format!("CS{}", 100 + i)))
            .unwrap();
    }
    let res = db.search_courses("machine learning", None, 50, 0).unwrap();
    assert_eq!(res.rows.len(), 50);
    assert_eq!(res.total, 60);
    assert!(res.truncated);
    let page = db.search_courses("machine learning", None, 10, 10).unwrap();
    assert_eq!(page.rows.len(), 10);
    assert!(db.search_courses("", None, 50, 0).unwrap().rows.is_empty());
    assert_eq!(db.search_courses("   ", None, 50, 0).unwrap().total, 0);
}

#[test]
fn insert_distinguishes_added_vs_updated() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    let mut c = course("CS101");
    c.title = "Intro".into();
    let r1 = db.insert_course(&c).unwrap();
    assert_eq!((r1.added, r1.updated), (1, 0));
    c.title = "Intro Updated".into();
    let r2 = db.insert_course(&c).unwrap();
    assert_eq!((r2.added, r2.updated), (0, 1));
    assert_eq!(r2.row_id, r1.row_id);
    assert_eq!(
        db.get_course("TestU", "CS 101").unwrap().unwrap()["title"],
        "Intro Updated"
    );
    let mut again = course("CS101");
    again.title = "Again".into();
    let (added, updated) = db.insert_courses_bulk(&[course("CS102"), again]).unwrap();
    assert_eq!((added, updated), (1, 1));
}

// ---- test_fts5_search.py

#[test]
fn fts5_search_ranks_title_hit() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    let mut a = Course::new(
        "UConn",
        "CSE 2100",
        "Data Structures and Algorithms",
        "Trees graphs hashing",
        json!(3),
        "Undergraduate",
        "CSE",
    );
    a.prerequisites_parsed = false;
    db.insert_course(&a).unwrap();
    db.insert_course(&Course::new(
        "UConn",
        "HIST 1000",
        "World History",
        "No algorithms here",
        json!(3),
        "Undergraduate",
        "History",
    ))
    .unwrap();
    let r = db.search_courses("algorithms", None, 50, 0).unwrap();
    assert_eq!(r.engine, "fts5");
    assert!(r.total >= 1);
    assert!(r.rows.iter().any(|x| x["course_id"] == "CSE 2100"));
}

// ---- test_coreq_offerings.py

#[test]
fn courses_with_corequisite_exact_json_not_freetext() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    let mut c = course("CS200");
    c.title = "With coreq".into();
    c.corequisites = Some(vec!["CSE 2100".into(), "MATH 100".into()]);
    c.description = "Mentions CSE 2100 in free text too".into();
    db.insert_course(&c).unwrap();
    let mut c = course("CS201");
    c.title = "Freetext only".into();
    c.description = "Students should also know CSE 2100".into();
    db.insert_course(&c).unwrap();
    let mut c = course("CS202");
    c.corequisites = Some(vec!["CSE 9999".into()]);
    db.insert_course(&c).unwrap();
    db.conn
        .execute(
            "UPDATE courses SET corequisites_json = '{not-json' WHERE course_id = ?",
            ["CS 202"],
        )
        .unwrap();

    let r = db.courses_with_corequisite("CSE 2100", None).unwrap();
    let ids: Vec<String> = r
        .rows
        .iter()
        .map(|x| x["course_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, vec!["CS 200"]);
    assert!(r.skipped_invalid >= 1);
}

#[test]
fn courses_offered_in_exact_term() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    let mut c = course("CS301");
    c.offerings = Some(vec!["Fall".into(), "Spring".into()]);
    db.insert_course(&c).unwrap();
    let mut c = course("CS302");
    c.offerings = Some(vec!["Year-round".into()]);
    db.insert_course(&c).unwrap();
    let mut c = course("CS303");
    c.offerings = Some(vec!["Summer".into()]);
    db.insert_course(&c).unwrap();
    db.conn
        .execute(
            "UPDATE courses SET offerings_json = 'not-a-list' WHERE course_id LIKE ?",
            ["%303%"],
        )
        .unwrap();

    let fall = db.courses_offered_in("Fall").unwrap();
    let ids: Vec<&str> = fall
        .rows
        .iter()
        .map(|x| x["course_id"].as_str().unwrap())
        .collect();
    assert!(ids.iter().any(|i| i.contains("301")));
    assert!(!ids.iter().any(|i| i.contains("302")), "Year-round != Fall");
    assert!(db.courses_offered_in("Autumn").is_err());
    assert!(fall.skipped_invalid >= 1);
    let summer = db.courses_offered_in("Summer").unwrap();
    assert!(
        !summer
            .rows
            .iter()
            .any(|x| x["course_id"].as_str().unwrap().contains("303"))
    );
    assert!(summer.skipped_invalid >= 1);
}

// ---- test_prereq_edges.py

#[test]
fn rebuild_edges_and_export() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    db.insert_course(&course_in("UConn", "CSE 1010", "Intro"))
        .unwrap();
    let mut c = course_in("UConn", "CSE 2100", "DS");
    c.prerequisites = Some(json!({"and": ["CSE 1010"]}));
    c.prerequisites_parsed = true;
    db.insert_course(&c).unwrap();
    let (edges, cycles) = db.rebuild_prerequisite_edges(Some("UConn")).unwrap();
    assert!(edges >= 1);
    assert!(cycles.is_empty());
    let g: Value =
        serde_json::from_str(&db.export_graph("CSE 2100", Some("UConn"), "json").unwrap()).unwrap();
    assert!(
        g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["from_course_id"] == "CSE 1010")
    );
    let dot = db.export_graph("CSE 2100", Some("UConn"), "dot").unwrap();
    assert!(dot.contains("CSE 1010") && dot.contains("->"));
}

#[test]
fn cycles_are_detected() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    for (a, b) in [("CYC 100", "CYC 200"), ("CYC 200", "CYC 100")] {
        let mut c = course_in("UConn", a, "x");
        c.prerequisites = Some(json!({"and": [b]}));
        c.prerequisites_parsed = true;
        db.insert_course(&c).unwrap();
    }
    let (_, cycles) = db.rebuild_prerequisite_edges(Some("UConn")).unwrap();
    assert!(!cycles.is_empty());
}

// ---- test_catalog_schema_dedupe.py

#[test]
fn institutions_and_cross_uni_dedupe() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    let a = db
        .upsert_institution("uconn", "University of Connecticut", "US")
        .unwrap();
    let b = db.upsert_institution("mit", "MIT", "US").unwrap();
    assert_ne!(a, b);
    let r1 = db
        .insert_course(&course_in("UConn", "CSE 2100", "Data Structures"))
        .unwrap();
    let r2 = db
        .insert_course(&course_in("UConn", "CSE 2100", "Data Structures II"))
        .unwrap();
    let r3 = db
        .insert_course(&course_in("MIT", "CSE 2100", "Intro Algorithms"))
        .unwrap();
    assert_eq!(r1.added, 1);
    assert_eq!(r2.updated, 1);
    assert_eq!(r3.added, 1);
    assert_eq!(
        db.get_course("UConn", "CSE 2100").unwrap().unwrap()["title"],
        "Data Structures II"
    );
    assert_eq!(
        db.get_course("MIT", "CSE 2100").unwrap().unwrap()["title"],
        "Intro Algorithms"
    );
    let n: i64 = db
        .conn
        .query_row("SELECT COUNT(*) FROM courses", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2);
    db.record_source_url(
        "UConn",
        "https://catalog.uconn.edu/cse2100",
        Some("CSE 2100"),
        "course",
    )
    .unwrap();
    let n: i64 = db
        .conn
        .query_row("SELECT COUNT(*) FROM source_urls", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
}

// ---- test_export_parquet.py

#[test]
fn export_parquet_row_count() {
    use parquet::file::reader::{FileReader, SerializedFileReader};
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    db.insert_course(&course_in("UConn", "CSE 2100", "Data Structures"))
        .unwrap();
    let mut c = course_in("MIT", "EECS 6006", "Intro Algorithms");
    c.credits = json!(12);
    db.insert_course(&c).unwrap();
    let out = tmp.path().join("courses.parquet");
    let n = db
        .export_to_parquet(out.to_str().unwrap(), None, false)
        .unwrap();
    assert_eq!(n, 2);
    let rd = SerializedFileReader::new(std::fs::File::open(&out).unwrap()).unwrap();
    assert_eq!(rd.metadata().file_metadata().num_rows(), 2);
    assert!(
        rd.metadata()
            .file_metadata()
            .schema_descr()
            .columns()
            .iter()
            .any(|c| c.name() == "university")
    );
}

// ---- test_url_capture.py

#[test]
fn course_url_field_and_dict_export() {
    let mut c = course("CS 101");
    assert!(c.catalog_url.is_none(), "optional");
    c.catalog_url = Some("https://example.com/courses/cs-101".into());
    assert_eq!(
        c.to_dict()["catalog_url"],
        "https://example.com/courses/cs-101"
    );
}

#[test]
fn database_stores_url() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    let mut c = course("CS 101");
    c.catalog_url = Some("https://catalog.testu.edu/cs-101".into());
    db.insert_course(&c).unwrap();
    assert_eq!(
        db.get_course("TestU", "CS 101").unwrap().unwrap()["catalog_url"],
        "https://catalog.testu.edu/cs-101"
    );
}

#[test]
fn url_capture_in_jsonl_export() {
    let mut c = course("CS 101");
    c.catalog_url = Some("https://catalog.testu.edu/cs-101".into());
    let line = coursecrusader::pyjson::dumps(&c.to_dict(), true, None);
    let back: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(back["catalog_url"], "https://catalog.testu.edu/cs-101");
}

// ---- test_scraper_contract.py

#[test]
fn contract_required_fields_and_validate() {
    let c = Course::new(
        "ContractU",
        "CSE 2100",
        "Data Structures",
        "Trees, graphs, hashing.",
        json!(3),
        "Undergraduate",
        "CSE",
    );
    assert!(c.last_updated.as_deref().is_some_and(|s| !s.is_empty()));
    let (ok, errs) = c.validate();
    assert!(ok, "{errs:?}");
    let bad = Course::new(
        "ContractU",
        "CSE 1010",
        "Intro",
        "Basics",
        json!(3),
        "Undergraduate",
        "",
    );
    let (ok, errs) = bad.validate();
    assert!(!ok);
    assert!(errs.iter().any(|e| e.contains("department")));
}

#[test]
fn infer_level_edges() {
    for (id, want) in [
        ("CSE 1000", "Undergraduate"),
        ("CSE 1999", "Undergraduate"),
        ("CSE 2000", "Undergraduate"),
        ("CSE 2999", "Undergraduate"),
        ("MATH 101", "Undergraduate"),
        ("CSE 5100", "Graduate"),
        ("CSE 9999", "Graduate"),
        ("GRAD", "Unknown"),
        ("", "Unknown"),
    ] {
        assert_eq!(Course::infer_level(id), want, "{id:?}");
    }
}

// ---- test_scraper_readiness.py

#[test]
fn every_scraper_has_explicit_status() {
    let rows = scrapers::readiness_matrix();
    assert!(rows.len() >= 10);
    for (name, _, status) in &rows {
        assert!(status == "READY" || status == "STUB", "{name}");
    }
    let by: std::collections::HashMap<_, _> = rows
        .iter()
        .map(|(n, _, s)| (n.as_str(), s.as_str()))
        .collect();
    assert_eq!(by["asu"], "STUB");
    assert_eq!(by["uconn"], "READY");
}

#[test]
fn status_md_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let path = scrapers::write_status_md(Some(&tmp.path().join("SCRAPER_STATUS.md"))).unwrap();
    let body = std::fs::read_to_string(path).unwrap();
    assert!(body.contains("| key |") && body.contains("READY") && body.contains("STUB"));
}

// ---- test_mit_scraper.py

#[test]
fn infer_mit_level() {
    for n in ["6.001", "STS.499", "4.100", "1.00", "1.A05"] {
        assert_eq!(Spider::infer_mit_level(n), "Undergraduate", "{n}");
    }
    for n in ["21A.500", "18.901", "CMS.600", "1.563", "18.S997"] {
        assert_eq!(Spider::infer_mit_level(n), "Graduate", "{n}");
    }
    for n in ["NoDot", "1.ABC"] {
        assert_eq!(Spider::infer_mit_level(n), "Unknown", "{n}");
    }
}

// ---- test_robots_politeness.py

#[test]
fn robots_obey_enabled_and_delay_default() {
    let tmp = tempfile::tempdir().unwrap();
    let opts = CrawlOptions::new(tmp.path().join("o.jsonl"), Format::Jsonl);
    assert!(opts.obey_robots, "robots.txt is obeyed by default");
    assert!(USER_AGENT.contains("coursecrusader") || USER_AGENT.to_lowercase().contains("course"));
    let r = Robots::parse("User-agent: *\nDisallow: /disallowed\n");
    assert!(!r.allowed(USER_AGENT, "/disallowed"));
    assert!(r.allowed(USER_AGENT, "/ok"));
}

// ---- test_sqlite_pipeline.py (driven through the real crawler + saved fixture pages)

#[test]
fn sqlite_pipeline_upserts_and_records_scrape_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("parity/fixtures/scrape/uconn");
    let db_path = tmp.path().join("courses.db");
    let mut opts = CrawlOptions::new(tmp.path().join("o.jsonl"), Format::Jsonl);
    opts.db_path = Some(db_path.clone());
    opts.fixtures = Some(fixtures);
    let first = crawl(scrapers::get("uconn").unwrap(), &opts).unwrap();
    assert!(first.added >= 1);
    let second = crawl(scrapers::get("uconn").unwrap(), &opts).unwrap();
    assert_eq!(
        second.added, 0,
        "re-running updates rather than duplicating"
    );
    assert_eq!(second.updated, first.added);
    let db = CourseDatabase::open(&db_path).unwrap();
    let (added, updated): (i64, i64) = db
        .conn
        .query_row(
            "SELECT courses_added, courses_updated FROM scrape_metadata ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(added + updated >= 1);
}

// ---- test_integration.py (database / end-to-end workflow parts)

#[test]
fn database_create_and_query() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    db.insert_course(&Course::new(
        "TestU",
        "CS 101",
        "Intro to CS",
        "Introduction to computer science",
        json!(3),
        "Undergraduate",
        "Computer Science",
    ))
    .unwrap();
    db.insert_course(&Course::new(
        "TestU",
        "CS 102",
        "Data Structures",
        "Introduction to data structures",
        json!(3),
        "Undergraduate",
        "Computer Science",
    ))
    .unwrap();
    assert_eq!(db.get_courses_by_university("TestU").unwrap().len(), 2);
    let rows = db
        .search_courses("data", Some("TestU"), 50, 0)
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["course_id"], "CS 102");
}

#[test]
fn database_statistics() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db_in(tmp.path());
    for i in 0..5 {
        db.insert_course(&Course::new(
            "TestU",
            format!("CS {}", 100 + i),
            format!("Course {i}"),
            "Test course",
            json!(3),
            "Undergraduate",
            "CS",
        ))
        .unwrap();
    }
    let s = db.get_statistics().unwrap();
    assert_eq!(s["total_courses"], 5);
    assert!(s["by_university"].get("TestU").is_some());
}

#[test]
fn jsonl_to_database_workflow() {
    let tmp = tempfile::tempdir().unwrap();
    let jsonl = tmp.path().join("courses.jsonl");
    let db_path = tmp.path().join("courses.db");
    let rows = [
        json!({"university":"TestU","course_id":"CS 101","title":"Intro to CS","description":"Introduction","credits":3,"level":"Undergraduate","department":"CS"}),
        json!({"university":"TestU","course_id":"CS 102","title":"Data Structures","description":"Data structures","credits":3,"level":"Undergraduate","department":"CS"}),
    ];
    std::fs::write(
        &jsonl,
        rows.iter()
            .map(|r| r.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    let n = coursecrusader::database::import_jsonl_to_db(
        jsonl.to_str().unwrap(),
        db_path.to_str().unwrap(),
    )
    .unwrap();
    assert_eq!(n, 2);
    let db = CourseDatabase::open(&db_path).unwrap();
    assert_eq!(db.get_courses_by_university("TestU").unwrap().len(), 2);
    assert_eq!(
        db.search_courses("Data", None, 50, 0).unwrap().rows.len(),
        1
    );
}

// ---- test_ingest_pdf.py

#[test]
fn fixture_pdf_yields_courses_and_invalid_pdf_errors() {
    use coursecrusader::pdf_parser::PdfCatalogParser;
    let p = PdfCatalogParser::new();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pdfs/sample_catalog.pdf");
    let text = p.parse_pdf_file(path.to_str().unwrap()).unwrap();
    assert!(!text.trim().is_empty());
    let chunks = p.split_into_courses(&text, None).unwrap();
    assert!(!chunks.is_empty());
    let mut found = 0;
    for ch in chunks {
        if let Some(d) = p.extract_course_from_text(&ch) {
            let c = Course::new(
                "UConn",
                &d.course_id,
                &d.title,
                if d.description.is_empty() {
                    d.title.clone()
                } else {
                    d.description.clone()
                },
                d.credits.unwrap_or(json!(3)),
                Course::infer_level(&d.course_id),
                "CSE",
            );
            if c.validate().0 {
                found += 1;
            }
        }
    }
    assert!(found >= 1);
    assert!(p.parse_pdf_bytes(b"not a pdf at all!!!").is_err());
}
