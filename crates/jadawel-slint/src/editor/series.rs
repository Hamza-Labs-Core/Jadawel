// SPDX-License-Identifier: MPL-2.0
use super::*;
use jadawel_core::edit::series::{western, Mode, Series, Unit};
use jadawel_core::model::MergedRange;

const LIMIT: usize = 16384;

fn preferences() -> Option<PathBuf> {
    Some(crate::data::data_folder()?.join("fill-lists.txt"))
}

fn saved_at(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > LIMIT as u64 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn saved() -> String {
    preferences()
        .as_deref()
        .and_then(saved_at)
        .unwrap_or_default()
}

fn save_at(path: &Path, text: &str) -> bool {
    if text.len() > LIMIT || text.chars().any(char::is_control) {
        return false;
    }
    path.parent()
        .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
        && jadawel_core::write::write_bytes_atomic(text.as_bytes(), path, None, true).is_ok()
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    win.on_saved_lists(|| saved().into());
    win.on_save_lists(|text| preferences().is_some_and(|path| save_at(&path, &text)));
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_drag_series(move |x, y| {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        if !can_change(&w) || w.get_read_only() || w.get_inline_edit() {
            return false;
        }
        let mut e = model.borrow_mut();
        let Some((end_y, end_x)) = e.layout.hit_test(x, y, &e.viewport) else {
            return false;
        };
        let (r, c, r2, c2) = e.selected_cells();
        if end_y <= r2 && end_x <= c2 || e.one_area().is_err() {
            return false;
        }
        let rows = end_x.saturating_sub(c2) > end_y.saturating_sub(r2);
        let (y, x, arg) = if rows {
            (r2, end_x, (c2 - c + 1) as i32)
        } else {
            (end_y, c2, -((r2 - r + 1) as i32))
        };
        let previous = e.viewport.selection;
        e.viewport.selection = Some(SelectionRange::single(r, c));
        e.select(y, x, true);
        let result = e.execute(&w, Action::FillSeries, arg);
        if result.is_err() {
            e.viewport.selection = previous;
            e.reveal();
        }
        e.finish(&w, result)
    });
}

impl Editor {
    pub(super) fn series(&mut self, w: &Window, area: MergedRange, arg: i32) -> Result<()> {
        if w.get_read_only() {
            return Err(invalid("Read only"));
        }
        let unit = match w.get_series_unit() {
            1 => Unit::WorkingDay,
            2 => Unit::Month,
            3 => Unit::Year,
            _ => Unit::Day,
        };
        let mode = if arg != 0 {
            Mode::Auto
        } else {
            match w.get_series_kind() {
                1 => Mode::Linear,
                2 => Mode::Growth,
                3 => Mode::Date(unit),
                4 => Mode::Trend,
                5 => Mode::Exponential,
                _ => Mode::Auto,
            }
        };
        let number = |s: &str| {
            western(s.trim())
                .replace(crate::region::region().signs().decimal, ".")
                .parse::<f64>()
                .ok()
        };
        let invalid_value = || invalid("Invalid series or seed values");
        let step = if matches!(mode, Mode::Linear | Mode::Growth | Mode::Date(_)) {
            number(&w.get_series_step()).ok_or_else(invalid_value)?
        } else {
            1.
        };
        let limit = w.get_series_limit();
        let stop = if arg != 0 || limit.trim().is_empty() {
            None
        } else {
            Some(
                number(&limit)
                    .or_else(|| {
                        jadawel_core::hijri::parse_iso_datetime_to_serial(
                            &western(&limit),
                            self.session.workbook().date_1904,
                        )
                    })
                    .ok_or_else(invalid_value)?,
            )
        };
        let lists = if arg == 0 {
            w.get_series_lists().to_string()
        } else {
            saved()
        };
        if lists.len() > LIMIT {
            return Err(invalid_value());
        }
        let spec = Series {
            mode,
            rows: if arg == 0 {
                w.get_series_rows()
            } else {
                arg > 0
            },
            step,
            stop,
            friday_weekend: match w.get_series_weekend() {
                1 => false,
                2 => true,
                _ => w.get_ui_rtl(),
            },
            lists: &lists,
            seeds: (arg != 0).then_some(arg.unsigned_abs() as usize),
        };
        let sheet = self.sheet;
        let notice = self.try_here(w.get_ui_rtl(), |session| {
            session.fill_series(sheet, area, &spec)?;
            Ok(vec![area])
        })?;
        self.session.fill_series(sheet, area, &spec)?;
        if let Some(text) = notice {
            self.add_notice(text);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_can_be_added_edited_and_deleted_across_reads() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("fill-lists.txt");
        for lists in ["Red,Blue;أحد،اثنين", "Red,Green", ""] {
            assert!(save_at(&path, lists));
            assert_eq!(saved_at(&path).as_deref(), Some(lists));
        }
        assert!(!save_at(&path, &"x".repeat(LIMIT + 1)));
        assert_eq!(saved_at(&path).as_deref(), Some(""));
    }
}
