//! PDF catalog ingestion (port of `parsers/pdf_parser.py`).
//!
//! Text extraction: pages in the supported subset go through `pdf_layout` (a port of the
//! pdfminer/pdfplumber layout engine the Python version used, including its two-column split);
//! other pages fall back to `lopdf`'s reading-order text.

use crate::models::Course;
use crate::text_utils::{clean_text, extract_credits, fix_broken_lines};
use anyhow::{Context, Result, bail};
use fancy_regex::Regex as FRegex;
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::sync::LazyLock;

static FIRST_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:([A-Z]{2,6})\s+(\d{3,4}[A-Z]?)\.\s+(.+?)(?:\.\s+(\d+(?:\.\d+)?)\s+credits?)?\.?\s*\z)").unwrap()
});
static FIRST_LINE2: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A(?:([A-Z]{2,6})\s+(\d{3,4}[A-Z]?)\.\s+(.+))").unwrap());
static PREREQ: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"(?:prerequisite|prereq)[s]?\s*:\s*([^.]+)")
        .case_insensitive(true)
        .build()
        .unwrap()
});

pub const DEFAULT_COURSE_PATTERN: &str = r"([A-Z]{2,6})\s+(\d{3,4}[A-Z]?)\.\s+";

/// Fields extracted from one course text block.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedCourse {
    pub course_id: String,
    pub title: String,
    pub description: String,
    pub credits: Option<Value>,
    pub prerequisites_text: Option<String>,
}

#[derive(Debug, Default)]
pub struct PdfCatalogParser;

impl PdfCatalogParser {
    pub fn new() -> Self {
        PdfCatalogParser
    }

    pub fn parse_pdf_url(&self, url: &str) -> Result<String> {
        let bytes = reqwest::blocking::get(url)?.error_for_status()?.bytes()?;
        self.parse_pdf_bytes(&bytes)
    }

    pub fn parse_pdf_file(&self, path: &str) -> Result<String> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {path}"))?;
        self.parse_pdf_bytes(&bytes)
    }

    pub fn parse_pdf_bytes(&self, bytes: &[u8]) -> Result<String> {
        let doc =
            lopdf::Document::load_mem(bytes).map_err(|e| anyhow::anyhow!("invalid PDF: {e}"))?;
        let mut parts = Vec::new();
        for (page_no, page_id) in doc.get_pages() {
            // layout-aware path (pdfplumber port, incl. two-column splitting) for the supported
            // subset of PDFs; anything else falls back to lopdf's reading-order text
            if let Some(page) = crate::pdf_layout::page_chars(&doc, page_id) {
                let t = crate::pdf_layout::page_text(&page);
                if !t.is_empty() {
                    parts.push(t);
                }
                continue;
            }
            match doc.extract_text(&[page_no]) {
                Ok(t) if !t.trim().is_empty() => parts.push(t.trim_end_matches('\n').to_string()),
                Ok(_) => {}
                Err(e) => bail!("failed to extract page {page_no}: {e}"),
            }
        }
        Ok(self.clean_pdf_text(&parts.join("\n\n")))
    }

    pub fn clean_pdf_text(&self, text: &str) -> String {
        clean_text(&fix_broken_lines(text))
    }

    /// Split catalog text at every course heading (`CSE 2100. `).
    pub fn split_into_courses(
        &self,
        text: &str,
        course_pattern: Option<&str>,
    ) -> Result<Vec<String>> {
        let re = FRegex::new(course_pattern.unwrap_or(DEFAULT_COURSE_PATTERN))?;
        let mut starts = Vec::new();
        for m in re.find_iter(text) {
            starts.push(m?.start());
        }
        Ok(starts
            .iter()
            .enumerate()
            .map(|(i, s)| {
                text[*s..starts.get(i + 1).copied().unwrap_or(text.len())]
                    .trim()
                    .to_string()
            })
            .collect())
    }

    pub fn extract_course_from_text(&self, course_text: &str) -> Option<ExtractedCourse> {
        let trimmed = course_text.trim();
        let lines: Vec<&str> = trimmed.split('\n').collect();
        let first_line = lines[0];
        let (caps, has_credit_group) = match FIRST_LINE.captures(first_line) {
            Some(c) => (c, true),
            None => (FIRST_LINE2.captures(first_line)?, false),
        };
        let dept = caps[1].to_string();
        let number = caps[2].to_string();
        let title = caps[3].trim().trim_end_matches('.').to_string();
        let course_id = format!("{dept} {number}");
        let mut credits: Option<Value> = if has_credit_group {
            caps.get(4).map(|m| Value::String(m.as_str().to_string()))
        } else {
            None
        };
        let full_desc = if lines.len() > 1 {
            lines[1..].join(" ")
        } else {
            String::new()
        };
        if credits.is_none() {
            credits = extract_credits(&full_desc);
        }
        let search_blob = format!("{first_line} {full_desc}");
        let prereq = PREREQ
            .captures(&search_blob)
            .map(|c| c[1].trim().to_string());
        if credits.is_none() {
            credits = extract_credits(&search_blob);
        }
        let mut desc = full_desc.trim().to_string();
        if desc.is_empty() && first_line.contains('.') {
            let re = RegexBuilder::new(&format!(
                r"^{}\s+{}\.\s*{}\.?\s*",
                regex::escape(&dept),
                regex::escape(&number),
                regex::escape(&title)
            ))
            .case_insensitive(true)
            .build()
            .ok()?;
            let rest = re.replace(first_line, "").trim().to_string();
            desc = if rest.is_empty() { title.clone() } else { rest };
        }
        Some(ExtractedCourse {
            course_id,
            title: title
                .split("Credits")
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches('.')
                .to_string(),
            description: desc,
            credits,
            prerequisites_text: prereq,
        })
    }
}

/// Helper for scraping courses from a PDF URL (`PDFCourseScraper`).
pub struct PdfCourseScraper {
    pub university: String,
    pub department: String,
    parser: PdfCatalogParser,
}

impl PdfCourseScraper {
    pub fn new(university: &str, department: &str) -> Self {
        PdfCourseScraper {
            university: university.into(),
            department: department.into(),
            parser: PdfCatalogParser,
        }
    }

    /// Course dicts extracted from the PDF at `pdf_url`.
    pub fn scrape_pdf(&self, pdf_url: &str, course_pattern: Option<&str>) -> Result<Vec<Value>> {
        let text = self.parser.parse_pdf_url(pdf_url)?;
        let mut out = Vec::new();
        for chunk in self.parser.split_into_courses(&text, course_pattern)? {
            if let Some(d) = self.parser.extract_course_from_text(&chunk) {
                out.push(serde_json::json!({
                    "course_id": d.course_id, "title": d.title, "description": d.description,
                    "credits": d.credits, "prerequisites_text": d.prerequisites_text,
                    "university": self.university, "department": self.department,
                    "catalog_url": pdf_url, "level": Course::infer_level(&d.course_id),
                }));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SAMPLE: &str = "\n        CSE 2100. Data Structures and Algorithms. 3 credits.\n        Introduction to fundamental data structures including arrays, linked lists,\n        stacks, queues, trees, and graphs. Analysis of algorithm complexity.\n        Prerequisite: CSE 1010 and (MATH 2210Q or MATH 2410Q).\n\n        CSE 3100. Systems Programming. 4 credits.\n        Introduction to systems programming and computer organization.\n        Prerequisite: CSE 2100.\n        ";

    #[test]
    fn splits_and_extracts() {
        let p = PdfCatalogParser::new();
        let chunks = p.split_into_courses(SAMPLE, None).unwrap();
        // 3, not 2: the trailing "CSE 2100." followed by whitespace is itself a heading match
        // (same in Python, where `test_pdf_course_extraction` asserts 2 and fails).
        assert_eq!(chunks.len(), 3);
        let d = p.extract_course_from_text(&chunks[0]).unwrap();
        assert_eq!(d.course_id, "CSE 2100");
        assert_eq!(d.title, "Data Structures and Algorithms");
        assert!(d.prerequisites_text.is_some());
        // Python returns the regex group (the string "3"), not the int 3, so its own test
        // `test_pdf_course_extraction` fails there; the Rust port keeps that behaviour.
        assert_eq!(d.credits, Some(json!("3")));
    }

    #[test]
    fn invalid_pdf_errors() {
        assert!(
            PdfCatalogParser::new()
                .parse_pdf_bytes(b"not a pdf at all!!!")
                .is_err()
        );
    }
}
