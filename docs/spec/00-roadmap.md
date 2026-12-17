# Jadawel (جداول) — Full Multi-Phase Roadmap & Specification

**Status:** Phase 1 (Desktop Viewer) `SHIP` (`main` @ `68d9dbc`)  
**License:** MPL-2.0 (`cargo-deny` permissive-only dependencies)  
**Target Parity:** Microsoft Excel / LibreOffice Calc parity with Arabic-first RTL worksheets, Umm al-Qura & Kuwaiti Hijri calendars, memory-safe pure Rust (`#![forbid(unsafe_code)]` in core/render), bounded formula evaluation, and zero VBA/macros/external connections.

---

## Crate Architecture

- `jadawel-core`: Bounded `.xlsx`, `.ods`, `.csv`/`.tsv` readers; sparse `Workbook` / `Sheet` / `Cell` model (`BTreeMap` up to 1,048,576 × 16,384); Excel/Arabic/Hijri number formatter (`numfmt`, `hijri`); bounded formula lexer/parser/AST/evaluator (`formula`); dependency graph & incremental recalculator; command/undo-redo journal; virtualized `O(log K)` layout; and `.xlsx` / `.ods` / `.csv` writers.
- `jadawel-render`: Deterministic `tiny-skia` + `nosos-text` (`7d67890`) grid/cell/chart rasterizer.
- `jadawel-slint`: Embeddable Slint 1.19.1 `JadawelViewer` / `JadawelEditor` component (no forced `winit`, Bareed Desktop + Bareed Mobile ready).
- `jadawel`: Standalone desktop host & CLI (`--render-png`, batch convert/recalc/export).

---

## Phases

| Phase | Scope | Status |
|---|---|---|
| **Phase 1 — Hardened Desktop Viewer** | `.xlsx`/`.ods`/`.csv`/`.tsv` bounded viewer, RTL sheets, freeze panes, formula inspection, Umm al-Qura/Kuwaiti Hijri dates, TSV copy, Find, accessibility, Bareed Desktop embedding | **SHIP** (`68d9dbc`) |
| **Phase 2 — Core Cell/Formula Editing, Live Recalc & `.xlsx`/`.csv` Save** | `EditSession` with undo/redo, active cell & range editing (formula bar + inline edit), dependency graph + topological incremental recalculation (with cycle detection `#REF!`/`#CIRC!`), sheet management (add/rename/delete/reorder/RTL toggle), row/column insert/delete/resize, formatting (font/fill/border/align/numfmt/Hijri), atomic `.xlsx` & `.csv`/`.tsv` writers | **Next** (see `01-phase2-spreadsheet-editing.md`) |
| **Phase 3 — Sorting, Filtering, Conditional Formatting & Data Validation** | Multi-column sort (Arabic collation + numeric/date), AutoFilter, freeze pane editing, fill-handle autofill (numbers, dates, Hijri dates, formula reference shifting), conditional formatting rules & data bars, cell data validation | Planned |
| **Phase 4 — Charts (via Rosoom), Pivot Tables & Expanded Functions** | Full vector chart rendering & editing via `rosoom-core`/`rosoom-render` (bar, line, pie, area, scatter), pivot table aggregation, expanded Excel function library (`XLOOKUP`, `INDEX`/`MATCH`, `SUMIFS`, `COUNTIFS`, `LET`, `LAMBDA` bounded, Arabic/Hijri date functions), `.ods` writer | Planned |
| **Phase 5 — Mobile, Print/PDF Export & Pro Workflows** | Bareed Mobile touch spreadsheet (`jadawel-slint`), paginated print & PDF export (fit-to-page, repeating headers, gridlines), named ranges editor, workbook diffing | Planned |

---

## Non-Negotiable Invariants

1. **Security & Bounds:** Zero VBA/macros, zero external workbook links/network fetches, bounded formula evaluation steps & recursion depth, bounded ZIP/XML expansion, never overwrite an input file silently on save, never log spreadsheet cell values, formulas, or paths.
2. **Arabic-First RTL Spreadsheets:** Column `A` on the right when `sheet.right_to_left == true`, Arabic-Indic numeral display modes, Umm al-Qura & Kuwaiti Hijri date editing/formatting, and exact visual-direction arrow key navigation.
3. **TDD + CI Gate:** Every feature lands with deterministic unit/integration/Slint event-loop tests passing `--release --locked` across Linux, macOS, and Windows, `clippy --workspace --all-targets -- -D warnings`, `fuzz-check`, and `cargo-deny`.
