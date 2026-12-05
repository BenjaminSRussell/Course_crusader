"""Capture Scrapy's robots.txt decisions (Protego) over a corpus -> parity/golden/robots.json.

Requires: scrapy.  Run from the repo root:  python parity/generators/gen_robots.py
"""
import json
from pathlib import Path
from scrapy.robotstxt import ProtegoRobotParser

UA = "CourseCrusader/0.1.0 (+https://github.com/BenjaminSRussell/Course_crusader)"
BASE = "https://catalog.example.edu"

ROBOTS = {
    "empty": "",
    "allow_all": "User-agent: *\nDisallow:\n",
    "deny_all": "User-agent: *\nDisallow: /\n",
    "simple": "User-agent: *\nDisallow: /private/\nDisallow: /tmp\n",
    "allow_override": "User-agent: *\nDisallow: /a/\nAllow: /a/b/\n",
    "allow_override_reverse_order": "User-agent: *\nAllow: /a/b/\nDisallow: /a/\n",
    "tie_allow_wins": "User-agent: *\nDisallow: /x\nAllow: /x\n",
    "wildcard": "User-agent: *\nDisallow: /*.pdf\nDisallow: /search*?q=\n",
    "dollar": "User-agent: *\nDisallow: /*.php$\nDisallow: /end$\n",
    "dollar_allow": "User-agent: *\nDisallow: /\nAllow: /public$\n",
    "specific_group": "User-agent: *\nDisallow: /\n\nUser-agent: CourseCrusader\nDisallow: /secret/\n",
    "specific_group_lower": "User-agent: coursecrusader\nDisallow: /me/\n\nUser-agent: *\nDisallow: /\n",
    "other_bot_only": "User-agent: Googlebot\nDisallow: /\n",
    "multi_agent_group": "User-agent: Foo\nUser-agent: CourseCrusader\nUser-agent: Bar\nDisallow: /grp/\n",
    "case_directives": "USER-AGENT: *\nDISALLOW: /Up/\nallow: /Up/ok\n",
    "comments": "# comment\nUser-agent: * # trailing\nDisallow: /c/ # why\n#Disallow: /nope\n",
    "crlf": "User-agent: *\r\nDisallow: /crlf/\r\nAllow: /crlf/ok\r\n",
    "no_trailing_newline": "User-agent: *\nDisallow: /nt/",
    "bom": "﻿User-agent: *\nDisallow: /bom/\n",
    "rules_before_agent": "Disallow: /early/\nUser-agent: *\nDisallow: /late/\n",
    "crawl_delay_sitemap": "User-agent: *\nCrawl-delay: 10\nDisallow: /cd/\nSitemap: https://catalog.example.edu/sitemap.xml\n",
    "blank_lines_in_group": "User-agent: *\n\nDisallow: /blank/\n\nAllow: /blank/ok\n",
    "empty_group_then_star": "User-agent: CourseCrusader\n\nUser-agent: *\nDisallow: /\n",
    "query": "User-agent: *\nDisallow: /*?\nAllow: /*?page=\n",
    "percent": "User-agent: *\nDisallow: /caf%C3%A9/\nDisallow: /a%2Fb\n",
    "unicode": "User-agent: *\nDisallow: /café/\n",
    "root_only_allow": "User-agent: *\nAllow: /$\nDisallow: /\n",
    "longest_wins": "User-agent: *\nDisallow: /courses\nAllow: /courses/public\nDisallow: /courses/public/private\n",
    "star_agent_spaces": "User-agent:    *   \nDisallow:   /sp/   \n",
    "no_colon_garbage": "User-agent: *\nthis is garbage\nDisallow: /g/\n",
    "agent_prefix": "User-agent: Course\nDisallow: /pre/\n",
    "agent_superstring": "User-agent: CourseCrusaderBot\nDisallow: /super/\n",
    "wildcard_middle": "User-agent: *\nDisallow: /a*b*c\n",
    "trailing_star": "User-agent: *\nDisallow: /tr*\n",
    "empty_allow": "User-agent: *\nDisallow: /e/\nAllow:\n",
}

PATHS = [
    "/", "/index.html", "/private/", "/private/x", "/private", "/tmp", "/tmpfile", "/tmp/a", "/a/", "/a/x", "/a/b/", "/a/b/c",
    "/x", "/xy", "/doc.pdf", "/dir/doc.pdf", "/doc.pdf?x=1", "/search?q=1", "/searchall?q=1", "/search?z=1", "/index.php", "/index.php?a=1",
    "/a/index.php", "/end", "/end/", "/ender", "/public", "/public/", "/publicx", "/secret/", "/secret/x", "/me/", "/me/x", "/grp/", "/grp/x",
    "/Up/", "/up/", "/Up/ok", "/Up/OK", "/c/", "/c/x", "/crlf/", "/crlf/ok", "/crlf/no", "/nt/", "/nt/x", "/bom/", "/bom/x", "/early/", "/late/",
    "/cd/", "/cd/x", "/blank/", "/blank/ok", "/blank/no", "/page?id=1", "/page?page=2", "/page", "/?page=3", "/caf%C3%A9/", "/café/", "/caf%c3%a9/",
    "/a%2Fb", "/a/b", "/courses", "/courses/", "/courses/public", "/courses/public/x", "/courses/public/private", "/courses/public/private/z",
    "/sp/", "/sp/x", "/g/", "/g/x", "/pre/", "/super/", "/axbxc", "/ab", "/a/b/c/d", "/tr", "/trailing", "/e/", "/e/x", "/robots.txt", "/%7Euser/", "/~user/",
    "/a?b", "/UPPER/", "//double//slash", "/dot/../private/x", "/a b", "/x#frag",
]

out = {"user_agent": UA, "base": BASE, "cases": []}
for name, body in ROBOTS.items():
    p = ProtegoRobotParser(body.encode("utf-8"), None)
    res = {path: bool(p.allowed(BASE + path, UA)) for path in PATHS}
    out["cases"].append({"name": name, "robots": body, "results": res})
Path("parity/golden/robots.json").write_text(json.dumps(out, indent=1, ensure_ascii=True), encoding="utf-8")
print(len(ROBOTS), "robots files x", len(PATHS), "paths")
