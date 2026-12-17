# Jadawel — Phase 2: Core Spreadsheet Editing, Live Recalc & `.xlsx`/`.csv` Save

**Depends on:** Phase 1 Viewer (`main` @ `68d9dbc`)  
**Goal:** Add full spreadsheet editing, live dependency-tracked formula recalculation, sheet/row/column structure editing, cell formatting, and standards-compliant `.xlsx` / `.csv` / `.tsv` serialization while preserving all Phase 1 security bounds.

---

## 1. Core Editing & Dependency Engine (`jadawel-core::edit`)

### 1.1 `EditSession` & Reversible Command Journal
- Wraps `Workbook` (`EditSession::new_blank(rtl: bool)` or `EditSession::open(bytes, format, limits)`).
- Rejects mutations on truncated/over-budget workbooks (`ensure_editable()`) so saving never silently drops hidden sheets/rows/cells.
- Bounded undo/redo stack tracking `revision: u64` and `saved_revision: u64` (`is_dirty()`):
  - `SetCellInput { sheet, row, col, raw: String }` (parses number, boolean, error, ISO/Hijri date, `=formula`, or shared string; clears cell on empty input)
  - `ClearRange { sheet, range }`
  - `SetRangeStyle { sheet, range, patch: StylePatch }` (bold, italic, underline, font, size, text color, fill color, borders, h-align, v-align, wrap, `num_fmt`)
  - `InsertRows` / `DeleteRows` / `InsertCols` / `DeleteCols` (with automatic formula reference shifting for relative A1 refs and `#REF!` invalidation for deleted targets!)
  - `SetRowHeight` / `SetColWidth` (clamped to `MIN_CELL_SIZE_PX` or `0.0` hidden)
  - `MergeCells` / `UnmergeCells`
  - `AddSheet` / `DeleteSheet` / `RenameSheet` / `ReorderSheet` / `SetSheetRtl`

### 1.2 Dependency Graph & Incremental Recalculation
- Extracts cell & range dependencies from every parsed formula AST into a sparse `DepGraph` (`precedents` & `dependents`).
- On cell edit or structural shift:
  - Computes affected dirty closure in topological order (Kahn / bounded DFS).
  - Detects circular references deterministically and flags cycle cells without infinite loops or stack overflow.
  - Evaluates dirty formula cells under the existing `Limits` step/recursion budget and updates cached `CellValue`s atomically.

---

## 2. Serialization & Export (`jadawel-core::write`)

### 2.1 `.xlsx` Writer (`write_xlsx(&Workbook) -> Result<Vec<u8>>`)
- Emits a valid OOXML `.xlsx` ZIP package:
  - `[Content_Types].xml`, `_rels/.rels`, `xl/workbook.xml`, `xl/_rels/workbook.xml.rels`
  - `xl/styles.xml` (deduplicated fonts, fills, borders, `numFmts`, `cellXfs`)
  - `xl/sharedStrings.xml` (deduplicated string table)
  - `xl/worksheets/sheet{N}.xml` (`sheetViews` with `rightToLeft` & freeze panes, `cols`, sparse `sheetData` rows/cells with formulas `<f>` + cached values `<v>`, `mergeCells`)
- Round-trip invariant: `open_xlsx(&write_xlsx(&wb)?)` preserves sheets, RTL flags, freeze panes, values, formulas, styles, merges, and column widths/row heights!

### 2.2 `.csv` / `.tsv` Writer (`write_delimited(&Workbook, sheet_idx, delimiter) -> Result<Vec<u8>>`)
- RFC 4180 quoting (`"`, `,`, `\r`, `\n`), UTF-8 output (optional BOM for Excel Arabic CSV compatibility), formula injection neutralizer option, bounded cell export.

---

## 3. Interactive Editing UI (`jadawel-slint` & `jadawel`)

- Editable formula bar (`=SUM(A1:A10)`) + double-click / F2 / direct-typing inline cell editor, Enter commits & advances down, Tab commits & advances in sheet direction (left in RTL, right in LTR!), Escape cancels edit.
- Compact formatting bar: Bold/Italic, Alignment, Number format preset (General, Number, Currency SAR/USD, Percent, Hijri Date), Sheet RTL toggle, Add/Rename/Delete Sheet, Undo/Redo, Save (`.xlsx` / `.csv`).
- Atomic save (`write_atomic`) refusing to overwrite input files silently (writes `<stem>-edited.xlsx` or explicit `-o` with hard-link/canonical alias checks).
- CLI subcommands: `jadawel new`, `jadawel recalc`, `jadawel export-csv`, `jadawel export-xlsx`.

---

## 4. Verification & TDD Gate
1. Formula recalculation tests: chained formulas (`A1 -> B1 -> C1`), cross-sheet refs (`Sheet2!A1`), range aggregates (`SUM`/`AVERAGE`/`IF`), circular reference detection, and row/column insert/delete reference shifting.
2. Round-trip `.xlsx` and `.csv` tests (including Arabic RTL sheets, Hijri dates, formulas, merged cells, and custom styles).
3. Truncated-workbook mutation guard test.
4. Slint event-loop tests covering inline typing, formula bar commit, RTL Tab/Enter navigation, Undo/Redo, and dirty/save state.
5. 100% green GitHub Actions CI (`--release --locked`, `clippy -D warnings`, `fuzz-check`, `cargo-deny`) + independent source-only review (`SHIP`).
