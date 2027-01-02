//! # `jadawel-core`
//!
//! Pure-Rust, GUI-agnostic spreadsheet engine for **Jadawel** (جداول):
//! - Security-hardened `.xlsx`, `.ods`, and `.csv`/`.tsv` parsing
//! - Sparse workbook model (scales to 1,048,576 rows)
//! - Excel, Arabic locale, and Umm al-Qura Hijri number/date formatting
//! - Bounded formula engine with dependency graph, circular-reference detection,
//!   and first-class Hijri functions
//! - Virtualized grid layout emitting renderer-agnostic display lists

mod accepted;
mod arabic_order;
pub mod calculation;
pub mod chart;
pub mod chart_edit;
mod chart_ex;
pub mod chart_look;
mod chart_parts;
mod chart_picture;
mod chart_xml;
pub mod clipboard;
pub mod clock;
pub mod columns;
mod comment_thread;
pub use comment_thread::{
    keep_mentions, CommentMention, CommentPerson, CommentPost, CommentThread, MAX_POSTS,
};
pub mod controls;
mod custom_view;
pub use custom_view::{CustomView, MAX_CUSTOM_VIEWS};
mod named_view;
mod ods_arrays;
mod ods_views;
pub use named_view::{NamedSheetView, SheetSort, MAX_SHEET_VIEWS};
pub mod decimal;
mod drawing_shift;
pub mod edit;
pub mod error;
mod excel_kind;
mod external;
pub mod filter;
mod fit;
pub mod formula;
mod go_to;
pub mod hijri;
#[cfg(not(target_arch = "wasm32"))]
pub mod hub;
mod keep;
pub mod layout;
#[cfg(all(feature = "logging", not(target_arch = "wasm32")))]
pub mod logging;
pub mod losses;
pub mod model;
pub mod modern_chart;
#[cfg(not(target_arch = "wasm32"))]
mod new_name;
mod number_code;
pub mod numfmt;
pub mod page_setup;
pub mod parser;
pub mod picture;
mod pivot_calc;
pub use pivot_calc::{
    calculated_field_name, CalculatedField, CALCULATED_FORMULA_MESSAGE, CALCULATED_NAME_MESSAGE,
    MAX_CALCULATED_FIELDS,
};
mod pivot_show;
pub mod recovery;
pub mod rules;
mod search;
pub mod security;
pub mod shapes;
mod sheet_view;
mod slicer;
mod timeline;
pub use sheet_view::{SheetMode, Split, ViewChange};
pub use slicer::{SlicerCard, SlicerItem, SlicerTarget, MAX_SLICERS};
pub use timeline::TimelineLevel;
mod shown;
pub mod sparkline;
mod special;
pub mod styles;
pub mod table;
pub mod table_looks;
pub mod table_xml;
pub mod templates;
pub mod text;
pub mod typing;
pub mod validation;
pub mod what_if;
pub mod write;
mod write_ods;
mod xml_text;

pub use accepted::AcceptedLosses;
pub use clipboard::Clip;
pub use clock::{CalcClock, CalcContext, CivilDate, ClockError, SystemClock};
pub use edit::{
    read_rule_areas, rule_areas_text, BorderPatch, CellInput, CellLook, EditSession, FillDirection,
    PaintReport, PasteMode, PasteOperation, PasteOptions, PasteReport, StylePatch,
};
pub use error::{JadawelError, Result};
pub use excel_kind::ExcelKind;
pub use formula::{
    evaluate_formula_str, evaluate_formula_str_at, evaluate_formula_str_with_clock,
    recalculate_workbook, recalculate_workbook_at, recalculate_workbook_with_clock,
    recalculate_workbook_with_date_and_clock, EvalLimits, OldResult, OldResults, RecalcReport,
};
pub use go_to::{
    find_places, find_places_at, named_places, named_places_at, names_for_formulas, search_key,
    shown_part, NoPlace, Place,
};
pub use layout::{
    DisplayCommand, DisplayList, GridLayout, LongText, Rect, SelectionRange, Viewport,
};
pub use model::{Cell, CellError, CellStyle, CellValue, Sheet, SourceFormat, Workbook};
pub use parser::parse_bytes;
#[cfg(not(target_arch = "wasm32"))]
pub use parser::parse_file;
pub use security::SecurityLimits;
pub use special::{special_cells, NoSpecial, Special, SpecialMetadata};
pub use table::{
    effective_cell_style, ods_table_loss_warning, resolve_builtin_excel_table_style,
    validate_table_name, wcag_contrast_ratio, workbook_has_tables, DxfStyle, OpaqueTablePart,
    Table, TableAutoFilter, TableBorders, TableColumn, TableCreateOptions, TableOptionsPatch,
    TableRawPart, TableStyleDef, TableStyleElement, TableStyleElementType,
};
pub use text::{MetricTextMeasurer, TextMeasurer, TextMetrics, TextStyleSpec};
pub use write::{
    col_index_to_letters, write_delimited, write_excel, write_markdown, write_xlsx,
    CsvExportOptions, MarkdownExportOptions,
};
pub use write_ods::{write_fods, write_ods, write_ots};
