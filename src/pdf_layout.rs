//! Layout-aware PDF text extraction: a port of the parts of pdfminer.six (content-stream
//! interpretation -> positioned characters) and pdfplumber (word grouping, `extract_words`,
//! `extract_text`, `crop`) that the original `PDFCatalogParser` relied on for its multi-column
//! handling.
//!
//! Scope (anything else returns `None` so the caller can fall back to plain lopdf text):
//! unrotated pages; simple Type1/TrueType/MMType1 fonts (standard-14 metrics or `/Widths`);
//! no `/ToUnicode`; no embedded Type1 programs standing in for a missing `/Encoding`.

use crate::pdf_tables::{FONT_METRICS, GLYPHS, encoding};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::HashMap;

type Matrix = (f64, f64, f64, f64, f64, f64);
const IDENT: Matrix = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0);

/// A positioned character (pdfplumber's `char` dict, restricted to what text extraction uses).
#[derive(Debug, Clone)]
pub struct Char {
    pub text: String,
    pub x0: f64,
    pub x1: f64,
    pub top: f64,
    pub bottom: f64,
    pub upright: bool,
}

#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    pub x0: f64,
    pub top: f64,
}

#[derive(Debug)]
pub struct PageChars {
    pub width: f64,
    pub height: f64,
    /// pdfplumber's `page.mediabox` as (x0, top, x1, bottom).
    pub mediabox: (f64, f64, f64, f64),
    pub chars: Vec<Char>,
}

fn mult(m1: Matrix, m0: Matrix) -> Matrix {
    let (a1, b1, c1, d1, e1, f1) = m1;
    let (a0, b0, c0, d0, e0, f0) = m0;
    (
        a0 * a1 + c0 * b1,
        b0 * a1 + d0 * b1,
        a0 * c1 + c0 * d1,
        b0 * c1 + d0 * d1,
        a0 * e1 + c0 * f1 + e0,
        b0 * e1 + d0 * f1 + f0,
    )
}

fn translate(m: Matrix, (x, y): (f64, f64)) -> Matrix {
    let (a, b, c, d, e, f) = m;
    (a, b, c, d, x * a + y * c + e, x * b + y * d + f)
}

fn apply(m: Matrix, (x, y): (f64, f64)) -> (f64, f64) {
    let (a, b, c, d, e, f) = m;
    (a * x + c * y + e, b * x + d * y + f)
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        // lopdf stores reals as f32; recover the decimal the file actually contained
        Object::Real(r) => format!("{r}").parse().ok().filter(|v: &f64| v.is_finite()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// fonts

struct Font {
    /// widths keyed by character code (from /Widths) -- used when not a standard-14 font
    int_widths: HashMap<u32, f64>,
    /// standard-14 widths keyed by Unicode character
    char_widths: Option<&'static [(char, f64)]>,
    default_width: f64,
    descent: f64,
    cid2uni: Vec<Option<char>>,
}

impl Font {
    fn unknown() -> Font {
        Font {
            int_widths: (0..256).map(|i| (i, 0.0)).collect(),
            char_widths: None,
            default_width: 0.0,
            descent: 0.0,
            cid2uni: encoding("StandardEncoding").to_vec(),
        }
    }

    fn to_unichr(&self, cid: u32) -> Option<char> {
        self.cid2uni.get(cid as usize).copied().flatten()
    }

    fn char_width(&self, cid: u32) -> f64 {
        if let Some(w) = self.int_widths.get(&cid) {
            return w * 0.001;
        }
        if let (Some(tab), Some(c)) = (self.char_widths, self.to_unichr(cid)) {
            if let Some((_, w)) = tab.iter().find(|(k, _)| *k == c) {
                return w * 0.001;
            }
        }
        self.default_width * 0.001
    }
}

fn glyph_to_char(name: &str) -> Option<char> {
    let name = name.split('.').next().unwrap_or("");
    if let Ok(i) = GLYPHS.binary_search_by(|(k, _)| (*k).cmp(name)) {
        return Some(GLYPHS[i].1);
    }
    let hex = |s: &str| u32::from_str_radix(s, 16).ok();
    if let Some(rest) = name.strip_prefix("uni") {
        if rest.len() == 4 {
            return hex(rest).and_then(char::from_u32);
        }
    }
    if let Some(rest) = name.strip_prefix('u') {
        if (4..=6).contains(&rest.len()) {
            return hex(rest).and_then(char::from_u32);
        }
    }
    None
}

fn name_of(o: &Object) -> Option<String> {
    match o {
        Object::Name(n) => Some(String::from_utf8_lossy(n).into_owned()),
        _ => None,
    }
}

struct Ctx<'a> {
    doc: &'a Document,
}

impl<'a> Ctx<'a> {
    fn deref(&self, o: &'a Object) -> &'a Object {
        match o {
            Object::Reference(id) => self.doc.get_object(*id).unwrap_or(o),
            _ => o,
        }
    }

    fn dict(&self, o: &'a Object) -> Option<&'a Dictionary> {
        match self.deref(o) {
            Object::Dictionary(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    /// `None` = unsupported font (caller falls back).
    fn load_font(&self, spec: &'a Dictionary) -> Option<Font> {
        let subtype = spec
            .get(b"Subtype")
            .ok()
            .and_then(name_of)
            .unwrap_or_default();
        if !matches!(subtype.as_str(), "Type1" | "MMType1" | "TrueType") {
            return None;
        }
        if spec.has(b"ToUnicode") {
            return None;
        }
        let basefont = spec
            .get(b"BaseFont")
            .ok()
            .and_then(name_of)
            .unwrap_or_else(|| "unknown".into());
        let builtin = FONT_METRICS.iter().find(|(n, _, _)| *n == basefont);
        if matches!(basefont.as_str(), "Symbol" | "ZapfDingbats") {
            return None;
        }
        let descriptor = spec.get(b"FontDescriptor").ok().and_then(|o| self.dict(o));
        let mut font = Font {
            int_widths: HashMap::new(),
            char_widths: None,
            default_width: 0.0,
            descent: 0.0,
            cid2uni: Vec::new(),
        };
        if let Some((_, descent, widths)) = builtin {
            font.char_widths = Some(widths);
            font.descent = *descent;
        } else {
            let get = |k: &[u8]| {
                descriptor
                    .and_then(|d| d.get(k).ok())
                    .and_then(|o| num(self.deref(o)))
            };
            font.default_width = get(b"MissingWidth").unwrap_or(0.0);
            font.descent = get(b"Descent").unwrap_or(0.0);
            let first = spec
                .get(b"FirstChar")
                .ok()
                .and_then(|o| num(self.deref(o)))
                .unwrap_or(0.0) as i64;
            match spec.get(b"Widths").ok().map(|o| self.deref(o)) {
                Some(Object::Array(a)) => {
                    for (i, w) in a.iter().enumerate() {
                        let w = num(self.deref(w))?;
                        font.int_widths.insert((i as i64 + first) as u32, w);
                    }
                }
                _ => {
                    for i in 0..256u32 {
                        font.int_widths.insert(i, 0.0);
                    }
                }
            }
            if !spec.has(b"Encoding") && descriptor.is_some_and(|d| d.has(b"FontFile")) {
                return None; // would need the Type1 font program's built-in encoding
            }
        }
        if font.descent > 0.0 {
            font.descent = -font.descent;
        }
        let default_enc = if subtype == "TrueType" {
            "WinAnsiEncoding"
        } else {
            "StandardEncoding"
        };
        let mut cid2uni = match spec.get(b"Encoding").ok().map(|o| self.deref(o)) {
            Some(Object::Name(n)) => encoding(&String::from_utf8_lossy(n)).to_vec(),
            Some(Object::Dictionary(d)) => {
                let base = d
                    .get(b"BaseEncoding")
                    .ok()
                    .and_then(name_of)
                    .unwrap_or_else(|| default_enc.into());
                let mut table = encoding(&base).to_vec();
                if let Ok(Object::Array(diff)) = d.get(b"Differences").map(|o| self.deref(o)) {
                    let mut cid = 0usize;
                    for x in diff {
                        match self.deref(x) {
                            Object::Integer(i) => cid = *i as usize,
                            Object::Name(n) => {
                                if let Some(c) = glyph_to_char(&String::from_utf8_lossy(n)) {
                                    if cid < 256 {
                                        table[cid] = Some(c);
                                    }
                                }
                                cid += 1;
                            }
                            _ => {}
                        }
                    }
                }
                table
            }
            _ => encoding(default_enc).to_vec(),
        };
        cid2uni.truncate(256);
        font.cid2uni = cid2uni;
        Some(font)
    }
}

// ---------------------------------------------------------------------------------------------
// content-stream interpreter (pdfminer's PDFPageInterpreter + PDFTextDevice + LTChar)

#[derive(Clone)]
struct TextState {
    font: Option<usize>,
    fontsize: f64,
    charspace: f64,
    wordspace: f64,
    scaling: f64,
    leading: f64,
    rise: f64,
    matrix: Matrix,
    linematrix: (f64, f64),
}

impl TextState {
    fn new() -> Self {
        TextState {
            font: None,
            fontsize: 0.0,
            charspace: 0.0,
            wordspace: 0.0,
            scaling: 100.0,
            leading: 0.0,
            rise: 0.0,
            matrix: IDENT,
            linematrix: (0.0, 0.0),
        }
    }
}

struct Interp<'a> {
    cx: Ctx<'a>,
    fonts: Vec<Font>,
    /// fontname -> index per resource dictionary (keyed by dictionary pointer address)
    font_cache: HashMap<(usize, Vec<u8>), usize>,
    unsupported: bool,
    depth: usize,
}

struct Raw {
    matrix: Matrix,
    adv: f64,
    descent: f64,
    fontsize: f64,
    scaling: f64,
    rise: f64,
    text: String,
}

impl<'a> Interp<'a> {
    fn font_for(&mut self, res: &'a Dictionary, name: &[u8]) -> Option<usize> {
        let key = (res as *const Dictionary as usize, name.to_vec());
        if let Some(i) = self.font_cache.get(&key) {
            return Some(*i);
        }
        let fdict = res.get(b"Font").ok().and_then(|o| self.cx.dict(o));
        let font = match fdict
            .and_then(|d| d.get(name).ok())
            .and_then(|o| self.cx.dict(o))
        {
            Some(spec) => match self.cx.load_font(spec) {
                Some(f) => f,
                None => {
                    self.unsupported = true;
                    return None;
                }
            },
            None => Font::unknown(), // pdfminer's non-strict fallback for an undefined font id
        };
        self.fonts.push(font);
        let idx = self.fonts.len() - 1;
        self.font_cache.insert(key, idx);
        Some(idx)
    }

    fn run(&mut self, content: &[u8], res: &'a Dictionary, ctm0: Matrix, chars: &mut Vec<Raw>) {
        if self.depth > 12 {
            return;
        }
        let Ok(content) = lopdf::content::Content::decode(content) else {
            self.unsupported = true;
            return;
        };
        let mut ctm = ctm0;
        let mut ts = TextState::new();
        let mut gstack: Vec<(Matrix, TextState)> = Vec::new();
        for op in &content.operations {
            let args: Vec<Option<f64>> = op.operands.iter().map(num).collect();
            let a = |i: usize| args.get(i).copied().flatten();
            match op.operator.as_str() {
                "q" => gstack.push((ctm, ts.clone())),
                "Q" => {
                    if let Some((c, t)) = gstack.pop() {
                        ctm = c;
                        ts = t;
                    }
                }
                "cm" => {
                    if let (Some(a0), Some(b), Some(c), Some(d), Some(e), Some(f)) =
                        (a(0), a(1), a(2), a(3), a(4), a(5))
                    {
                        ctm = mult((a0, b, c, d, e, f), ctm);
                    }
                }
                "BT" => {
                    ts.matrix = IDENT;
                    ts.linematrix = (0.0, 0.0);
                }
                "Tc" => ts.charspace = a(0).unwrap_or(ts.charspace),
                "Tw" => ts.wordspace = a(0).unwrap_or(ts.wordspace),
                "Tz" => ts.scaling = a(0).unwrap_or(ts.scaling),
                "TL" => ts.leading = a(0).map_or(ts.leading, |v| -v), // pdfminer stores the negated value
                "Ts" => ts.rise = a(0).unwrap_or(ts.rise),
                "Tf" => {
                    let name = op.operands.first().and_then(|o| match o {
                        Object::Name(n) => Some(n.clone()),
                        _ => None,
                    });
                    if let Some(name) = name {
                        match self.font_for(res, &name) {
                            Some(i) => ts.font = Some(i),
                            None => return,
                        }
                    }
                    if let Some(s) = a(1) {
                        ts.fontsize = s;
                    }
                }
                "Td" | "TD" => {
                    if let (Some(tx), Some(ty)) = (a(0), a(1)) {
                        let (a0, b, c, d, e, f) = ts.matrix;
                        ts.matrix = (a0, b, c, d, tx * a0 + ty * c + e, tx * b + ty * d + f);
                    }
                    if op.operator == "TD" {
                        if let Some(ty) = a(1) {
                            ts.leading = ty;
                        }
                    }
                    ts.linematrix = (0.0, 0.0);
                }
                "Tm" => {
                    if let (Some(a0), Some(b), Some(c), Some(d), Some(e), Some(f)) =
                        (a(0), a(1), a(2), a(3), a(4), a(5))
                    {
                        ts.matrix = (a0, b, c, d, e, f);
                        ts.linematrix = (0.0, 0.0);
                    }
                }
                "T*" => next_line(&mut ts),
                "Tj" | "TJ" | "'" | "\"" => {
                    match op.operator.as_str() {
                        "'" => next_line(&mut ts),
                        "\"" => {
                            // pdfminer's do__w sets word/char spacing but (unlike the spec) does not
                            // advance to the next line
                            if let (Some(aw), Some(ac)) = (a(0), a(1)) {
                                ts.wordspace = aw;
                                ts.charspace = ac;
                            }
                        }
                        _ => {}
                    }
                    let seq: Vec<&Object> = match op.operator.as_str() {
                        "TJ" => match op.operands.first() {
                            Some(Object::Array(v)) => v.iter().collect(),
                            _ => Vec::new(),
                        },
                        "\"" => op.operands.get(2).into_iter().collect(),
                        _ => op.operands.first().into_iter().collect(),
                    };
                    self.show(&mut ts, ctm, &seq, chars);
                }
                "Do" => {
                    let Some(name) = op.operands.first().and_then(name_of) else {
                        continue;
                    };
                    let xobj = res
                        .get(b"XObject")
                        .ok()
                        .and_then(|o| self.cx.dict(o))
                        .and_then(|d| d.get(name.as_bytes()).ok())
                        .map(|o| self.cx.deref(o));
                    if let Some(Object::Stream(s)) = xobj {
                        if s.dict.get(b"Subtype").ok().and_then(name_of).as_deref() == Some("Form")
                            && s.dict.has(b"BBox")
                        {
                            let fm = match s.dict.get(b"Matrix").ok().map(|o| self.cx.deref(o)) {
                                Some(Object::Array(v)) if v.len() == 6 => {
                                    let n: Vec<f64> =
                                        v.iter().filter_map(|o| num(self.cx.deref(o))).collect();
                                    if n.len() == 6 {
                                        (n[0], n[1], n[2], n[3], n[4], n[5])
                                    } else {
                                        IDENT
                                    }
                                }
                                _ => IDENT,
                            };
                            let fres = s
                                .dict
                                .get(b"Resources")
                                .ok()
                                .and_then(|o| self.cx.dict(o))
                                .unwrap_or(res);
                            let Ok(data) = s.decompressed_content() else {
                                self.unsupported = true;
                                continue;
                            };
                            self.depth += 1;
                            self.run(&data, fres, mult(fm, ctm), chars);
                            self.depth -= 1;
                        }
                    }
                }
                _ => {}
            }
            if self.unsupported {
                return;
            }
        }
    }

    fn show(&mut self, ts: &mut TextState, ctm: Matrix, seq: &[&Object], chars: &mut Vec<Raw>) {
        let Some(fi) = ts.font else { return };
        let font = &self.fonts[fi];
        let matrix = mult(ts.matrix, ctm);
        let scaling = ts.scaling * 0.01;
        let charspace = ts.charspace * scaling;
        let wordspace = ts.wordspace * scaling;
        let dxscale = 0.001 * ts.fontsize * scaling;
        let (mut x, y) = ts.linematrix;
        let mut needcharspace = false;
        for obj in seq {
            match obj {
                Object::Integer(_) | Object::Real(_) => {
                    x -= num(obj).unwrap_or(0.0) * dxscale;
                    needcharspace = true;
                }
                Object::String(bytes, _) => {
                    for &b in bytes {
                        let cid = b as u32;
                        if needcharspace {
                            x += charspace;
                        }
                        let text = match font.to_unichr(cid) {
                            Some(c) => c.to_string(),
                            None => format!("(cid:{cid})"),
                        };
                        let adv = font.char_width(cid) * ts.fontsize * scaling;
                        chars.push(Raw {
                            matrix: translate(matrix, (x, y)),
                            adv,
                            descent: font.descent * 0.001 * ts.fontsize,
                            fontsize: ts.fontsize,
                            scaling,
                            rise: ts.rise,
                            text,
                        });
                        x += adv;
                        if cid == 32 && wordspace != 0.0 {
                            x += wordspace;
                        }
                        needcharspace = true;
                    }
                }
                _ => {}
            }
        }
        ts.linematrix = (x, y);
    }
}

fn next_line(ts: &mut TextState) {
    let (a, b, c, d, e, f) = ts.matrix;
    ts.matrix = (a, b, c, d, ts.leading * c + e, ts.leading * d + f);
    ts.linematrix = (0.0, 0.0);
}

fn inherited<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut id = page;
    for _ in 0..32 {
        let d = doc.get_dictionary(id).ok()?;
        if let Ok(o) = d.get(key) {
            return Some(match o {
                Object::Reference(r) => doc.get_object(*r).ok()?,
                _ => o,
            });
        }
        id = d.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

/// Positioned characters of a page, or `None` when the page uses features outside the supported
/// subset (rotation, composite/Type3 fonts, ToUnicode maps, ...).
pub fn page_chars(doc: &Document, page: ObjectId) -> Option<PageChars> {
    let cx0 = Ctx { doc };
    let rotate = inherited(doc, page, b"Rotate").and_then(num).unwrap_or(0.0) as i64;
    if rotate.rem_euclid(360) != 0 {
        return None;
    }
    let mb: Vec<f64> = match inherited(doc, page, b"MediaBox")? {
        Object::Array(v) => v.iter().filter_map(|o| num(cx0.deref(o))).collect(),
        _ => return None,
    };
    if mb.len() != 4 {
        return None;
    }
    // pdfminer normalises the box so x0<x1, y0<y1
    let (x0, x1) = (mb[0].min(mb[2]), mb[0].max(mb[2]));
    let (y0, y1) = (mb[1].min(mb[3]), mb[1].max(mb[3]));
    let mb_height = y1 - y0;
    let mediabox = (x0, mb_height - y1, x1, mb_height - y0);
    let height = mediabox.3 - mediabox.1;
    let width = mediabox.2 - mediabox.0;
    let mb_top = mediabox.1;

    let resources = match inherited(doc, page, b"Resources")? {
        Object::Dictionary(d) => d,
        _ => return None,
    };
    let content = doc.get_page_content(page);
    let mut it = Interp {
        cx: Ctx { doc },
        fonts: Vec::new(),
        font_cache: HashMap::new(),
        unsupported: false,
        depth: 0,
    };
    let mut raws = Vec::new();
    it.run(
        &content,
        resources,
        (1.0, 0.0, 0.0, 1.0, -x0, -y0),
        &mut raws,
    );
    if it.unsupported {
        return None;
    }
    let mut chars = Vec::with_capacity(raws.len());
    for r in raws {
        // LTChar: bbox (0, descent+rise, adv, descent+rise+fontsize) under the text matrix
        let bbox = (
            0.0,
            r.descent + r.rise,
            r.adv,
            r.descent + r.rise + r.fontsize,
        );
        let (a, b, c, d, _, _) = r.matrix;
        let upright = a * d * r.scaling > 0.0 && b * c <= 0.0;
        let pts = [
            apply(r.matrix, (bbox.0, bbox.1)),
            apply(r.matrix, (bbox.2, bbox.1)),
            apply(r.matrix, (bbox.2, bbox.3)),
            apply(r.matrix, (bbox.0, bbox.3)),
        ];
        let minx = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let maxx = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
        let miny = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let maxy = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
        // pdfplumber: top/bottom measured from the top of the page, x shifted back by mediabox x0
        chars.push(Char {
            text: r.text,
            x0: minx + x0,
            x1: maxx + x0,
            top: (height - maxy) + mb_top,
            bottom: (height - miny) + mb_top,
            upright,
        });
    }
    Some(PageChars {
        width,
        height,
        mediabox,
        chars,
    })
}

// ---------------------------------------------------------------------------------------------
// pdfplumber: crop, words, text

/// `page.crop(bbox)` for chars: keep those overlapping `bbox` and clip them to it.
pub fn crop_chars(chars: &[Char], bbox: (f64, f64, f64, f64)) -> Vec<Char> {
    let (bl, bt, br, bb) = bbox;
    chars
        .iter()
        .filter_map(|c| {
            let (l, r) = (c.x0.max(bl), c.x1.min(br));
            let (t, b) = (c.top.max(bt), c.bottom.min(bb));
            let (w, h) = (r - l, b - t);
            if h >= 0.0 && w >= 0.0 && h + w > 0.0 {
                Some(Char {
                    x0: l,
                    x1: r,
                    top: t,
                    bottom: b,
                    ..c.clone()
                })
            } else {
                None
            }
        })
        .collect()
}

/// `partial_cmp` for finite values (so `-0.0 == 0.0` as before); NaN sorts last instead of
/// panicking. Coordinates can still overflow to inf/NaN in the matrix maths on a crafted PDF.
fn cmp_f64(a: &f64, b: &f64) -> std::cmp::Ordering {
    a.partial_cmp(b)
        .unwrap_or_else(|| a.is_nan().cmp(&b.is_nan()))
}

const X_TOL: f64 = 3.0;
const Y_TOL: f64 = 3.0;

fn cluster_list(xs: &[f64], tol: f64) -> Vec<Vec<f64>> {
    let mut v: Vec<f64> = xs.to_vec();
    v.sort_by(cmp_f64);
    if tol == 0.0 || v.len() < 2 {
        return v.into_iter().map(|x| vec![x]).collect();
    }
    let mut groups = Vec::new();
    let mut cur = vec![v[0]];
    let mut last = v[0];
    for &x in &v[1..] {
        if x <= last + tol {
            cur.push(x);
        } else {
            groups.push(std::mem::replace(&mut cur, vec![x]));
        }
        last = x;
    }
    groups.push(cur);
    groups
}

/// pdfplumber `cluster_objects`: group items whose key values chain within `tol`.
fn cluster_by<T: Clone>(
    items: &[T],
    key: impl Fn(&T) -> f64,
    tol: f64,
    preserve_order: bool,
) -> Vec<Vec<T>> {
    let mut uniq: Vec<f64> = items.iter().map(&key).collect();
    uniq.sort_by(cmp_f64);
    uniq.dedup();
    let clusters = cluster_list(&uniq, tol);
    let index_of = |v: f64| {
        clusters
            .iter()
            .position(|c| c.contains(&v))
            .unwrap_or(usize::MAX)
    };
    let mut tagged: Vec<(T, usize)> = items
        .iter()
        .map(|x| (x.clone(), index_of(key(x))))
        .collect();
    if !preserve_order {
        tagged.sort_by_key(|t| t.1);
    }
    let mut out: Vec<Vec<T>> = Vec::new();
    let mut last = None;
    for (x, k) in tagged {
        if last == Some(k) {
            out.last_mut().unwrap().push(x);
        } else {
            out.push(vec![x]);
            last = Some(k);
        }
    }
    out
}

fn expand(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'ﬀ' => "ff".to_string(),
            'ﬃ' => "ffi".to_string(),
            'ﬄ' => "ffl".to_string(),
            'ﬁ' => "fi".to_string(),
            'ﬂ' => "fl".to_string(),
            'ﬆ' | 'ﬅ' => "st".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// pdfplumber `extract_words()` with default settings (horizontal text only; rotated runs fall
/// back to the same left-to-right rules, which is only reachable for non-upright chars).
pub fn extract_words(chars: &[Char]) -> Vec<Word> {
    let mut words = Vec::new();
    // groupby upright
    let mut i = 0;
    while i < chars.len() {
        let mut j = i;
        while j < chars.len() && chars[j].upright == chars[i].upright {
            j += 1;
        }
        let group = &chars[i..j];
        i = j;
        for mut line in cluster_by(group, |c| c.top, Y_TOL, false) {
            line.sort_by(|a, b| cmp_f64(&a.x0, &b.x0));
            let mut cur: Vec<&Char> = Vec::new();
            let flush = |cur: &mut Vec<&Char>, words: &mut Vec<Word>| {
                if cur.is_empty() {
                    return;
                }
                let x0 = cur.iter().map(|c| c.x0).fold(f64::INFINITY, f64::min);
                let top = cur.iter().map(|c| c.top).fold(f64::INFINITY, f64::min);
                let text: String = cur.iter().map(|c| expand(&c.text)).collect();
                words.push(Word { text, x0, top });
                cur.clear();
            };
            for c in &line {
                if c.text.chars().all(char::is_whitespace) && !c.text.is_empty() {
                    flush(&mut cur, &mut words);
                } else if let Some(p) = cur.last() {
                    if c.x0 < p.x0 || c.x0 > p.x1 + X_TOL || (c.top - p.top).abs() > Y_TOL {
                        flush(&mut cur, &mut words);
                        cur.push(c);
                    } else {
                        cur.push(c);
                    }
                } else {
                    cur.push(c);
                }
            }
            flush(&mut cur, &mut words);
        }
    }
    words
}

/// pdfplumber `extract_text()` with default settings (`layout=False`).
pub fn extract_text(chars: &[Char]) -> String {
    let words = extract_words(chars);
    let lines = cluster_by(&words, |w| w.top, Y_TOL, true);
    lines
        .iter()
        .map(|l| {
            l.iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `_is_multi_column_page` of the original parser.
pub fn is_multi_column(chars: &[Char]) -> bool {
    let words = extract_words(chars);
    if words.len() < 20 {
        return false;
    }
    let mut xs: Vec<f64> = words.iter().map(|w| w.x0).collect();
    xs.sort_by(cmp_f64);
    xs.windows(2).any(|w| w[1] - w[0] > 50.0)
}

/// The original `_parse_with_pdfplumber` per-page step: split two-column pages at the page
/// middle and read the left column before the right one.
pub fn page_text(page: &PageChars) -> String {
    if is_multi_column(&page.chars) {
        let (x0, top, _, _) = page.mediabox;
        // pdfplumber's strict crop raises for a box outside the page; the original then fell
        // back to plain extract_text()
        if x0 == 0.0 && top == 0.0 {
            let mid = page.width / 2.0;
            let left = extract_text(&crop_chars(&page.chars, (0.0, 0.0, mid, page.height)));
            let right = extract_text(&crop_chars(
                &page.chars,
                (mid, 0.0, page.width, page.height),
            ));
            return format!("{left}\n\n{right}");
        }
    }
    extract_text(&page.chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(text: &str, x0: f64, top: f64) -> Char {
        Char {
            text: text.to_string(),
            x0,
            x1: x0 + 5.0,
            top,
            bottom: top + 10.0,
            upright: true,
        }
    }

    /// A crafted PDF can drive coordinates to inf/NaN (`inf * 0`); layout must not panic.
    #[test]
    fn non_finite_coordinates_do_not_panic() {
        let mut chars = vec![
            ch("A", f64::NAN, f64::NAN),
            ch("B", 10.0, f64::NAN),
            ch("C", f64::INFINITY, 20.0),
            ch("D", 30.0, 20.0),
        ];
        for i in 0..25 {
            chars.push(ch(
                "w",
                if i % 2 == 0 {
                    f64::NAN
                } else {
                    i as f64 * 60.0
                },
                40.0,
            ));
            chars.push(ch(" ", 0.0, 40.0));
        }
        let page = PageChars {
            chars: chars.clone(),
            width: 612.0,
            height: 792.0,
            mediabox: (0.0, 0.0, 612.0, 792.0),
        };
        let _ = extract_text(&chars);
        let _ = is_multi_column(&chars);
        let _ = page_text(&page);
    }

    #[test]
    fn num_rejects_non_finite_reals() {
        assert_eq!(num(&Object::Real(f64::INFINITY)), None);
        assert_eq!(num(&Object::Real(f64::NAN)), None);
        assert_eq!(num(&Object::Real(1.5)), Some(1.5));
    }
}
