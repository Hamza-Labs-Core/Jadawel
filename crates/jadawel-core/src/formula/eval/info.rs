// SPDX-License-Identifier: MPL-2.0
//! Functions that say something about a value, a cell or a sheet: `ISERR`, `TYPE`, `CELL`,
//! `SHEET`, `FORMULATEXT`, `ADDRESS` and the like.
use super::lookup::Attempt;
use super::*;
use crate::losses::LossKind;
use crate::model::col_index_to_name;

pub(super) const FUNCTIONS: &[&str] = &[
    "ADDRESS",
    "AREAS",
    "CELL",
    "ERROR.TYPE",
    "FORMULATEXT",
    "HYPERLINK",
    "INFO",
    "ISERR",
    "ISEVEN",
    "ISFORMULA",
    "ISLOGICAL",
    "ISNONTEXT",
    "ISODD",
    "ISREF",
    "N",
    "NA",
    "SHEET",
    "SHEETS",
    "TYPE",
];

/// The longest formula of a cell, and the longest text that `FORMULATEXT` gives.
const MAX_FORMULA: usize = 8_192;

impl EvalCtx<'_, '_> {
    pub(super) fn about(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let number = |n: usize| CellValue::Number(n as f64);
        match (name, args) {
            ("NA", []) => Err(CellError::Na),
            ("ADDRESS", [_, _, ..]) if args.len() <= 5 => self.address(wb, at, args),
            ("AREAS", [arg]) => {
                // A reference to several areas is not read here at all.
                self.place_arg(wb, at, name, arg)?;
                Ok(number(1))
            }
            ("CELL", [what, arg]) => self.about_cell(wb, at, what, arg),
            // The cell that was changed last, or something about this computer.
            ("CELL", [_]) | ("INFO", [_]) => self.unclear(CellError::Na),
            ("ERROR.TYPE", [arg]) => {
                let value = self.eval_expr(wb, at.0, at.1, at.2, arg);
                let CellValue::Error(error) = value else {
                    return Err(CellError::Na);
                };
                Ok(number(match error {
                    CellError::Null => 1,
                    CellError::Div0 => 2,
                    CellError::Value => 3,
                    CellError::Ref => 4,
                    CellError::Name => 5,
                    CellError::Num => 6,
                    CellError::Na => 7,
                    CellError::Spill => 9,
                    CellError::Calc => 14,
                    // Excel has a result there, or another error.
                    CellError::Circular | CellError::Limit | CellError::Unknown => {
                        return self.unclear(error);
                    }
                }))
            }
            ("FORMULATEXT", [arg]) => {
                let range = self.place_arg(wb, at, name, arg)?;
                self.formula_text(wb, range)
            }
            ("HYPERLINK", [link]) => self.value(wb, at, link),
            ("HYPERLINK", [link, shown]) => {
                if self.value(wb, at, link).is_err() {
                    // Whether the text is shown all the same is not described.
                    self.unsupported = true;
                }
                self.value(wb, at, shown)
            }
            ("ISERR", [arg]) => {
                let value = self.eval_expr(wb, at.0, at.1, at.2, arg);
                Ok(CellValue::Bool(
                    matches!(value, CellValue::Error(error) if error != CellError::Na),
                ))
            }
            ("ISLOGICAL", [arg]) => {
                let value = self.eval_expr(wb, at.0, at.1, at.2, arg);
                Ok(CellValue::Bool(matches!(value, CellValue::Bool(_))))
            }
            ("ISNONTEXT", [arg]) => {
                let value = self.eval_expr(wb, at.0, at.1, at.2, arg);
                Ok(CellValue::Bool(type_rank(&value) != 2))
            }
            ("ISEVEN" | "ISODD", [arg]) => {
                let value = self.value(wb, at, arg)?;
                if matches!(value, CellValue::Bool(_)) {
                    return Err(CellError::Value);
                }
                let n = self.coerce_number(wb, &value);
                // A text can be a date or an amount for Excel.
                self.unsupported |=
                    n.is_err() && value.to_plain_string().chars().any(char::is_numeric);
                Ok(CellValue::Bool(
                    (n?.trunc().abs() % 2. == 0.) == (name == "ISEVEN"),
                ))
            }
            ("ISFORMULA", [arg]) => {
                let (sheet, r1, c1, r2, c2) = self.place_arg(wb, at, name, arg)?;
                self.unsupported |= (r1, c1) != (r2, c2);
                let cells = wb.sheets.get(sheet).ok_or(CellError::Ref)?;
                let has_one = cells.get_cell(r1, c1).is_some_and(|c| c.formula.is_some());
                Ok(CellValue::Bool(
                    has_one || self.is_in_array(wb, (sheet, r1, c1))?,
                ))
            }
            ("ISREF", [arg]) => {
                let arg = self.whole(wb, at, name, arg, false);
                let is_cells = self.resolve_range_bounds(wb, at.0, &arg).is_some();
                Ok(CellValue::Bool(is_cells))
            }
            ("N", [arg]) => Ok(match self.one_value(wb, at, arg)? {
                CellValue::Error(error) => return Err(error),
                CellValue::Number(n) => CellValue::Number(n),
                CellValue::Bool(true) => number(1),
                _ => number(0),
            }),
            ("SHEET", []) => {
                self.unsupported |= has_other_sheets(wb);
                Ok(number(at.0 + 1))
            }
            ("SHEET", [arg]) => {
                self.unsupported |= has_other_sheets(wb);
                let index = match self.whole(wb, at, name, arg, false) {
                    Expr::Error(error) => return Err(error),
                    Expr::Text(name) => wb.sheet_index_by_name(&name).ok_or(CellError::Na)?,
                    arg => self.range_arg(wb, at.0, &arg).ok_or(CellError::Ref)?.0,
                };
                Ok(number(index + 1))
            }
            ("SHEETS", []) => {
                self.unsupported |= has_other_sheets(wb);
                Ok(number(wb.sheets.len()))
            }
            ("SHEETS", [arg]) => {
                self.place_arg(wb, at, name, arg)?;
                Ok(number(1))
            }
            ("TYPE", [arg]) => Ok(number(match self.one_value(wb, at, arg) {
                // Several values that were worked out.
                Err(_) => 64,
                Ok(CellValue::Empty | CellValue::Number(_)) => 1,
                Ok(CellValue::Text(_) | CellValue::RichText(_)) => 2,
                Ok(CellValue::Bool(_)) => 4,
                Ok(CellValue::Error(_)) => 16,
            })),
            // Excel does not take such a formula.
            _ => self.unclear(CellError::Value),
        }
    }

    fn unclear<T>(&mut self, error: CellError) -> Attempt<T> {
        self.unsupported = true;
        Err(error)
    }

    /// The value of an argument, or `Err` if it has several that are not cells.
    fn one_value(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<CellValue> {
        let grid = self.grid(wb, at, arg);
        self.unsupported |= unknown(&grid.first());
        if !grid.is_one() {
            self.unsupported |= grid.place.is_some();
            return Err(CellError::Value);
        }
        Ok(grid.first())
    }

    /// The cells that an argument means, whatever is in them.
    fn place_arg(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        arg: &Expr,
    ) -> Attempt<RangeKey> {
        match self.whole(wb, at, name, arg, false) {
            Expr::Error(error) => Err(error),
            arg => self.range_arg(wb, at.0, &arg).ok_or(CellError::Ref),
        }
    }

    /// Whether a cell without a formula of its own belongs to an older array formula. What
    /// Excel says about a cell that a newer formula fills is not described.
    fn is_in_array(&mut self, wb: &Workbook, at: CellCoord) -> Attempt<bool> {
        let (index, row, col) = at;
        let sheet = wb.sheets.get(index).ok_or(CellError::Ref)?;
        let is_blank = sheet.get_cell(row, col).is_none_or(|c| c.value.is_empty());
        let known = match self.fillers.get(&index) {
            Some(known) => known.clone(),
            None => {
                if let Some(error) = self.charge_work(sheet.cells.len() as u64) {
                    return Err(error);
                }
                let all = sheet.cells.iter();
                let all = all.filter(|(_, c)| c.array_range.is_some() || c.spill.is_some());
                let known: Arc<[(u32, u32)]> = all.map(|(&place, _)| place).collect();
                self.fillers.insert(index, known.clone());
                known
            }
        };
        if let Some(error) = self.charge_work(known.len() as u64) {
            return Err(error);
        }
        for &(r, c) in known.iter().take_while(|&&(r, _)| r <= row) {
            let Some(cell) = sheet.get_cell(r, c) else {
                continue;
            };
            let is_there = cell.array_range.is_some_and(|area| area.contains(row, col));
            if cell.spill.is_some() {
                // The result may come later, and then a blank cell can be in it.
                self.unsupported |= is_there || (is_blank && c <= col);
            } else if is_there && !is_blank {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn formula_text(
        &mut self,
        wb: &Workbook,
        (sheet, row, col, _, _): RangeKey,
    ) -> Attempt<CellValue> {
        let place = (sheet, row, col);
        let sheet = wb.sheets.get(sheet).ok_or(CellError::Ref)?;
        let cell = sheet.get_cell(row, col);
        let Some((cell, formula)) = cell.and_then(|c| Some((c, c.formula.as_deref()?))) else {
            // Excel shows the formula in all cells of an older array.
            self.unsupported |= self.is_in_array(wb, place)?;
            return Err(CellError::Na);
        };
        let is_array = cell.fixed_array().is_some();
        // Excel puts an `@` in some formulas, and the name of a file for its number.
        self.unsupported |= (cell.spill.is_none() && !is_array && gives_block(wb, place, formula))
            || has_other_file(formula);
        let shown = wb.shown_formula(formula);
        let text = if is_array {
            format!("{{={shown}}}")
        } else {
            format!("={shown}")
        };
        if text.encode_utf16().count() > MAX_FORMULA {
            return Err(CellError::Na);
        }
        Ok(bounded_text(text))
    }

    fn about_cell(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        what: &Expr,
        arg: &Expr,
    ) -> Attempt<CellValue> {
        let what = self.value(wb, at, what)?.to_plain_string();
        let (sheet, row, col, _, _) = self.place_arg(wb, at, "CELL", arg)?;
        let number = |n: u32| Ok(CellValue::Number(f64::from(n) + 1.));
        match what.to_ascii_lowercase().as_str() {
            "row" => number(row),
            "col" => number(col),
            // From another sheet, the name of the file is in it.
            "address" if sheet == at.0 => Ok(CellValue::text(format!(
                "${}${}",
                col_index_to_name(col),
                row + 1
            ))),
            "contents" => match self.cell(wb, sheet, (row, col)) {
                CellValue::Error(error) => Err(error),
                value => Ok(value),
            },
            "type" => {
                let kind = match self.cell(wb, sheet, (row, col)) {
                    CellValue::Empty => "b",
                    CellValue::Text(_) | CellValue::RichText(_) => {
                        // "l" is described for a text constant, and not for a result.
                        let cell = wb.sheets[sheet].get_cell(row, col);
                        self.unsupported |= cell.is_some_and(|cell| cell.formula.is_some())
                            || self.is_in_array(wb, (sheet, row, col))?;
                        "l"
                    }
                    _ => "v",
                };
                Ok(CellValue::text(kind))
            }
            // Formats, widths and the place of the file, or a word in another language.
            _ => self.unclear(CellError::Value),
        }
    }

    fn address(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<CellValue> {
        let mut told = |index: usize| match args.get(index) {
            None | Some(Expr::Missing) => Ok(None),
            Some(arg) => self.value(wb, at, arg).map(Some),
        };
        let (row, col) = (told(0)?, told(1)?);
        let (kind, is_a1, sheet) = (told(2)?, told(3)?, told(4)?);
        let mut number = |value: Option<CellValue>, default: f64| {
            value.map_or(Ok(default), |value| self.coerce_number(wb, &value))
        };
        let (row, col) = (number(row, 0.)?.trunc(), number(col, 0.)?.trunc());
        let kind = number(kind, 1.)?.trunc();
        let is_a1 = is_a1.map_or(Ok(true), |value| coerce_bool(&value))?;
        let fits = (1. ..=f64::from(MAX_EXCEL_ROWS)).contains(&row)
            && (1. ..=f64::from(MAX_EXCEL_COLS)).contains(&col)
            && (1. ..=4.).contains(&kind);
        if !fits {
            return Err(CellError::Value);
        }
        let (row, col) = (row as u32, col as u32);
        let (fixed_row, fixed_col) = (kind <= 2., kind == 1. || kind == 3.);
        let cell = if is_a1 {
            let sign = |fixed: bool| if fixed { "$" } else { "" };
            let name = col_index_to_name(col - 1);
            format!("{}{name}{}{row}", sign(fixed_col), sign(fixed_row))
        } else {
            let part = |letter: char, n: u32, fixed: bool| {
                if fixed {
                    format!("{letter}{n}")
                } else {
                    format!("{letter}[{n}]")
                }
            };
            part('R', row, fixed_row) + &part('C', col, fixed_col)
        };
        let Some(sheet) = sheet.map(|sheet| sheet.to_plain_string()) else {
            return Ok(CellValue::text(cell));
        };
        if sheet.is_empty() || sheet.contains('.') {
            // Whether it has quotes then is not described.
            return self.unclear(CellError::Value);
        }
        let starts_well = sheet.starts_with(|c: char| c.is_alphabetic() || c == '_');
        let is_simple = starts_well
            && sheet.chars().all(|c| c.is_alphanumeric() || c == '_')
            && !crate::edit::looks_like_a_cell(&sheet);
        Ok(bounded_text(if is_simple {
            format!("{sheet}!{cell}")
        } else {
            format!("'{}'!{cell}", sheet.replace('\'', "''"))
        }))
    }
}

/// Whether the file has sheets that are not here, such as a chart on its own sheet. Excel
/// counts them.
fn has_other_sheets(wb: &Workbook) -> bool {
    let kinds = wb.unkept.kinds();
    kinds.contains(LossKind::OtherSheets)
        || kinds.contains(LossKind::Macros)
        || !wb.truncation_warnings.is_empty()
}

/// Whether a formula reads another workbook, as `[1]Data!A1` does.
fn has_other_file(formula: &str) -> bool {
    let mut parts: Vec<&str> = formula.split('!').collect();
    parts.pop();
    parts.iter().any(|before| before.contains('['))
}
