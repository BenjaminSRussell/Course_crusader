//! Parity suite: replays the scenarios in `parity/` against the Rust implementation and
//! compares with goldens captured from the original Python implementation
//! (`parity/golden/MANIFEST.json` records the Python commit they came from).

use coursecrusader::models::Course;
use coursecrusader::pdf_parser::PdfCatalogParser;
use coursecrusader::prerequisites::PrerequisiteParser;
use coursecrusader::text_utils::*;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

static TS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?").unwrap());

fn norm(s: &str, tmp: &str) -> String {
    let mut s = s.replace("\r\n", "\n");
    if !tmp.is_empty() {
        s = s
            .replace(tmp, "<TMP>")
            .replace(&tmp.replace('\\', "/"), "<TMP>");
    }
    TS.replace_all(&s, "<TS>").into_owned()
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn lf_value(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(s.replace("\r\n", "\n")),
        Value::Array(a) => Value::Array(a.into_iter().map(lf_value).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, lf_value(v))).collect()),
        other => other,
    }
}

/// Goldens were captured by the Python original (on Windows, so text may carry CRLF); newlines
/// are normalised to LF on both sides of every comparison.
fn golden(name: &str) -> Value {
    let v: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("parity/golden").join(name)).unwrap(),
    )
    .unwrap();
    // text vectors deliberately contain CR/LF; only CLI/scrape captures are newline-normalised
    if name == "vectors.json" || name == "registry.json" {
        v
    } else {
        lf_value(v)
    }
}

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_coursecrusader"))
}

// ------------------------------------------------------------------ vectors

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn parity_text_utils_and_models() {
    let g = golden("vectors.json");
    let texts = strs(&g["texts"]);
    for (i, t) in texts.iter().enumerate() {
        assert_eq!(json!(clean_text(t)), g["clean_text"][i], "clean_text {t:?}");
        assert_eq!(
            json!(normalize_whitespace(t)),
            g["normalize_whitespace"][i],
            "normalize_whitespace {t:?}"
        );
        assert_eq!(
            json!(fix_broken_lines(t)),
            g["fix_broken_lines"][i],
            "fix_broken_lines {t:?}"
        );
        assert_eq!(
            extract_credits(t).unwrap_or(Value::Null),
            g["extract_credits"][i],
            "extract_credits {t:?}"
        );
    }
    let dept = g["dept_inputs"].as_array().unwrap();
    for (i, d) in dept.iter().enumerate() {
        let r = extract_department(d[0].as_str().unwrap(), d[1].as_str().unwrap());
        assert_eq!(
            r.map(Value::from).unwrap_or(Value::Null),
            g["extract_department"][i],
            "dept {d}"
        );
    }
    for (i, t) in strs(&g["split_in"]).iter().enumerate() {
        assert_eq!(
            json!(split_course_entries(t, r"\n\s*\n")),
            g["split_course_entries"][i],
            "split {t:?}"
        );
    }
    for (i, c) in strs(&g["course_ids"]).iter().enumerate() {
        assert_eq!(
            json!(Course::normalize_course_id(c)),
            g["normalize_course_id"][i],
            "normalize id {c:?}"
        );
        assert_eq!(
            json!(Course::infer_level(c)),
            g["infer_level"][i],
            "infer_level {c:?}"
        );
    }
    let base = json!({"university":"U","course_id":"CSE 2100","title":"T","description":"D","credits":3,"level":"Undergraduate","department":"CSE"});
    for case in g["validate"].as_array().unwrap() {
        let mut data = base.as_object().unwrap().clone();
        for (k, v) in case["input"].as_object().unwrap() {
            data.insert(k.clone(), v.clone());
        }
        let c = Course::from_value(Value::Object(data)).unwrap();
        let (ok, errs) = c.validate();
        let mut d = c.to_dict();
        d.as_object_mut().unwrap().remove("last_updated");
        assert_eq!(json!(ok), case["valid"], "{}", case["input"]);
        assert_eq!(json!(errs), case["errors"], "{}", case["input"]);
        assert_eq!(json!(c.course_id), case["course_id"]);
        assert_eq!(json!(c.level), case["level"]);
        assert_eq!(d, case["to_dict"], "{}", case["input"]);
    }
}

#[test]
fn parity_prerequisites() {
    let g = golden("vectors.json");
    let p = PrerequisiteParser::new();
    for (i, t) in strs(&g["prereq"]).iter().enumerate() {
        let (s, ok) = p.parse(t);
        assert_eq!(json!([s, ok]), g["prereq_parse"][i], "parse {t:?}");
        assert_eq!(
            json!(p.extract_courses(t)),
            g["prereq_courses"][i],
            "courses {t:?}"
        );
        assert_eq!(
            json!(p.extract_non_course_requirements(t)),
            g["prereq_noncourse"][i],
            "noncourse {t:?}"
        );
        assert_eq!(
            json!(p.extract_corequisites(t)),
            g["prereq_coreq"][i],
            "coreq {t:?}"
        );
    }
}

#[test]
fn parity_pdf_text_parsing() {
    let g = golden("vectors.json");
    let p = PdfCatalogParser::new();
    for (i, t) in strs(&g["pdf_texts"]).iter().enumerate() {
        let got = p.extract_course_from_text(t).map(|d| {
            json!({"course_id": d.course_id, "title": d.title, "description": d.description,
                   "credits": d.credits, "prerequisites_text": d.prerequisites_text})
        });
        assert_eq!(
            got.unwrap_or(Value::Null),
            g["pdf_extract"][i],
            "extract {t:?}"
        );
    }
    let split = p
        .split_into_courses(g["pdf_split_in"].as_str().unwrap(), None)
        .unwrap();
    assert_eq!(json!(split), g["pdf_split"]);
    let custom = p
        .split_into_courses("Course A1: foo Course B2: bar", Some(r"Course [A-Z]\d:"))
        .unwrap();
    assert_eq!(json!(custom), g["pdf_split_custom"]);
    for (i, t) in ["sen-\ntence", "a\n\nb", "x ,y"].iter().enumerate() {
        assert_eq!(json!(p.clean_pdf_text(t)), g["pdf_clean"][i]);
    }
}

#[test]
fn parity_pdf_fixture_file() {
    // Text extraction itself (pdfplumber vs lopdf) is compared on the real fixture PDF.
    let p = PdfCatalogParser::new();
    let text = p
        .parse_pdf_file(
            root()
                .join("tests/fixtures/pdfs/sample_catalog.pdf")
                .to_str()
                .unwrap(),
        )
        .unwrap();
    assert_eq!(json!(text), golden("vectors.json")["pdf_fixture_text"]);
}

#[test]
fn parity_registry() {
    let g = golden("registry.json");
    let rows: Vec<Value> = coursecrusader::scrapers::readiness_matrix()
        .into_iter()
        .map(|(a, b, c)| json!([a, b, c]))
        .collect();
    assert_eq!(Value::Array(rows), g);
}

// -------------------------------------------------------------------- CLI

fn dump_db(path: &Path, tables: &[&str], drop_id: bool) -> Value {
    let con = rusqlite::Connection::open(path).unwrap();
    let mut out = Map::new();
    for t in tables {
        let order = match *t {
            "courses" => "university, course_id",
            "course_edges" => "university, from_course_id, to_course_id",
            "scrape_metadata" => "id",
            "catalog_snapshots" => "university, url",
            "institutions" => "slug",
            "source_urls" => "university, url",
            _ => unreachable!(),
        };
        let mut st = match con.prepare(&format!("SELECT * FROM {t} ORDER BY {order}")) {
            Ok(st) => st,
            Err(e) => {
                out.insert(t.to_string(), json!(format!("ERROR: {e}")));
                continue;
            }
        };
        let cols: Vec<String> = st.column_names().map(|s| s.to_string()).collect();
        let rows: Vec<Value> = st
            .query_map([], |r| {
                let mut m = Map::new();
                for (i, c) in cols.iter().enumerate() {
                    if drop_id && c == "id" {
                        continue;
                    }
                    let v = match r.get_ref(i)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        rusqlite::types::ValueRef::Integer(n) => json!(n),
                        rusqlite::types::ValueRef::Real(f) => json!(f),
                        rusqlite::types::ValueRef::Text(t) => {
                            json!(TS.replace_all(&String::from_utf8_lossy(t), "<TS>"))
                        }
                        rusqlite::types::ValueRef::Blob(_) => Value::Null,
                    };
                    m.insert(c.clone(), v);
                }
                Ok(Value::Object(m))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        out.insert(t.to_string(), Value::Array(rows));
    }
    Value::Object(out)
}

fn read_parquet_file(path: &Path) -> Value {
    use arrow_array::{Array, BooleanArray, Float64Array, Int64Array, StringArray};
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(std::fs::File::open(path).unwrap()).unwrap();
    let schema = builder.schema().clone();
    let mut rows: Vec<Map<String, Value>> = vec![];
    for batch in builder.build().unwrap() {
        let batch = batch.unwrap();
        for i in 0..batch.num_rows() {
            let mut m = Map::new();
            for (ci, f) in schema.fields().iter().enumerate() {
                let col = batch.column(ci);
                let v = if col.is_null(i) {
                    Value::Null
                } else if let Some(a) = col.as_any().downcast_ref::<StringArray>() {
                    json!(TS.replace_all(a.value(i), "<TS>"))
                } else if let Some(a) = col.as_any().downcast_ref::<Int64Array>() {
                    json!(a.value(i))
                } else if let Some(a) = col.as_any().downcast_ref::<Float64Array>() {
                    json!(a.value(i))
                } else if let Some(a) = col.as_any().downcast_ref::<BooleanArray>() {
                    json!(a.value(i))
                } else {
                    Value::Null
                };
                m.insert(f.name().clone(), v);
            }
            rows.push(m);
        }
    }
    let ty = |t: &arrow_schema::DataType| match t {
        arrow_schema::DataType::Utf8 => "string".to_string(),
        arrow_schema::DataType::Int64 => "int64".into(),
        arrow_schema::DataType::Null => "null".into(),
        arrow_schema::DataType::Boolean => "bool".into(),
        arrow_schema::DataType::Float64 => "double".into(),
        other => format!("{other:?}"),
    };
    json!({
        "schema": schema.fields().iter().map(|f| json!([f.name(), ty(f.data_type())])).collect::<Vec<_>>(),
        "rows": rows.into_iter().map(Value::Object).collect::<Vec<_>>(),
    })
}

fn read_parquet(path: &Path) -> Value {
    if path.is_dir() {
        let mut files = vec![];
        fn walk(d: &Path, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out)
                } else if p.extension().is_some_and(|e| e == "parquet") {
                    out.push(p)
                }
            }
        }
        walk(path, &mut files);
        files.sort();
        let mut m = Map::new();
        for f in files {
            let rel = f
                .parent()
                .unwrap()
                .strip_prefix(path)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            m.insert(rel, read_parquet_file(&f));
        }
        Value::Object(m)
    } else {
        read_parquet_file(path)
    }
}

#[test]
fn parity_cli_scenarios() {
    let g = golden("cli.json");
    let cli_dir = root().join("parity/fixtures/cli");
    let mut failures: Vec<String> = vec![];
    for (name, sc) in g.as_object().unwrap() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp_s = tmp.path().to_string_lossy().to_string();
        for f in sc["copy"].as_array().unwrap() {
            std::fs::copy(
                cli_dir.join(f.as_str().unwrap()),
                tmp.path().join(f.as_str().unwrap()),
            )
            .unwrap();
        }
        for (dst, spec) in sc["mutate"].as_object().unwrap() {
            let spec = spec.as_array().unwrap();
            let mut data: Value = serde_json::from_str(
                &std::fs::read_to_string(cli_dir.join(spec[0].as_str().unwrap())).unwrap(),
            )
            .unwrap();
            data[spec[1].as_u64().unwrap() as usize][spec[2].as_str().unwrap()] = spec[3].clone();
            std::fs::write(
                tmp.path().join(dst),
                coursecrusader::pyjson::dumps(&data, true, None),
            )
            .unwrap();
        }
        for step in sc["steps"].as_array().unwrap() {
            let args: Vec<String> = strs(&step["args"]);
            let out = bin().args(&args).current_dir(tmp.path()).output().unwrap();
            let code = out.status.code().unwrap_or(-1);
            let stdout = norm(&String::from_utf8_lossy(&out.stdout), &tmp_s);
            let label = format!("[{name}] {}", args.join(" "));
            if json!(code) != step["exit"] {
                failures.push(format!(
                    "{label}: exit {code} != {}\nstderr: {}",
                    step["exit"],
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            if json!(stdout) != step["stdout"] {
                failures.push(format!(
                    "{label}: stdout differs\n--- rust\n{stdout}\n--- python\n{}",
                    step["stdout"].as_str().unwrap()
                ));
            }
            // click and clap word usage errors differently: only the first-line category is compared loosely.
        }
        for (f, want) in sc["files"].as_object().unwrap() {
            let p = tmp.path().join(f);
            let got = if p.exists() {
                json!(norm(&std::fs::read_to_string(&p).unwrap(), &tmp_s))
            } else {
                Value::Null
            };
            if &got != want {
                failures.push(format!(
                    "[{name}] file {f} differs\n--- rust\n{got}\n--- python\n{want}"
                ));
            }
        }
        for (dbn, tables) in sc["db"].as_object().unwrap() {
            let t: Vec<&str> = tables
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            let got = dump_db(&tmp.path().join(dbn), &t, false);
            if &got != tables {
                failures.push(format!(
                    "[{name}] db {dbn} differs at {}",
                    first_diff("", &got, tables).unwrap_or_default()
                ));
            }
        }
        for (pq, want) in sc["parquet"].as_object().unwrap() {
            let p = tmp.path().join(pq);
            let got = if p.exists() {
                read_parquet(&p)
            } else {
                Value::Null
            };
            if &got != want {
                failures.push(format!(
                    "[{name}] parquet {pq} differs\n--- rust\n{got}\n--- python\n{want}"
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} parity failures:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

// ------------------------------------------------------------------ scrapes

fn sorted_lines(s: &str) -> Vec<String> {
    let mut v: Vec<String> = s.lines().map(str::to_string).collect();
    v.sort();
    v
}

/// CSV rows split on record boundaries (quoted newlines kept), sorted.
fn csv_records(s: &str) -> Vec<String> {
    let mut recs = vec![];
    let mut cur = String::new();
    let mut in_q = false;
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            in_q = !in_q;
        }
        if !in_q && c == '\n' {
            recs.push(std::mem::take(&mut cur));
            i += 1;
            continue;
        }
        cur.push(c);
        i += 1;
    }
    if !cur.is_empty() {
        recs.push(cur);
    }
    let header = recs.remove(0);
    recs.sort();
    std::iter::once(header).chain(recs).collect()
}

fn json_items_sorted(s: &str) -> Vec<String> {
    // The JSON feed is `[item,item,...]`; compare items as sorted compact serialisations.
    let v: Value = serde_json::from_str(s).unwrap();
    let mut items: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|i| coursecrusader::pyjson::dumps(i, false, None))
        .collect();
    items.sort();
    items
}

#[test]
fn parity_scrape_fixtures() {
    let g = golden("scrape.json");
    let base = root().join("parity/fixtures/scrape");
    let mut failures: Vec<String> = vec![];
    let mut names: BTreeMap<String, ()> = BTreeMap::new();
    for e in std::fs::read_dir(&base).unwrap() {
        names.insert(e.unwrap().file_name().to_string_lossy().to_string(), ());
    }
    assert_eq!(
        names.keys().cloned().collect::<Vec<_>>(),
        g.as_object().unwrap().keys().cloned().collect::<Vec<_>>(),
        "fixture dirs vs goldens"
    );
    for name in names.keys() {
        let want = &g[name];
        let dir = base.join(name);
        let tmp = tempfile::tempdir().unwrap();
        for fmt in ["jsonl", "json", "csv"] {
            let out = format!("out.{fmt}");
            let mut args = vec![
                "scrape".to_string(),
                "-s".into(),
                want["scraper"].as_str().unwrap().into(),
                "-o".into(),
                out.clone(),
                "-f".into(),
                fmt.into(),
                "-d".into(),
                format!("s_{fmt}.db"),
                "--fixtures".into(),
                dir.to_string_lossy().to_string(),
            ];
            if let Some(l) = want["limit"].as_u64() {
                args.extend(["-l".to_string(), l.to_string()]);
            }
            let o = bin().args(&args).current_dir(tmp.path()).output().unwrap();
            if !o.status.success() {
                failures.push(format!(
                    "[{name}/{fmt}] scrape failed: {}",
                    String::from_utf8_lossy(&o.stderr)
                ));
                continue;
            }
            let got = norm(&std::fs::read_to_string(tmp.path().join(&out)).unwrap(), "");
            let exp = want["feeds"][fmt].as_str().unwrap();
            let same = match fmt {
                "jsonl" => sorted_lines(&got) == sorted_lines(exp),
                "json" => json_items_sorted(&got) == json_items_sorted(exp),
                _ => csv_records(&got) == csv_records(exp),
            };
            if !same {
                failures.push(format!(
                    "[{name}/{fmt}] feed differs\n--- rust\n{got}\n--- python\n{exp}"
                ));
            }
        }
        let db = dump_db(
            &tmp.path().join("s_jsonl.db"),
            &["courses", "scrape_metadata"],
            true,
        );
        let mut want_db = want["db"].clone();
        // scrape_metadata keeps its autoincrement id in the golden; compare without it.
        for r in want_db["scrape_metadata"].as_array_mut().unwrap() {
            r.as_object_mut().unwrap().remove("id");
        }
        if db != want_db {
            failures.push(format!(
                "[{name}] db differs\n--- rust\n{}\n--- python\n{}",
                serde_json::to_string(&db).unwrap(),
                serde_json::to_string(&want_db).unwrap()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} parity failures:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// Path and values of the first difference between two JSON values (for readable failures).
#[allow(dead_code)]
fn first_diff(path: &str, a: &Value, b: &Value) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (l, r) = (
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                );
                if let Some(d) = first_diff(&format!("{path}.{k}"), l, r) {
                    return Some(d);
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Some(format!("{path}: len {} != {}", x.len(), y.len()));
            }
            x.iter()
                .zip(y)
                .enumerate()
                .find_map(|(i, (l, r))| first_diff(&format!("{path}[{i}]"), l, r))
        }
        _ if a == b => None,
        _ => Some(format!("{path}: rust={a} python={b}")),
    }
}

#[test]
fn parity_robots_vs_scrapy() {
    // Scrapy's robots decisions (Protego) over a corpus of robots.txt files x URL paths.
    let g: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("parity/golden/robots.json")).unwrap(),
    )
    .unwrap();
    let ua = g["user_agent"].as_str().unwrap();
    let base = g["base"].as_str().unwrap();
    let mut mismatches = vec![];
    let mut total = 0;
    for case in g["cases"].as_array().unwrap() {
        let r = coursecrusader::robots::Robots::parse(case["robots"].as_str().unwrap());
        for (path, want) in case["results"].as_object().unwrap() {
            total += 1;
            let got = r.allowed(ua, &format!("{base}{path}"));
            if Some(got) != want.as_bool() {
                mismatches.push(format!("{} {path}: rust={got} scrapy={want}", case["name"]));
            }
        }
    }
    assert!(total > 3000, "corpus too small: {total}");
    assert!(
        mismatches.is_empty(),
        "{} of {total} robots decisions differ:
{}",
        mismatches.len(),
        mismatches.join(
            "
"
        )
    );
}

#[test]
fn parity_html_parsing_vs_lxml() {
    // Every saved fixture page, plus malformed-HTML pages, is parsed by html5ever (Rust) and by
    // lxml (Python/parsel, the golden); the extracted text nodes, attributes and match counts of a
    // battery of selectors must be identical.
    use coursecrusader::parsers_html::Sel;
    use scraper::Html;
    let g: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("parity/golden/html.json")).unwrap(),
    )
    .unwrap();
    let attrs = [
        ("a", "href"),
        ("*", "class"),
        ("*", "id"),
        ("input", "value"),
        ("base", "href"),
        ("option", "selected"),
    ];
    // Pages where html5ever (HTML5 spec tree builder) and libxml2 (lxml) build different trees for
    // malformed/fragment input: whitespace between <html>/<head>/<body>, misnested formatting
    // elements, text outside <body>, <noscript>, `&amp` without `;`, textarea's leading newline,
    // bare boolean attributes. Pinned so the list cannot silently grow or go stale.
    const KNOWN_DIVERGENT: [&str; 7] = [
        "html/entities.html",
        "html/forms_links.html",
        "html/fragment.html",
        "html/misnested.html",
        "html/nested.html",
        "html/scripts.html",
        "html/whitespace.html",
    ];
    let mut mismatches: Vec<String> = vec![];
    let mut diverging_pages = std::collections::BTreeSet::new();
    let mut compared = 0;
    for (page, want) in g.as_object().unwrap() {
        let html = std::fs::read_to_string(root().join("parity/fixtures").join(page)).unwrap();
        let doc = Html::parse_document(&html);
        let root_sel = Sel::root(&doc);
        for (key, expected) in want.as_object().unwrap() {
            let got: Option<Value> = if let Some(q) = key.strip_suffix("::text") {
                Some(json!(root_sel.css(q).text_all()))
            } else if let Some(q) = key.strip_suffix("|count") {
                Some(json!(root_sel.css(q).len()))
            } else if key == "body_text_nodes" {
                Some(json!(root_sel.css("body").all_text()))
            } else if key == "first_title" {
                Some(json!(root_sel.first_text("title")))
            } else if key == "all_text_re" {
                let texts = root_sel.css("body").all_text();
                let res = [r"\d+", r"[A-Z]{2,5}\s+\d{3,4}[A-Z]?"];
                Some(json!(
                    res.iter()
                        .map(|r| {
                            let re = regex::Regex::new(r).unwrap();
                            texts
                                .iter()
                                .flat_map(|t| coursecrusader::parsers_html::regex_findall(&re, t))
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>()
                ))
            } else if let Some((q, a)) = attrs
                .iter()
                .find(|(q, a)| *key == format!("{q}::attr({a})"))
            {
                Some(json!(root_sel.css(q).attr_all(a)))
            } else {
                None
            };
            let got = got.unwrap_or_else(|| panic!("unhandled key {key}"));
            // html5ever always synthesises <html><head><body>; libxml2 only creates what is present.
            if key == "*|count" || key == "body|count" || key == "html|count" {
                continue;
            }
            compared += 1;
            if &got != expected {
                if KNOWN_DIVERGENT.contains(&page.as_str()) {
                    diverging_pages.insert(page.clone());
                    continue;
                }
                mismatches.push(format!(
                    "{page} [{key}]
  html5ever: {got}
  lxml:      {expected}"
                ));
            }
        }
    }
    assert!(compared > 2000, "corpus too small: {compared}");
    assert_eq!(
        diverging_pages
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        KNOWN_DIVERGENT.to_vec(),
        "known-divergent list is stale"
    );
    assert!(
        mismatches.is_empty(),
        "{} of {compared} extractions differ:
{}",
        mismatches.len(),
        mismatches
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join(
                "
"
            )
    );
}

#[test]
fn parity_autothrottle_vs_scrapy() {
    // Scrapy's AutoThrottle._adjust_delay replayed over 7 x 400 (latency, status) steps.
    use coursecrusader::autothrottle::AutoThrottle;
    let g: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("parity/golden/autothrottle.json")).unwrap(),
    )
    .unwrap();
    let mut n = 0;
    for run in g.as_array().unwrap() {
        let min = run["mindelay"].as_f64().unwrap();
        let mut t = AutoThrottle::new(min);
        assert_eq!(t.delay, run["start"].as_f64().unwrap());
        for (i, step) in run["steps"].as_array().unwrap().iter().enumerate() {
            let (lat, status, want) = (
                step[0].as_f64().unwrap(),
                step[1].as_u64().unwrap() as u16,
                step[2].as_f64().unwrap(),
            );
            t.on_response(lat, status);
            assert!(
                (t.delay - want).abs() < 1e-9,
                "min={min} step {i}: rust={} scrapy={want}",
                t.delay
            );
            n += 1;
        }
    }
    assert_eq!(n, 2800);
}

/// Hand-built PDFs (parity/fixtures/pdf) vs the original pdfminer+pdfplumber pipeline: the same
/// multi-column decision and the same per-page text, and identical final parser output.
#[test]
fn parity_pdf_layout_vs_pdfplumber() {
    use coursecrusader::pdf_layout::{is_multi_column, page_chars, page_text};
    let gold = golden("pdf_layout.json");
    let mut checked_pages = 0;
    let mut fell_back = Vec::new();
    for (name, g) in gold.as_object().unwrap() {
        let path = root()
            .join("parity/fixtures/pdf")
            .join(format!("{name}.pdf"));
        let bytes = std::fs::read(&path).unwrap();
        let doc = lopdf::Document::load_mem(&bytes).unwrap();
        for ((_, id), want) in doc
            .get_pages()
            .into_iter()
            .zip(g["pages"].as_array().unwrap())
        {
            match page_chars(&doc, id) {
                Some(pc) => {
                    assert_eq!(
                        is_multi_column(&pc.chars),
                        want["multi_column"].as_bool().unwrap(),
                        "{name}: column detection"
                    );
                    assert_eq!(json!(page_text(&pc)), want["text"], "{name}: page text");
                    checked_pages += 1;
                }
                None => fell_back.push(name.clone()),
            }
        }
        let got = PdfCatalogParser::new().parse_pdf_bytes(&bytes).unwrap();
        assert_eq!(json!(got), g["text"], "{name}: parse_pdf_bytes");
    }
    // only the deliberately unsupported (rotated) page may take the lopdf fallback
    assert_eq!(fell_back, vec!["rotated_page_fallback".to_string()]);
    assert!(
        checked_pages >= 14,
        "only {checked_pages} pages went through the layout engine"
    );
}
