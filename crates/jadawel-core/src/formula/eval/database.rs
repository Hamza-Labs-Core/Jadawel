// SPDX-License-Identifier: MPL-2.0
//! Database functions share a filter. Each record contributes at most once.
use super::*;

pub(super) fn handles(name: &str) -> bool {
    matches!(
        name,
        "DAVERAGE"
            | "DCOUNT"
            | "DCOUNTA"
            | "DGET"
            | "DMAX"
            | "DMIN"
            | "DPRODUCT"
            | "DSTDEV"
            | "DSTDEVP"
            | "DSUM"
            | "DVAR"
            | "DVARP"
    )
}

type DbResult<T> = std::result::Result<T, CellError>;

enum Condition<'a> {
    Field(u32, Criteria),
    Formula(CellCoord, &'a str),
}

fn criterion(value: &CellValue) -> DbResult<Criteria> {
    let mut test = Criteria::parse(value)?;
    // Advanced Filter takes plain text as a prefix. An explicit "=" requests
    // equality, and a wildcard expression already specifies its own extent.
    if let CriteriaTarget::Text { pattern, .. } = &mut test.target {
        let text = value.to_plain_string();
        if !text.trim().starts_with(['=', '<', '>']) && !text.contains(['*', '?', '~']) {
            pattern.push(PatternToken::AnyRun);
        }
    }
    Ok(test)
}

impl EvalCtx<'_, '_> {
    pub(super) fn database(
        &mut self,
        wb: &Workbook,
        (sheet, row, col): CellCoord,
        name: &str,
        args: &[Expr],
    ) -> DbResult<CellValue> {
        let [database, field, criteria] = args else {
            return Err(CellError::Value);
        };
        let mut cells_of = |arg: &Expr| {
            let range = self.resolve_range_bounds(wb, (sheet, row, col), arg);
            if range.is_none() {
                self.asks_for(wb, (sheet, row, col), arg);
            }
            range.ok_or(CellError::Value)
        };
        let data = cells_of(database)?;
        let filter = cells_of(criteria)?;
        let (s, top, left, bottom, right) = data;
        let (cs, head, first, last, end) = filter;
        if head >= last || top >= bottom {
            return Err(CellError::Value);
        }
        for (_, r1, c1, r2, c2) in [data, filter] {
            let area = u64::from(r2 - r1 + 1) * u64::from(c2 - c1 + 1);
            if area > self.limits.max_range_elements as u64 {
                return Err(self.hit_limit());
            }
        }
        self.reads_range(data);
        self.reads_range(filter);
        let cell = |i: usize, r, c| wb.sheets[i].get_cell(r, c);
        let value = |i, r, c| cell(i, r, c).map_or(&CellValue::Empty, |x| &x.value);
        let mut headings = HashMap::new();
        for c in left..=right {
            let label = value(s, top, c).to_plain_string().to_lowercase();
            if !label.is_empty() {
                headings.entry(label).or_insert(c);
            }
        }
        let target = match self.eval_expr(wb, sheet, row, col, field) {
            CellValue::Empty if matches!(name, "DCOUNT" | "DCOUNTA") => None,
            CellValue::Number(n)
                if n >= 1. && n <= f64::from(right - left + 1) && n.fract() == 0. =>
            {
                Some(left + n as u32 - 1)
            }
            v @ (CellValue::Text(_) | CellValue::RichText(_)) => Some(
                *headings
                    .get(&v.to_plain_string().to_lowercase())
                    .ok_or(CellError::Value)?,
            ),
            CellValue::Error(e) => return Err(e),
            _ => return Err(CellError::Value),
        };
        let columns: Vec<_> = (first..=end)
            .map(|c| {
                (
                    c,
                    headings
                        .get(&value(cs, head, c).to_plain_string().to_lowercase())
                        .copied(),
                )
            })
            .collect();
        let mut alternatives = Vec::new();
        for r in head + 1..=last {
            let mut tests = Vec::new();
            for &(c, column) in &columns {
                if let Some(e) = self.tick() {
                    return Err(e);
                }
                let Some(x) = cell(cs, r, c) else { continue };
                if let Some(col) = column {
                    if !matches!(x.value, CellValue::Empty) {
                        tests.push(Condition::Field(col, criterion(&x.value)?));
                    }
                } else if let Some(formula) = x.formula.as_deref() {
                    tests.push(Condition::Formula((cs, r, c), formula));
                } else if !matches!(x.value, CellValue::Empty) {
                    return Err(CellError::Value);
                }
            }
            if tests.is_empty() {
                alternatives.clear();
                break;
            }
            alternatives.push(tests);
        }
        let mut totals = Totals::default();
        for r in top + 1..=bottom {
            if let Some(e) = self.tick() {
                return Err(e);
            }
            let mut matched = alternatives.is_empty();
            'alternative: for tests in &alternatives {
                for test in tests {
                    if let Some(e) = self.charge_work(1) {
                        return Err(e);
                    }
                    let hit = match test {
                        Condition::Field(c, test) => {
                            self.criteria_matches(test, value(s, r, *c))?
                        }
                        Condition::Formula(at, formula) => {
                            let offset = r - top - 1;
                            let shifted =
                                crate::edit::shift_formula_relative(formula, i64::from(offset), 0);
                            let mut expr = wb
                                .parse_formula(&shifted, self.limits.max_depth)
                                .map_err(|_| CellError::Value)?;
                            let at = (at.0, at.1 + offset, at.2);
                            tables::resolve(wb, at, &mut expr);
                            settle_lines(wb, at, &mut expr, None);
                            coerce_bool(&self.eval_expr(wb, at.0, at.1, at.2, &expr))
                                .unwrap_or(false)
                        }
                    };
                    if !hit {
                        continue 'alternative;
                    }
                }
                matched = true;
                break;
            }
            if matched {
                if let Some(c) = target {
                    if self.circular.contains(&(s, r, c)) {
                        return Err(CellError::Circular);
                    }
                    totals.add(name, value(s, r, c))?;
                } else {
                    totals.count += 1;
                }
            }
        }
        totals.finish(name)
    }
}

#[derive(Default)]
struct Totals {
    single: Option<CellValue>,
    count: u32,
    result: f64,
    mean: f64,
    m2: f64,
}

impl Totals {
    fn add(&mut self, name: &str, value: &CellValue) -> DbResult<()> {
        if name == "DGET" {
            if self.single.is_some() {
                return Err(CellError::Num);
            }
            self.single = Some(match value {
                CellValue::Empty => CellValue::Number(0.),
                v => v.clone(),
            });
            return Ok(());
        }
        if name == "DCOUNTA" {
            self.count += u32::from(!matches!(value, CellValue::Empty));
            return Ok(());
        }
        let x = match value {
            CellValue::Number(x) => *x,
            CellValue::Error(e) if name != "DCOUNT" => return Err(*e),
            _ => return Ok(()),
        };
        self.count += 1;
        match name {
            "DSUM" => self.result += x,
            "DMAX" | "DMIN" | "DPRODUCT" if self.count == 1 => self.result = x,
            "DMAX" => self.result = self.result.max(x),
            "DMIN" => self.result = self.result.min(x),
            "DPRODUCT" => self.result *= x,
            "DCOUNT" => (),
            _ => {
                // Welford's recurrence avoids subtracting two large sums of squares.
                let delta = x - self.mean;
                self.mean += delta / f64::from(self.count);
                self.m2 += delta * (x - self.mean);
            }
        }
        Ok(())
    }

    fn finish(self, name: &str) -> DbResult<CellValue> {
        let n = f64::from(self.count);
        let result = match name {
            "DGET" => return self.single.ok_or(CellError::Value),
            "DCOUNT" | "DCOUNTA" => n,
            "DAVERAGE" if self.count == 0 => return Err(CellError::Div0),
            "DAVERAGE" => self.mean,
            "DVAR" | "DVARP" | "DSTDEV" | "DSTDEVP" => {
                let divisor = if name.ends_with('P') { n } else { n - 1. };
                if divisor <= 0. {
                    return Err(CellError::Div0);
                }
                let variance = self.m2 / divisor;
                if name.starts_with("DSTDEV") {
                    variance.sqrt()
                } else {
                    variance
                }
            }
            _ => self.result,
        };
        if result.is_finite() {
            Ok(CellValue::Number(result))
        } else {
            Err(CellError::Num)
        }
    }
}
