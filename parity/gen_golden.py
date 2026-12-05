"""Generate parity goldens from the ORIGINAL Python implementation.

Run once against the Python code (commit recorded in golden/MANIFEST.json); the
Rust test-suite (`tests/parity.rs`) replays the same scenarios against the Rust
binary and compares to these files. This script is deleted together with the
Python package once parity is green (it stays available in git history).

    python parity/gen_golden.py
"""
import hashlib
import io
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO))
PARITY = REPO / "parity"
GOLDEN = PARITY / "golden"
FIX = PARITY / "fixtures"
GOLDEN.mkdir(exist_ok=True)

TS_RE = re.compile(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?")


def norm(text: str, tmp: str = "") -> str:
    if tmp:
        text = text.replace(tmp, "<TMP>").replace(tmp.replace("\\", "/"), "<TMP>")
    return TS_RE.sub("<TS>", text)


# ------------------------------------------------------------------ fixtures
def make_cli_fixtures():
    d = FIX / "cli"
    d.mkdir(parents=True, exist_ok=True)
    TSV = "2024-01-01T00:00:00Z"

    def c(u, cid, title, desc, credits, level, dept, **kw):
        row = dict(university=u, course_id=cid, title=title, description=desc, credits=credits,
                   level=level, department=dept)
        row.update(kw)
        row["last_updated"] = TSV
        return row

    rows = [
        c("UConn", "CSE 1010", "Introduction to Computing", "Basics of programming and problem solving.", 4, "Undergraduate", "CSE", offerings=["Fall", "Spring"]),
        c("UConn", "CSE 2100", "Data Structures", "Trees, graphs and hashing algorithms.", 3, "Undergraduate", "CSE",
          prerequisites={"and": ["CSE 1010"]}, prerequisites_text="CSE 1010", prerequisites_parsed=True,
          corequisites=["MATH 2210Q"], offerings=["Fall"], catalog_url="https://catalog.uconn.edu/cse2100"),
        c("UConn", "CSE 3500", "Algorithms", "Design and analysis of algorithms. " + "Long description. " * 8, 3.5, "Undergraduate", "CSE",
          prerequisites={"and": ["CSE 2100", {"or": ["MATH 2210Q", "MATH 2410Q"]}]},
          prerequisites_text="CSE 2100 and (MATH 2210Q or MATH 2410Q)", prerequisites_parsed=True,
          corequisites=["CSE 2100", "MATH 1131Q"], offerings=["Spring", "Summer"]),
        c("UConn", "CSE 5099", "Independent Study", "Graduate research.", "1-3", "Graduate", "CSE", offerings=["Year-round"], notes="note"),
        c("UConn", "MATH 1131Q", "Calculus I", "Limits and derivatives.", 4, "Undergraduate", "Mathematics", restrictions="Majors only"),
        c("UConn", "MATH 2210Q", "Linear Algebra", "Matrices; algorithms for linear systems.", 3, "Undergraduate", "Mathematics",
          prerequisites={"or": ["MATH 1131Q", "MATH 1151Q"]}, prerequisites_text="MATH 1131Q or MATH 1151Q", prerequisites_parsed=True),
        c("UConn", "HIST 1000", "Histoire du café", "World history — survey of civilizations. éè", 3, "Undergraduate", "History", prerequisites_text="None", prerequisites_parsed=False),
        c("UConn", "CYC 100", "Cycle A", "Cycle test.", 3, "Undergraduate", "CYC", prerequisites={"and": ["CYC 200"]}, prerequisites_parsed=True, prerequisites_text="CYC 200"),
        c("UConn", "CYC 200", "Cycle B", "Cycle test.", 3, "Undergraduate", "CYC", prerequisites={"and": ["CYC 100"]}, prerequisites_parsed=True, prerequisites_text="CYC 100"),
        c("MIT", "EECS 6006", "Intro to Algorithms", "Algorithms and complexity.", 12, "Undergraduate", "EECS", prerequisites={"and": ["CSE 2100"]}, prerequisites_parsed=True, prerequisites_text="CSE 2100", corequisites=["CSE 2100"]),
        c("MIT", "CSE 2100", "MIT Data Structures", "Different university, same id.", 9, "Undergraduate", "EECS"),
        c("MIT", "EECS 7000", "Weird Level", "Level coerced.", 3, "Weird", "EECS"),
    ]
    for i in range(12):
        rows.append(c("Algo U", f"ALG {101 + i}", f"Algorithms Topic {i}", "A course about algorithms and more algorithms.", 3, "Undergraduate", "ALG"))
    with open(d / "courses.jsonl", "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r) + "\n")
    (d / "courses.json").write_text(json.dumps(rows[:6], indent=1, ensure_ascii=False), encoding="utf-8")
    (d / "wrapped.json").write_text(json.dumps({"courses": rows[6:9]}), encoding="utf-8")
    (d / "a.jsonl").write_text("\n".join(json.dumps(r) for r in rows[:2]) + "\n\n", encoding="utf-8")
    (d / "b.json").write_text(json.dumps(rows[2:4], ensure_ascii=False), encoding="utf-8")
    (d / "single.json").write_text(json.dumps(rows[4]), encoding="utf-8")
    # validation inputs
    bad = [
        c("UConn", "Invalid-123", "T", "d", 3, "Undergraduate", "CSE"),
        c("", "CSE 1000", "", "d", 3, "Undergraduate", "CSE"),
        c("UConn", "CSE 1001", "T", "d", 0, "Undergraduate", "CSE"),
        c("UConn", "CSE 1002", "T", "d", "abc", "Undergraduate", "CSE"),
        c("UConn", "CSE 1003", "T", "d", None, "Undergraduate", "CSE"),
        c("UConn", "CSE 1004", "T", "d", [3], "Undergraduate", "CSE"),
        {"university": "U", "course_id": "CSE 1005"},
        {"university": "U", "course_id": "CSE 1006", "title": "t", "description": "d", "credits": 3, "level": "Undergraduate", "department": "x", "bogus": 1},
        c("UConn", "CSE 1007", "T", "d", "3-4", "Undergraduate", "CSE"),
        c("UConn", "CSE 1008", "T", "d", 3, "Undergraduate", "CSE"),
        c("UConn", "CSE 1009", "T", "d", 3, "Undergraduate", ""),
        c("UConn", "CSE 1010", "T", "d", 3, "Undergraduate", "CSE"),
        c("UConn", "CS 1", "T", "d", 3, "Undergraduate", "CSE"),
        c("UConn", "TOOLONGDEPT 1234", "T", "d", 3, "Undergraduate", "CSE"),
    ]
    (d / "bad.json").write_text(json.dumps(bad), encoding="utf-8")
    (d / "empty.json").write_text("[]", encoding="utf-8")
    (d / "notes.txt").write_text("hello", encoding="utf-8")
    (d / "unknown_key.jsonl").write_text(json.dumps({**rows[0], "bogus": 1}) + "\n", encoding="utf-8")
    (d / "missing_field.jsonl").write_text(json.dumps({"university": "U", "course_id": "CS 101"}) + "\n", encoding="utf-8")
    shutil.copy(REPO / "tests/fixtures/pdfs/sample_catalog.pdf", d / "sample_catalog.pdf")
    (d / "not.pdf").write_bytes(b"not a pdf at all!!!")
    return d


SCENARIOS = [
    {"name": "info", "steps": [["--version"], ["list"], ["status"], ["schema"]]},
    {"name": "import_and_query", "copy": ["courses.jsonl"], "steps": [
        ["import-db", "courses.jsonl", "-d", "t.db"],
        ["import-db", "courses.jsonl", "-d", "t.db"],
        ["db-stats", "-d", "t.db"],
        ["db-stats", "-d", "t.db", "-u", "UConn"],
        ["db-stats", "-d", "t.db", "--university", "Nowhere"],
        ["search", "algorithms", "-d", "t.db"],
        ["search", "algorithms", "-d", "t.db", "-l", "5"],
        ["search", "algorithms", "-d", "t.db", "-u", "MIT"],
        ["search", "nonexistentterm", "-d", "t.db"],
        ["search", "café", "-d", "t.db"],
        ["search", "\"quoted\" structures", "-d", "t.db"],
        ["search", "Data AND", "-d", "t.db"],
        ["search", "   ", "-d", "t.db"],
        ["corequisite", "CSE 2100", "-d", "t.db"],
        ["corequisite", "NOPE 1", "-d", "t.db"],
        ["corequisite", "CSE 2100", "-d", "t.db", "-u", "MIT"],
        ["offered", "Fall", "-d", "t.db"],
        ["offered", "Year-round", "-d", "t.db"],
        ["offered", "Winter", "-d", "t.db"],
        ["offered", "Autumn", "-d", "t.db"],
        ["graph", "-c", "CSE 3500", "-d", "t.db"],
        ["graph", "-c", "CSE 3500", "-d", "t.db", "-f", "dot"],
        ["graph", "-c", "CYC 100", "-d", "t.db", "-u", "UConn"],
        ["graph", "-c", "CSE 3500", "-d", "t.db", "--no-rebuild", "-u", "MIT"],
        ["graph", "-c", "CSE 2100", "-d", "t.db", "--no-rebuild"],
        ["export", "-d", "t.db", "-f", "json", "-o", "out.json"],
        ["export", "-d", "t.db", "-f", "json", "-u", "MIT", "-o", "mit.json"],
    ], "capture": ["out.json", "mit.json"], "db": {"t.db": ["courses", "course_edges", "scrape_metadata", "catalog_snapshots", "institutions", "source_urls"]}},
    {"name": "import_json_variants", "copy": ["courses.json", "single.json", "wrapped.json", "notes.txt"], "steps": [
        ["import-db", "courses.json", "-d", "j.db"],
        ["import-db", "single.json", "-d", "j.db"],
        ["import-db", "notes.txt", "-d", "j.db"],
        ["db-stats", "-d", "j.db"],
    ], "db": {"j.db": ["courses"]}},
    {"name": "merge_validate", "copy": ["a.jsonl", "b.json", "courses.jsonl", "bad.json", "empty.json", "notes.txt", "single.json"], "steps": [
        ["merge", "a.jsonl", "b.json", "-o", "m.json"],
        ["merge", "a.jsonl", "b.json", "single.json", "-o", "m.jsonl"],
        ["merge", "a.jsonl", "notes.txt", "-o", "m2.jsonl"],
        ["merge", "a.jsonl", "-o", "m.txt"],
        ["validate", "courses.jsonl"],
        ["validate", "courses.jsonl", "-l", "3"],
        ["validate", "bad.json"],
        ["validate", "bad.json", "--limit", "5"],
        ["validate", "single.json"],
        ["validate", "empty.json"],
        ["validate", "notes.txt"],
    ], "capture": ["m.json", "m.jsonl", "m2.jsonl", "m.txt"]},
    {"name": "refresh", "copy": ["courses.json", "wrapped.json"], "mutate": {"changed.json": ["courses.json", 0, "title", "Changed Title"]}, "steps": [
        ["refresh", "-d", "r.db", "-u", "UConn", "-i", "courses.json"],
        ["refresh", "-d", "r.db", "-u", "UConn", "-i", "courses.json"],
        ["refresh", "-d", "r.db", "-u", "UConn", "-i", "changed.json", "--url", "file://courses.json"],
        ["refresh", "-d", "r.db", "-u", "UConn", "-i", "changed.json", "--url", "file://courses.json"],
        ["refresh", "-d", "r.db", "-u", "Other", "-i", "wrapped.json"],
        ["db-stats", "-d", "r.db"],
    ], "db": {"r.db": ["courses", "catalog_snapshots"]}},
    {"name": "ingest_pdf", "copy": ["sample_catalog.pdf", "not.pdf"], "steps": [
        ["ingest-pdf", "-u", "UConn", "-f", "sample_catalog.pdf", "-d", "p.db", "-o", "p.jsonl"],
        ["ingest-pdf", "-u", "UConn", "-f", "sample_catalog.pdf", "--department", "CSE"],
        ["ingest-pdf", "-u", "UConn", "-f", "not.pdf"],
        ["search", "history", "-d", "p.db"],
    ], "capture": ["p.jsonl"], "db": {"p.db": ["courses"]}},
    {"name": "errors", "copy": ["unknown_key.jsonl", "missing_field.jsonl"], "steps": [
        ["db-stats", "-d", "missing.db"],
        ["search", "q", "-d", "missing.db"],
        ["import-db", "nothere.jsonl"],
        ["import-db", "unknown_key.jsonl", "-d", "e.db"],
        ["import-db", "missing_field.jsonl", "-d", "e.db"],
        ["scrape", "-s", "nonexistent_u"],
        ["offered", "Fall", "-d", "missing.db"],
    ]},
    {"name": "export_parquet", "copy": ["courses.jsonl"], "steps": [
        ["import-db", "courses.jsonl", "-d", "t.db"],
        ["export", "-d", "t.db", "-o", "all.parquet"],
        ["export", "-d", "t.db", "-u", "MIT", "-o", "mit.parquet"],
        ["export", "-d", "t.db", "-u", "Nowhere", "-o", "empty.parquet"],
        ["export", "-d", "t.db", "-o", "ds", "--partition-by-university"],
        ["export", "-d", "t.db", "-o", "ds2", "-u", "MIT", "--partition-by-university"],
    ], "parquet": ["all.parquet", "mit.parquet", "empty.parquet", "ds", "ds2"]},
]


def dump_db(path: Path, tables):
    con = sqlite3.connect(path)
    con.row_factory = sqlite3.Row
    out = {}
    for t in tables:
        order = {"courses": "university, course_id", "course_edges": "university, from_course_id, to_course_id",
                 "scrape_metadata": "id", "catalog_snapshots": "university, url", "institutions": "slug",
                 "source_urls": "university, url"}[t]
        rows = [dict(r) for r in con.execute(f"SELECT * FROM {t} ORDER BY {order}")]
        for r in rows:
            for k, v in r.items():
                if isinstance(v, str):
                    r[k] = TS_RE.sub("<TS>", v)
        out[t] = rows
    con.close()
    return out


def read_parquet(path: Path):
    import pyarrow.parquet as pq
    p = Path(path)
    if p.is_dir():
        res = {}
        for f in sorted(p.rglob("*.parquet")):
            t = pq.read_table(f)
            res[str(f.parent.relative_to(p)).replace("\\", "/")] = {
                "schema": [[fld.name, str(fld.type)] for fld in t.schema],
                "rows": [{k: (TS_RE.sub("<TS>", v) if isinstance(v, str) else v) for k, v in r.items()} for r in t.to_pylist()],
            }
        return res
    t = pq.read_table(p)
    return {
        "schema": [[fld.name, str(fld.type)] for fld in t.schema],
        "rows": [{k: (TS_RE.sub("<TS>", v) if isinstance(v, str) else v) for k, v in r.items()} for r in t.to_pylist()],
    }


def run_cli_scenarios(cli_dir: Path):
    results = {}
    runner = "import sys; sys.path.insert(0, %r); from coursecrusader.cli import main; main(prog_name='coursecrusader')" % str(REPO)
    for sc in SCENARIOS:
        tmp = tempfile.mkdtemp()
        for f in sc.get("copy", []):
            shutil.copy(cli_dir / f, tmp)
        for dst, (src, idx, key, val) in sc.get("mutate", {}).items():
            data = json.loads((cli_dir / src).read_text(encoding="utf-8"))
            data[idx][key] = val
            Path(tmp, dst).write_text(json.dumps(data), encoding="utf-8")
        steps = []
        for args in sc["steps"]:
            env = dict(os.environ, PYTHONIOENCODING="utf-8", PYTHONUTF8="1", PYTHONWARNINGS="ignore")
            p = subprocess.run([sys.executable, "-c", runner, *args], cwd=tmp, env=env, capture_output=True)
            steps.append({
                "args": args,
                "exit": p.returncode,
                "stdout": norm(p.stdout.decode("utf-8"), tmp),
                "stderr_head": norm(p.stderr.decode("utf-8", "replace"), tmp).strip().splitlines()[:1] if p.returncode not in (0,) else [],
            })
        entry = {"copy": sc.get("copy", []), "mutate": sc.get("mutate", {}), "steps": steps, "files": {}, "db": {}, "parquet": {}}
        for f in sc.get("capture", []):
            fp = Path(tmp, f)
            entry["files"][f] = norm(fp.read_text(encoding="utf-8"), tmp) if fp.exists() else None
        for dbn, tables in sc.get("db", {}).items():
            entry["db"][dbn] = dump_db(Path(tmp, dbn), tables)
        for pq_ in sc.get("parquet", []):
            fp = Path(tmp, pq_)
            entry["parquet"][pq_] = read_parquet(fp) if fp.exists() else None
        results[sc["name"]] = entry
        shutil.rmtree(tmp, ignore_errors=True)
    return results


# ---------------------------------------------------------------- unit vectors
def vectors():
    from coursecrusader.models import Course
    from coursecrusader.parsers.pdf_parser import PDFCatalogParser
    from coursecrusader.parsers.prerequisites import PrerequisiteParser
    from coursecrusader.parsers.text_utils import (clean_text, extract_credits, extract_department,
                                                   fix_broken_lines, normalize_whitespace, split_course_entries)

    texts = [
        "", " ", "  Hello  &nbsp; world  ", "a &amp; b &lt;c&gt;", "sen-\ntence broken", "line one\nline two", "end.\nNext Sentence",
        "x ,y ;z :w", "tab\tseparated\r\nwindows", " nbsp char", "café — dash", "multi\n\n\nblank", "a-\n  b", "trailing space .",
        "3 credits", "4 cr.", "(3)", "3.5 credits", "1.5 cr", "3-4 credits", "variable credit", "credits vary", "no credits here", "12 hours", "3 CREDITS",
        "Units: 3-0-9", "0 credits", "007 credits", "5 Credit Hours", "(1.5)", "(abc)", "varies by section", "3 credit 4 credits", "(3) 4 cr",
    ]
    prereq = [
        "", "  ", "CSE 1010", "CSE 1010 and CSE 1729", "MATH 1131Q or MATH 1151Q", "CSE 2100 and (MATH 2210Q or MATH 2410Q)",
        "(CSE 1010 or CSE 1020) and MATH 100", "CSE 100 or (MATH 100 and PHYS 100)", "(A 100) or (B 200)", "(CSE 100 and CSE 200)",
        "Permission of instructor required", "Junior standing required", "CSE 1010 and CSE 1729 or MATH 2210Q and junior standing",
        "CSE 1010 and CSE 1729 or MATH 2210Q", "CSE 1010, CSE 1729", "cse 1010 AND math 2210q", "CSE2100", "CSE-2100 and MATH-1131Q",
        "Prerequisite: CSE 1010; Minimum grade of C", "CSE 1010 (with a B or better)", "see advisor", "ABCDEFG 1234", "A 12", "CSE 1010 and (MATH 1 or",
        "(CSE 1010 and CSE 1729) or (MATH 2210Q and MATH 2410Q)", "CSE 100\nand\nCSE 200", "Corequisite: CSE 1010", "Corequisites: CSE 1010 and CSE 1729",
        "Corequisite CSE 1010; and more", "no coreq here", "prereq CSE 1010 coreq: MATH 100.", "Co-requisite: CSE 1010", "COREQUISITE: CSE 1010\n",
        "Open only to majors", "Minimum GPA of 3.0", "CSE 1010 or CSE 1729 or CSE 1730", "CSE 1010 and CSE 1729 and CSE 2100",
    ]
    course_ids = ["CSE2100", "CSE 2100", "CSE-2100", "CSE  2100", "MATH-2410Q", "cse2100", " cse 2100 ", "6.001", "EECS6006", "A1", "", "ABC", "CSE 1999", "CSE 5000", "CSE 4999", "MATH 101", "1.A05", "X 99999", "école 123"]
    pp = PrerequisiteParser()
    out = {"texts": texts, "prereq": prereq, "course_ids": course_ids}
    out["clean_text"] = [clean_text(t) for t in texts]
    out["normalize_whitespace"] = [normalize_whitespace(t) for t in texts]
    out["fix_broken_lines"] = [fix_broken_lines(t) for t in texts]
    out["extract_credits"] = [extract_credits(t) for t in texts]
    out["extract_credits_types"] = [type(extract_credits(t)).__name__ for t in texts]
    dept_inputs = [["", "CSE 2100"], ["", "MATH 1131Q"], ["Department of Computer Science", ""], ["Offered by: Mathematics.", ""], ["nothing", ""], ["", ""], ["", "123"], ["Dept of X", "ab 1"], ["", "ABCDEFGH 1"]]
    out["dept_inputs"] = dept_inputs
    out["extract_department"] = [extract_department(t, c) for t, c in dept_inputs]
    out["prereq_parse"] = [list(pp.parse(t)) for t in prereq]
    out["prereq_courses"] = [pp._extract_courses(t) for t in prereq]
    out["prereq_noncourse"] = [pp._extract_non_course_requirements(t) for t in prereq]
    out["prereq_coreq"] = [pp.extract_corequisites(t) for t in prereq]
    out["normalize_course_id"] = [Course._normalize_course_id(c) for c in course_ids]
    out["infer_level"] = [Course.infer_level(c) for c in course_ids]
    split_in = ["a\n\nb\n  \n c", "", "\n\n", "one"]
    out["split_in"] = split_in
    out["split_course_entries"] = [split_course_entries(t) for t in split_in]
    # validate(): dict of fields -> (is_valid, errors) and post_init normalisation
    base = dict(university="U", course_id="CSE 2100", title="T", description="D", credits=3, level="Undergraduate", department="CSE")
    variants = [
        {}, {"university": ""}, {"title": "  "}, {"credits": 0}, {"credits": 0.0}, {"credits": ""}, {"credits": None}, {"credits": "3-4"}, {"credits": "3-"},
        {"credits": "abc"}, {"credits": [1]}, {"credits": 3.5}, {"credits": "3\n"}, {"course_id": "Invalid-123"}, {"course_id": "CSE2100"}, {"course_id": "cse 2100"},
        {"course_id": "CS 1"}, {"course_id": "ABCDEFG 1234"}, {"course_id": "CSE 12345"}, {"course_id": "CSE 1234Z"}, {"level": "Weird"}, {"level": "Professional"},
        {"department": ""}, {"description": ""}, {"course_id": ""},
    ]
    vres = []
    for v in variants:
        kw = {**base, **v}
        c = Course(**kw)
        ok, errs = c.validate()
        d = c.to_dict()
        d.pop("last_updated", None)
        vres.append({"input": v, "valid": ok, "errors": errs, "course_id": c.course_id, "level": c.level, "to_dict": d})
    out["validate"] = vres
    # PDF text parsing
    pdfp = PDFCatalogParser()
    pdf_texts = [
        "CSE 2100. Data Structures and Algorithms. 3 credits.\nIntroduction to structures.\nPrerequisite: CSE 1010 and (MATH 2210Q or MATH 2410Q).",
        "CSE 2100. Data Structures. 3 credits. Intro to trees. Prerequisites: CSE 1010.",
        "HIST 1000. World History Credits: 3. Survey of world civilizations.",
        "CSE 3100. Systems 4.5 credits",
        "CSE 3100. Systems Programming\nLow-level programming.\n4 credits",
        "not a course", "", "AB 12. Too short number", "ABC 123X. Letter suffix. 2 credits.\nDesc.", "CHEM 101. General Chemistry I.",
        "MATH 101. Calc. Prerequisite: none.",
    ]
    out["pdf_texts"] = pdf_texts
    out["pdf_extract"] = [pdfp.extract_course_from_text(t) for t in pdf_texts]
    full = (" ".join(pdf_texts[:3]) + " CHEM 102. Next one. ")
    out["pdf_split_in"] = full
    out["pdf_split"] = pdfp.split_into_courses(full)
    out["pdf_split_custom"] = pdfp.split_into_courses("Course A1: foo Course B2: bar", r"Course [A-Z]\d:")
    out["pdf_fixture_text"] = pdfp.parse_pdf_file(str(REPO / "tests/fixtures/pdfs/sample_catalog.pdf"))
    out["pdf_clean"] = [pdfp._clean_pdf_text(t) for t in ["sen-\ntence", "a\n\nb", "x ,y"]]
    return out


# ---------------------------------------------------------------- scrape driver
def run_scrape_scenarios():
    import scrapy
    from scrapy.http import HtmlResponse, Request
    from scrapy.exporters import CsvItemExporter, JsonItemExporter, JsonLinesItemExporter
    from scrapy.utils.request import fingerprint
    from coursecrusader.pipelines import DeduplicationPipeline, SqlitePipeline, ValidationPipeline
    from coursecrusader.scrapers.registry import ScraperRegistry
    import coursecrusader.scrapers.universities  # noqa: F401 (registers all scrapers)
    from scrapy.exceptions import DropItem
    from unittest.mock import MagicMock

    results = {}
    base = FIX / "scrape"
    for sdir in sorted(base.iterdir()):
        meta = json.loads((sdir / "scenario.json").read_text())
        manifest = json.loads((sdir / "manifest.json").read_text())
        spider = ScraperRegistry.get(meta["scraper"])()
        limit = meta.get("limit")
        tmp = tempfile.mkdtemp()
        db_path = os.path.join(tmp, "s.db")
        stub_crawler = MagicMock()
        stub_crawler.settings.get.return_value = db_path
        sql = SqlitePipeline.from_crawler(stub_crawler)
        sql.open_spider(spider)
        val, dedup = ValidationPipeline(), DeduplicationPipeline()
        queue = [Request(u, callback=spider.parse, dont_filter=True) for u in spider.start_urls]
        seen = set()
        items = []
        errors = 0
        fetched = []
        while queue:
            req = queue.pop(0)
            fp = fingerprint(req)
            if req.url not in manifest:
                continue
            body = (sdir / manifest[req.url]).read_bytes()
            resp = HtmlResponse(url=req.url, body=body, encoding="utf-8", request=req)
            fetched.append(req.url)
            try:
                outs = list(req.callback(resp) or [])
            except Exception as e:  # Scrapy logs callback errors and carries on
                errors += 1
                continue
            stop = False
            for o in outs:
                if isinstance(o, scrapy.Request):
                    f2 = fingerprint(o)
                    if f2 in seen:
                        continue
                    seen.add(f2)
                    queue.append(o)
                else:
                    try:
                        o = val.process_item(o, spider)
                        o = dedup.process_item(o, spider)
                    except DropItem:
                        continue
                    sql.process_item(o, spider)
                    items.append(o)
                    if limit and len(items) >= limit:
                        stop = True
                        break
            seen.add(fp)
            if stop:
                break
        sql.close_spider(spider)
        feeds = {}
        for fmt, E in (("jsonl", JsonLinesItemExporter), ("json", JsonItemExporter), ("csv", CsvItemExporter)):
            b = io.BytesIO()
            e = E(b, encoding="utf-8")
            e.start_exporting()
            for it in items:
                e.export_item(it)
            e.finish_exporting()
            feeds[fmt] = norm(b.getvalue().decode("utf-8"))
        db = dump_db(Path(db_path), ["courses", "scrape_metadata"])
        for r in db["courses"]:
            r.pop("id", None)
        results[sdir.name] = {"scraper": meta["scraper"], "limit": limit, "n_items": len(items), "callback_errors": errors,
                              "fetched": sorted(set(fetched)), "feeds": feeds, "db": db}
        shutil.rmtree(tmp, ignore_errors=True)
    return results


def main():
    cli_dir = make_cli_fixtures()
    (GOLDEN / "cli.json").write_text(json.dumps(run_cli_scenarios(cli_dir), indent=1, ensure_ascii=False), encoding="utf-8")
    (GOLDEN / "vectors.json").write_text(json.dumps(vectors(), indent=1, ensure_ascii=False), encoding="utf-8")
    (GOLDEN / "scrape.json").write_text(json.dumps(run_scrape_scenarios(), indent=1, ensure_ascii=False), encoding="utf-8")
    from coursecrusader.scrapers.registry import ScraperRegistry, readiness_matrix
    import coursecrusader.scrapers.universities  # noqa: F401
    (GOLDEN / "registry.json").write_text(json.dumps(readiness_matrix(), indent=1), encoding="utf-8")
    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=REPO, capture_output=True, text=True).stdout.strip()
    (GOLDEN / "MANIFEST.json").write_text(json.dumps({
        "generated_from_python_commit": commit,
        "python": sys.version.split()[0],
        "files": {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(GOLDEN.glob("*.json")) if p.name != "MANIFEST.json"},
    }, indent=1))
    print("goldens written to", GOLDEN)


if __name__ == "__main__":
    main()
