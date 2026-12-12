# Course Crusader

Unified university course-catalog scraper → JSONL/JSON/CSV, with SQLite storage (FTS5 search),
prerequisite graphs, Parquet export, PDF ingest, a small web explorer and scheduled refresh.

Written in Rust. (It was ported from a Python/Scrapy implementation; see [Parity](#parity-with-the-python-original).)

## Install

```bash
cargo install --path .        # installs `coursecrusader` and `automated_refresh`
# or build in place
cargo build --release         # binaries in target/release/
coursecrusader --help
```

Requires Rust ≥ 1.85. SQLite is bundled; no system libraries are needed.

## Quickstart

```bash
coursecrusader list                                   # scrapers (READY vs STUB)
coursecrusader scrape --school uconn                  # writes uconn_courses.jsonl
coursecrusader scrape -s uconn -f json -o data/uconn.json --limit 50
coursecrusader scrape -s uconn -d courses.db          # also upsert into SQLite
coursecrusader --help
```

Stub scrapers emit a few built-in sample courses; live catalogs hit real university sites — check
scraper readiness before unattended runs.

### Testing without the network

`scrape --fixtures DIR` serves pages from `DIR/manifest.json` (URL → saved HTML file) instead of the
network; `--rewrite-origin http://127.0.0.1:PORT` sends the real HTTP requests to a local server.
The test-suite only ever uses these (saved pages under `parity/fixtures/scrape/`), never live sites.

## Politeness

`robots.txt` is fetched and obeyed. Default delay is 1 s between
requests (`--delay` overrides; some schools set their own, e.g. UConn 1.5 s). Responses are cached
on disk for 24 h (`--cache-dir`, `--no-cache`).

## Automated refresh

```bash
automated_refresh --help           # installed next to `coursecrusader`
# Example cron: scripts/crontab.example
crontab scripts/crontab.example    # edit paths first
```

## Commands

| Command | Purpose |
|---|---|
| `scrape` / `list` / `status [--write]` | run scrapers; show READY/STUB matrix (`docs/SCRAPER_STATUS.md`) |
| `import-db`, `db-stats`, `export`, `merge`, `validate`, `refresh` | JSONL/JSON ⇄ SQLite, Parquet, incremental refresh |
| `search`, `corequisite`, `offered`, `graph` | FTS5 search, exact corequisite/term queries, prerequisite graph (json/dot) |
| `ingest-pdf` | PDF catalog → courses (`tests/fixtures/pdfs/sample_catalog.pdf`) |
| `explore -d courses.db` | web UI + JSON API (`/api/search?q=…`, `/api/stats`) |
| `schema` | print the JSON schema of a course |

See [docs/CATALOG_SCHEMA.md](docs/CATALOG_SCHEMA.md) and [docs/PARQUET_EXPORT.md](docs/PARQUET_EXPORT.md).

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                 # unit, ported tests, parity suite, end-to-end
cargo audit
```

### Parity with the Python original

`parity/golden/*.json` were produced by running the original Python implementation
(commit recorded in `parity/golden/MANIFEST.json`) over the scenarios in `parity/` — text/model
vectors, prerequisite parsing, CLI sessions (stdout, exit codes, files, SQLite tables, Parquet),
and scrapes of saved fixture pages through the real Scrapy pipelines and feed exporters.
`tests/parity.rs` replays every scenario against the Rust binary/library and compares. The Python
code was removed once this suite was green; the goldens and fixtures remain as the regression suite.

### End-to-end

`tests/e2e.rs` starts a local HTTP server (fixture pages + robots.txt), runs the real binaries
against it, then drives scrape → SQLite → search/export/graph/validate → import-db → `explore`
over HTTP, plus robots handling, the HTTP cache and `automated_refresh`.

## License

MIT — see `LICENSE`.
