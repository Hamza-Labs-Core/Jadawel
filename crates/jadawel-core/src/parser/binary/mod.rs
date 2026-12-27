// SPDX-License-Identifier: MPL-2.0
//! Sparse BIFF readers. Never allocate from sheet dimensions or declared counts.
mod cfb;
mod formula;
mod xls;
mod xlsb;
use crate::error::{JadawelError, Result};
use crate::model::{Hyperlink, MergedRange};
use crate::security::{SafeZip, SecurityLimits};
use crate::{Cell, CellError, CellStyle, CellValue, Sheet, SourceFormat, Workbook};
use std::sync::Arc;
pub(super) use xls::parse as read_xls;
pub(super) use xlsb::parse as read_xlsb;

fn bad() -> JadawelError {
    JadawelError::MalformedContent("Invalid or unsupported binary workbook".into())
}
fn limit() -> JadawelError {
    JadawelError::SecurityLimit("Binary workbook exceeds import limits".into())
}
fn array<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N]> {
    b.get(at..)
        .and_then(|b| b.first_chunk())
        .copied()
        .ok_or_else(bad)
}
fn u16at(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(array(b, at)?))
}
fn u32at(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(array(b, at)?))
}
fn utf16(bytes: &[u8]) -> Result<String> {
    let (units, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(bad());
    }
    char::decode_utf16(units.iter().map(|v| u16::from_le_bytes(*v)))
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| bad())
}
#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (v, rest) = self.0.split_at_checked(n).ok_or_else(bad)?;
        self.0 = rest;
        Ok(v)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn short(&mut self) -> Result<u16> {
        u16at(self.take(2)?, 0)
    }
    fn long(&mut self) -> Result<u32> {
        u32at(self.take(4)?, 0)
    }
    fn index(&mut self, wide: bool) -> Result<u32> {
        if wide {
            self.long()
        } else {
            self.short().map(Into::into)
        }
    }
    fn float(&mut self) -> Result<f64> {
        finite(f64::from_le_bytes(array(self.take(8)?, 0)?))
    }
    fn unicode(&mut self, n: usize) -> Result<String> {
        if self.byte()? & 1 != 0 {
            utf16(self.take(n * 2)?)
        } else {
            Ok(self.take(n)?.iter().copied().map(char::from).collect())
        }
    }
    fn wide(&mut self) -> Result<String> {
        let n = self.long()?;
        if n == u32::MAX {
            return Ok(String::new());
        }
        if n > 32767 {
            return Err(limit());
        }
        utf16(self.take(n as usize * 2)?)
    }
    fn record(&mut self, wide: bool) -> Result<(u16, Reader<'a>)> {
        let (id, n) = if wide {
            let b = self.byte()?;
            let id = if b < 128 {
                b.into()
            } else {
                let high = self.byte()?;
                if high >= 128 {
                    return Err(bad());
                }
                u16::from(b & 127) | (u16::from(high) << 7)
            };
            let mut n = 0;
            for shift in [0, 7, 14, 21] {
                let v = self.byte()?;
                n |= usize::from(v & 127) << shift;
                if v < 128 {
                    break;
                }
                if shift == 21 {
                    return Err(bad());
                }
            }
            (id, n)
        } else {
            (self.short()?, usize::from(self.short()?))
        };
        Ok((id, Reader(self.take(n)?)))
    }
    fn range(&mut self, wide: bool, limits: &SecurityLimits) -> Result<MergedRange> {
        let (a, b, c, d) = (
            self.index(wide)?,
            self.index(wide)?,
            self.index(wide)?,
            self.index(wide)?,
        );
        if a > b || c > d {
            return Err(bad());
        }
        position(b, d, limits)?;
        Ok(MergedRange::clamped(a, c, b, d))
    }
}
fn finite(n: f64) -> Result<f64> {
    if n.is_finite() {
        Ok(n)
    } else {
        Err(bad())
    }
}
fn rk(v: u32) -> Result<CellValue> {
    let n = if v & 2 != 0 {
        f64::from((v as i32) >> 2)
    } else {
        f64::from_bits(u64::from(v & !3) << 32)
    };
    Ok(CellValue::Number(finite(if v & 1 != 0 {
        n / 100.
    } else {
        n
    })?))
}
fn error(n: u8) -> CellValue {
    CellValue::Error(match n {
        0 => CellError::Null,
        7 => CellError::Div0,
        15 => CellError::Value,
        23 => CellError::Ref,
        29 => CellError::Name,
        36 => CellError::Num,
        42 => CellError::Na,
        _ => CellError::Unknown,
    })
}
fn position(row: u32, col: u32, l: &SecurityLimits) -> Result<()> {
    if row > l.max_row_index.min(1048575) || col > l.max_col_index.min(16383) {
        return Err(limit());
    }
    Ok(())
}
struct Import<'a> {
    book: Workbook,
    strings: Vec<Arc<str>>,
    limits: &'a SecurityLimits,
    bytes: usize,
    cells: usize,
    visits: usize,
}
impl<'a> Import<'a> {
    fn new(title: &str, kind: SourceFormat, limits: &'a SecurityLimits) -> Self {
        Self {
            book: Workbook::new(title, kind),
            strings: Vec::new(),
            limits,
            bytes: limits.max_materialized_bytes,
            cells: limits.max_materialized_cells,
            visits: crate::parser::xlsx::MAX_HYPERLINK_CELL_VISITS,
        }
    }
    fn charge(&mut self, n: usize) -> Result<()> {
        self.bytes = self.bytes.checked_sub(n).ok_or_else(limit)?;
        Ok(())
    }
    fn sheet(&mut self, name: &str) -> Result<Sheet> {
        self.charge(name.len())?;
        Ok(Sheet::new(crate::edit::validate_sheet_name(
            name,
            &self.book.sheets,
            None,
        )?))
    }
    fn style(&mut self, id: u16) -> Result<()> {
        if self.book.styles.len() > 65536 {
            return Err(limit());
        }
        self.charge(std::mem::size_of::<CellStyle>())?;
        self.book.styles.push(CellStyle {
            num_fmt_id: id.into(),
            ..Default::default()
        });
        Ok(())
    }
    fn format(&mut self, id: u16, code: String) -> Result<()> {
        self.charge(code.len())?;
        self.book.number_formats.insert(id.into(), code.into());
        Ok(())
    }
    fn string(&mut self, s: String) -> Result<()> {
        if self.strings.len() >= self.limits.max_shared_strings {
            return Err(limit());
        }
        self.charge(s.len() + std::mem::size_of::<Arc<str>>())?;
        self.strings.push(s.into());
        Ok(())
    }
    fn shared(&self, id: u32) -> Result<CellValue> {
        Ok(CellValue::Text(
            self.strings.get(id as usize).ok_or_else(bad)?.clone(),
        ))
    }
    fn put(
        &mut self,
        s: &mut Sheet,
        pos: (u32, u32),
        xf: usize,
        value: CellValue,
        formula: Option<Arc<str>>,
    ) -> Result<()> {
        position(pos.0, pos.1, self.limits)?;
        self.cells = self.cells.checked_sub(1).ok_or_else(limit)?;
        self.charge(formula.as_deref().map_or(0, str::len))?;
        if let CellValue::Text(t) = &value {
            self.charge(t.len())?
        }
        let style_id = if xf + 1 < self.book.styles.len() {
            xf + 1
        } else {
            0
        };
        s.set_cell(
            pos.0,
            pos.1,
            Cell {
                value,
                formula,
                style_id,
                ..Default::default()
            },
        );
        Ok(())
    }
    fn merge(&mut self, s: &mut Sheet, range: MergedRange) -> Result<()> {
        if s.merged_cells.len() >= self.limits.max_merged_cells {
            return Err(limit());
        }
        self.charge(std::mem::size_of::<MergedRange>())?;
        s.merged_cells.push(range);
        Ok(())
    }
    fn note(&mut self, s: &mut Sheet, pos: (u32, u32), text: String) -> Result<()> {
        position(pos.0, pos.1, self.limits)?;
        self.charge(text.len() + 16)?;
        if s.comments.len() >= self.limits.max_materialized_cells {
            return Err(limit());
        }
        if s.get_cell(pos.0, pos.1).is_none() {
            self.put(s, pos, 0, CellValue::Empty, None)?
        }
        s.comments.insert(pos, text.into());
        s.has_comments = true;
        Ok(())
    }
    fn link(
        &mut self,
        s: &mut Sheet,
        range: MergedRange,
        target: String,
        external: bool,
    ) -> Result<()> {
        let area = u64::from(range.end_row - range.start_row + 1)
            * u64::from(range.end_col - range.start_col + 1);
        if area > crate::parser::xlsx::MAX_HYPERLINK_RANGE_CELLS as u64 || target.len() > 32767 {
            return Err(limit());
        }
        self.visits = self.visits.checked_sub(area as usize).ok_or_else(limit)?;
        self.charge(target.len())?;
        let link = Arc::new(Hyperlink {
            target: target.into(),
            is_external: external,
            tooltip: None,
            display: None,
        });
        for row in range.start_row..=range.end_row {
            for col in range.start_col..=range.end_col {
                self.charge(16)?;
                if s.get_cell(row, col).is_none() {
                    self.put(s, (row, col), 0, CellValue::Empty, None)?
                }
                s.get_cell_mut(row, col).ok_or_else(bad)?.hyperlink = Some(link.clone());
            }
        }
        Ok(())
    }
    fn finish(self) -> Result<Workbook> {
        if self.book.sheets.is_empty() {
            return Err(bad());
        }
        tracing::debug!(sheets = self.book.sheets.len(), "read binary workbook");
        Ok(self.book)
    }
}
