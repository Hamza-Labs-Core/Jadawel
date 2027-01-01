// SPDX-License-Identifier: MPL-2.0
//! Fill ordinary cells in one recalculation and undo transaction.
use super::*;
use crate::hijri::{excel_serial_to_gregorian, gregorian_to_excel_serial};
use chrono::{Datelike, Days, Months, NaiveDate};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Day,
    WorkingDay,
    Month,
    Year,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Linear,
    Growth,
    Date(Unit),
    Trend,
    Exponential,
}
pub struct Series<'a> {
    pub rows: bool,
    pub mode: Mode,
    pub step: f64,
    pub stop: Option<f64>,
    pub friday_weekend: bool,
    pub lists: &'a str,
    /// Number of cells in the dragged source. Otherwise infer leading seeds.
    pub seeds: Option<usize>,
}

const LISTS: &str =
    "January,February,March,April,May,June,July,August,September,October,November,December
Jan,Feb,Mar,Apr,May,Jun,Jul,Aug,Sep,Oct,Nov,Dec
يناير,فبراير,مارس,أبريل,مايو,يونيو,يوليو,أغسطس,سبتمبر,أكتوبر,نوفمبر,ديسمبر
ينا,فبر,مار,أبر,ماي,يون,يول,أغس,سبت,أكت,نوف,ديس
محرم,صفر,ربيع الأول,ربيع الآخر,جمادى الأولى,جمادى الآخرة,رجب,شعبان,رمضان,شوال,ذو القعدة,ذو الحجة
Sunday,Monday,Tuesday,Wednesday,Thursday,Friday,Saturday
Sun,Mon,Tue,Wed,Thu,Fri,Sat
الأحد,الإثنين,الثلاثاء,الأربعاء,الخميس,الجمعة,السبت
الاحد,الاثنين,الثلاثاء,الاربعاء,الخميس,الجمعة,السبت";

fn bad() -> JadawelError {
    JadawelError::MalformedContent("Invalid series or seed values".into())
}

pub fn western(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
            '٫' => '.',
            _ => c,
        })
        .collect()
}

fn date(start: NaiveDate, unit: Unit, n: i64, friday: bool) -> Option<NaiveDate> {
    let mut d = start;
    let advance = |d: NaiveDate, count: u64| {
        if n < 0 {
            d.checked_sub_days(Days::new(count))
        } else {
            d.checked_add_days(Days::new(count))
        }
    };
    let count = n.unsigned_abs();
    match unit {
        Unit::Day => advance(d, count),
        Unit::WorkingDay => {
            let work =
                |d: NaiveDate| (d.weekday().num_days_from_monday() + u32::from(friday)) % 7 < 5;
            let mut left = count;
            while left > 0 && !work(d) {
                d = advance(d, 1)?;
                if work(d) {
                    left -= 1;
                }
            }
            d = advance(d, (left / 5).checked_mul(7)?)?;
            left %= 5;
            while left > 0 {
                d = advance(d, 1)?;
                if work(d) {
                    left -= 1;
                }
            }
            Some(d)
        }
        Unit::Month | Unit::Year => {
            let m = Months::new(
                u32::try_from(count)
                    .ok()?
                    .checked_mul(if unit == Unit::Year { 12 } else { 1 })?,
            );
            d = if n < 0 {
                d.checked_sub_months(m)?
            } else {
                d.checked_add_months(m)?
            };
            if start.succ_opt()?.day() == 1 {
                d = d
                    .with_day(1)?
                    .checked_add_months(Months::new(1))?
                    .pred_opt()?;
            }
            Some(d)
        }
    }
}

// Prefer calendar steps over a day count when all the dates agree with
// the same month offset from the first seed.
fn calendar_step(values: &[f64], dates: bool) -> Option<(Unit, f64)> {
    let start = excel_serial_to_gregorian(values[0], dates)?;
    if values.len() == 1 {
        return Some((Unit::Day, 1.));
    }
    let second = excel_serial_to_gregorian(values[1], dates)?;
    let months = i64::from(second.year() - start.year()) * 12 + i64::from(second.month())
        - i64::from(start.month());
    if months == 0 {
        return None;
    }
    for (i, &serial) in values.iter().enumerate().skip(1) {
        if date(start, Unit::Month, months * i as i64, false)?
            != excel_serial_to_gregorian(serial, dates)?
            || serial.fract() != values[0].fract()
        {
            return None;
        }
    }
    Some((Unit::Month, months as f64))
}

// Fit y or log(y) against centered cell positions.
fn fit(values: &[f64], log: bool) -> Result<(f64, f64)> {
    if values.len() < 2 || log && values.iter().any(|x| *x <= 0.) {
        return Err(bad());
    }
    let n = values.len() as f64;
    let center = (n - 1.) / 2.;
    let mut sum = 0.;
    let mut cross = 0.;
    for (i, &v) in values.iter().enumerate() {
        let y = if log { v.ln() } else { v };
        sum += y;
        cross += (i as f64 - center) * y;
    }
    let slope = cross * 12. / (n * (n * n - 1.));
    Ok((sum / n - center * slope, slope))
}

fn text_pattern<'a>(s: &'a str, lists: &'a str) -> Box<dyn Fn(usize) -> CellValue + 'a> {
    for line in lists.split([';', '؛']).chain(LISTS.lines()) {
        let words: Vec<_> = line.split([',', '،']).map(str::trim).collect();
        if let Some(pos) = words.iter().position(|v| v.eq_ignore_ascii_case(s)) {
            return Box::new(move |i| CellValue::text(words[(pos + i) % words.len()]));
        }
    }
    let prefix = s.trim_end_matches(|c: char| c.is_ascii_digit() || ('٠'..='٩').contains(&c));
    let digits = &s[prefix.len()..];
    if let Ok(num) = western(digits).parse::<u64>() {
        let arabic = digits.chars().any(|c| ('٠'..='٩').contains(&c));
        let width = digits.chars().count();
        return Box::new(move |i| {
            let mut tail = format!("{:0width$}", u128::from(num) + i as u128);
            if arabic {
                tail = crate::hijri::to_arabic_indic_digits(&tail);
            }
            CellValue::text(format!("{prefix}{tail}"))
        });
    }
    let value = CellValue::text(s);
    Box::new(move |_| value.clone())
}

impl EditSession {
    pub fn fill_series(
        &mut self,
        index: usize,
        area: MergedRange,
        spec: &Series<'_>,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        let MergedRange {
            start_row: r,
            start_col: c,
            end_row: r2,
            end_col: c2,
        } = area;
        self.check_coords(index, r, c)?;
        self.check_coords(index, r2, c2)?;
        if r > r2
            || c > c2
            || u64::from(r2 - r + 1) * u64::from(c2 - c + 1) > MAX_RANGE_EDIT_CELLS as u64
            || !spec.step.is_finite()
            || spec.stop.is_some_and(|v| !v.is_finite())
        {
            return Err(bad());
        }
        if spec.lists.len() > MAX_CELL_TEXT_CHARS {
            return Err(bad());
        }
        let sheet = &self.wb.sheets[index];
        if sheet
            .merged_cells
            .iter()
            .any(|m| ranges_intersect(*m, area))
            || sheet.cells.busy().any(|(_, cell)| {
                cell.fixed_array()
                    .is_some_and(|a| ranges_intersect(a, area))
            })
        {
            return Err(bad());
        }
        self.check_content_edit(index, area)?;
        let mut planned = Vec::new();
        let mut native = None;
        let mut added = 0isize;
        let mut bytes = 0usize;
        let headers = paste::Headers::of(sheet, area);
        let (lines, len) = if spec.rows {
            (r2 - r, c2 - c)
        } else {
            (c2 - c, r2 - r)
        };
        for line in 0..=lines {
            let coords: Vec<_> = (0..=len)
                .map(|i| {
                    if spec.rows {
                        (r + line, c + i)
                    } else {
                        (r + i, c + line)
                    }
                })
                .filter(|&(y, _)| !sheet.filtered_out(y))
                .collect();
            if coords.is_empty() {
                continue;
            }
            let cell = |i: usize| {
                let (y, x) = coords[i];
                sheet.get_cell(y, x)
            };
            let first = cell(0).ok_or_else(bad)?;
            let mode = spec.mode;
            let n = if matches!(mode, Mode::Auto | Mode::Trend | Mode::Exponential) {
                spec.seeds.unwrap_or_else(|| {
                    (0..coords.len())
                        .take_while(|&i| cell(i).is_some_and(|v| !v.value.is_empty()))
                        .count()
                })
            } else {
                1
            };
            if n == 0 || n > coords.len() {
                return Err(bad());
            }
            let dates = self.wb.date_1904;
            let mut descending = false;
            let generate: Box<dyn Fn(usize) -> Option<CellValue> + '_> = match &first.value {
                CellValue::Text(s) if mode == Mode::Auto => {
                    let pattern = text_pattern(s, spec.lists);
                    Box::new(move |i| Some(pattern(i)))
                }
                CellValue::Number(start) => {
                    let start = *start;
                    let mut step = spec.step;
                    let mut base = start;
                    let mut unit = None;
                    let mut exp = false;
                    match mode {
                        Mode::Auto | Mode::Trend | Mode::Exponential => {
                            let values = (0..n)
                                .map(|i| match &cell(i).ok_or_else(bad)?.value {
                                    CellValue::Number(x) => Ok(*x),
                                    _ => Err(bad()),
                                })
                                .collect::<Result<Vec<_>>>()?;
                            exp = mode == Mode::Exponential;
                            let calendar = mode == Mode::Auto
                                && self
                                    .wb
                                    .format_code_for(first.style_id)
                                    .is_some_and(crate::numfmt::is_calendar_date);
                            let inferred = if calendar {
                                calendar_step(&values, dates)
                            } else {
                                None
                            };
                            if let Some((u, delta)) = inferred {
                                unit = Some(u);
                                step = delta;
                            } else if n == 1 && mode == Mode::Auto {
                                step = 1.;
                            } else {
                                (base, step) = fit(&values, exp)?;
                            }
                        }
                        Mode::Date(u) => {
                            if step.fract() != 0. {
                                return Err(bad());
                            }
                            unit = Some(u);
                        }
                        _ => {}
                    }
                    descending = if mode == Mode::Growth {
                        start * step < start
                    } else {
                        step < 0.
                    };
                    Box::new(move |i| {
                        let offset = step * i as f64;
                        let v = if let Some(u) = unit {
                            let d = date(
                                excel_serial_to_gregorian(start, dates)?,
                                u,
                                offset as i64,
                                spec.friday_weekend,
                            )?;
                            if !(1..=9999).contains(&d.year()) {
                                return None;
                            }
                            gregorian_to_excel_serial(d, dates) + start.rem_euclid(1.)
                        } else if mode == Mode::Growth {
                            start * step.powi(i as i32)
                        } else if exp {
                            (base + offset).exp()
                        } else {
                            base + offset
                        };
                        v.is_finite().then_some(CellValue::Number(v))
                    })
                }
                _ => return Err(bad()),
            };
            let indic = matches!(first.value, CellValue::Number(_))
                && !sheet.protected
                && coords[..n]
                    .iter()
                    .any(|&(y, x)| self.indic_seed == Some((self.revision, (index, y, x))));
            if indic {
                if self.wb.styles.len() >= format::MAX_CELL_FORMATS {
                    return Err(format::too_many_formats());
                }
                let code = self.wb.format_code_for(first.style_id).unwrap_or("General");
                native = Some((coords[0], first.style_id, format!("[$-02000C01]{code}")));
            }
            let begin = if matches!(mode, Mode::Trend | Mode::Exponential) {
                0
            } else {
                n
            };
            for (i, &(y, x)) in coords.iter().enumerate().skip(begin) {
                let value = generate(i).ok_or_else(bad)?;
                if let (Some(stop), CellValue::Number(v)) = (spec.stop, &value) {
                    // A decimal step can overshoot an exact boundary by one ulp.
                    let tolerance = 4. * f64::EPSILON * v.abs().max(stop.abs());
                    if (descending && *v < stop - tolerance)
                        || (!descending && *v > stop + tolerance)
                    {
                        break;
                    }
                }
                if let CellValue::Text(s) = &value {
                    bytes += s.len();
                    if bytes > 32 * 1024 * 1024 || s.chars().count() > MAX_CELL_TEXT_CHARS {
                        return Err(bad());
                    }
                }
                if headers.contain(y, x) {
                    return Err(bad());
                }
                if sheet.get_cell(y, x).is_none() {
                    added += 1;
                }
                let style_id = if sheet.protected {
                    format::base_style(&self.wb, sheet, y, x)
                } else {
                    first.style_id
                };
                planned.push((
                    y,
                    x,
                    indic,
                    Cell {
                        value,
                        style_id,
                        ..Cell::default()
                    },
                ));
            }
        }
        if planned.is_empty()
            || self.total_cells().saturating_add_signed(added) > self.wb.max_cells()
        {
            return Err(bad());
        }
        let places = || planned.iter().map(|&(y, x, ..)| (y, x)).collect();
        let old_results = self.check_results(index, places)?;
        self.run_recalc_transaction(
            ArrayBudgetProjection::FillRange {
                sheet: index,
                r_lo: r,
                r_hi: r2,
                c_lo: c,
                c_hi: c2,
                net_added: added,
            },
            move |wb| {
                old_results.take_away(wb);
                let native = native.map(|((r, c), style, code)| {
                    let id = with_format(wb, style, &code);
                    if let Some(seed) = wb.sheets[index].get_cell_mut(r, c) {
                        seed.style_id = id;
                    }
                    id
                });
                let page = &mut wb.sheets[index];
                for (y, x, indic, mut cell) in planned {
                    if indic {
                        cell.style_id = native.unwrap_or(cell.style_id);
                    }
                    page.set_cell(y, x, cell);
                }
                recompute_sheet_extents(page);
            },
        )
    }
}
