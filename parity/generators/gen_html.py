"""Capture lxml-based (parsel) extractions over every saved fixture page -> parity/golden/html.json.

Requires: parsel.  Run from the repo root:  python parity/generators/gen_html.py
"""
import json
from pathlib import Path
from parsel import Selector

SELECTORS = [
    "title", "h1", "h2", "p", "li", "td", "th", "tr", "a", "b", "i", "strong", "span", "div", "body", "html", "script", "style",
    "div.courseblock", "p.courseblocktitle", "p.courseblockdesc", "p.courseblockextra", ".a", "div > div", "div p", "table td", "ul li",
    "p strong", "option", "textarea", "input", "td:first-child", "li:nth-child(2)", "a[href]", "*",
]
ATTRS = [("a", "href"), ("*", "class"), ("*", "id"), ("input", "value"), ("base", "href"), ("option", "selected")]
RES = [(r"\d+"), (r"[A-Z]{2,5}\s+\d{3,4}[A-Z]?")]

root = Path("parity/fixtures")
pages = sorted(list((root / "html").glob("*.html")) + list((root / "scrape").glob("*/*.html")))
out = {}
for p in pages:
    sel = Selector(text=p.read_text(encoding="utf-8"))
    d = {}
    for q in SELECTORS:
        d[f"{q}::text"] = sel.css(q + "::text").getall()
        d[f"{q}|count"] = len(sel.css(q))
    for q, a in ATTRS:
        d[f"{q}::attr({a})"] = sel.css(f"{q}::attr({a})").getall()
    d["all_text_re"] = [sel.css("body ::text").re(r) for r in RES]
    d["body_text_nodes"] = sel.css("body ::text").getall()
    d["first_title"] = sel.css("title::text").get()
    out[str(p.relative_to(root)).replace("\\", "/")] = d
Path("parity/golden/html.json").write_text(json.dumps(out, indent=1, ensure_ascii=True), encoding="utf-8")
print(len(pages), "pages")
