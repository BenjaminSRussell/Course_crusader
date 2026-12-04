# Rust migration plan

## Current stack

Course Crusader is a Python package (`coursecrusader`, about 10k lines in roughly 100 `.py` files) that scrapes university course catalogs into JSONL, JSON, CSV, or SQLite.

- **Scraping:** Scrapy (51 modules import it), with `requests` and BeautifulSoup/lxml for HTML.
- **PDF ingestion:** PyPDF2, pypdf, and pdfplumber.
- **Storage and export:** SQLite with FTS5 search (`database.py`, about 1,000 lines), plus Parquet export through pyarrow.
- **Parsing:** prerequisite logic (`parsers/prerequisites.py`), text cleanup (`parsers/text_utils.py`), and schema validation with jsonschema.
- **CLI:** Click and Rich (`cli.py`), a cron-driven refresh script, and an optional FastAPI explorer.

## What converts to Rust, and why

| Component | Python location | Verdict | Reason |
|---|---|---|---|
| Prerequisite parser | `parsers/prerequisites.py` | **Phase 1 (this branch)** | Pure logic over strings with regex. It is easy to test, and a typed `Node` enum is a better fit than nested dicts. |
| Text normalization | `parsers/text_utils.py` (`clean_text`, `normalize_whitespace`, `fix_broken_lines`) | **Phase 1 (this branch)** | Used by the parser. Regex-heavy and called for every catalog line. |
| Credit and department extraction | `parsers/text_utils.py` (`extract_credits`, `extract_department`) | Phase 2 | Same style as Phase 1, with no dependencies. |
| Catalog validation | `validation.py`, `schema.py` | Phase 2 | Use `serde` with `jsonschema`-compatible checks, or the `jsonschema` crate. |
| SQLite persistence and FTS5 | `database.py`, `pipelines.py` | Phase 3 | Use `rusqlite` (with the `bundled` feature for FTS5). Upserts keyed on `(university, course_id)` map directly. |
| CLI | `cli.py` | Phase 3 | Use `clap` and `indicatif`/`comfy-table` in place of Click and Rich. |
| Scraping and crawling | `scrapers/`, `middlewares.py`, `settings.py` | Phase 4 (large, see risks) | Scrapy's robots handling, throttling, and middleware chain have no direct Rust equivalent. Options are `reqwest` + `tokio` + `scraper`, or keeping Scrapy and calling Rust through a CLI boundary. |
| PDF parsing | `parsers/pdf_parser.py` | Phase 4 | Rust PDF text extraction is less mature than pdfplumber, so the output quality needs comparison against the golden fixtures first. |
| Parquet export | `docs/PARQUET_EXPORT.md`, `refresh.py` | Phase 3 | The `arrow` and `parquet` crates cover it. |

## What stays, and why

- **Scrapy-based spiders for live sites (phase 4, may stay in Python for now).** Scrapy's ecosystem (robots.txt, politeness middleware, retry policies, and per-site `custom_settings`) is mature. Rewriting it gives little benefit until the scraping layer is the bottleneck.
- **Generator script `generate_50_universities.py`.** It is a one-off helper and does not need converting.
- **Fixtures and golden outputs under `tests/fixtures`.** They stay shared, so the Python and Rust implementations can be checked against the same data.

## Phase 1 (delivered on this branch)

Crate: `rust/` (package `coursecrusader-core`), with no changes to existing Python code.

- `PrerequisiteParser::parse` returns `(Option<Node>, bool)`, matching the Python `(structure, successfully_parsed)` contract.
- `Node` is an enum (`Course`, `And`, `Or`). `Node::to_json()` produces the same JSON shape as the Python dicts, so output can be compared directly.
- `extract_courses`, `extract_non_course_requirements`, and `extract_corequisites` mirror the Python methods.
- `text_utils::{clean_text, normalize_whitespace, fix_broken_lines}` mirror the Python helpers. Python's negative lookbehind is implemented by hand, because the `regex` crate does not support lookbehind.
- The Python `GRADE_PATTERNS` list is not ported because the Python code never uses it.
- Python's `try/except` around parsing becomes ordinary `Option` returns, because the Rust code cannot raise there.

**Crate choices:** `regex` for pattern matching, `serde_json` for the JSON shape. Nothing else is needed yet.

## Build and test

```bash
cd rust
cargo build
cargo test
cargo clippy --all-targets
```

Current result: 24 tests pass. Clippy is clean.

## Risks

- **Behavior drift.** Python's `re` and Rust's `regex` differ in edge cases, including `$` matching before a trailing newline in Python, Unicode classes, and `\b`. The current tests cover the Python cases, but the Python suite should be run against the same inputs before the Rust output is trusted.
- **Phase 4 scope.** Replacing Scrapy is the largest and riskiest step. It should not start until Phases 1 to 3 are stable.
- **Duplicated logic during transition.** Until the Python side calls Rust (through PyO3 or a CLI), both implementations must be kept in sync by hand. Shared golden fixtures reduce this risk.
- **PDF quality.** The Rust PDF path needs comparison against pdfplumber output before it replaces that path.
