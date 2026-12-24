<img src="assets/logo.svg" alt="Jadawel logo" width="64" height="64">

# Jadawel (جداول)

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg)](https://slint.dev)

**Jadawel** (*جداول*, Arabic for "tables" or "spreadsheets") is a pure-Rust, Arabic-native spreadsheet engine, viewer, and desktop editor designed for untrusted email attachments, mobile screens, and full desktop editing.

Jadawel is part of an Arabic-native office suite alongside **Nosos** (documents & shared `nosos-text` engine), **Shara2e7** (slides), and **Rosoom** (drawings). Its first consumer is **Bareed**, a Rust + Slint 1.19 mail client.

---

## Desktop editor

Run `jadawel` for a blank workbook or `jadawel report.xlsx` to open a file; double-clicking a file does the same. There is one window, and it edits. Language, theme and dark page are in **Settings** (Ctrl+,), one choice for all Maktab apps that use the shared Settings, and follow the system until you choose. `--rtl` (Arabic), `--ltr` (English) and `--dark` count for one start only, and `--sheet 2` starts on another sheet. F1 opens the user guide in the app, without internet. `jadawel edit` and `jadawel --edit` still work and do the same.

- Click a cell and type, double-click, press F2, or use the formula bar. Enter moves down. Tab moves to the next column in sheet order. Escape cancels the draft.
- Drag or use Shift with the arrow keys to select a range. Delete clears values and formulas while preserving formatting. Use Ctrl+B and Ctrl+I for bold and italic, Ctrl+Z to undo, and Ctrl+Y or Ctrl+Shift+Z to redo.
- Use **Structure** for row, column and merge operations. **Freeze panes** pins the rows above and the columns before the active cell. At A1 it pins the first row and column. Changing the interface language leaves sheet direction unchanged.
- Ctrl+S saves the open Excel file. Ctrl+Shift+S or F12 opens **Save as** for a new path. For CSV, Ctrl+S asks for a new XLSX name. Files with macros keep them, and templates stay templates. OpenDocument files are never written over: save a copy. A save starts from the opened file and changes only what you changed. If something would be lost, the editor names it with its sheets and offers **Save a copy**, **Replace anyway** or **Cancel**. It asks again only when more would be lost. It also asks when another program changed the file. If a save was interrupted, the other version is kept beside the file and offered once. **Export** writes the workbook as XLSX or the active sheet’s formatted values as UTF-8 CSV or TSV. Export leaves the saved revision unchanged.
- Ctrl+P opens the print window: the pages as they will come out, the printer, copies, page range, paper, margins, scale, both sides and color. Print this sheet, the print area, the selection or every sheet; fit it to the width of the page or to one page; repeat the heading rows on every page; and show gridlines and the names of rows and columns. **Save as PDF** writes the same pages with real text. The page setup, print area, print titles and page breaks of an XLSX file are followed, and kept when you save. A right-to-left sheet starts on the right. `jadawel export --format=pdf` does the same without a window.
- Ctrl+C copies the selected cells and Ctrl+V pastes them with their formulas and formats. Ctrl+Shift+V pastes the values only. Ctrl+Shift+C copies the formatting to the cells you select next. Ctrl+X cuts cells, and the next paste moves them. Ctrl+D fills the selection down from its first row, and Ctrl+R fills it across from its first column.
- Ctrl+F finds text in the sheet; F3 and Shift+F3 step through the matches. **File > About** shows the version, the license and the update check.
- A workbook truncated by the loader, or one whose sheets are all hidden, opens read-only with a line that says why. Keep the original file for features outside the core writer’s model.

## Screenshots

### Arabic RTL Sheet (Umm al-Qura Hijri Dates, SAR Currency, Freeze Panes & Chart Model)

![Arabic RTL Spreadsheet](docs/arabic_rtl_sheet.png)

### English LTR Sheet (USD Currency, Percentages, Negative Red Formatting & Formulas)

![English LTR Spreadsheet](docs/english_sheet.png)

---

## Roadmap

1. **Phase 1 — Desktop Viewer:** Pure-Rust `.xlsx`, `.ods`, and `.csv`/`.tsv` viewer embeddable in **Bareed** for inspecting untrusted email attachments with RTL sheets, RTL UI, light/dark themes, freeze panes, formula inspection, OS clipboard TSV copy, incremental find, and Umm al-Qura & Kuwaiti tabular Hijri dates.
2. **Phase 2 — Desktop Editor:** The standalone window supports journaled edits, bounded live formula evaluation, formatting, sheet structure, and protected XLSX, CSV and TSV output.
3. **Mobile Viewer:** Embed `jadawel-core` + `jadawel-render` + `jadawel-slint` (no forced desktop `winit` backend in `jadawel-slint`) in **Bareed Mobile** with touch panning, pinch zoom, and low-memory virtualized tiles.
4. **Future editing features:** ODS serialization and vector chart rendering via **Rosoom**.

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
│   ├── jadawel-render/  # Deterministic tiny-skia + nosos-text vector-outline display-list
│   │                    # rasterizer for golden PNG tests, attachment thumbnails, and
│   │                    # virtualized viewport frames.
│   ├── jadawel-slint/   # Embeddable Slint 1.19 `JadawelViewer` component and the editor window
│   │                    # matching Bareed's WCAG AA light/dark theme, RTL UI,
│   │                    # OS clipboard, and About dialog.
│   └── jadawel/         # Desktop editor and CLI exports.
├── fuzz/                # cargo-fuzz target for untrusted spreadsheet inputs (run in CI).
├── deny.toml            # cargo-deny license policy (MPL-2.0 + permissive only).
└── docs/                # Rendered Arabic RTL and English LTR showcase screenshots.
```

### Text Engine (`nosos-text`)

`jadawel-core` depends only on an abstract `TextMeasurer` trait (with a lightweight script-aware `MetricTextMeasurer` fallback). `jadawel-render` directly depends on **`nosos-text`** (`Hamza-Labs-Core/Nosos`, pinned to `d191947`) for:

- Arabic + Latin BiDi shaping via `rustybuzz` and `unicode-bidi` with explicit `Options { rtl: Some(...) }` direction (no RLM workarounds).
- Deterministic bundled font resolution via `nosos_text::Font::resolve` (mapping `Carlito`/`Calibri`, `Cambria`/`Caladea`, `Arial`, `Times New Roman`, `Courier New`, and variable-weight `Noto Naskh Arabic` Regular 400 + Bold 700).
- `TextMeasurer` backed by `nosos_text::measure` / `nosos_text::layout`, with pre-shaping truncation to visible bounds (capped at Excel's 32,767 characters) and bounded shaped-run caching.
- Direct vector glyph outline rasterization via `tiny-skia` (`OutlineBuilder`), matching `nosos-render`, with multi-run rich text, cell overflow into empty neighbors, and clipped rotated text.

---

## IronCalc Evaluation & Decision

Before implementing `jadawel-core`'s formula engine, we evaluated **`ironcalc` / `ironcalc_base` v0.9.1** (MIT OR Apache-2.0) directly from crates.io source inspection:

- **What IronCalc does well:** ~500 Excel functions, dynamic arrays, stack-depth unwinding (`DEFAULT_MAX_DEPTH = 64`), and permissive MIT/Apache-2.0 licensing.
- **Why Jadawel implements its own core & formula engine instead of adopting `ironcalc_base`:**
  1. **Closed function enum (blocks first-class Hijri functions):** `ironcalc_base::functions::Function` is a closed internal enum with no public UDF/extension hook, so adding native Umm al-Qura Hijri functions (`HIJRI.DATE`, `HIJRI.YEAR`, `HIJRI.MONTH`, `HIJRI.DAY`, `HIJRI.MONTH.NAME`, `HIJRI.TEXT`, `HIJRI.TODAY`, `GREGORIAN.FROM.HIJRI`) and Hijri Excel format codes (`B2` / `0x06` Kuwaiti tabular and `0x17` / `[~hijri]` Umm al-Qura) would require maintaining a fork.
  2. **Missing Arabic RTL, rich text, and chart modeling:** `ironcalc_base::types::Worksheet` (v0.9.1) has no `right_to_left` property, stores `shared_strings` as plain `Vec<String>` without rich-text runs, and does not model embedded charts or ODS spreadsheets.
  3. **Untrusted email-attachment security bounds:** While IronCalc guards recursion depth, it does not expose wall-clock deadlines or total evaluation step budgets against adversarial formulas, nor does its `.xlsx` loader enforce our strict ZIP-bomb ratio/size/entry limits, XML nesting-depth caps, materialized-byte budgets, sparse cell caps, or inert external-reference handling.
  4. **Pre-1.0 stability:** IronCalc's own crate documentation notes that APIs are pre-1.0 and recommends git dependencies until 1.0.0.

Building a focused, security-hardened formula engine and sparse workbook model inside `jadawel-core` keeps the dependency tree lean, gives first-class Umm al-Qura Hijri and Arabic RTL support from day one, and guarantees bounded execution on untrusted attachments.

---

## Security Model (Untrusted Email Attachments)

Every input is treated as hostile:

- **ZIP bombs & forged central directories:** Caps entry count, per-entry uncompressed size, total decompressed size (enforced while streaming deflate output, not just via ZIP central-directory headers), and compression ratio.
- **ZIP path traversal:** Rejects `..`, leading `/`, NUL bytes, and drive-qualified paths in both ZIP entries and OOXML relationship targets.
- **XML safety:** Disables DTDs and entity expansion (`allow_dtd: false` plus explicit `DOCTYPE`/`ENTITY` rejection) and enforces element nesting depth and node-count limits before DOM construction.
- **No network or filesystem access:** External links, external workbook references, data connections, and web queries are recorded as inert metadata and never fetched.
- **Active content never runs:** Macros (`vbaProject.bin`, `macrosheets/`), OLE (`embeddings/`), and ActiveX (`activeX/`) payloads are never read or run. Saving copies them as they are, if the file type can have them.
- **Anti-amplification & bounded memory:** Deduplicated `Arc<str>` storage for shared strings, font families, ODS repeated cells, and hyperlinks; total materialized-bytes budget (`max_materialized_bytes`); hyperlinks counted toward `max_materialized_cells`; ODS `repeat_rows × node_count` work budget; `O(1)` spatial merge index; viewport-clamped freeze panes; saturating arithmetic throughout (verified by debug CI builds).
- **Bounded formula evaluation:** Cache-first loading (recalculation is opt-in); dependency-graph construction and evaluation both run under step count, range-element, text-length (32,767 chars), and wall-clock budgets; timed-out evaluations never overwrite good cached values; circular references evaluate to `#CIRC!`.
- **Fuzzing & license policy:** `cargo-fuzz` target in [`fuzz/`](fuzz/fuzz_targets/parse_spreadsheet.rs) and `cargo-deny` license check in [`deny.toml`](deny.toml), both run automatically in CI.

---

## What Works Today

- **Parsers:**
  - `.xlsx` (SpreadsheetML): sheets, shared strings (`Arc<str>`), rich text runs, cached values & formulas (including UTF-8-safe shared formulas even when followers precede their anchor, and CSE array-formula ranges), styles (fonts, fills, borders, alignment, wrap, rotation, HLS theme tints, full 64-entry + workbook `<indexedColors>`, `<dxfs>`), custom & built-in number formats, `t="d"` ISO dates/times respecting `date1904`, merged cells, real Excel MDW column widths (`8.43 → 64 px`, `20 → 145 px`), row heights, hidden rows/columns, freeze panes, sheet protection, sheet RTL (`rightToLeft`), hyperlinks, image placeholders, and structured chart models (`ChartModel`).
  - `.ods` (OpenDocument Spreadsheet): tables, `table:protected`, RTL (`rl-tb`), styles, currency/percent/date/number formats, ISO date-time with fractional day & `date1904`, repeated rows/columns/cells with explicit `truncated` flagging (no silent data loss), >64 hidden empty rows via compact ranges, merged spans, OpenFormula-to-A1 translation, freeze panes (`settings.xml`), hyperlinks, and image/chart frames.
  - `.csv` / `.tsv`: UTF-8 with or without BOM, UTF-16 LE/BE with or without BOM, legacy encoding detection via `chardetng` + `encoding_rs` (including Windows-1256 Arabic), automatic delimiter detection (`,`, `\t`, `;`, `|`), RFC 4180 quoting, preserved blank lines, and RTL auto-detection.
- **Number & Hijri Formatting:** Excel format codes (general, decimals, thousands, `,` thousands scaling, conditional sections like `[>=1000000]` / `[<100]`, single-section `@` text formats like `"ID-"@`, percentages, currency including SAR `ر.س` / USD, negative `[Red]` sections, Gregorian date/time including Excel serial `60 → 1900-02-29`, LCID calendar `0x01` localized Gregorian, Eastern Arabic-Indic digits `[$-2000000]`, Kuwaiti tabular Hijri via `B2` / LCID `0x06`, and Umm al-Qura Hijri via LCID `0x17` / `[~hijri]`).
- **Sort and filter:** Select a range including its header and press Ctrl+Shift+L. Choose a column to sort entire rows, or filter it by values (dates in years, months and days, with a search), by one or two conditions, by the largest or smallest numbers or the average, by a period such as last month, or by color. **Reapply filter** looks at the rows again, and **Copy matching rows** copies the rows for which conditions in cells are true. Arrow keys move through the list, Space toggles a value and Enter applies the filter. XLSX saves keep hidden rows and filter criteria. For unsupported Excel rules, such as icons, the saved row visibility stays in place until you clear the filter.
- **Conditional formatting:** Add, change, order and delete rules in the side pane: compared values, texts, dates, blanks, errors, duplicates, top and bottom, averages, color scales, data bars, 17 icon sets and formulas. They are saved as Excel writes them.
- **Paste and fill:** Values, formulas, formats, links and merged cells are pasted in one undo step (links are not saved to the file yet), and relative references move with the cells. A copy from Excel for Windows brings its formulas; copies from Excel for Mac, LibreOffice and web pages bring values and formats; Google Sheets adds the formulas it marks. Formulas that need another sheet, a name or a table of their own workbook are pasted as their results, with a message. So are a formula on a table header and part of an array formula. Shown text that is not fully understood stays text, and dates keep their day between workbooks that count from 1900 and from 1904. A number format is kept only if every part of it is known to open in Excel; otherwise the cell keeps its shown text or the general format. A paste that would bring more formats than an Excel workbook holds is refused with a message. If the cells that a copied formula uses have moved since, it has to be copied again. Rows hidden by a filter are neither copied nor changed. A paste that would split a merged cell or an array formula changes nothing. Cut cells move once, with the references to them in formulas, names and charts; Esc cancels, and if the workbook changes before the paste they are copied instead, with a message.
- **Charts:** Select a header row with categories in the first column and up to 12 series, then press Alt+F1. Choose column, line, area or pie. Pie charts use one non-negative series. Charts follow edits to their source values. They can be moved, resized, copied and deleted, and a side pane changes their type, data, title, legend, labels, axes and colors. XLSX export writes native chart parts and retains imported chart XML. A new chart takes up to 4,096 points per series. The side pane takes up to 32,000, in columns or in rows.
- **Formula Engine:** Lexer, depth-bounded parser, budgeted dependency graph with topological sort and circular-reference detection (`#CIRC!`), 32,767-character text cap, bounded CSE array-formula range evaluation, common Excel math/aggregation/logical/text/lookup/date functions, and first-class Umm al-Qura Hijri functions (ported with attribution from Bareed's `src/hijri.rs`).
- **Virtualized Layout & Rasterizer (`nosos-text` + `tiny-skia`):** `O(log K)` sparse coordinate mapping opens 1,000,000-row sheets instantaneously; renders viewport-clamped 4-quadrant freeze panes, RTL mirrored grids with explicit LTR `readingOrder` support, merged cells (including merged hit-test resolution), cell text overflow into empty neighbors, multi-run rich text, font-family resolution, clipped rotated text, styled borders/fills, vector-outlined Arabic + Latin text via `nosos-text`, image placeholders, and range-backed charts.
- **Editor window and embeddable viewer (`jadawel-slint`):** Sheet tabs, virtualized scrolling with an RTL-mirrored horizontal scrollbar, frozen panes, zoom, click/drag/keyboard navigation (`Home`/`End`/`PageUp`/`PageDown`/`Ctrl|Cmd+Arrow`), OS clipboard TSV copy (`arboard`) that says when it is cut short, incremental Find (`Ctrl|Cmd+F`), light/dark themes, RTL UI toggle, and About with a static "Made with Slint" attribution (plain text, no link). The `jadawel` app opens the editor. A host that only shows files imports `JadawelViewer` from `ui/viewer.slint` and drives it with `ViewerState`; `tests/viewer_host` is a complete example.

### Not Yet Implemented (Planned for Later Phases)

- Interactive cell editing, formula bar editing, undo/redo, and saving `.xlsx`/`.ods` files.
- Full embedded image decoding and exact reproduction of imported chart styles. Uncommon chart types use a compact preview.
- Pivot tables and sparklines.

---

## Building & Testing

```bash
cargo build --release --locked -j 4
SLINT_EMIT_DEBUG_INFO=1 cargo test --release --locked -j 4
```

`SLINT_EMIT_DEBUG_INFO=1` (PowerShell: `$env:SLINT_EMIT_DEBUG_INFO = "1"`) makes the test build of
the UI carry Slint's debug info, which the tests that read the accessibility tree need. Without it
those assertions are skipped with a message and everything else still runs; CI always sets it. Debug
builds (`cargo test`) have the debug info without the variable. A release build without the variable
carries none, and neither does a release build of an application that depends on `jadawel-slint`.

Run the app on a blank workbook or a file, or draw a picture of one (without a file, `--render-png` draws the built-in bilingual demo workbook):

```bash
cargo run --release -p jadawel
cargo run --release -p jadawel -- path/to/report.xlsx
cargo run --release -p jadawel -- path/to/report.xlsx --render-png preview.png
```

---

## License

Jadawel is licensed under the **Mozilla Public License Version 2.0 (MPL-2.0)** — see [`LICENSE`](LICENSE).

- All Rust dependencies are verified via [`deny.toml`](deny.toml) to use MPL-2.0-compatible permissive or MPL-2.0 licenses (MIT, Apache-2.0, BSD-2/3-Clause, BSL-1.0, ISC, Zlib, Unicode-3.0, CC0-1.0, 0BSD, Unlicense, MPL-2.0); `self_cell` (if ever pulled in transitively) is explicitly elected under `Apache-2.0`.
- Text shaping and bundled open-source fonts (`Carlito`, `Caladea`, `Liberation`, `Noto Naskh Arabic`, `Noto Sans Symbols 2`, `Noto Emoji`) are provided by **`nosos-text`** (MPL-2.0). The fonts are under the SIL Open Font License 1.1; the licenses are in [`docs/font-licenses`](docs/font-licenses) and ship beside the app.
- The app's UI chrome (menus, toolbars, sidebars, dialogs, status bars) uses **Alexandria UI**, which comes with the shared [Maktab-Kit](https://github.com/Hamza-Labs-Core/Maktab-Kit) (the suite's title bar, design tokens and window behavior) and is licensed under the SIL Open Font License 1.1 — see [`Alexandria-OFL.txt`](docs/font-licenses/Alexandria-OFL.txt), which ships with the others. The Linux app also contains **Cantarell** ([license](docs/font-licenses/Cantarell-OFL.txt)), which winit uses for window frames. It is not used for spreadsheet content, which keeps the `nosos-text` fonts above.
- The icons are from **Tabler Icons** (MIT). Their notice is in [`THIRD-PARTY-NOTICES.txt`](THIRD-PARTY-NOTICES.txt) with those of the hyphenation patterns, the Unicode data and the root certificates. It ships beside the app with `LICENSE`.
- **Slint notice:** `jadawel-slint` and the `jadawel` desktop binary depend on **Slint** (`1.19.1`), used under the Slint Royalty-free Desktop, Mobile, and Web Applications License, version 2.0 (`LicenseRef-Slint-Royalty-free-2.0`). That license accepts exactly two forms of attribution: **(a)** showing Slint's own `AboutSlint` widget in an "About" screen or a similar place of the application, or **(b)** showing the Slint attribution badge on a public webpage where the application's binaries can be downloaded.
  - **Jadawel will comply through (b).** No Jadawel binaries are distributed yet: this repository publishes source code only, and there is no release or download page. Every future release page (and any other public page Jadawel binaries can be downloaded from) will carry the Slint attribution badge. The "Made with Slint" badge at the top of this README is the same badge, shown ahead of the first release.
  - The "Made with Slint" line in the About dialogs is a courtesy. It is static text and has no link; on its own it does **not** satisfy the license. (The app opens only one website, its own online guide, and asks first.)
  - **Every application that embeds `jadawel-slint` must satisfy (a) or (b) itself** (or use Slint under GPLv3 or a commercial Slint license instead); Jadawel's badge does not cover it.
