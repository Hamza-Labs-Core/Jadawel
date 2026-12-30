// SPDX-License-Identifier: MPL-2.0
//! `INDEX(A:C,0,3)` says in numbers which column it means. A formula with it only depends on
//! that column, and in one cell of the sheet only on the cell that it meets there.
use super::ast::{CellCoord, Expr, NAME_PARSE_DEPTH};
use super::tables;
use crate::model::{CellError, Workbook};

/// The cells that `INDEX` or `SINGLE` can mean, and what else a formula has to know for it.
pub(super) struct Narrow<'a> {
    /// A cell, a range or an error.
    pub(super) cells: Expr,
    /// Rows and columns that are worked out. Without them there is nothing but `cells`.
    pub(super) asks: Vec<&'a Expr>,
}

struct Area {
    sheet: Option<String>,
    rows: (u32, u32),
    cols: (u32, u32),
}

impl Area {
    fn of(wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Self> {
        let (scope, cells) = match expr {
            Expr::Name(name) => tables::definition(wb, at, name, NAME_PARSE_DEPTH)?,
            _ => (at.0, expr.clone()),
        };
        let (sheet, rows, cols) = match cells {
            Expr::RangeRef {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => (sheet, (start_row, end_row), (start_col, end_col)),
            Expr::CellRef { sheet, row, col } => (sheet, (row, row), (col, col)),
            _ => return None,
        };
        if rows.0 > rows.1 || cols.0 > cols.1 {
            return None;
        }
        // Without a sheet, a name means the one that it belongs to.
        let sheet = match sheet {
            None if scope != at.0 => Some(wb.sheets.get(scope)?.name.clone()),
            sheet => sheet,
        };
        Some(Self { sheet, rows, cols })
    }

    fn expr(self) -> Expr {
        let (sheet, (row, end_row), (col, end_col)) = (self.sheet, self.rows, self.cols);
        if (row, col) == (end_row, end_col) {
            return Expr::CellRef { sheet, row, col };
        }
        Expr::RangeRef {
            sheet,
            start_row: row,
            start_col: col,
            end_row,
            end_col,
        }
    }
}

/// Rows and columns of an area. A row or column is `None` if it is worked out, and 0 if it
/// means all of them.
struct Line<'a> {
    area: std::result::Result<Area, CellError>,
    row: Option<u32>,
    col: Option<u32>,
    asks: Vec<&'a Expr>,
}

/// A row or column that is written as a number, or left out.
fn told(arg: &Expr) -> Option<u32> {
    match arg {
        Expr::Missing => Some(0),
        Expr::Number(n) if n.is_finite() && *n >= 0. => Some(*n as u32),
        _ => None,
    }
}

impl<'a> Line<'a> {
    fn of(wb: &Workbook, at: CellCoord, expr: &'a Expr) -> Option<Self> {
        let Expr::Call { name, args } = expr else {
            return None;
        };
        let (from, places) = match args.as_slice() {
            [from, places @ ..] if name == "INDEX" && matches!(places.len(), 1 | 2) => {
                (from, places)
            }
            _ => return None,
        };
        let mut area = Area::of(wb, at, from)?;
        let size = |(first, last): (u32, u32)| last - first + 1;
        let (height, width) = (size(area.rows), size(area.cols));
        let (row, col) = match places {
            [row, col] => (told(row), told(col)),
            // One number for a single row counts its columns.
            [place] if height == 1 => (Some(1), told(place)),
            [place] if width == 1 => (told(place), Some(1)),
            _ => (told(&places[0]), Some(0)),
        };
        let asks = places.iter().filter(|place| told(place).is_none());
        let asks = asks.collect();
        let is_outside = row.is_some_and(|row| row > height) || col.is_some_and(|col| col > width);
        let area = if is_outside {
            Err(CellError::Ref)
        } else {
            for (place, lines) in [(row, &mut area.rows), (col, &mut area.cols)] {
                if let Some(place @ 1..) = place {
                    let line = lines.0 + place - 1;
                    *lines = (line, line);
                }
            }
            Ok(area)
        };
        Some(Self {
            area,
            row,
            col,
            asks,
        })
    }

    /// The one cell of them in the row or column of the formula, as far as that is known.
    fn meet(&mut self, (_, row, col): CellCoord) {
        let Ok(area) = &mut self.area else {
            return;
        };
        let is_one = |(first, last): (u32, u32)| first == last;
        let (one_row, one_col) = (is_one(area.rows), is_one(area.cols));
        let met = if self.asks.is_empty() {
            match (one_row, one_col) {
                (true, true) => return,
                (false, true) => (&mut area.rows, row),
                (true, false) => (&mut area.cols, col),
                (false, false) => {
                    self.area = Err(CellError::Value);
                    return;
                }
            }
        } else if self.row == Some(0) && !one_row {
            // One column of them, or all, which have no such cell.
            (&mut area.rows, row)
        } else if self.col == Some(0) && !one_col {
            (&mut area.cols, col)
        } else {
            return;
        };
        let (lines, own) = met;
        if (lines.0..=lines.1).contains(&own) {
            *lines = (own, own);
        } else {
            self.area = Err(CellError::Value);
        }
    }
}

/// What `INDEX` of cells, or `SINGLE` of it or of cells, reads in the cell `at`. `None` for
/// any other expression.
pub(super) fn narrowed<'a>(wb: &Workbook, at: CellCoord, expr: &'a Expr) -> Option<Narrow<'a>> {
    let Expr::Call { name, args } = expr else {
        return None;
    };
    let line = match args.as_slice() {
        [arg] if name == "SINGLE" => {
            let mut line = match arg {
                Expr::Call { .. } => Line::of(wb, at, arg)?,
                _ => Line {
                    area: Ok(Area::of(wb, at, arg)?),
                    row: Some(0),
                    col: Some(0),
                    asks: Vec::new(),
                },
            };
            line.meet(at);
            line
        }
        _ => Line::of(wb, at, expr)?,
    };
    Some(Narrow {
        cells: line.area.map_or_else(Expr::Error, Area::expr),
        asks: line.asks,
    })
}

/// The same if nothing has to be worked out for it.
pub(super) fn written(wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Expr> {
    let narrow = narrowed(wb, at, expr)?;
    narrow.asks.is_empty().then_some(narrow.cells)
}
