// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{CleanupColumn, CleanupForm};
use jadawel_core::{
    edit::cleanup::{Kind, Split, BAD_RANGE},
    model::MergedRange,
};

pub(super) const SEPARATOR: &str =
    "Enter one separator or increasing break positions such as 3, 8.";
pub(super) const COLUMNS: &str = "Choose at least one column.";
pub(super) const OVERWRITE: &str = "Destination cells contain data. Choose Overwrite to continue.";
const KINDS: [Kind; 6] = [
    Kind::General,
    Kind::Text,
    Kind::Dmy,
    Kind::Mdy,
    Kind::Ymd,
    Kind::Skip,
];

pub(super) fn bind(w: &Window) {
    let weak = w.as_weak();
    w.global::<CleanupForm>().on_choose(move |i, choice| {
        let Some(w) = weak.upgrade() else { return };
        let form = w.global::<CleanupForm>();
        form.set_confirming(false);
        w.set_message("".into());
        let columns = form.get_columns();
        for n in 0..columns.row_count() {
            if i >= 0 && n != i as usize {
                continue;
            }
            if let Some(mut item) = columns.row_data(n) {
                match choice {
                    0 => item.selected = false,
                    1 => item.selected = true,
                    2 => item.selected = !item.selected,
                    _ => item.kind = (item.kind + 1) % KINDS.len() as i32,
                }
                columns.set_row_data(n, item);
            }
        }
    });
}

fn settings(f: &CleanupForm<'_>) -> Result<Split> {
    let input = f.get_separator();
    let error = || invalid(SEPARATOR);
    if f.get_fixed() {
        let breaks = input
            .split([',', '،', ' '])
            .filter(|v| !v.is_empty())
            .map(|v| v.parse::<usize>().map_err(|_| error()))
            .collect::<Result<Vec<_>>>()?;
        if breaks.is_empty()
            || breaks[0] == 0
            || breaks.len() >= MAX_EXCEL_COLS as usize
            || breaks.windows(2).any(|p| p[0] >= p[1])
        {
            return Err(error());
        }
        return Ok(Split::Fixed(breaks));
    }
    let mut chars = input.chars();
    let sep = chars.next().ok_or_else(error)?;
    let quote = match f.get_qualifier() {
        0 => Some('"'),
        1 => Some('\''),
        _ => None,
    };
    if chars.next().is_some() || Some(sep) == quote {
        return Err(error());
    }
    Ok(Split::Delimited(sep, f.get_collapse(), quote))
}

impl Editor {
    pub(super) fn cleanup(&mut self, w: &Window, action: Action, arg: i32) -> Result<()> {
        let form = w.global::<CleanupForm>();
        let (r, c, end, last) = self.selected_cells();
        let area =
            jadawel_core::edit::used_part(self.current(), MergedRange::clamped(r, c, end, last));
        let arabic = w.get_ui_rtl();
        let columns = form.get_columns();
        match action {
            Action::FlashFill => {
                let count = self.session.flash_fill(self.sheet, area)?;
                self.info = Some(if arabic {
                    format!("تمت تعبئة {count} من الخلايا.")
                } else {
                    format!("Filled {count} cells.")
                });
            }
            Action::RemoveDuplicates => {
                let keys: Vec<_> = columns
                    .iter()
                    .enumerate()
                    .filter_map(|(i, item)| item.selected.then_some(c + i as u32))
                    .collect();
                if keys.is_empty() {
                    return Err(invalid(COLUMNS));
                }
                let (removed, unique) = self.session.remove_duplicates(
                    self.sheet,
                    area,
                    &keys,
                    form.get_headers(),
                    form.get_normalize(),
                )?;
                self.info = Some(if arabic {
                    format!("عدد الصفوف المكررة المحذوفة {removed}، وعدد الصفوف الفريدة المتبقية {unique}.")
                } else {
                    format!("Duplicate rows removed: {removed}. Unique rows remaining: {unique}.")
                });
            }
            Action::SplitColumns => {
                let kinds: Vec<_> = columns
                    .iter()
                    .map(|item| KINDS[item.kind as usize])
                    .collect();
                if !kinds.iter().any(|k| *k != Kind::Skip) {
                    return Err(invalid(COLUMNS));
                }
                if !self.session.split_columns(
                    self.sheet,
                    area,
                    &settings(&form)?,
                    &kinds,
                    form.get_confirming(),
                )? {
                    form.set_confirming(true);
                    return Err(invalid(OVERWRITE));
                }
            }
            _ => {
                let opening = action == Action::PrepareCleanup;
                form.set_confirming(false);
                if opening {
                    form.set_headers(true);
                    form.set_normalize(false);
                    form.set_fixed(false);
                    form.set_separator(",".into());
                    form.set_qualifier(0);
                    form.set_collapse(false);
                }
                let read = |row, col| {
                    self.current()
                        .get_cell(row, col)
                        .map(|x| x.value.to_plain_string())
                        .unwrap_or_default()
                };
                let mut items = vec![];
                if opening && arg == 0 {
                    for col in area.start_col..=area.end_col {
                        items.push(CleanupColumn {
                            name: format_cell_ref(r, col).into(),
                            heading: read(r, col).into(),
                            selected: true,
                            ..Default::default()
                        });
                    }
                } else {
                    if c != last {
                        return Err(invalid(BAD_RANGE));
                    }
                    let split = match settings(&form) {
                        Ok(s) => s,
                        Err(e) => {
                            form.set_columns(Default::default());
                            return Err(e);
                        }
                    };
                    let mut preview = vec![];
                    let mut width = 0;
                    for row in r..=area.end_row {
                        let fields = split.fields(&read(row, c));
                        width = width.max(fields.len());
                        if width
                            > jadawel_core::edit::MAX_RANGE_EDIT_CELLS
                                / (area.end_row - r + 1) as usize
                        {
                            return Err(invalid(BAD_RANGE));
                        }
                        if preview.len() < 5 {
                            preview.push(fields)
                        }
                    }
                    for i in 0..width {
                        let values: Vec<SharedString> = preview
                            .iter()
                            .map(|v| v.get(i).cloned().unwrap_or_default().into())
                            .collect();
                        items.push(CleanupColumn {
                            kind: if opening {
                                0
                            } else {
                                columns.row_data(i).map_or(0, |item| item.kind)
                            },
                            samples: ModelRc::from(Rc::new(VecModel::from(values))),
                            ..Default::default()
                        });
                    }
                }
                form.set_columns(ModelRc::from(Rc::new(VecModel::from(items))));
            }
        }
        Ok(())
    }
}
