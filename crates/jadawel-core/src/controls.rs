// SPDX-License-Identifier: MPL-2.0
//! Passive Excel controls. Only direct, internal cell references are writable.
use crate::model::{parse_cell_ref, CellValue, Sheet, Workbook};
pub(crate) const NS: &str =
    "http://schemas.microsoft.com/office/spreadsheetml/2022/featurepropertybag";
pub(crate) const PATH: &str = "xl/featurePropertyBag/featurePropertyBag.xml";
pub(crate) const MIME: &str = "application/vnd.ms-excel.featurepropertybag+xml";
pub(crate) const REL: &str =
    "http://schemas.microsoft.com/office/2022/11/relationships/FeaturePropertyBag";
pub(crate) const EXT: &str = r#"<extLst><ext uri="{C7286773-470A-42A8-94C5-96B5CB345126}" xmlns:xfpb="http://schemas.microsoft.com/office/spreadsheetml/2022/featurepropertybag"><xfpb:xfComplement i="0"/></ext></extLst>"#;
pub(crate) const BAG: &str = r#"<FeaturePropertyBags xmlns="http://schemas.microsoft.com/office/spreadsheetml/2022/featurepropertybag"><bag type="Checkbox"/><bag type="XFControls"><bagId k="CellControl">0</bagId></bag><bag type="XFComplement"><bagId k="XFControls">1</bagId></bag><bag type="XFComplements" extRef="XFComplementsMapperExtRef"><a k="MappedFeaturePropertyBags"><bagId>2</bagId></a></bag></FeaturePropertyBags>"#;

/// Excel indexes the mapper array, whose entries point into the top-level bag list.
pub(crate) fn checkbox_indices(root: roxmltree::Node<'_, '_>) -> std::collections::HashSet<usize> {
    let bags: Vec<_> = root
        .children()
        .filter(|n| n.has_tag_name((NS, "bag")))
        .collect();
    let mut result = std::collections::HashSet::new();
    let Some(mapper) = bags
        .iter()
        .find(|b| b.attribute("type") == Some("XFComplements"))
    else {
        return result;
    };
    let lookup =
        |n: roxmltree::Node<'_, '_>| bags.get(n.text()?.trim().parse::<usize>().ok()?).copied();
    for (index, id) in mapper
        .descendants()
        .filter(|n| n.has_tag_name("bagId"))
        .enumerate()
    {
        let Some(complement) = lookup(id) else {
            continue;
        };
        let Some(controls) = complement
            .children()
            .find(|n| n.attribute("k") == Some("XFControls"))
            .and_then(lookup)
        else {
            continue;
        };
        let check = controls
            .children()
            .find(|n| n.attribute("k") == Some("CellControl"))
            .and_then(lookup);
        if check.is_some_and(|bag| bag.attribute("type") == Some("Checkbox")) {
            result.insert(index);
        }
    }
    result
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Control {
    pub link: String,
    pub caption: String,
    pub kind: Kind,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Kind {
    Check,
    Radio(i64),
    Spin(i64, i64, i64),
    List(String),
}
fn address(wb: &Workbook, here: usize, text: &str) -> Option<(usize, u32, u32)> {
    let text = text.trim_start_matches('=');
    let (sheet, cell) = match text.rsplit_once('!') {
        Some((name, cell)) => (
            wb.sheet_index_by_name(&name.trim_matches(char::from(39)).replace("''", "'"))?,
            cell,
        ),
        None => (here, text),
    };
    let (r, c) = parse_cell_ref(cell)?;
    Some((sheet, r, c))
}
#[derive(Clone, Copy)]
pub(crate) struct Source {
    sheet: usize,
    row: u32,
    col: u32,
    vertical: bool,
    pub count: usize,
}
impl Source {
    fn text(self, wb: &Workbook, at: u32) -> String {
        let row = self.row + if self.vertical { at } else { 0 };
        let col = self.col + if self.vertical { 0 } else { at };
        wb.sheets[self.sheet].formatted_cell_text(row, col, wb)
    }
}

pub struct State {
    pub(crate) source: Option<Source>,
    pub selected: Option<usize>,
    pub display: String,
    pub spin: bool,
    label: &'static str,
    arabic: &'static str,
    pub(crate) target: (usize, u32, u32),
    pub(crate) input: CellValue,
}
impl State {
    pub fn is_list(&self) -> bool {
        self.source.is_some()
    }
    pub fn items(&self, wb: &Workbook) -> Option<crate::validation::EntryList> {
        use crate::validation::{EntryList, ListItem, Picked, MAX_LISTED};
        let source = self.source?;
        let mut items = Vec::new();
        let mut bytes = 0;
        for at in 0..source.count.min(MAX_LISTED) {
            let text = source.text(wb, at as u32);
            bytes += text.len();
            if bytes > 4 * 1024 * 1024 {
                break;
            }
            items.push(ListItem {
                text,
                value: Picked::Typed,
            });
        }
        Some(EntryList {
            more: source.count - items.len(),
            items,
            is_unknown: false,
        })
    }
    pub fn announcement(&self, ar: bool) -> String {
        if ar {
            format!(
                "{} {}، اضغط المسافة للتغيير أو العالي والمسافة للرجوع",
                self.arabic, self.display
            )
        } else {
            format!(
                "{} {}, Space to change, Shift+Space to reverse",
                self.label, self.display
            )
        }
    }
}
impl Sheet {
    pub fn control(&self, wb: &Workbook, r: u32, c: u32, reverse: bool) -> Option<State> {
        let form = self.controls.get(&(r, c));
        let cell = self.get_cell(r, c);
        if form.is_none()
            && !cell.is_some_and(|v| {
                wb.style(v.style_id).checkbox
                    && matches!(v.value, CellValue::Bool(_) | CellValue::Empty)
            })
        {
            return None;
        }
        let here = wb.sheet_index_by_name(&self.name)?;
        let (kind, target, caption) = match form {
            Some(f) => (&f.kind, address(wb, here, &f.link)?, f.caption.as_str()),
            None => (&Kind::Check, (here, r, c), ""),
        };
        let value = wb
            .sheets
            .get(target.0)?
            .get_cell(target.1, target.2)
            .map(|v| &v.value);
        let n = match value {
            Some(CellValue::Number(x)) => *x as i64,
            Some(CellValue::Bool(true)) => 1,
            _ => 0,
        };
        let mut source = None;
        let mut selected = None;
        let (display, label, arabic, input) = match kind {
            Kind::Check => {
                if n == 0 {
                    (
                        format!("☐ {caption}"),
                        "Unchecked check box",
                        "مربع اختيار غير محدد",
                        CellValue::Bool(true),
                    )
                } else {
                    (
                        format!("☑ {caption}"),
                        "Checked check box",
                        "مربع اختيار محدد",
                        CellValue::Bool(false),
                    )
                }
            }
            Kind::Radio(i) => (
                format!("{} {caption}", if n == *i { "◉" } else { "○" }),
                if n == *i { "Selected option" } else { "Option" },
                if n == *i {
                    "خيار محدد"
                } else {
                    "خيار"
                },
                CellValue::Number(*i as f64),
            ),
            Kind::Spin(min, max, step) => {
                let next = if reverse {
                    n.saturating_sub(*step)
                } else {
                    n.saturating_add(*step)
                };
                (
                    format!("▲ {n} ▼"),
                    "Spin button",
                    "زر تدوير",
                    CellValue::Number(next.clamp(*min, *max) as f64),
                )
            }
            Kind::List(range) => {
                let (first, last) = range.split_once(':')?;
                let (s, row, col) = address(wb, here, first)?;
                let (end, right) = parse_cell_ref(last)?;
                let count = i64::from(if col == right {
                    end.checked_sub(row)?
                } else if row == end {
                    right.checked_sub(col)?
                } else {
                    return None;
                }) + 1;
                let list = Source {
                    sheet: s,
                    row,
                    col,
                    vertical: col == right,
                    count: count as usize,
                };
                source = Some(list);
                let text = if (1..=count).contains(&n) {
                    selected = Some((n - 1) as usize);
                    list.text(wb, (n - 1) as u32)
                } else {
                    String::new()
                };
                let next = if reverse {
                    if n <= 1 || n > count {
                        count
                    } else {
                        n - 1
                    }
                } else if n >= count || n < 1 {
                    1
                } else {
                    n + 1
                };
                (
                    format!("▾ {text}"),
                    "Drop-down",
                    "قائمة منسدلة",
                    CellValue::Number(next as f64),
                )
            }
        };
        Some(State {
            source,
            selected,
            display,
            spin: matches!(kind, Kind::Spin(..)),
            label,
            arabic,
            target,
            input,
        })
    }
}
