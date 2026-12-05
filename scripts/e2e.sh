#!/usr/bin/env bash
# Real end-to-end run of the release binary on saved fixture pages (never a live site):
# scrape -> SQLite -> db-stats/search/export/validate/graph -> import-db round trip.
set -euo pipefail
BIN="$(cd "$(dirname "${1:?usage: e2e.sh path/to/coursecrusader}")" && pwd)/$(basename "$1")"
FIX="$(cd "$(dirname "$0")/.." && pwd)/parity/fixtures/scrape/uconn"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"

"$BIN" scrape -s uconn -o out.jsonl -f jsonl -d c.db --fixtures "$FIX"
test "$(wc -l < out.jsonl)" -ge 3
"$BIN" db-stats -d c.db | grep -q "University of Connecticut"
"$BIN" search algorithms -d c.db | grep -q "CSE 3500"
"$BIN" export -d c.db -f json -o all.json
"$BIN" validate out.jsonl | grep -q "Total courses"
"$BIN" graph -c "CSE 3500" -d c.db -u "University of Connecticut" | grep -q "CSE 2100"
"$BIN" import-db out.jsonl -d fresh.db
"$BIN" search algorithms -d fresh.db | grep -q "CSE 3500"
echo "e2e OK"
