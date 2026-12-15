# Jadawel (جداول)

**Jadawel** (*جداول*, Arabic for "tables" or "spreadsheets") is a pure-Rust, Arabic-native spreadsheet engine and viewer designed for untrusted email attachments, mobile screens, and full desktop editing.

Jadawel is part of an Arabic-native office suite alongside **Nosos** (documents & shared `nosos-text` engine), **Shara2e7** (slides), and **Rosoom** (drawings). Its first consumer is **Bareed**, a Rust + Slint 1.19 mail client.

---

## Screenshots

### Arabic RTL Sheet (Umm al-Qura Hijri Dates, SAR Currency, Freeze Panes & Chart Model)

![Arabic RTL Spreadsheet](docs/arabic_rtl_sheet.png)

### English LTR Sheet (USD Currency, Percentages, Negative Red Formatting & Formulas)

![English LTR Spreadsheet](docs/english_sheet.png)

---

## Roadmap

1. **Phase 1 — Desktop Viewer (Current):** Pure-Rust `.xlsx`, `.ods`, and `.csv`/`.tsv` viewer embeddable in **Bareed** for inspecting untrusted email attachments with RTL sheets, RTL UI, light/dark themes, freeze panes, formula inspection, TSV copy, find, and Umm al-Qura Hijri dates.
2. **Phase 2 — Mobile Viewer:** Embed `jadawel-core` + `jadawel-render` + `jadawel-slint` (no forced desktop `winit` backend in `jadawel-slint`) in **Bareed Mobile** with touch panning, pinch zoom, and low-memory virtualized tiles.
3. **Phase 3 — Full Spreadsheet Editor:** Cell editing, undo/redo command log, live incremental recalculation over the dependency graph, `.xlsx`/`.ods`/`.csv` serialization, `nosos-text` integration for complex script shaping, and full vector chart rendering via **Rosoom**.

---

## Architecture

Jadawel is structured as a pure-Rust Cargo workspace with zero C/LibreOffice/conversion-service dependencies:

```text
Jadawel/
├── crates/
│   ├── jadawel-core/    # Parsers (.xlsx, .ods, .csv/.tsv), sparse workbook model,
│   │                    # Excel/Arabic/Hijri number formatter, bounded formula engine,
│   │                    # virtualized O(log K) grid layout & renderer-agnostic DisplayList.
│   │                    # Zero GUI or Slint dependencies.
│   ├── jadawel-render/  # Deterministic tiny-skia + cosmic-text display-list rasterizer
│   │                    # with bundled OFL fonts (Carlito & Noto Naskh Arabic) for golden
│   │                    # PNG tests, attachment thumbnails, and viewport frames.
│   ├── jadawel-slint/   # Embeddable Slint 1.19 `JadawelViewer` component & `JadawelWindow`
│   │                    # matching Bareed's WCAG AA light/dark theme and RTL UI conventions.
│   └── jadawel/         # Standalone CLI viewer binary (interactive window + --render-png).
├── fuzz/                # cargo-fuzz target for untrusted spreadsheet inputs.
└── docs/                # Rendered Arabic RTL and English LTR showcase screenshots.
```

### Text Engine Strategy (`nosos-text`)

`jadawel-core` depends only on an abstract `TextMeasurer` trait (with a lightweight script-aware `MetricTextMeasurer` fallback). `jadawel-render` currently provides a `cosmic-text` (`harfrust` + `unicode-bidi` + `swash`) implementation using bundled OFL fonts for deterministic Arabic shaping and golden renders. As soon as `nosos-text` (`Hamza-Labs-Core/Nosos`) publishes its Rust crate (currently only font assets exist in `Nosos/nosos-text`), Jadawel will switch its text shaping and measurement backend directly to `nosos-text`.

---

## IronCalc Evaluation & Decision

Before implementing `jadawel-core`'s formula engine, we evaluated **`ironcalc` / `ironcalc_base` v0.9.1** (MIT OR Apache-2.0) directly from crates.io source inspection:

- **What IronCalc does well:** ~500 Excel functions, dynamic arrays, stack-depth unwinding (`DEFAULT_MAX_DEPTH = 64`), and permissive MIT/Apache-2.0 licensing.
- **Why Jadawel implements its own core & formula engine instead of adopting `ironcalc_base`:**
  1. **Closed function enum (blocks first-class Hijri functions):** `ironcalc_base::functions::Function` is a closed internal enum with no public UDF/extension hook, so adding native Umm al-Qura Hijri functions (`HIJRI.DATE`, `HIJRI.YEAR`, `HIJRI.MONTH`, `HIJRI.DAY`, `HIJRI.MONTH.NAME`, `HIJRI.TEXT`, `HIJRI.TODAY`, `GREGORIAN.FROM.HIJRI`) and Hijri Excel format codes (`B2`, `[$-060401]`, `[$-2060401]`, `[~hijri]`) would require maintaining a fork.
  2. **Missing Arabic RTL, rich text, and chart modeling:** `ironcalc_base::types::Worksheet` (v0.9.1) has no `right_to_left` property, stores `shared_strings` as plain `Vec<String>` without rich-text runs, and does not model embedded charts or ODS spreadsheets.
  3. **Untrusted email-attachment security bounds:** While IronCalc guards recursion depth, it does not expose wall-clock deadlines or total evaluation step budgets against adversarial formulas, nor does its `.xlsx` loader enforce our strict ZIP-bomb ratio/size/entry limits, XML nesting-depth caps, sparse cell caps, or inert external-reference handling.
  4. **Pre-1.0 stability:** IronCalc's own crate documentation notes that APIs are pre-1.0 and recommends git dependencies until 1.0.0.

Building a focused, security-hardened formula engine and sparse workbook model inside `jadawel-core` keeps the dependency tree lean, gives first-class Umm al-Qura Hijri and Arabic RTL support from day one, and guarantees bounded execution on untrusted attachments.

---

## Security Model (Untrusted Email Attachments)

Every input is treated as hostile:

- **ZIP bombs:** Caps entry count, per-entry uncompressed size, total decompressed size (enforced while streaming, not just via ZIP headers), and compression ratio.
- **ZIP path traversal:** Rejects `..`, leading `/`, NUL bytes, and drive-qualified paths in both ZIP entries and OOXML relationship targets.
- **XML safety:** Disables DTDs and entity expansion (`allow_dtd: false` plus explicit `DOCTYPE`/`ENTITY` rejection) and enforces element nesting depth and node-count limits before DOM construction.
- **No network or filesystem access:** External links, external workbook references, data connections, and web queries are recorded as inert metadata and never fetched.
- **Active content ignored:** Macros (`vbaProject.bin`, `macrosheets/`), OLE (`embeddings/`), and ActiveX (`activeX/`) payloads are skipped safely.
- **Bounded formula evaluation:** Enforces recursion depth, step count, range-element cap, and wall-clock deadline; circular references evaluate to `#CIRC!`.
- **Bounded memory:** Sparse `BTreeMap<(row, col), Cell>` storage plus a hard cap on materialized cells.
- **Fuzzing:** Includes a `cargo-fuzz` target in [`fuzz/`](fuzz/fuzz_targets/parse_spreadsheet.rs).

---

## What Works Today

- **Parsers:**
  - `.xlsx` (SpreadsheetML): sheets, shared strings, rich text runs, cached values & formulas (including shared formulas), styles (fonts, fills, borders, alignment, wrap, rotation, theme colors + tint), custom & built-in number formats, merged cells, column widths, row heights, hidden rows/columns, freeze panes, sheet RTL (`rightToLeft`), hyperlinks, image placeholders, and structured chart models (`ChartModel`).
  - `.ods` (OpenDocument Spreadsheet): tables, RTL (`rl-tb`), styles, currency/percent/date/number formats, repeated rows/columns/cells, merged spans, OpenFormula-to-A1 translation, freeze panes (`settings.xml`), hyperlinks, and image/chart frames.
  - `.csv` / `.tsv`: UTF-8 with or without BOM, UTF-16 LE/BE BOM, legacy encoding detection via `chardetng` + `encoding_rs` (including Windows-1256 Arabic), automatic delimiter detection (`,`, `\t`, `;`, `|`), RFC 4180 quoting, and RTL auto-detection.
- **Number & Hijri Formatting:** Excel format codes (general, decimals, thousands, percentages, currency including SAR `ر.س` / USD, negative `[Red]` sections, Gregorian date/time, Eastern Arabic-Indic digits `[$-2000000]`, and Umm al-Qura Hijri dates via `B2`, `[$-060401]`, `[$-2060401]`, and `[~hijri]`).
- **Formula Engine:** Lexer, depth-bounded parser, dependency graph with topological sort and circular-reference detection (`#CIRC!`), common Excel math/aggregation/logical/text/lookup/date functions, and first-class Umm al-Qura Hijri functions (ported with attribution from Bareed's `src/hijri.rs`).
- **Virtualized Layout & Rasterizer:** `O(log K)` sparse coordinate mapping opens 1,000,000-row sheets instantaneously; renders 4 freeze-pane quadrants, RTL mirrored grids, merged cells, styled borders/fills, shaped Arabic + Latin text via `cosmic-text` + `tiny-skia`, image placeholders, and chart preview cards.
- **Slint 1.19 Component (`jadawel-slint`) & CLI (`jadawel`):** Sheet tabs, smooth virtualized scrolling, frozen panes, zoom, click/drag/keyboard range selection, TSV copy (`Ctrl+C`), find (`Ctrl+F`) with next/prev and highlights, read-only formula bar, light/dark themes, and RTL UI toggle.

### Not Yet Implemented (Planned for Later Phases)

- Interactive cell editing, formula bar editing, undo/redo, and saving `.xlsx`/`.ods` files.
- Rich text multi-run mixed styling within a single rendered cell (parsed and modeled in `CellValue::RichText`, currently rendered with the cell's primary font).
- Full embedded image decoding and full vector chart rendering (charts are parsed into `ChartModel` and rendered as data-backed preview cards until **Rosoom** integration).
- Conditional formatting rules, pivot tables, sparklines, and full array-spill evaluation.

---

## Building & Testing

```bash
cargo build --release --locked -j 4
cargo test --release --locked -j 4
```

Run the standalone viewer with the built-in bilingual demo workbook or a file:

```bash
cargo run --release -p jadawel
cargo run --release -p jadawel -- path/to/report.xlsx
cargo run --release -p jadawel -- path/to/report.xlsx --render-png preview.png
```

---

## License

Jadawel is licensed under the **Mozilla Public License Version 2.0 (MPL-2.0)** — see [`LICENSE`](LICENSE).

- All core Rust dependencies use MPL-2.0-compatible permissive licenses (MIT, Apache-2.0, BSD-3-Clause, Zlib, Unicode-3.0).
- Bundled fallback fonts in `crates/jadawel-render/assets/fonts/` (`Carlito` and `Noto Naskh Arabic`) are licensed under the **SIL Open Font License 1.1 (OFL-1.1)**; their license notices are included alongside the font files.
- **Slint notice:** `jadawel-slint` and the `jadawel` desktop binary depend on **Slint** (`1.19.1`), used under Slint's royalty-free license. Applications embedding `jadawel-slint` must comply with Slint's license terms (royalty-free attribution requirements, GPLv3, or a commercial Slint license).
