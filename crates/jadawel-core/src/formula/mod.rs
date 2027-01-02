pub mod ast;
pub mod audit;
mod caret;
mod cells;
pub mod eval;
pub(crate) mod excel_names;
pub mod functions;
pub(crate) mod known;
pub mod lexer;
mod missing;
mod narrow;
mod over_sheets;
pub mod parser;
pub(crate) mod point;
pub(crate) mod sheet_range;
pub(crate) mod signs;
pub(crate) mod tables;

pub use ast::{CellCoord, DependencyGraph, Expr, Grid};
pub(crate) use caret::reference_spans;
pub use caret::{help, insert_function, references, Help, Names, Offer, Reference};
pub(crate) use eval::{
    can_give_block, is_newer, month_named, names_month, note_inputs, shows_unresolved, spill,
    text_number, without_result, MonthName, WAS_OLD,
};
pub use eval::{
    evaluate_formula_str, evaluate_formula_str_at, evaluate_formula_str_with_clock,
    recalculate_workbook, recalculate_workbook_at, recalculate_workbook_with_clock,
    recalculate_workbook_with_date_and_clock, EvalLimits, OldResult, OldResults, RecalcReport,
};
pub use excel_names::to_shown as shown_formula;
pub use missing::{missing, Missing};
pub use parser::parse_formula;
pub use point::{reference_on_sheet, reference_text, takes_reference};

// Keep the native build_budgeted API compatible with std::time::Instant.
#[cfg(not(target_arch = "wasm32"))]
pub use std::time::Instant as EvalStart;

/// Without a monotonic clock, rely on the step, depth and range budgets.
/// Zero-duration preflights still expire immediately.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy)]
pub struct EvalStart;

#[cfg(target_arch = "wasm32")]
impl EvalStart {
    pub fn now() -> Self {
        Self
    }

    pub(crate) fn elapsed(self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
}
