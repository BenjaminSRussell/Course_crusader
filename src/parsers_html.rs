//! A small Parsel-like selection layer over `scraper`, reproducing the Scrapy
//! `response.css(...)` semantics the original spiders relied on:
//!
//! * `css()` searches the node *and* its descendants (`descendant-or-self::`),
//! * `::text` yields the *direct* text-node children of each matched element,
//! * `::attr(x)` yields attribute values,
//! * `.re()` is `re.findall` over each value.

use regex::Regex;
use scraper::{ElementRef, Html, Selector, node::Node};
use url::Url;

#[derive(Clone)]
pub struct Sel<'a> {
    els: Vec<ElementRef<'a>>,
}

/// Deduplicate and sort elements into document order (XPath node-set semantics).
fn document_order(els: Vec<ElementRef<'_>>) -> Vec<ElementRef<'_>> {
    let Some(first) = els.first() else { return els };
    let wanted: std::collections::HashSet<_> = els.iter().map(|e| e.id()).collect();
    first
        .tree()
        .root()
        .descendants()
        .filter(|n| wanted.contains(&n.id()))
        .filter_map(ElementRef::wrap)
        .collect()
}

fn selector(q: &str) -> Selector {
    Selector::parse(q).unwrap_or_else(|e| panic!("invalid selector {q:?}: {e}"))
}

impl<'a> Sel<'a> {
    pub fn root(doc: &'a Html) -> Self {
        Sel {
            els: vec![doc.root_element()],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.els.is_empty()
    }

    pub fn len(&self) -> usize {
        self.els.len()
    }

    /// Each matched element as its own single-element selection.
    pub fn each(&self) -> Vec<Sel<'a>> {
        self.els.iter().map(|e| Sel { els: vec![*e] }).collect()
    }

    /// `descendant-or-self` CSS query over every node in this selection.
    pub fn css(&self, q: &str) -> Sel<'a> {
        let sel = selector(q);
        let mut out = Vec::new();
        for el in &self.els {
            if sel.matches(el) {
                out.push(*el);
            }
            out.extend(el.select(&sel));
        }
        if self.els.len() > 1 {
            out = document_order(out);
        }
        Sel { els: out }
    }

    /// `X::text` then `.get()`: the first direct text node of the first element that has one.
    pub fn first_text(&self, q: &str) -> Option<String> {
        self.css(q).text_all().into_iter().next()
    }

    /// `X::text` then `.getall()`: direct text nodes of each matched element, in order.
    pub fn text_all(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.els.len() > 1 {
            // XPath yields a node-set in document order (nested matches interleave)
            let ids: std::collections::HashSet<_> = self.els.iter().map(|e| e.id()).collect();
            let root = self.els[0].tree().root();
            for n in root.descendants() {
                if let (Node::Text(t), Some(parent)) = (n.value(), n.parent()) {
                    if ids.contains(&parent.id()) {
                        out.push(t.to_string());
                    }
                }
            }
            return out;
        }
        for el in &self.els {
            for n in el.children() {
                if let Node::Text(t) = n.value() {
                    out.push(t.to_string());
                }
            }
        }
        out
    }

    /// `::text` on this selection itself: every descendant text node in document order.
    pub fn all_text(&self) -> Vec<String> {
        let mut out = Vec::new();
        for el in &self.els {
            for n in el.descendants() {
                if let Node::Text(t) = n.value() {
                    out.push(t.to_string());
                }
            }
        }
        out
    }

    /// `X::attr(name)` then `.getall()`.
    pub fn attr_all(&self, name: &str) -> Vec<String> {
        self.els
            .iter()
            .filter_map(|e| e.value().attr(name).map(str::to_string))
            .collect()
    }

    /// `X::attr(name)` then `.get()` for the elements matching `q`.
    pub fn first_attr(&self, q: &str, name: &str) -> Option<String> {
        self.css(q).attr_all(name).into_iter().next()
    }

    /// True if any selected element's string-value contains `c`.
    pub fn any_text_contains(&self, c: char) -> bool {
        self.els.iter().any(|e| e.text().any(|t| t.contains(c)))
    }

    /// Serialised outer HTML of the first element (`.get()`).
    pub fn outer_html(&self) -> String {
        self.els.first().map(|e| e.html()).unwrap_or_default()
    }
}

/// `selector.re(pattern)`: `re.findall` over each value (whole matches when there are no groups).
pub fn regex_findall(re: &Regex, text: &str) -> Vec<String> {
    re.captures_iter(text)
        .map(|c| {
            if c.len() > 1 {
                c.get(1).map(|m| m.as_str()).unwrap_or("").to_string()
            } else {
                c[0].to_string()
            }
        })
        .collect()
}

/// `response.follow(link)`: resolve against the page URL (honouring `<base href>`).
pub fn follow(root: &Sel, page_url: &str, link: &str) -> Option<String> {
    let base_href = root.first_attr("base", "href");
    let base = Url::parse(page_url).ok()?;
    let base = match base_href {
        Some(b) => base.join(b.trim()).unwrap_or(base),
        None => base,
    };
    base.join(link.trim()).ok().map(|u| u.to_string())
}

/// Request-dedupe key: fragment dropped and query parameters sorted (Scrapy fingerprint).
pub fn canonical_url(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut u) => {
            u.set_fragment(None);
            let mut pairs: Vec<(String, String)> = u
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if pairs.is_empty() {
                return u.to_string();
            }
            pairs.sort();
            u.query_pairs_mut().clear().extend_pairs(pairs);
            u.to_string()
        }
        Err(_) => url.to_string(),
    }
}
