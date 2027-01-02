// SPDX-License-Identifier: MPL-2.0
//! Whole sheets: copy one beside itself, move it, hide it, and give it a color.
use super::cut::{map_references, Moved};
use super::*;
use crate::losses::{losses_on_save, Loss, LossKind};

/// Shown when a command would hide the last sheet.
pub const HIDE_LAST_SHEET_MESSAGE: &str =
    "Keep at least one sheet visible. Show another sheet before hiding this one.";

impl EditSession {
    fn check_sheet(&self, sheet_idx: usize) -> Result<()> {
        self.ensure_editable()?;
        match self.wb.sheets.get(sheet_idx) {
            Some(_) => Ok(()),
            None => Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            )),
        }
    }

    /// Serialize only the selected worksheet, never the source archive or its other sheets.
    pub fn export_sheet(&self, index: usize) -> Result<Vec<u8>> {
        self.ensure_editable()?;
        let mut book = Workbook::new("Sheet", SourceFormat::Xlsx);
        book.date_1904 = self.wb.date_1904;
        let mut target = Self::from_workbook(book);
        target.import_sheet(&self.wb, index)?;
        crate::write::write_xlsx(target.workbook())
    }

    /// Import from another workbook, retaining its name when available.
    pub fn import_sheet(&mut self, book: &Workbook, index: usize) -> Result<usize> {
        self.check_structure()?;
        let sheet = book
            .sheets
            .get(index)
            .ok_or_else(|| JadawelError::MalformedContent("Invalid sheet".into()))?;
        if !sheet.is_visible()
            || sheet.has_comments
            || sheet.truncated
            || sheet.is_unread
            || sheet.has_conditional_formats
            || sheet.rules.is_some()
            || book.date_1904 != self.wb.date_1904
            || !book.external_references.is_empty()
            || !sheet.shapes().is_empty()
            || sheet.has_undrawn()
        {
            return Err(JadawelError::MalformedContent(
                "This sheet cannot be transferred safely.".into(),
            ));
        }
        let name = self
            .wb
            .sheet_index_by_name(&sheet.name)
            .is_none()
            .then_some(sheet.name.as_str());
        let before = self.wb.styles.len();
        self.as_one_step(|session| {
            let at = session.copy_from(Some(book), index, name)?;
            session.check_formats(before)?;
            Ok(at)
        })
    }

    /// Move a sheet to the place `to`. The others keep their order.
    pub fn move_sheet(&mut self, from: usize, to: usize) -> Result<()> {
        self.check_structure()?;
        self.check_sheet(from)?;
        self.check_sheet(to)?;
        if from == to {
            return Ok(());
        }
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let first = wb.sheets[0].name.clone();
            let sheet = wb.sheets.remove(from);
            let name = sheet.name.clone();
            wb.sheets.insert(to, sheet);
            if wb.sheets[0].name != first {
                // Names that do not say which sheet they mean are for the first one.
                for expr in wb.defined_names.values_mut() {
                    *expr = with_sheet(expr, &first);
                }
            }
            rewrite_sheet_name_in_formulas(wb, &name, SheetChange::Moved { from, to });
        })?;
        Ok(())
    }

    /// Copy a sheet, and put the copy right after it. Returns the place of the copy.
    pub fn duplicate_sheet(&mut self, sheet_idx: usize) -> Result<usize> {
        self.check_sheet(sheet_idx)?;
        self.as_one_step(|edit| {
            let copy = edit.copy_sheet(sheet_idx, None)?;
            edit.move_sheet(copy, sheet_idx + 1)?;
            Ok(sheet_idx + 1)
        })
    }

    /// What a copy of a sheet does not have, such as threaded comments. The original can lack some of it
    /// too, after rows have moved. Saving names it again.
    pub fn missing_on_copy(&self, copy: usize) -> Vec<LossKind> {
        let losses = losses_on_save(&self.wb).into_iter();
        let is_there = |loss: &Loss| loss.sheets.contains(&copy);
        losses.filter(is_there).map(|loss| loss.kind).collect()
    }

    /// Hide a sheet. One of them has to stay visible.
    pub fn hide_sheet(&mut self, sheet_idx: usize) -> Result<()> {
        self.check_structure()?;
        self.check_sheet(sheet_idx)?;
        if !self.wb.sheets[sheet_idx].is_visible() {
            return Ok(());
        }
        let shown = self.wb.sheets.iter().filter(|sheet| sheet.is_visible());
        if shown.count() < 2 {
            return Err(JadawelError::MalformedContent(
                HIDE_LAST_SHEET_MESSAGE.into(),
            ));
        }
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            wb.sheets[sheet_idx].visibility = Some("hidden".into());
        })?;
        Ok(())
    }

    /// Give the tab of a sheet a color, or take it away.
    pub fn set_tab_color(&mut self, sheet_idx: usize, color: Option<Color>) -> Result<()> {
        self.check_structure()?;
        self.check_sheet(sheet_idx)?;
        if self.wb.sheets[sheet_idx].tab_color != color {
            self.push_undo_checkpoint();
            self.wb.sheets[sheet_idx].tab_color = color;
        }
        Ok(())
    }
}

/// Sheet XML, style indices and drawing relationships belong to the source package.
pub(super) fn detach(sheet: &mut Sheet, source: &Workbook, target: &mut Workbook) {
    sheet.kept = None;
    sheet.copied = None;
    sheet.special = Default::default();
    sheet.moved = false;
    let mut styles = std::collections::HashMap::new();
    let mut remap = |id: &mut usize| {
        *id = *styles.entry(*id).or_insert_with(|| {
            let mut style = source.style(*id).clone();
            style.origin = Default::default();
            if style.num_fmt_id >= 164 {
                style.num_fmt_code = source.format_code_for(*id).map(Arc::from);
                style.num_fmt_id = 0;
            }
            intern_style_in(target, style)
        });
    };
    for cell in sheet.cells.values_mut() {
        remap(&mut cell.style_id);
    }
    for id in sheet
        .rows
        .values_mut()
        .filter_map(|row| row.default_style_id.as_mut())
        .chain(
            sheet
                .columns
                .values_mut()
                .filter_map(|col| col.default_style_id.as_mut()),
        )
    {
        remap(id);
    }
}

/// A formula whose references all say their sheet. Those that did not are for `sheet`.
fn with_sheet(formula: &str, sheet: &str) -> String {
    map_references(formula, [sheet, ""], "", &|_, range| Moved::Stays(range))
}

/// The names of the workbook that point to a sheet or to one of its tables, for the copy of
/// that sheet. As in Excel, the copy has names of its own for its own cells.
pub(super) fn names_for_copy(
    wb: &Workbook,
    source: usize,
    own: &BTreeMap<String, String>,
    rewrite: impl Fn(&str) -> String,
) -> Vec<(String, String)> {
    let own: HashSet<String> = own.keys().map(|name| name.to_lowercase()).collect();
    let names = wb.defined_names.iter();
    let names = names.filter(|(name, _)| !own.contains(&name.to_lowercase()));
    names
        .filter_map(|(name, expr)| {
            let expr = match source {
                0 => with_sheet(expr, &wb.sheets[0].name),
                _ => expr.clone(),
            };
            let new = rewrite(&expr);
            (new != expr).then(|| (name.clone(), new))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sheets `Total`, `Jan`, `Feb`, `Mar 3` and `Apr` with 1, 2, 4 and 8 in B2.
    fn book() -> EditSession {
        let mut s = EditSession::new_blank(false);
        s.rename_sheet(0, "Total").unwrap();
        for (name, number) in [("Jan", "1"), ("Feb", "2"), ("Mar 3", "4"), ("Apr", "8")] {
            let sheet = s.add_sheet(name, false).unwrap();
            s.set_cell_input(sheet, 1, 1, number).unwrap();
        }
        s
    }

    fn names(s: &EditSession) -> Vec<&str> {
        s.wb.sheets.iter().map(|sheet| &*sheet.name).collect()
    }

    fn number(s: &EditSession, sheet: &str, row: u32, col: u32) -> f64 {
        let sheet = s.wb.sheets.iter().find(|page| page.name == sheet).unwrap();
        match sheet.get_cell(row, col).unwrap().value {
            CellValue::Number(n) => n,
            ref other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sums_over_sheets_follow_a_moved_sheet() {
        for (sum, from, to, wanted, result) in [
            // Past the other end: the next sheet takes its place.
            ("SUM(Jan:Apr!B2)", 1, 4, "SUM(Feb:Apr!B2)", 14.),
            ("SUM(Jan:Apr!B2)", 4, 1, "SUM('Jan:Mar 3'!B2)", 7.),
            // On the same side of it, or in the middle.
            ("SUM(Jan:Apr!B2)", 1, 2, "SUM(Jan:Apr!B2)", 13.),
            ("SUM(Jan:Feb!B2)", 4, 2, "SUM(Jan:Feb!B2)", 11.),
            ("SUM(Jan:Feb!B2)", 4, 3, "SUM(Jan:Feb!B2)", 3.),
        ] {
            let mut s = book();
            s.set_cell_input(0, 0, 0, &format!("={sum}")).unwrap();
            let before = number(&s, "Total", 0, 0);
            s.move_sheet(from, to).unwrap();
            let cell = s.wb.sheets[0].get_cell(0, 0).unwrap();
            assert_eq!(cell.formula.as_deref(), Some(wanted), "{sum} {from} {to}");
            assert_eq!(number(&s, "Total", 0, 0), result, "{sum} {from} {to}");
            assert!(s.undo());
            assert_eq!(names(&s), ["Total", "Jan", "Feb", "Mar 3", "Apr"]);
            assert_eq!(number(&s, "Total", 0, 0), before);
        }
        // With one sheet left.
        let mut s = book();
        s.set_cell_input(0, 0, 0, "=SUM(Jan:Feb!B2)").unwrap();
        s.move_sheet(1, 2).unwrap();
        assert_eq!(number(&s, "Total", 0, 0), 2.);
        let mut s = book();
        assert!(s.move_sheet(1, 5).is_err() && s.move_sheet(5, 1).is_err());
        let revision = s.revision();
        s.move_sheet(2, 2).unwrap();
        assert_eq!(s.revision(), revision);
    }

    #[test]
    fn references_to_a_moved_sheet_stay_as_they_were_written() {
        let mut wb = book().workbook().clone();
        wb.sheets[3].name = "يناير".into();
        let written = [
            "'Jan'!B2",
            "JAN!B2+Jan!B2",
            "يناير!B2",
            "SUM(Jan:Apr!B2)+'Jan'!B2",
        ];
        for (row, formula) in written.iter().enumerate() {
            let cell = Cell {
                formula: Some((*formula).into()),
                ..Default::default()
            };
            wb.sheets[0].set_cell(row as u32, 0, cell);
        }
        let mut s = EditSession::from_workbook(wb);
        s.move_sheet(1, 2).unwrap();
        s.move_sheet(3, 1).unwrap();
        for (row, formula) in written.iter().enumerate() {
            let cell = s.wb.sheets[0].get_cell(row as u32, 0).unwrap();
            assert_eq!(cell.formula.as_deref(), Some(*formula));
        }
    }

    #[test]
    fn a_name_without_a_sheet_stays_with_the_sheet_that_was_first() {
        let mut wb = book().workbook().clone();
        let names = [("Start", "$B$2"), ("Rate", "Jan!$B$2*2")];
        wb.defined_names = names.map(|(n, e)| (n.into(), e.into())).into();
        let mut s = EditSession::from_workbook(wb);
        s.move_sheet(0, 2).unwrap();
        assert_eq!(s.wb.defined_names["Start"], "Total!$B$2");
        assert_eq!(s.wb.defined_names["Rate"], "Jan!$B$2*2");
    }

    #[test]
    fn a_copy_comes_after_its_sheet_and_has_its_own_names() {
        let mut wb = book().workbook().clone();
        let global = [("Rate", "Jan!$B$2"), ("Other", "Feb!$B$2")];
        wb.defined_names = global.map(|(n, e)| (n.into(), e.into())).into();
        let area = ("_xlnm.Print_Area".to_owned(), "Jan!$A$1:$B$9".to_owned());
        wb.sheets[1].local_names = [area].into();
        let mut s = EditSession::from_workbook(wb);
        s.set_cell_input(1, 0, 0, "=Rate+Other").unwrap();
        assert_eq!(s.duplicate_sheet(1).unwrap(), 2);
        let order = ["Total", "Jan", "Jan (2)", "Feb", "Mar 3", "Apr"];
        assert_eq!(names(&s), order);
        let own = &s.wb.sheets[2].local_names;
        assert_eq!(own["_xlnm.Print_Area"], "'Jan (2)'!$A$1:$B$9");
        assert_eq!(own["Rate"], "'Jan (2)'!$B$2");
        assert!(!own.contains_key("Other"));
        // The number that was typed on the copy counts there, and only there.
        s.set_cell_input(2, 1, 1, "100").unwrap();
        assert_eq!(number(&s, "Jan (2)", 0, 0), 102.);
        assert_eq!(number(&s, "Jan", 0, 0), 3.);
        assert!(s.undo() && s.undo());
        assert_eq!(names(&s).len(), 5, "one step");
    }

    #[test]
    fn explicit_self_references_follow_the_duplicate_only() {
        let mut s = book();
        s.set_cell_input(1, 0, 0, "=Jan!B2+Feb!B2").unwrap();
        let copy = s.duplicate_sheet(1).unwrap();
        s.set_cell_input(copy, 1, 1, "10").unwrap();
        assert_eq!(number(&s, "Jan (2)", 0, 0), 12.);
        assert_eq!(number(&s, "Jan", 0, 0), 3.);
    }

    #[test]
    fn transfer_is_one_sheet_and_one_undo_step() {
        let mut source = book();
        source.set_cell_input(1, 0, 0, "=Jan!B2+1").unwrap();
        source
            .set_range_style(
                1,
                0,
                0,
                0,
                0,
                &StylePatch {
                    bold: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        let bytes = source.export_sheet(1).unwrap();
        let wire =
            EditSession::open(&bytes, Some("sheet.xlsx"), &SecurityLimits::default()).unwrap();
        assert_eq!(names(&wire), ["Jan"]);
        let mut dest = book();
        let i = dest.import_sheet(wire.workbook(), 0).unwrap();
        assert_eq!(i, 5);
        let cell = dest.wb.sheets[i].get_cell(0, 0).unwrap();
        assert!(dest.wb.style(cell.style_id).font.bold);
        assert_eq!(number(&dest, "Jan (2)", 0, 0), 2.);
        assert!(dest.undo());
        assert_eq!(dest.wb.sheets.len(), 5);
        assert!(dest.redo());
        assert_eq!(dest.wb.sheets.len(), 6);
        source.hide_sheet(1).unwrap();
        assert!(source.export_sheet(1).is_err());
    }

    #[test]
    fn one_sheet_stays_visible() {
        let mut s = EditSession::new_blank(false);
        let error = s.hide_sheet(0).unwrap_err();
        assert!(error.to_string().contains(HIDE_LAST_SHEET_MESSAGE));
        s.add_sheet("Second", false).unwrap();
        s.hide_sheet(0).unwrap();
        assert!(!s.wb.sheets[0].is_visible());
        assert!(s.hide_sheet(1).is_err());
        s.show_sheet(0).unwrap();
        assert!(s.wb.sheets[0].is_visible());
        assert!(s.undo() && s.undo());
        assert!(s.wb.sheets[0].is_visible());
    }

    #[test]
    fn the_copy_of_a_table_gets_a_name_that_fits() {
        let copy = |base: &str, used: &[String]| {
            let used: HashSet<String> = used.iter().map(|name| name.to_lowercase()).collect();
            let name = allocate_excel_table_copy_name(base, &used);
            assert_eq!(validate_table_name(&name).unwrap(), name);
            assert!(name.encode_utf16().count() <= 255 && !used.contains(&name.to_lowercase()));
            name
        };
        let long = |letter: &str, count: usize| letter.repeat(count);
        for (base, wanted) in [
            ("Sales".to_string(), "Sales2".to_string()),
            (long("x", 253), long("x", 253) + "2"),
            (long("x", 254), long("x", 254) + "2"),
            (long("x", 255), long("x", 254) + "2"),
            (long("ن", 255), long("ن", 254) + "2"),
            // Two units of UTF-16 each, which are not parted.
            (long("𐐀", 127), long("𐐀", 127) + "2"),
            (long("𐐀", 127) + "x", long("𐐀", 127) + "2"),
            (long("𐐀", 128), long("𐐀", 127) + "2"),
            // Cells, with a number.
            ("AB".into(), "AB_2".into()),
            (
                format!("R{}x", long("1", 253)),
                format!("R{}_2", long("1", 252)),
            ),
            // No names at all.
            ("not a name".into(), "Table2".into()),
            (String::new(), "Table2".into()),
            (long("x", 256), "Table2".into()),
        ] {
            assert_eq!(copy(&base, &[]), wanted);
        }
        // A longer number takes one more letter. Upper case is no other name.
        let base = long("x", 255);
        let mut used = vec![base.to_uppercase()];
        for n in 2..=100 {
            let name = copy(&base, &used);
            let end = n.to_string();
            assert_eq!(name, long("x", 255 - end.len()) + &end);
            used.push(name.to_uppercase());
        }
    }

    #[test]
    fn a_tab_gets_a_color_and_loses_it() {
        let mut s = EditSession::new_blank(false);
        let red = Some(Color::rgb(200, 0, 0));
        s.set_tab_color(0, red).unwrap();
        let revision = s.revision();
        s.set_tab_color(0, red).unwrap();
        assert_eq!(s.revision(), revision, "the same color is no change");
        s.set_tab_color(0, None).unwrap();
        assert_eq!(s.wb.sheets[0].tab_color, None);
        assert!(s.undo());
        assert_eq!(s.wb.sheets[0].tab_color, red);
    }
}
