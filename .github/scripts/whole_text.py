# SPDX-License-Identifier: MPL-2.0
"""Compares the letters of all pages of a PDF together, as PDFium reads them,
with those of a text. A letter that is lost between two pages, or on both of
them, is an error. Usage: whole_text.py FILE.pdf TEXT.txt"""

import sys
import unicodedata
from collections import Counter

import pypdfium2


def letters(text):
    text = unicodedata.normalize("NFKC", text)
    return Counter(c for c in text if unicodedata.category(c)[0] in "LN")


pdf = pypdfium2.PdfDocument(sys.argv[1])
pages = [page.get_textpage().get_text_range() for page in pdf]
with open(sys.argv[2], encoding="utf-8") as file:
    expected = letters(file.read())
found = letters("".join(pages))
print(sys.argv[1], len(pages), "pages", sum(found.values()), "letters")
if found != expected:
    sys.exit(f"missing {expected - found}, too many {found - expected}: {pages}")
