"""Build hand-written test PDFs and record what the ORIGINAL Python PDFCatalogParser
(pdfminer.six + pdfplumber) extracts from them -> parity/fixtures/pdf/*.pdf and
parity/golden/pdf_layout.json.

Requires: pdfplumber, and the original Python package extracted from git, e.g.
    git archive f3cf675 coursecrusader | tar -x -C <dir>     (then pass <dir> as argv[1])
Run from the repo root:  python parity/generators/gen_pdf_layout.py <dir-with-coursecrusader>
"""
import json
import os
import sys

sys.path.insert(0, sys.argv[1])
from coursecrusader.parsers.pdf_parser import PDFCatalogParser  # noqa: E402

OUT = "parity/fixtures/pdf"
os.makedirs(OUT, exist_ok=True)


def esc(s):
    return s.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def build(pages, fonts=None, media="0 0 612 792", extra_objs=None, page_extra=""):
    """pages: list of content-stream strings. fonts: dict name -> font dict source."""
    fonts = fonts or {
        "F1": "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "F2": "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>",
        "F3": "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>",
    }
    objs = {}
    n = 2  # 1 catalog, 2 pages
    fontrefs = {}
    for name, src in fonts.items():
        n += 1
        objs[n] = src
        fontrefs[name] = n
    extra = {}
    for src in (extra_objs or []):
        n += 1
        objs[n] = src
        extra[len(extra)] = n
    pids = []
    for content in pages:
        n += 1
        cid = n
        data = content.encode("latin-1")
        objs[cid] = "<< /Length %d >>\nstream\n%s\nendstream" % (len(data), content)
        n += 1
        pid = n
        pids.append(pid)
        fdict = " ".join("/%s %d 0 R" % (k, v) for k, v in fontrefs.items())
        objs[pid] = ("<< /Type /Page /Parent 2 0 R /MediaBox [%s] /Contents %d 0 R "
                     "/Resources << /Font << %s >> %s >> %s >>") % (
            media, cid, fdict, "", page_extra)
    objs[1] = "<< /Type /Catalog /Pages 2 0 R >>"
    objs[2] = "<< /Type /Pages /Count %d /Kids [%s] >>" % (len(pids), " ".join("%d 0 R" % p for p in pids))
    out = bytearray(b"%PDF-1.4\n")
    offs = {}
    for i in sorted(objs):
        offs[i] = len(out)
        out += ("%d 0 obj\n%s\nendobj\n" % (i, objs[i])).encode("latin-1")
    xref = len(out)
    out += ("xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1)).encode()
    for i in sorted(objs):
        out += ("%010d 00000 n \n" % offs[i]).encode()
    out += ("trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, xref)).encode()
    return bytes(out)


def lines(x, y0, texts, font="F1", size=10, lead=14):
    s = "BT /%s %s Tf %s TL %s %s Td\n" % (font, size, lead, x, y0)
    for t in texts:
        s += "(%s) '\n" % esc(t)
    return s + "ET\n"


COURSES_L = [
    "CSE 2100. Data Structures. 3 credits.",
    "Arrays, lists, trees and graphs with analysis of",
    "algorithms. Prerequisite: CSE 1010.",
    "CSE 2200. Algorithms. 3 credits.",
    "Design and analysis of efficient algorithms.",
    "Prerequisite: CSE 2100.",
    "MATH 1131. Calculus I. 4 credits.",
    "Limits, derivatives and integrals of one variable.",
]
COURSES_R = [
    "PHYS 1201. General Physics. 4 credits.",
    "Mechanics, heat and sound. Prerequisite: MATH 1131.",
    "CHEM 1127. General Chemistry. 3 credits.",
    "Atomic structure, bonding and the periodic table.",
    "ENGL 1007. Composition. 3 credits.",
    "Practice in expository writing and revision.",
    "HIST 1501. World History. 3 credits.",
    "A survey of world civilisations since 1500.",
]

fixtures = {}
fixtures["two_column"] = build([
    lines(50, 740, COURSES_L) + lines(330, 740, COURSES_R)
])
fixtures["two_column_times"] = build([
    lines(40, 700, COURSES_L, font="F2", size=11, lead=15) + lines(320, 700, COURSES_R, font="F2", size=11, lead=15)
])
fixtures["single_column"] = build([
    lines(72, 720, COURSES_L + COURSES_R[:4], font="F1", size=11, lead=16)
])
fixtures["few_words_two_blocks"] = build([
    lines(50, 700, ["CSE 2100. Data Structures."]) + lines(350, 700, ["MATH 1131. Calculus."])
])
fixtures["multi_page"] = build([
    lines(50, 740, COURSES_L) + lines(330, 740, COURSES_R),
    lines(72, 720, ["CSE 3100. Operating Systems. 3 credits.", "Processes, memory and file systems."]),
    lines(50, 740, COURSES_R) + lines(330, 740, COURSES_L),
])
fixtures["tj_kerning_and_spacing"] = build([
    "BT /F1 12 Tf 72 700 Td [(CS) -20 (E 2) 15 (100.) -250 (Kerned) 30 (Title)] TJ\n"
    "0 -16 Td 1.5 Tc (Char spaced text here) Tj 0 Tc\n"
    "0 -16 Td 4 Tw (word spaced text line) Tj 0 Tw\n"
    "0 -16 Td 150 Tz (Horizontally scaled) Tj 100 Tz\n"
    "0 -16 Td 3 Ts (Raised) Tj 0 Ts ( then normal) Tj\n"
    "0 -16 Td 2 1 (quote-double operator) \"\n"
    "(Next after double quote) '\n"
    "ET\n"
])
fixtures["matrices_and_q"] = build([
    "q 1 0 0 1 100 650 cm BT /F2 14 Tf 0 0 Td (Translated block) Tj ET Q\n"
    "q 0.5 0 0 0.5 0 0 cm BT /F1 20 Tf 200 1000 Td (Scaled by cm) Tj ET Q\n"
    "BT /F1 10 Tf 1 0 0 1 72 600 Tm (Set with Tm) Tj 14 TL T* (After T-star) Tj ET\n"
    "BT /F3 9 Tf 72 560 Td (Courier fixed pitch text) Tj ET\n"
])
fixtures["differences_and_widths"] = build(
    [lines(72, 700, ["Caf\xe9 na\xefve r\xe9sum\xe9 \x93quoted\x94 \x80 100", "Plain second line"], font="F4"),
     lines(72, 650, ["ABC abc 123 narrow wide"], font="F5")],
    fonts={
        "F4": "<< /Type /Font /Subtype /TrueType /BaseFont /ArialMT /FirstChar 32 /LastChar 255 "
              "/Widths [%s] /FontDescriptor << /Type /FontDescriptor /FontName /ArialMT /Descent -210 "
              "/MissingWidth 500 /Flags 32 >> >>" % " ".join(["556"] * 224),
        "F5": "<< /Type /Font /Subtype /Type1 /BaseFont /Custom /FirstChar 32 /LastChar 126 "
              "/Widths [%s] /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /Aacute /B /C 97 /eacute] >> "
              "/FontDescriptor << /Type /FontDescriptor /FontName /Custom /Descent 180 /Flags 32 >> >>"
              % " ".join(str(300 + (i * 37) % 400) for i in range(95)),
    },
)
form_stream = "BT /F1 10 Tf 0 0 Td (Text inside a form XObject) Tj ET"
fixtures["form_xobject"] = build(
    ["BT /F2 12 Tf 72 700 Td (Before the form) Tj ET\nq 1 0 0 1 72 650 cm /Fm1 Do Q\nBT /F2 12 Tf 72 600 Td (After the form) Tj ET\n"],
    extra_objs=["<< /Type /XObject /Subtype /Form /BBox [0 0 300 50] /Matrix [1 0 0 1 0 0] "
                "/Resources << /Font << /F1 3 0 R >> >> /Length %d >>\nstream\n%s\nendstream" % (len(form_stream), form_stream)],
    page_extra="",
)
# patch the page resources of the form fixture to reference the XObject (object 7 = first extra obj)
fixtures["form_xobject"] = fixtures["form_xobject"].replace(
    b"/Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R >>  >>",
    b"/Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R >> /XObject << /Fm1 6 0 R >> >>",
)
fixtures["offset_mediabox"] = build([lines(150, 740, COURSES_L[:3], size=10)], media="100 50 700 850")
fixtures["rotated_page_fallback"] = build([lines(72, 700, ["Rotated page text"])], page_extra="/Rotate 90")
fixtures["empty_page"] = build(["BT ET\n"])
fixtures["two_column_uneven_gutter"] = build([
    lines(40, 740, COURSES_L) + lines(310, 740, COURSES_R) + lines(60, 400, ["Footnote spanning only the left half."])
])

golden = {}
parser = PDFCatalogParser()
for name, data in fixtures.items():
    with open("%s/%s.pdf" % (OUT, name), "wb") as f:
        f.write(data)
    try:
        text = parser.parse_pdf_bytes(data)
    except Exception as e:  # recorded so the Rust side can be required to fail too
        text = None
        print("ERR", name, type(e).__name__, e)
    import io
    import pdfplumber
    raw = []
    with pdfplumber.open(io.BytesIO(data)) as pdf:
        for page in pdf.pages:
            multi = parser._is_multi_column_page(page)
            t = parser._extract_multi_column_text(page) if multi else page.extract_text()
            raw.append({"multi_column": bool(multi), "text": t or ""})
    golden[name] = {"text": text, "pages": raw}
    print(name, repr(text)[:90])
with open("parity/golden/pdf_layout.json", "w", encoding="utf-8", newline="\n") as f:
    json.dump(golden, f, indent=2, ensure_ascii=False)
    f.write("\n")
