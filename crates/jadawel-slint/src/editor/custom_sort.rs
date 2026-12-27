// SPDX-License-Identifier: MPL-2.0
use super::*;
use jadawel_core::edit::{SortLevel, SortOn, SortOptions};
use jadawel_core::model::MergedRange;
#[derive(Clone)]
pub(super) struct Draft {
    field: String,
    kind: i32,
    detail: String,
    descending: bool,
}
impl Default for Draft {
    fn default() -> Self {
        Self {
            field: "1".into(),
            kind: 0,
            detail: String::new(),
            descending: false,
        }
    }
}
fn bad() -> JadawelError {
    invalid("Invalid sort level.")
}
impl Draft {
    fn read(w: &Window) -> Self {
        Self {
            field: w.get_sort_field().to_string(),
            detail: w.get_sort_detail().to_string(),
            kind: w.get_sort_kind(),
            descending: w.get_sort_desc(),
        }
    }
    fn level(&self, base: u32) -> Result<SortLevel> {
        let offset = self
            .field
            .trim()
            .parse::<u32>()
            .ok()
            .and_then(|i| i.checked_sub(1))
            .ok_or_else(bad)?;
        let detail = self.detail.trim();
        let on = match self.kind {
            0 => SortOn::Values,
            1 | 2 => {
                let hex = detail.strip_prefix('#').unwrap_or(detail);
                if hex.len() != 6 {
                    return Err(bad());
                }
                let rgb = u32::from_str_radix(hex, 16).map_err(|_| bad())?;
                SortOn::Color {
                    font: self.kind == 2,
                    color: Color::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8),
                }
            }
            3 => {
                let (set, id) = detail.split_once(':').ok_or_else(bad)?;
                SortOn::Icon {
                    set: set.trim().to_owned(),
                    id: id.trim().parse().map_err(|_| bad())?,
                }
            }
            k => {
                let items=match k{
 4=>"Sunday,Monday,Tuesday,Wednesday,Thursday,Friday,Saturday",
 5=>"الأحد,الاثنين,الثلاثاء,الأربعاء,الخميس,الجمعة,السبت",
 6=>"January,February,March,April,May,June,July,August,September,October,November,December",
 7=>"يناير,فبراير,مارس,أبريل,مايو,يونيو,يوليو,أغسطس,سبتمبر,أكتوبر,نوفمبر,ديسمبر",
 _=>detail,
 };
                SortOn::List(
                    items
                        .split([',', '،'])
                        .map(|s| s.trim().to_owned())
                        .collect(),
                )
            }
        };
        Ok(SortLevel {
            key: base.checked_add(offset).ok_or_else(bad)?,
            descending: self.descending,
            on,
        })
    }
}
impl Editor {
    pub(super) fn edit_level(&mut self, w: &Window, op: i32) -> Result<()> {
        let levels = &mut self.sort_levels;
        let mut i = w.get_sort_index() as usize;
        if op == 0 {
            *levels = vec![Draft::default()];
            i = 0;
        } else {
            *levels.get_mut(i).ok_or_else(bad)? = Draft::read(w);
            match op {
                1 | 2 if levels.len() < 64 => {
                    let new = if op == 2 {
                        levels[i].clone()
                    } else {
                        Draft {
                            field: (levels.len() + 1).to_string(),
                            ..Default::default()
                        }
                    };
                    i += 1;
                    levels.insert(i, new);
                }
                3 if levels.len() > 1 => {
                    levels.remove(i);
                    i = i.min(levels.len() - 1);
                }
                4 | 6 if i > 0 => {
                    if op == 4 {
                        levels.swap(i, i - 1);
                    }
                    i -= 1;
                }
                5 | 7 if i + 1 < levels.len() => {
                    if op == 5 {
                        levels.swap(i, i + 1);
                    }
                    i += 1;
                }
                _ => {}
            }
        }
        let d = &levels[i];
        w.set_sort_index(i as i32);
        w.set_sort_count(levels.len() as i32);
        w.set_sort_field(d.field.as_str().into());
        w.set_sort_kind(d.kind);
        w.set_sort_detail(d.detail.as_str().into());
        w.set_sort_desc(d.descending);
        Ok(())
    }
    pub(super) fn sort_selection(&mut self, w: &Window, b: MergedRange) -> Result<()> {
        self.edit_level(w, 8)?;
        let options = SortOptions {
            headers: w.get_sort_headers(),
            horizontal: w.get_sort_horizontal(),
            case_sensitive: w.get_sort_case(),
            ignore_al: w.get_sort_article(),
        };
        let base = if options.horizontal {
            b.start_row
        } else {
            b.start_col
        };
        let levels = self
            .sort_levels
            .iter()
            .map(|d| d.level(base))
            .collect::<Result<Vec<_>>>()?;
        self.session.custom_sort(self.sheet, b, options, &levels)?;
        Ok(())
    }
}
