# Parity harness

`golden/` holds outputs captured from the **original Python implementation**
(`golden/MANIFEST.json` records the Python commit, `d1266cf1`). `fixtures/` holds the inputs:

| golden | what it pins | fixtures |
|---|---|---|
| `vectors.json` | `clean_text`, `normalize_whitespace`, `fix_broken_lines`, `extract_credits`, `extract_department`, `split_course_entries`, course-id normalisation / level inference / validation / `to_dict`, prerequisite parsing (parse / courses / non-course / coreq), PDF text splitting + extraction, text of the sample PDF | – |
| `registry.json` | scraper readiness matrix (50 scrapers) | – |
| `cli.json` | 8 CLI sessions: stdout, exit codes, written files, SQLite tables, Parquet datasets | `fixtures/cli/` |
| `scrape.json` | 14 scrapes of saved HTML pages through the real Scrapy pipelines / feed exporters (jsonl, json, csv) and DB | `fixtures/scrape/<scenario>/` (`manifest.json` maps URL → saved file) |

`tests/parity.rs` replays all of it against the Rust implementation. Comparison rules: CRLF is
normalised to LF (goldens were captured on Windows); timestamps become `<TS>`; scrape feeds are
compared as multisets (Python's `list(set(...))` ordering is random); DB `id` columns are ignored.

The Python generator (`parity/gen_golden.py`) and package were deleted in the final commit of the
conversion PR. To regenerate goldens, check out the first commit of the PR branch
(`git show f3cf675:parity/gen_golden.py`), which still contains the Python package and generator.

## Generators added later

`parity/generators/` holds the scripts that capture goldens from the original Python stack (they need scrapy, parsel, lxml, pdfplumber; run from the repo root):
`gen_robots.py` (Protego), `gen_html.py` (parsel/lxml), `gen_autothrottle.py` (Scrapy AutoThrottle), `gen_pdf_layout.py` (pdfminer/pdfplumber; needs the original package extracted with `git archive f3cf675 coursecrusader`), and `gen_pdf_tables.py`, which emits `src/pdf_tables.rs` (standard-14 metrics and encodings from pdfminer.six).
