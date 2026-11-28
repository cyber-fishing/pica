#!/usr/bin/env python3
"""Acceptance helper: report page count, embedded fonts and extractable text
of a PDF produced by Pica's bundled Typst (macOS, Python standard library only).

Usage: inspect-pdf.py <file.pdf> [--expect TEXT]...

Prints `pages`, one `font <name>` line per font, `font-files` (embedded font
programs) and the text macOS PDFKit extracts. Exits 1 when the file is not a
PDF, has no pages, has fewer embedded font programs than fonts, or lacks an
`--expect` string. Fonts are read from Typst's flate streams; text goes through
PDFKit (via `osascript`) because a PDF reader, not this script, is what has to
find the text in practice.
"""
import re
import subprocess
import sys
import zlib

STREAM = re.compile(rb"stream\r?\n(.*?)\r?\nendstream", re.S)
PDFKIT = """
ObjC.import("PDFKit");
var doc = $.PDFDocument.alloc.initWithURL($.NSURL.fileURLWithPath(%r));
doc.pageCount + "\\n" + ObjC.unwrap(doc.string)
"""


def font_report(data):
    """Return (font names without the Type0 wrapper duplicates, font programs)."""
    blob = data
    for match in STREAM.finditer(data):
        try:
            blob += b"\n" + zlib.decompress(match.group(1))
        except zlib.error:
            continue
    names = {
        name.decode().removesuffix("-Identity-H")
        for name in re.findall(rb"/BaseFont\s*/([A-Za-z0-9+_.-]+)", blob)
    }
    return sorted(names), len(re.findall(rb"/FontFile[23]?\b", blob))


def pdfkit_text(path):
    script = PDFKIT % path
    out = subprocess.run(
        ["osascript", "-l", "JavaScript", "-e", script],
        capture_output=True, text=True, check=True,
    ).stdout
    pages, _, text = out.partition("\n")
    return int(pages), text


def main(argv):
    if len(argv) < 2:
        raise SystemExit(__doc__)
    path = argv[1]
    expects = [argv[i + 1] for i, a in enumerate(argv) if a == "--expect"]
    data = open(path, "rb").read()
    if not data.startswith(b"%PDF-"):
        print(f"{path}: not a PDF")
        return 1
    fonts, programs = font_report(data)
    pages, text = pdfkit_text(path)
    print(f"pages {pages}")
    for font in fonts:
        print(f"font {font}")
    print(f"font-files {programs}")
    print("text-begin")
    print(text.strip())
    print("text-end")
    failed = pages < 1 or programs < len(fonts)
    for expected in expects:
        if expected not in text:
            print(f"MISSING {expected!r}")
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
