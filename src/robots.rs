//! robots.txt parsing and matching: a faithful port of Protego (the parser Scrapy uses), so that
//! allow/deny decisions are identical (verified by `tests/parity.rs` against Scrapy's output).

use regex::Regex;
use std::sync::LazyLock;

const DISALLOW: [&str; 6] = [
    "disallow",
    "dissallow",
    "dissalow",
    "disalow",
    "diasllow",
    "disallaw",
];
const ALLOW: [&str; 1] = ["allow"];
const USER_AGENT: [&str; 3] = ["user-agent", "useragent", "user agent"];
const SITEMAP: [&str; 3] = ["sitemap", "sitemaps", "site-map"];
const CRAWL_DELAY: [&str; 2] = ["crawl-delay", "crawl delay"];
const REQUEST_RATE: [&str; 2] = ["request-rate", "request rate"];
const VISIT_TIME: [&str; 2] = ["visit-time", "visit time"];
const HOST: [&str; 1] = ["host"];
const MAX_DIRECTIVE_WORDS: usize = 2;

fn is_valid_field(f: &str) -> bool {
    [
        &DISALLOW[..],
        &ALLOW,
        &USER_AGENT,
        &SITEMAP,
        &CRAWL_DELAY,
        &REQUEST_RATE,
        &VISIT_TIME,
        &HOST,
    ]
    .iter()
    .any(|set| set.contains(&f))
}

fn is_site_wide(f: &str) -> bool {
    SITEMAP.contains(&f) || HOST.contains(&f)
}

/// `str.splitlines()`: splits on \n, \r\n, \r, \v, \f, \x1c-\x1e, \x85,  ,  .
fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if is_break {
            out.push(&s[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' && matches!(it.peek(), Some((_, '\n'))) {
                it.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Python `str.strip()` (Unicode whitespace incl. the \x1c-\x1f separators).
fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn extract_directive(line: &str) -> Option<(String, String)> {
    let mut field: Option<String> = None;
    let mut value = String::new();
    if let Some((f, raw)) = line.split_once(':') {
        let f = py_strip(f).to_lowercase();
        value = py_strip(raw).to_string();
        if is_valid_field(&f) {
            return Some((f, value));
        }
        if raw.is_empty() || raw.chars().next().is_some_and(char::is_whitespace) {
            return Some((f, value));
        }
        field = Some(f);
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    for n in 1..=MAX_DIRECTIVE_WORDS {
        if n > words.len() {
            break;
        }
        let cand = words[..n].join(" ").to_lowercase();
        if is_valid_field(&cand) {
            return Some((cand, words[n..].join(" ")));
        }
    }
    field.map(|f| (f, value))
}

// ---------------------------------------------------------------- URL patterns

#[derive(Debug, Clone)]
struct UrlPattern {
    pattern: String,
    priority: usize,
    has_asterisk: bool,
    has_dollar: bool,
    before_asterisk: String,
    parts: Vec<String>,
    wildcard_dollar: bool,
    before_dollar: String,
}

static MANY_STARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*+").unwrap());

impl UrlPattern {
    fn new(pattern: &str) -> Self {
        let has_asterisk = pattern.contains('*');
        let has_dollar = pattern.ends_with('$');
        let mut p = UrlPattern {
            pattern: pattern.to_string(),
            priority: pattern.chars().count(),
            has_asterisk,
            has_dollar,
            before_asterisk: String::new(),
            parts: vec![],
            wildcard_dollar: false,
            before_dollar: String::new(),
        };
        if has_asterisk {
            p.before_asterisk = pattern[..pattern.find('*').unwrap()].to_string();
            let (body, dollar) = match pattern.strip_suffix('$') {
                Some(b) => (b, true),
                None => (pattern, false),
            };
            p.wildcard_dollar = dollar;
            let collapsed = MANY_STARS.replace_all(body, "*");
            p.parts = collapsed.split('*').map(str::to_string).collect();
        } else if has_dollar {
            p.before_dollar = pattern[..pattern.len() - 1].to_string();
        }
        p
    }

    fn matches(&self, url: &str) -> bool {
        if !self.has_asterisk {
            if !self.has_dollar {
                return url.starts_with(&self.pattern);
            }
            return url == self.before_dollar;
        }
        if !url.starts_with(&self.before_asterisk) {
            return false;
        }
        self.match_wildcard(url)
    }

    fn match_wildcard(&self, url: &str) -> bool {
        let parts = &self.parts;
        let mut pos = parts[0].len();
        for part in &parts[1..parts.len() - 1] {
            match url.get(pos..).and_then(|rest| rest.find(part.as_str())) {
                Some(i) => pos += i + part.len(),
                None => return false,
            }
        }
        let last = &parts[parts.len() - 1];
        if self.wildcard_dollar {
            return url.len() >= last.len()
                && url.len() - last.len() >= pos
                && url.is_char_boundary(url.len() - last.len())
                && url[url.len() - last.len()..] == *last;
        }
        if last.is_empty() {
            return true;
        }
        url.get(pos..)
            .is_some_and(|rest| rest.contains(last.as_str()))
    }
}

// ------------------------------------------------------------------ normalising

static QUOTED_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[A-Za-z][A-Za-z0-9+.\-]*://[^/?#]*)?(/[A-Za-z0-9_.~/=\-]*)$").unwrap()
});
static QUOTED_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.~/=*\-]+\$?$").unwrap());

fn unquote(url: &str, ignore: &str) -> String {
    if !url.contains('%') {
        return url.to_string();
    }
    let ignore_set: Vec<String> = ignore
        .chars()
        .map(|c| format!("{:02X}", c as u32))
        .collect();
    let mut parts = url.split('%');
    let mut out: Vec<u8> = parts.next().unwrap_or("").as_bytes().to_vec();
    for part in parts {
        let b = part.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_hexdigit() && b[1].is_ascii_hexdigit() {
            let hex = part[..2].to_uppercase();
            let leftover = &part[2..];
            if !ignore_set.contains(&hex) {
                out.push(u8::from_str_radix(&hex, 16).unwrap());
                out.extend_from_slice(leftover.as_bytes());
                continue;
            }
            out.push(b'%');
            out.extend_from_slice(hex.as_bytes());
            out.extend_from_slice(leftover.as_bytes());
            continue;
        }
        out.push(b'%');
        out.extend_from_slice(part.as_bytes());
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `urllib.parse.quote(s, safe=...)`
fn quote(s: &str, safe: &str) -> String {
    let mut o = String::new();
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'_' | b'.' | b'-' | b'~')
            || safe.as_bytes().contains(&b)
        {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn quote_norm(value: &str, kept: &str, safe: &str) -> String {
    quote(&unquote(value, kept), safe)
}

fn quote_path(url: &str) -> String {
    if let Some(c) = QUOTED_URL.captures(url) {
        return c[1].to_string();
    }
    let url = url.split('#').next().unwrap_or("");
    // urlsplit: optional scheme://authority, then path[?query]
    let rest = match url.find("://") {
        Some(i)
            if url[..i]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
                && !url[..i].is_empty() =>
        {
            &url[i + 3..]
        }
        _ => url.strip_prefix("//").unwrap_or(url),
    };
    let had_authority = rest.len() != url.len();
    let after_auth = if had_authority {
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        &rest[end..]
    } else {
        rest
    };
    let (path_part, _) = after_auth.split_once('?').unwrap_or((after_auth, ""));
    let mut path = path_part.to_string();
    if url.contains('?') {
        let q = after_auth.split_once('?').map_or("", |(_, q)| q);
        path.push('?');
        path.push_str(q);
    }
    let q = quote_norm(&path, "/%", "/%=");
    if q.starts_with('/') {
        q
    } else {
        format!("/{q}")
    }
}

fn quote_pattern(pattern: &str) -> String {
    if QUOTED_PATTERN.is_match(pattern) {
        return pattern.to_string();
    }
    let mut p = pattern.to_string();
    if p.starts_with("https://") || p.starts_with("http://") {
        p = format!("/{p}");
    }
    let mut anchor = "";
    if let Some(stripped) = p.strip_suffix('$') {
        anchor = "$";
        p = stripped.to_string();
    }
    format!("{}{}", quote_norm(&p, "/%*", "/%*="), anchor)
}

// ---------------------------------------------------------------------- ruleset

#[derive(Debug, Clone)]
struct Rule {
    allow: bool,
    pat: UrlPattern,
}

#[derive(Debug, Clone)]
struct RuleSet {
    user_agent: String,
    rules: Vec<Rule>,
}

impl RuleSet {
    fn applies_to(&self, robotname: &str) -> usize {
        let name = py_strip(robotname).to_lowercase();
        if self.user_agent == "*" {
            return 1;
        }
        let mut from = 0;
        while let Some(rel) = name[from..].find(&self.user_agent) {
            let index = from + rel;
            let ok = index == 0
                || !name[..index]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_');
            if ok {
                return self.user_agent.chars().count();
            }
            from = index + name[index..].chars().next().map_or(1, char::len_utf8);
            if from > name.len() {
                break;
            }
        }
        0
    }

    fn add(&mut self, allow: bool, pattern: &str) {
        if pattern.contains('$') {
            self.add(allow, &pattern.replace('$', "%24"));
        }
        let quoted = quote_pattern(pattern);
        if quoted.is_empty() {
            return;
        }
        self.rules.push(Rule {
            allow,
            pat: UrlPattern::new(&quoted),
        });
        if allow && quoted.ends_with("/index.html") {
            let trimmed = format!("{}$", &quoted[..quoted.len() - "index.html".len()]);
            self.rules.push(Rule {
                allow: true,
                pat: UrlPattern::new(&trimmed),
            });
        }
    }

    fn finalize(&mut self) {
        // stable sort, descending by (priority, is_allow)
        self.rules
            .sort_by_key(|r| std::cmp::Reverse((r.pat.priority, r.allow)));
    }

    fn can_fetch(&self, url: &str) -> bool {
        let url = quote_path(url);
        for r in &self.rules {
            if r.pat.matches(&url) {
                return r.allow;
            }
        }
        true
    }
}

// ----------------------------------------------------------------------- parser

#[derive(Debug, Default, Clone)]
pub struct Robots {
    /// Insertion-ordered (user agent -> rule set).
    sets: Vec<RuleSet>,
}

impl Robots {
    pub fn parse(content: &str) -> Robots {
        // Scrapy decodes the body as utf-8-sig, which drops a leading BOM
        let content = content.strip_prefix('\u{feff}').unwrap_or(content);
        let mut me = Robots::default();
        let mut current: Vec<usize> = Vec::new();
        let mut previous: Option<String> = None;
        for raw in splitlines(content) {
            let mut line = raw.to_string();
            if let Some(h) = line.find('#') {
                line = line[..h].to_string();
            }
            let line = py_strip(&line);
            if line.is_empty() {
                continue;
            }
            let Some((field, value)) = extract_directive(line) else {
                continue;
            };
            let is_ua = USER_AGENT.contains(&field.as_str());
            if is_ua
                && previous
                    .as_deref()
                    .is_some_and(|p| !USER_AGENT.contains(&p))
            {
                current.clear();
            }
            if !is_site_wide(&field) {
                previous = Some(field.clone());
            }
            if value.is_empty() {
                continue;
            }
            if current.is_empty() && !is_ua && !is_site_wide(&field) {
                continue;
            }
            if is_ua {
                let ua = py_strip(&value).to_lowercase();
                let mut uas = vec![ua.clone()];
                if ua != "*" && ua.contains('*') {
                    uas.push(ua.replace('*', ""));
                }
                for u in uas {
                    if u.is_empty() {
                        continue;
                    }
                    match me.sets.iter().position(|s| s.user_agent == u) {
                        Some(i) => {
                            if !current.contains(&i) {
                                current.push(i);
                            }
                        }
                        None => {
                            me.sets.push(RuleSet {
                                user_agent: u,
                                rules: vec![],
                            });
                            current.push(me.sets.len() - 1);
                        }
                    }
                }
            } else if ALLOW.contains(&field.as_str()) {
                for &i in &current {
                    me.sets[i].add(true, &value);
                }
            } else if DISALLOW.contains(&field.as_str()) {
                for &i in &current {
                    me.sets[i].add(false, &value);
                }
            }
            // sitemap / host / crawl-delay / request-rate / visit-time never affect allow/deny
        }
        for s in &mut me.sets {
            s.finalize();
        }
        me
    }

    fn matching(&self, user_agent: &str) -> Option<&RuleSet> {
        let mut best: Option<(usize, &RuleSet)> = None;
        for s in &self.sets {
            let score = s.applies_to(user_agent);
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, s));
            }
        }
        match best {
            Some((score, s)) if score > 0 => Some(s),
            _ => None,
        }
    }

    /// `url` may be a full URL or just a path (+ query).
    pub fn allowed(&self, user_agent: &str, url: &str) -> bool {
        if url.contains("/robots.txt") && {
            let after = url.split("://").last().unwrap_or(url);
            let path = after.find('/').map_or("", |i| &after[i..]);
            path.split(['?', '#']).next() == Some("/robots.txt")
        } {
            return true;
        }
        match self.matching(user_agent) {
            Some(s) => s.can_fetch(url),
            None => true,
        }
    }
}
