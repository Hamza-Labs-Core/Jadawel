#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Write tables.rs from the source of the crate icu_collator_data.

    python update_tables.py <folder of icu_collator_data>

Needed when a new version of that crate has other rules for Arabic. The test
`the_tables_are_those_of_the_library` fails then.
"""
import pathlib
import re
import sys

BYTES = re.compile(r'from_bytes_unchecked\((b"(?:[^"\\]|\\.)*")\)', re.S)
# The entries are in the order of the languages, and Arabic comes after Afrikaans in both
# files. If that changes, the test says so.
ARABIC = 1

HEAD = """\
// SPDX-License-Identifier: MPL-2.0 AND Unicode-3.0
//! The rules for sorting in Arabic from CLDR, as `icu_collator_data` {version} has them.
//! Written by `update_tables.py`; do not change it by hand.
use icu_collections::codepointtrie::{{CodePointTrieHeader, TrieType}};

"""


def arabic(folder, kind, start):
    path = folder / "data" / f"collation_{kind}_v1.rs.data"
    text = path.read_text(encoding="utf-8")
    text = text[text.index("const VALUES") :]
    return text.split(f"provider::{start} {{")[1 + ARABIC]


def main():
    folder = pathlib.Path(sys.argv[1])
    version = re.search(r'^version = "(.+)"', (folder / "Cargo.toml").read_text(), re.M)[1]
    rules = arabic(folder, "tailoring", "CollationData")
    order = arabic(folder, "reordering", "CollationReordering")
    header = re.search(r"CodePointTrieHeader \{ (.+?) \}, unsafe", rules)[1]
    fields = re.sub(r"icu::collections::codepointtrie::", "", header).split(", ")
    if "reorder_ranges: zerovec::ZeroVec::new()" not in order:
        raise SystemExit("Arabic has ranges now, which arabic_order/provider.rs leaves out")
    out = HEAD.format(version=version)
    out += "pub(super) const HEADER: CodePointTrieHeader = CodePointTrieHeader {\n"
    out += "".join(f"    {field},\n" for field in fields)
    out += "};\n"
    names = ["INDEX", "DATA", "ELEMENTS", "SHORT_ELEMENTS", "CONTEXTS"]
    tables = BYTES.findall(rules)
    if len(tables) != len(names):
        raise SystemExit("the rules have other tables now")
    for name, table in [*zip(names, tables), ("ORDER", BYTES.findall(order)[0])]:
        out += f"#[rustfmt::skip]\npub(super) const {name}: &[u8] = {table};\n"
    least = re.search(r"min_high_no_reorder: (\d+)u32", order)[1]
    out += f"pub(super) const NOT_ORDERED_FROM: u32 = {int(least):#010X};\n".replace("0X", "0x")
    path = pathlib.Path(__file__).with_name("tables.rs")
    path.write_text(out, encoding="utf-8", newline="\n")


main()
