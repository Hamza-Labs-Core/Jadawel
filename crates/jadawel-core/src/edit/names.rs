// SPDX-License-Identifier: MPL-2.0
//! Scoped names share the transaction and reference traversal used by sheet edits.
use super::*;

#[derive(Clone, Debug)]
pub struct ManagedName {
    pub scope: Option<usize>,
    pub name: String,
    pub formula: String,
    pub comment: String,
    pub value: String,
    pub error: bool,
}
#[derive(Clone, Copy, Default)]
pub struct Headings {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

fn invalid() -> JadawelError {
    JadawelError::MalformedContent(
        "Invalid or duplicate defined name, reference or selection.".into(),
    )
}
fn valid(name: &str) -> bool {
    name.trim() == name
        && validate_table_name(name).is_ok()
        && !matches!(name.to_ascii_lowercase().as_str(), "true" | "false")
        && !name.to_ascii_lowercase().starts_with("_xlnm.")
}
impl Workbook {
    /// Visible names and their scalar results. Ranges show their first cell.
    pub fn managed_names(&self) -> Vec<ManagedName> {
        let mut result = Vec::new();
        let limits = EvalLimits::default();
        let now = crate::formula::eval::local_now();
        let lacking = crate::formula::spill::lacking_first(self);
        let mut add = |scope: Option<usize>, name: &String, formula: &String| {
            let (hidden, attrs) = match scope {
                Some(i) => (
                    &self.sheets[i].hidden_names,
                    &self.sheets[i].name_attributes,
                ),
                None => (&self.hidden_names, &self.name_attributes),
            };
            if hidden.contains(&name.to_lowercase())
                || name.to_ascii_lowercase().starts_with("_xlnm.")
            {
                return;
            }
            let at = (scope.unwrap_or(0), 0, 0);
            let value = crate::formula::eval::evaluate_with_steps(
                self, at, formula, &limits, now, None, &lacking,
            );
            result.push(ManagedName {
                scope,
                name: name.clone(),
                formula: formula.clone(),
                comment: attrs
                    .get(name)
                    .and_then(|a| a.get("comment"))
                    .cloned()
                    .unwrap_or_default(),
                value: value.to_plain_string(),
                error: matches!(value, CellValue::Error(_)),
            });
        };
        for (key, f) in &self.defined_names {
            add(None, key, f);
        }
        for (i, on) in self.sheets.iter().enumerate() {
            for (key, f) in &on.local_names {
                add(Some(i), key, f);
            }
        }
        result.sort_by_cached_key(|n| (n.name.to_lowercase(), n.scope));
        result
    }

    fn remove_definition(&mut self, scope: Option<usize>, old: &str) -> BTreeMap<String, String> {
        let attrs = if let Some(i) = scope {
            let sheet = &mut self.sheets[i];
            sheet.local_names.remove(old);
            sheet.name_attributes.remove(old)
        } else {
            self.defined_names.remove(old);
            self.name_attributes.remove(old)
        };
        attrs.unwrap_or_default()
    }
}

impl EditSession {
    fn check_name_scope(&self, scope: Option<usize>, old: Option<&str>) -> Result<()> {
        self.ensure_editable()?;
        self.check_structure()?;
        if let Some(i) = scope {
            self.check_coords(i, 0, 0)?;
        }
        if let Some(key) = old {
            let found = match scope {
                Some(i) => {
                    self.wb.sheets[i].local_names.contains_key(key)
                        && !self.wb.sheets[i].hidden_names.contains(&key.to_lowercase())
                }
                None => {
                    self.wb.defined_names.contains_key(key)
                        && !self.wb.hidden_names.contains(&key.to_lowercase())
                }
            };
            if !found || key.to_ascii_lowercase().starts_with("_xlnm.") {
                return Err(invalid());
            }
        }
        Ok(())
    }

    /// None as the old name creates a new entry. Scope is fixed for edits.
    pub fn set_name(
        &mut self,
        scope: Option<usize>,
        old: Option<&str>,
        name: &str,
        formula: &str,
        comment: &str,
    ) -> Result<()> {
        self.check_name_scope(scope, old)?;
        let formula = formula.trim();
        let formula = formula.strip_prefix('=').unwrap_or(formula).trim();
        let key = name.to_lowercase();
        let conflict = |n: &String| Some(n.as_str()) != old && n.to_lowercase() == key;
        if !valid(name)
            || formula.is_empty()
            || comment.chars().count() > MAX_CELL_TEXT_CHARS
            || self
                .wb
                .sheets
                .iter()
                .any(|s| s.table_by_name(name).is_some())
            || match scope {
                None => self.wb.defined_names.keys().any(conflict),
                Some(i) => self.wb.sheets[i].local_names.keys().any(conflict),
            }
        {
            return Err(invalid());
        }
        check_formula_length(formula)?;
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let callable = old
                .and_then(|key| match scope {
                    Some(i) => wb.sheets[i].local_names.get(key),
                    None => wb.defined_names.get(key),
                })
                .is_some_and(|f| {
                    f.trim_start()
                        .to_ascii_uppercase()
                        .trim_start_matches("_XLFN.")
                        .starts_with("LAMBDA(")
                });
            let mut attrs = old
                .map(|n| wb.remove_definition(scope, n))
                .unwrap_or_default();
            if comment.is_empty() {
                attrs.remove("comment");
            } else {
                attrs.insert("comment".into(), comment.into());
            }
            let fields = if let Some(i) = scope {
                let on = &mut wb.sheets[i];
                on.local_names.insert(name.into(), formula.into());
                &mut on.name_attributes
            } else {
                wb.defined_names.insert(name.into(), formula.into());
                &mut wb.name_attributes
            };
            if !attrs.is_empty() {
                fields.insert(name.into(), attrs);
            }
            if let Some(old) = old.filter(|old| *old != name) {
                let lower = old.to_lowercase();
                let owners: BTreeSet<_> = wb
                    .sheets
                    .iter()
                    .enumerate()
                    .filter(|(i, s)| match scope {
                        Some(index) => *i == index,
                        None => !s.local_names.keys().any(|k| k.to_lowercase() == lower),
                    })
                    .map(|(_, s)| s.name.to_lowercase())
                    .collect();
                let rewrite =
                    |f: &str, home: &str| rename(f, home, &owners, &lower, name, callable);
                rewrite_every_formula(wb, rewrite);
                for on in &mut wb.sheets {
                    for table in &mut on.tables {
                        for column in &mut table.columns {
                            for f in [
                                &mut column.calculated_column_formula,
                                &mut column.totals_row_formula,
                            ]
                            .into_iter()
                            .flatten()
                            {
                                *f = rewrite(f, &on.name);
                            }
                        }
                    }
                }
                wb.record(Step::Defined {
                    owners,
                    old: lower,
                    new: name.to_owned(),
                    callable,
                });
            }
        })?;
        Ok(())
    }

    pub fn delete_name(&mut self, scope: Option<usize>, name: &str) -> Result<()> {
        self.check_name_scope(scope, Some(name))?;
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            wb.remove_definition(scope, name);
        })?;
        Ok(())
    }

    /// Use visual edges, excluding every selected heading from the data.
    pub fn create_names(&mut self, index: usize, area: MergedRange, edges: Headings) -> Result<()> {
        self.check_name_scope(Some(index), None)?;
        let on = &self.wb.sheets[index];
        let MergedRange {
            start_row: r,
            start_col: c,
            end_row: y,
            end_col: x,
        } = area;
        self.check_coords(index, y, x)?;
        let (left, right) = if on.right_to_left {
            (edges.right, edges.left)
        } else {
            (edges.left, edges.right)
        };
        if r > y
            || c > x
            || y - r < u32::from(edges.top) + u32::from(edges.bottom)
            || x - c < u32::from(left) + u32::from(right)
        {
            return Err(invalid());
        }
        let (a, b, d, e) = (
            r + u32::from(edges.top),
            c + u32::from(left),
            y - u32::from(edges.bottom),
            x - u32::from(right),
        );
        let mut used: HashSet<_> = self
            .wb
            .defined_names
            .keys()
            .map(|k| k.to_lowercase())
            .collect();
        for table in self.wb.sheets.iter().flat_map(|s| &s.tables) {
            used.insert(table.name.to_lowercase());
            used.insert(table.display_name.to_lowercase());
        }
        let mut added = HashMap::new();
        let cell =
            |row: u32, col: u32| format!("${}${}", crate::model::col_index_to_name(col), row + 1);
        let qualifier = format_sheet_qualifier(&on.name);
        for (&(row, col), data) in on.cells.scan() {
            let (first, last) = if ((edges.top && row == r) || (edges.bottom && row == y))
                && (b..=e).contains(&col)
            {
                (cell(a, col), cell(d, col))
            } else if ((left && col == c) || (right && col == x)) && (a..=d).contains(&row) {
                (cell(row, b), cell(row, e))
            } else {
                continue;
            };
            let text = data.value.to_plain_string();
            if text.trim().is_empty() {
                continue;
            }
            let mut name: String = text
                .trim()
                .chars()
                .take(255)
                .map(|ch| {
                    if ch.is_alphanumeric() || matches!(ch, '_' | '.' | '\\') {
                        ch
                    } else {
                        '_'
                    }
                })
                .collect();
            if !valid(&name) {
                name = format!("_{}", name.chars().take(254).collect::<String>());
            }
            if !used.insert(name.to_lowercase()) {
                return Err(invalid());
            }
            let mut reference = format!("{qualifier}{first}");
            if last != first {
                reference.push(':');
                reference.push_str(&last);
            }
            added.insert(name, reference);
        }
        if added.is_empty() {
            return Err(invalid());
        }
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            wb.defined_names.extend(added)
        })?;
        Ok(())
    }
}

// Keep spelling, whitespace, strings and structured references intact. Sheet prefixes
// change where lookup starts for just the following identifier.
pub(crate) fn rename(
    text: &str,
    home: &str,
    owners: &BTreeSet<String>,
    old: &str,
    new: &str,
    callable: bool,
) -> String {
    // Only an argument consisting of a single identifier can bind a variable.
    // LET exposes the binding after its value, LAMBDA after the parameter.
    #[derive(Default)]
    struct Call {
        function: String,
        argument: usize,
        start: usize,
        bound_from: Option<usize>,
    }
    let mut calls: Vec<Call> = Vec::new();
    let mut function = String::new();
    let mut result = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    let mut qualifier = None;
    let word = |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '.' | '\\' | '$');
    while i < text.len() {
        let rest = &text[i..];
        let ch = rest.chars().next().unwrap();
        if ch == '"' {
            i += 1;
            i += text[i..].find('"').map_or(text.len() - i, |n| n + 1);
            continue;
        }
        if ch == '[' {
            i = crate::table_xml::scan_balanced_brackets(text, i).unwrap_or(text.len());
            qualifier = Some(String::new());
            continue;
        }
        if let Some((len, on)) = parse_sheet_prefix(rest) {
            if qualifier.is_none() {
                qualifier = Some(on);
            }
            i += len;
            continue;
        }
        if !word(ch) {
            match ch {
                '(' | '{' => calls.push(Call {
                    function: std::mem::take(&mut function),
                    start: i + 1,
                    ..Default::default()
                }),
                ')' | '}' => {
                    calls.pop();
                }
                ',' | ';' => {
                    if let Some(call) = calls.last_mut() {
                        call.argument += 1;
                        call.start = i + 1;
                    }
                }
                _ => {}
            }
            i += ch.len_utf8();
            if !ch.is_whitespace() {
                qualifier = None;
            }
            continue;
        }
        let end = i + rest.find(|c| !word(c)).unwrap_or(rest.len());
        let token = &text[i..end];
        let sheet = qualifier.take();
        let after = text[end..].trim_start();
        if after.starts_with('(') {
            function = token.to_ascii_uppercase();
        }
        let plain = token.strip_prefix("_xlpm.").unwrap_or(token);
        let mut bound = false;
        if sheet.is_none() && plain.to_lowercase() == old {
            if let Some(call) = calls.last_mut().filter(|call| {
                after.starts_with([',', ';']) && text[call.start..i].trim().is_empty()
            }) {
                let offset = match call.function.trim_start_matches("_XLFN.") {
                    "LET" if call.argument.is_multiple_of(2) => 2,
                    "LAMBDA" => 1,
                    _ => 0,
                };
                if offset > 0 {
                    call.bound_from = Some(call.argument + offset);
                    bound = true;
                }
            }
            bound |= calls
                .iter()
                .any(|c| c.bound_from.is_some_and(|at| c.argument >= at));
        }
        if !bound
            && token.to_lowercase() == old
            && owners.contains(&sheet.as_deref().unwrap_or(home).to_lowercase())
            && !after.starts_with(['[', '!'])
            && (!after.starts_with('(') || callable)
        {
            result.push_str(&text[copied..i]);
            result.push_str(new);
            copied = end;
        }
        i = end;
    }
    result.push_str(&text[copied..]);
    result
}
