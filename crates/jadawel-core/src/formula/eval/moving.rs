// SPDX-License-Identifier: MPL-2.0
//! `INDIRECT` and `OFFSET`, which only say while a workbook is worked out which cells they
//! mean. Those cells take the place of the call before the formula is worked out, so every
//! function reads them as it reads any other cells. If one of them was worked out after its
//! reader, the workbook is worked out again with the reader behind it.
use super::arrays::{is_lambda, is_reference, parts, plain, reference, same_name, Source};
use super::lookup::Attempt;
use super::spill::Spills;
use super::*;
use crate::formula::ast::{asks_where, INSIDE};
use crate::formula::cells::FormulaCells;
use std::collections::BTreeMap;

const MOVING: &[&str] = &["INDIRECT", "OFFSET"];
/// From this pass on, a formula that still reads other cells than before has no result.
const SETTLED_AFTER: usize = 7;
/// From this one on, that goes for all of them.
const LAST_PASS: usize = 9;
/// How many calls of functions are replaced by what they work out in one formula, and the parts
/// that they may have. Every call that is left can go on to call others.
const MOST_PLACED: usize = 64;
const MOST_PARTS: u64 = 20_000;
/// How many names may stand for one another.
const MAX_NAMES: usize = 8;

pub(super) fn is_moving(expr: &Expr) -> bool {
    matches!(expr, Expr::Call { name, .. } if MOVING.contains(&&**name))
}

/// Whether this calls a `LAMBDA` that is written in it.
fn is_applied(expr: &Expr) -> bool {
    matches!(expr, Expr::Call { name, args }
        if name == "@APPLY" && args.first().is_some_and(is_lambda))
}

/// Whether a text can have one of these functions.
fn has_word(text: &str) -> bool {
    let bytes = text.as_bytes();
    MOVING.iter().any(|word| {
        bytes
            .windows(word.len())
            .any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
    })
}

/// Whether such a function is in a formula, or in a name that it uses.
pub(super) fn moves(wb: &Workbook, at: CellCoord, expr: &Expr, in_names: bool) -> bool {
    fn search(wb: &Workbook, at: CellCoord, expr: &Expr, names: usize) -> bool {
        match expr {
            Expr::Unary { expr, .. } => search(wb, at, expr, names),
            Expr::Binary { left, rest } => {
                search(wb, at, left, names)
                    || rest.iter().any(|(_, right)| search(wb, at, right, names))
            }
            Expr::Call { args, .. } => {
                is_moving(expr) || args.iter().any(|arg| search(wb, at, arg, names))
            }
            Expr::Name(name) if names < MAX_NAMES => lines::definition(wb, at, name)
                .is_some_and(|(scope, def)| search(wb, (scope, at.1, at.2), &def, names + 1)),
            _ => false,
        }
    }
    search(wb, at, expr, if in_names { 0 } else { MAX_NAMES })
}

/// Whether a part of a formula uses a name that a `LET` or `LAMBDA` around it gives. What that
/// stands for is not known there. `own` has the names that the part gives itself.
fn is_open<'a>(expr: &'a Expr, own: &mut Vec<&'a str>) -> bool {
    match expr {
        Expr::Name(name) => {
            name.ends_with(INSIDE) && !own.iter().any(|own| same_name(own, plain(name)))
        }
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => is_open(expr, own),
        Expr::Binary { left, rest } => {
            is_open(left, own) || rest.iter().any(|(_, right)| is_open(right, own))
        }
        Expr::Call { name, args } => {
            let outside = own.len();
            let last = args.len().saturating_sub(1);
            let (is_let, is_lambda) = (name == "LET", name == "LAMBDA");
            let mut next = None;
            let found = args.iter().enumerate().any(|(index, arg)| {
                let gives = index < last && (is_lambda || is_let && index % 2 == 0);
                if let (true, Expr::Name(name)) = (gives, arg) {
                    if is_lambda {
                        own.push(plain(name));
                    } else {
                        next = Some(plain(name));
                    }
                    return false;
                }
                let found = is_open(arg, own);
                // A value does not know its own name.
                own.extend(next.take());
                found
            });
            own.truncate(outside);
            found
        }
        _ => false,
    }
}

/// Functions that only use some of what they are told. The first argument always counts.
const CHOOSING: &[&str] = &["IF", "IFS", "IFERROR", "IFNA", "CHOOSE", "SWITCH"];

/// Whether such a function is in a branch that a formula may not use.
fn moves_in_branch(wb: &Workbook, at: CellCoord, expr: &Expr, in_names: bool) -> bool {
    fn chooses(expr: &Expr) -> bool {
        match expr {
            Expr::Unary { expr, .. } => chooses(expr),
            Expr::Binary { left, rest } => {
                chooses(left) || rest.iter().any(|(_, right)| chooses(right))
            }
            Expr::Call { name, args } => CHOOSING.contains(&&**name) || args.iter().any(chooses),
            _ => false,
        }
    }
    fn search(wb: &Workbook, at: CellCoord, expr: &Expr, in_names: bool, names: usize) -> bool {
        match expr {
            Expr::Unary { expr, .. } => search(wb, at, expr, in_names, names),
            Expr::Binary { left, rest } => {
                search(wb, at, left, in_names, names)
                    || rest
                        .iter()
                        .any(|(_, right)| search(wb, at, right, in_names, names))
            }
            // A name of it can be used anywhere in it.
            Expr::Call { name, .. } if name == "LET" => {
                chooses(expr) && moves(wb, at, expr, in_names)
            }
            Expr::Call { name, args } => {
                let has_branches = CHOOSING.contains(&&**name);
                args.iter().enumerate().any(|(index, arg)| {
                    (has_branches && index > 0 && moves(wb, at, arg, in_names))
                        || search(wb, at, arg, in_names, names)
                })
            }
            Expr::Name(name) if in_names && names < MAX_NAMES => lines::definition(wb, at, name)
                .is_some_and(|(scope, def)| {
                    search(wb, (scope, at.1, at.2), &def, in_names, names + 1)
                }),
            _ => false,
        }
    }
    search(wb, at, expr, in_names, 0)
}

fn has_moving_name(wb: &Workbook) -> bool {
    let local = wb.sheets.iter().flat_map(|s| s.local_names.values());
    wb.defined_names
        .values()
        .chain(local)
        .any(|def| has_word(def))
}

struct Reader {
    /// The formula as it was written.
    expr: Expr,
    /// The cells that it is known to read. They come before it.
    told: Vec<RangeKey>,
    /// The cells that it read in this pass.
    found: Option<Vec<RangeKey>>,
    /// One of them was worked out later than the formula.
    is_late: bool,
    /// Cells that seemed to need the formula itself.
    in_circle: Option<Vec<RangeKey>>,
    /// It read them again without being told to, so they do.
    is_circle: bool,
    /// They may be in a branch that is not used, and then they do not. Which one it is
    /// comes too late here, so such a formula has no result.
    in_branch: bool,
    /// It never comes to rest.
    is_lost: bool,
}

/// The formulas with such a function, while a workbook is worked out.
#[derive(Default)]
pub(super) struct Moving {
    held: BTreeMap<CellCoord, Reader>,
    /// Whether there can be one at all.
    pub(super) possible: bool,
    in_names: bool,
    /// The last results were already used to see where the formulas point.
    pub(super) guessed: bool,
}

impl Moving {
    pub(super) fn of(wb: &Workbook) -> Self {
        let in_names = has_moving_name(wb);
        let mut formulas = wb
            .sheets
            .iter()
            .flat_map(|sheet| sheet.cells.busy())
            .filter_map(|(_, cell)| cell.formula.as_deref());
        Self {
            possible: in_names || formulas.any(has_word),
            in_names,
            ..Self::default()
        }
    }

    /// Work out something else for a formula.
    pub(super) fn replace(&mut self, at: CellCoord, expr: &Expr) {
        if let Some(reader) = self.held.get_mut(&at) {
            reader.expr = expr.clone();
        }
    }

    /// Take note of a formula if it has such a function.
    pub(super) fn hold(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) {
        if !self.possible || self.held.contains_key(&at) || !moves(wb, at, expr, self.in_names) {
            return;
        }
        self.held.insert(
            at,
            Reader {
                expr: expr.clone(),
                told: Vec::new(),
                found: None,
                is_late: false,
                in_circle: None,
                is_circle: false,
                in_branch: moves_in_branch(wb, at, expr, self.in_names),
                is_lost: false,
            },
        );
    }
    /// What each formula reads besides what it says.
    pub(super) fn told(&self, wb: &Workbook) -> BTreeMap<CellCoord, Vec<Expr>> {
        let readers = self.held.iter().filter(|(_, reader)| !reader.is_lost);
        readers
            .map(|(&at, reader)| {
                let told = reader.told.iter().map(|&range| reference(wb, range));
                (at, told.collect())
            })
            .collect()
    }

    /// Whether some results may come from cells that were not worked out yet.
    pub(super) fn is_open(&self) -> bool {
        self.held.values().any(|reader| reader.is_late)
    }

    /// Prepare the next pass. Returns whether there has to be one.
    pub(super) fn next(&mut self, circular: &BTreeSet<CellCoord>, pass: usize) -> bool {
        let mut again = false;
        for (at, reader) in &mut self.held {
            let is_late = std::mem::take(&mut reader.is_late);
            let found = reader.found.take();
            if reader.is_lost {
                continue;
            }
            if circular.contains(at) && !reader.told.is_empty() && !reader.is_circle {
                // What it was told may have been wrong. Then nothing is circular.
                reader.in_circle = Some(std::mem::take(&mut reader.told));
            } else if is_late {
                let found = found.unwrap_or_default();
                reader.is_circle = reader.in_circle.as_ref() == Some(&found);
                reader.told = found;
            } else {
                continue;
            }
            again = true;
            reader.is_lost = pass >= SETTLED_AFTER || (reader.is_circle && reader.in_branch);
        }
        if again && pass >= LAST_PASS {
            for reader in self.held.values_mut() {
                reader.is_lost = true;
            }
        }
        again
    }
}

/// See where the formulas point with the results that are there. That is nearly always
/// right, and then one pass is enough. Returns the steps that it took.
pub(super) fn guess(
    wb: &Workbook,
    limits: &EvalLimits,
    deadline: &mut MonotonicDeadline<'_>,
    now: Option<NaiveDateTime>,
    moving: &mut Moving,
) -> usize {
    moving.guessed = true;
    if moving.held.is_empty() {
        return 0;
    }
    let none = HashSet::new();
    let mut ctx = EvalCtx {
        audit: None,
        limits,
        now,
        deadline,
        steps: 0,
        skips: 0,
        work_carry: 0,
        depth: 0,
        lambda_depth: 0,
        lambda_calls: 0,
        timed_out: false,
        unsupported: false,
        filling: None,
        goal: Goal::Result,
        limit_hit: false,
        no_clock: false,
        limit_coords: BTreeSet::new(),
        limit_areas: BTreeMap::new(),
        unknown_coords: BTreeSet::new(),
        lacks: Default::default(),
        totals: Some(HashMap::new()),
        blocks: HashMap::new(),
        too_long: Vec::new(),
        fillers: HashMap::new(),
        ranks: Default::default(),
        patterns: Default::default(),
        circular: &none,
        seed: 0,
        draw: 0,
    };
    for (&at, reader) in &mut moving.held {
        if ctx.is_exhausted() {
            break;
        }
        ctx.unsupported = false;
        ctx.limit_hit = false;
        reader.told = ctx.place(wb, at, &reader.expr, false).1;
    }
    ctx.steps
}

/// The formula in work, and the cells that it reads.
pub(super) struct Placing {
    /// The cell of the formula. A text means cells of its sheet.
    home: CellCoord,
    read: Vec<RangeKey>,
    names: usize,
    /// How deep the part in work is in the formula.
    depth: usize,
    /// The calls that were replaced, and the parts that came from them.
    calls: usize,
    parts: u64,
    /// The formula has one value and does not work with blocks.
    is_plain: bool,
}

impl Placing {
    fn reads(&mut self, range: RangeKey) {
        if !self.read.contains(&range) {
            self.read.push(range);
        }
    }
}

impl EvalCtx<'_, '_> {
    /// The formula of a cell with the cells that it means now, or `None` if it says itself
    /// which ones.
    pub(super) fn placed(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        spills: &mut Spills,
        array_cells: Option<u64>,
    ) -> Option<Expr> {
        let fills = spills.holds(at);
        let reader = spills.moving.held.get_mut(&at)?;
        if reader.is_lost {
            self.unsupported = true;
            return Some(Expr::Call {
                name: MOVING[0].into(),
                args: Vec::new(),
            });
        }
        let is_plain = !fills && array_cells.is_none();
        let (mut expr, read) = self.place(wb, at, &reader.expr, is_plain);
        reader.found = Some(read);
        if !fills {
            settle_lines(wb, at, &mut expr, array_cells);
        }
        Some(expr)
    }

    /// Put cells in the place of the functions that say which ones. Returns them as well.
    pub(super) fn place(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &Expr,
        is_plain: bool,
    ) -> (Expr, Vec<RangeKey>) {
        let mut expr = expr.clone();
        let mut placing = Placing {
            home: at,
            read: Vec::new(),
            names: 0,
            depth: 0,
            calls: 0,
            parts: 0,
            is_plain,
        };
        self.walk(wb, at, &mut expr, false, &mut placing);
        (expr, placing.read)
    }

    /// `is_located` if a function only asks where the cells are.
    pub(super) fn walk(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &mut Expr,
        is_located: bool,
        placing: &mut Placing,
    ) {
        placing.depth += 1;
        self.walk_part(wb, at, expr, is_located, placing);
        placing.depth -= 1;
    }

    fn walk_part(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &mut Expr,
        is_located: bool,
        placing: &mut Placing,
    ) {
        let is_let = matches!(expr, Expr::Call { name, .. } if name == "LET");
        let is_whole_let = is_let && !is_open(expr, &mut Vec::new());
        match expr {
            Expr::Unary { expr, .. } => self.walk(wb, at, expr, false, placing),
            Expr::Binary { left, rest } => {
                self.walk(wb, at, left, false, placing);
                for (_, right) in rest {
                    self.walk(wb, at, right, false, placing);
                }
            }
            Expr::Name(_) if placing.names < MAX_NAMES => {
                self.place_name(wb, at, expr, is_located, placing);
            }
            Expr::Call { .. } if is_whole_let => {
                if moves(wb, at, expr, true) {
                    self.place_let(wb, at, expr, placing);
                }
            }
            Expr::Call { name, args } => {
                for index in 0..args.len() {
                    let is_located = asks_where(name, args, index);
                    self.walk(wb, at, &mut args[index], is_located, placing);
                }
                // In a function that is not called here, a parameter has no value yet.
                if is_moving(expr) {
                    if !is_open(expr, &mut Vec::new()) {
                        self.place_call(wb, at, expr, is_located, placing);
                    }
                } else if is_applied(expr)
                    && moves(wb, at, expr, true)
                    && !is_open(expr, &mut Vec::new())
                {
                    self.place_function(wb, at, expr, is_located, placing);
                }
            }
            _ => {}
        }
    }

    /// `LET` without its names, which can say what a text is made of.
    fn place_let(&mut self, wb: &Workbook, at: CellCoord, expr: &mut Expr, placing: &mut Placing) {
        let Expr::Call { args, .. } = &*expr else {
            return;
        };
        self.unsupported |=
            placing.is_plain && !lines::is_known(wb, at, &mut expr.clone(), lines::Asked::Result);
        match self.without_names(wb, at, args, Some(&mut *placing)) {
            Ok(mut result) => {
                self.walk(wb, at, &mut result, false, placing);
                *expr = result;
            }
            Err(error) => *expr = Expr::Error(error),
        }
    }

    /// What a `LAMBDA` works out in the place of its call, so that its parameters can say where
    /// something is, as in `LAMBDA(a,INDIRECT(a))("B1")`.
    fn place_function(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &mut Expr,
        is_located: bool,
        placing: &mut Placing,
    ) {
        let Expr::Call { args, .. } = &*expr else {
            return;
        };
        let Some((function, args)) = args.split_first() else {
            return;
        };
        // Otherwise the call stays. It has no result if it gets to such a function.
        let is_full = placing.calls >= MOST_PLACED || placing.parts > MOST_PARTS;
        if is_full || self.enter(placing.depth).is_none() {
            return;
        }
        placing.calls += 1;
        let before = std::mem::take(&mut self.unsupported);
        let found = self.applied(wb, at, function, args, true);
        let is_known = !self.unsupported && !self.limit_hit;
        self.unsupported = before;
        if is_known {
            *expr = match found {
                Ok(mut result) => {
                    placing.parts += parts(&result);
                    self.walk(wb, at, &mut result, is_located, placing);
                    result
                }
                Err(error) => Expr::Error(error),
            };
        }
        self.leave();
    }

    /// A name that stands for such a function, as in `OFFSET(Data!$A$1,0,0,COUNTA(Data!$A:$A))`.
    fn place_name(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &mut Expr,
        is_located: bool,
        placing: &mut Placing,
    ) {
        let Expr::Name(name) = &*expr else {
            return;
        };
        let Some((scope, mut def)) = lines::definition(wb, at, name) else {
            return;
        };
        if !moves(wb, (scope, at.1, at.2), &def, true) {
            return;
        }
        self.unsupported |= !on_sheet(wb, scope, placing.home.0, &mut def);
        placing.names += 1;
        self.walk(wb, (scope, at.1, at.2), &mut def, is_located, placing);
        placing.names -= 1;
        // The rest of a name works with blocks, which this formula may not.
        self.unsupported |=
            !is_reference(&def) && !lines::is_known(wb, at, &mut def.clone(), lines::Asked::Passed);
        *expr = def;
    }

    fn place_call(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &mut Expr,
        is_located: bool,
        placing: &mut Placing,
    ) {
        let Expr::Call { name, args } = &*expr else {
            return;
        };
        let before = std::mem::take(&mut self.unsupported);
        let found = if name == "OFFSET" {
            self.offset(wb, at, args)
        } else {
            self.indirect(wb, at, args, placing.home)
        };
        let is_known = !self.unsupported && !self.limit_hit;
        self.unsupported = before;
        if !is_known {
            // The call stays, and has no result if it is needed. `IF` may not need it.
            return;
        }
        match found {
            Ok(cells) => {
                if let Some(range) = self.read_by(wb, at, &cells).filter(|_| !is_located) {
                    placing.reads(range);
                }
                *expr = cells;
            }
            Err(error) => *expr = Expr::Error(error),
        }
    }

    /// The cells that a reference reads. Those of `A1#` come with A1.
    fn read_by(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<RangeKey> {
        match expr {
            Expr::Spilled(cell) => self.resolve_range_bounds(wb, at, cell),
            _ => self.resolve_range_bounds(wb, at, expr),
        }
    }

    /// One value that such a function is told.
    fn told(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<CellValue> {
        let grid = self.grid(wb, at, arg);
        // Several places at once.
        self.unsupported |= !grid.is_one() || unknown(&grid.first());
        match grid.first() {
            CellValue::Error(error) => Err(error),
            value => Ok(value),
        }
    }

    fn not_known(&mut self) -> CellError {
        self.unsupported = true;
        CellError::Value
    }

    fn indirect(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        home: CellCoord,
    ) -> Attempt<Expr> {
        let ([text] | [text, _]) = args else {
            return Err(CellError::Value);
        };
        let text = self.told(wb, at, text)?.to_plain_string();
        let is_a1 = match args.get(1) {
            None => true,
            // `INDIRECT("R1C1",)`
            Some(Expr::Missing) => false,
            Some(arg) => coerce_bool(&self.told(wb, at, arg)?)?,
        };
        if text.is_empty() {
            return Err(CellError::Ref);
        }
        if is_unclear(&text) {
            return Err(self.not_known());
        }
        if let Some((sheet, _)) = text.rsplit_once('!') {
            // `INDIRECT("'"&A1&"'!B2")` with nothing in A1.
            if sheet == "''" {
                return Err(CellError::Ref);
            }
            // Excel wants the name of some sheets in quotes, and may not want it here.
            if !sheet.starts_with('\'') && !is_plain_sheet(sheet) {
                return Err(self.not_known());
            }
        }
        if !is_a1 {
            match r1c1(&text, home) {
                R1c1::Cells(sheet, (r1, c1, r2, c2)) => {
                    let sheet = match sheet {
                        Some(name) => wb.sheet_index_by_name(&name).ok_or(CellError::Ref)?,
                        None => home.0,
                    };
                    return Ok(reference(wb, (sheet, r1, c1, r2, c2)));
                }
                R1c1::Outside => return Err(CellError::Ref),
                R1c1::Unclear => return Err(self.not_known()),
                R1c1::Other => {}
            }
        }
        let has_sheet = text.contains('!');
        if has_sheet && crate::edit::quote_sheet_names(&text) != *text {
            return Err(self.not_known());
        }
        let Ok(mut expr) = wb.parse_formula(&text, self.limits.max_depth) else {
            return Err(if has_sheet || text.contains('[') {
                self.not_known()
            } else {
                CellError::Ref
            });
        };
        tables::resolve(wb, home, &mut expr);
        let mut sheet = home.0;
        let mut is_name = false;
        for _ in 0..MAX_NAMES {
            let Expr::Name(name) = &expr else {
                break;
            };
            is_name = true;
            let Some((scope, def)) = lines::definition(wb, (sheet, home.1, home.2), name) else {
                return Err(CellError::Ref);
            };
            (sheet, expr) = (scope, def);
        }
        match &expr {
            Expr::Name(_) | Expr::StructuredRef(_) => Err(self.not_known()),
            // `INDIRECT("A1",FALSE)` is no reference, but a name is one either way.
            _ if !is_a1 && !is_name => Err(CellError::Ref),
            Expr::CellRef { .. } | Expr::RangeRef { .. } => self
                .resolve_range_bounds(wb, (sheet, home.1, home.2), &expr)
                .map(|range| reference(wb, range))
                .ok_or(CellError::Ref),
            Expr::Spilled(cell) => {
                let range = self.resolve_range_bounds(wb, (sheet, home.1, home.2), cell);
                let cell = reference(wb, range.ok_or(CellError::Ref)?);
                Ok(Expr::Spilled(Box::new(cell)))
            }
            // Excel reads another workbook if it is open there.
            Expr::ExternalInert(_) => Err(self.not_known()),
            _ if has_sheet => Err(self.not_known()),
            _ => Err(CellError::Ref),
        }
    }

    fn offset(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Expr> {
        if !(3..=5).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let from = match &args[0] {
            Expr::Error(error) => return Err(*error),
            base => match self.resolve_range_bounds(wb, at, base) {
                Some(range) => range,
                // A sheet that is gone.
                None if is_reference(base) => return Err(CellError::Ref),
                None => match self.source(wb, at, base) {
                    Source::Cells(range) => range,
                    Source::Block(grid) => {
                        let error = match grid.cells.as_slice() {
                            [CellValue::Error(error)] => *error,
                            _ => CellError::Value,
                        };
                        return Err(error);
                    }
                },
            },
        };
        let (sheet, r1, c1, r2, c2) = from;
        let mut numbers = [0, 0, i64::from(r2 - r1) + 1, i64::from(c2 - c1) + 1];
        for (index, number) in numbers.iter_mut().enumerate() {
            let arg = match args.get(index + 1) {
                None | Some(Expr::Missing) => continue,
                Some(arg) => arg,
            };
            let value = self.told(wb, at, arg)?;
            let told = self.coerce_number(wb, &value)?;
            // Whether -0.5 is 0 or -1 is not described.
            self.unsupported |= told < 0. && told.fract() != 0.;
            if told.abs() > 1e7 {
                return Err(CellError::Ref);
            }
            *number = told.trunc() as i64;
        }
        let [down, right, height, width] = numbers;
        let line = |from: u32, by: i64, size: i64, limit: u32| {
            let start = i64::from(from) + by;
            // A negative size goes up or to the left.
            let (first, last) = match size {
                0 => return None,
                size if size > 0 => (start, start + size - 1),
                size => (start + size + 1, start),
            };
            let fits = first >= 0 && last < i64::from(limit);
            fits.then_some((first as u32, last as u32))
        };
        let (r1, r2) = line(r1, down, height, MAX_EXCEL_ROWS).ok_or(CellError::Ref)?;
        let (c1, c2) = line(c1, right, width, MAX_EXCEL_COLS).ok_or(CellError::Ref)?;
        Ok(reference(wb, (sheet, r1, c1, r2, c2)))
    }

    /// Find the formulas that read a cell before it was worked out.
    pub(super) fn find_late(
        &mut self,
        moving: &mut Moving,
        formulas: &FormulaCells,
        order: &[CellCoord],
    ) {
        let news = moving.held.values().any(|reader| {
            let mut found = reader.found.iter().flatten();
            found.any(|range| !reader.told.contains(range))
        });
        if !news {
            return;
        }
        let rank: HashMap<CellCoord, usize> =
            order.iter().enumerate().map(|(i, &at)| (at, i)).collect();
        // The last formula in each of the ranges.
        let mut lasts: HashMap<RangeKey, Option<usize>> = HashMap::new();
        for (at, reader) in &mut moving.held {
            let own = rank.get(at).copied();
            for &range in reader.found.iter().flatten() {
                if reader.told.contains(&range) {
                    continue;
                }
                let last = match lasts.get(&range) {
                    Some(last) => *last,
                    None => {
                        let mut last = None;
                        for (col, rows) in formulas.within(range) {
                            for &row in rows {
                                if self.tick_skip().is_some() {
                                    reader.is_late = true;
                                    return;
                                }
                                last = last.max(rank.get(&(range.0, row, col)).copied());
                            }
                        }
                        for from in formulas.spilling_into(range) {
                            last = last.max(rank.get(&from).copied());
                        }
                        lasts.insert(range, last);
                        last
                    }
                };
                reader.is_late |= last.is_some() && last >= own;
            }
        }
    }
}

/// Give all cells of a definition their sheet. Returns whether that is all that there is
/// to do for another sheet.
fn on_sheet(wb: &Workbook, scope: usize, home: usize, expr: &mut Expr) -> bool {
    match expr {
        Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. } => {
            if sheet.is_none() {
                *sheet = wb.sheets.get(scope).map(|sheet| sheet.name.clone());
            }
            true
        }
        // The same name can be another one there.
        Expr::Name(name) => wb.resolve_name(scope, name) == wb.resolve_name(home, name),
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => on_sheet(wb, scope, home, expr),
        Expr::Binary { left, rest } => {
            let mut all = on_sheet(wb, scope, home, left);
            for (_, right) in rest {
                all &= on_sheet(wb, scope, home, right);
            }
            all
        }
        Expr::Call { args, .. } => {
            let mut all = true;
            for arg in args {
                all &= on_sheet(wb, scope, home, arg);
            }
            all
        }
        _ => true,
    }
}

/// Whether Excel may read a text in another way: several areas, or signs around it.
fn is_unclear(text: &str) -> bool {
    if text.trim() != text || text.starts_with(['=', '+', '-', '@', '(']) {
        return true;
    }
    let (mut quoted, mut brackets) = (false, 0i32);
    text.chars().any(|c| {
        match c {
            '\'' if brackets == 0 => quoted = !quoted,
            '[' if !quoted => brackets += 1,
            ']' if !quoted => brackets -= 1,
            _ => {}
        }
        !quoted && brackets <= 0 && (c.is_whitespace() || matches!(c, ',' | ';'))
    })
}

/// Whether a name of a sheet needs no quotes in Excel. `2024` and `Q1` do.
fn is_plain_sheet(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && !crate::edit::looks_like_a_cell(name)
}

type Area = (u32, u32, u32, u32);

enum R1c1 {
    Cells(Option<String>, Area),
    /// No such cell.
    Outside,
    Unclear,
    /// Something else, such as a name.
    Other,
}

/// A row or a column: the first and last one if it is not told.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    All,
    One(i64),
}

/// `R2C3`, `R[-1]C`, `C4` or `R1C1:R9C2` for a formula in `home`.
fn r1c1(text: &str, home: CellCoord) -> R1c1 {
    let (sheet, cells) = match text.rsplit_once('!') {
        Some((sheet, cells)) => {
            // Another workbook.
            if sheet.contains('[') {
                return R1c1::Unclear;
            }
            let quoted = sheet.strip_prefix('\'').and_then(|s| s.strip_suffix('\''));
            let name = match quoted {
                Some(name) => name.replace("''", "'"),
                None if sheet.chars().all(|c| c.is_alphanumeric() || c == '_') => sheet.into(),
                None => return R1c1::Unclear,
            };
            (Some(name), cells)
        }
        None => (None, text),
    };
    let mut ends = cells.split(':').map(|end| r1c1_end(end, home));
    let first = match ends.next() {
        Some(Some(first)) => first,
        _ if sheet.is_some() => return R1c1::Unclear,
        _ => return R1c1::Other,
    };
    let last = match ends.next() {
        None => first,
        Some(Some(last)) => last,
        Some(None) => return R1c1::Unclear,
    };
    let alike = |a: Line, b: Line| (a == Line::All) == (b == Line::All);
    if ends.next().is_some() || !alike(first.0, last.0) || !alike(first.1, last.1) {
        return R1c1::Unclear;
    }
    let line = |a: Line, b: Line, limit: u32| match (a, b) {
        (Line::One(a), Line::One(b)) => {
            let fits = a.min(b) >= 0 && a.max(b) < i64::from(limit);
            fits.then_some((a.min(b) as u32, a.max(b) as u32))
        }
        _ => Some((0, limit - 1)),
    };
    let rows = line(first.0, last.0, MAX_EXCEL_ROWS);
    let cols = line(first.1, last.1, MAX_EXCEL_COLS);
    match (rows, cols) {
        (Some((r1, r2)), Some((c1, c2))) => R1c1::Cells(sheet, (r1, c1, r2, c2)),
        // Elsewhere in Excel these come back in on the other side.
        _ if cells.contains('[') => R1c1::Unclear,
        _ => R1c1::Outside,
    }
}

fn r1c1_end(text: &str, home: CellCoord) -> Option<(Line, Line)> {
    /// The number after a letter, counted from zero, and the rest.
    fn number(text: &str, own: u32) -> Option<(i64, &str)> {
        if let Some(rest) = text.strip_prefix('[') {
            let (by, rest) = rest.split_once(']')?;
            let is_number = by.len() < 9
                && by
                    .strip_prefix('-')
                    .unwrap_or(by)
                    .bytes()
                    .all(|b| b.is_ascii_digit());
            let by: i64 = by.parse().ok().filter(|_| is_number)?;
            return Some((i64::from(own) + by, rest));
        }
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        match digits {
            0 => Some((i64::from(own), text)),
            1..=8 => Some((text[..digits].parse::<i64>().ok()? - 1, &text[digits..])),
            _ => None,
        }
    }
    let after = |text: &str, letter: char| {
        let mut chars = text.chars();
        let is_there = chars
            .next()
            .is_some_and(|c| c.eq_ignore_ascii_case(&letter));
        is_there.then(|| text.len() - chars.as_str().len())
    };
    let (row, rest) = match after(text, 'R') {
        Some(len) => {
            let (row, rest) = number(&text[len..], home.1)?;
            (Line::One(row), rest)
        }
        None => (Line::All, text),
    };
    let (col, rest) = match after(rest, 'C') {
        Some(len) => {
            let (col, rest) = number(&rest[len..], home.2)?;
            (Line::One(col), rest)
        }
        None => (Line::All, rest),
    };
    let is_there = rest.is_empty() && (row, col) != (Line::All, Line::All);
    is_there.then_some((row, col))
}
