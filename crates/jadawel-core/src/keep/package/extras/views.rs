// SPDX-License-Identifier: MPL-2.0
//! The named views, in the workbook and in each sheet.
use super::{with_child, Parts, BOOK};
use crate::keep::{sheet, workbook};
use crate::model::Workbook;

pub(super) fn are_needed(wb: &Workbook) -> bool {
    let is_new = wb.source.is_none() && !wb.custom_views.is_empty();
    is_new || wb.views_changed || wb.sheets.iter().any(|sheet| wb.rewrites_views(sheet))
}

pub(super) fn write(wb: &Workbook, parts: &mut Parts<'_>) -> Option<()> {
    let sheets = parts.sheets()?;
    let is_new = wb.source.is_none() || wb.views_changed;
    if is_new {
        let first = wb.sheets.iter().position(|sheet| sheet.is_visible());
        let views: String = wb
            .custom_views
            .iter()
            .map(|view| {
                let mut all = wb.sheets.iter();
                let open = all.position(|sheet| sheet.views.open_in.contains(&view.guid));
                let index = open.or(first).unwrap_or(0);
                view.xml(sheets.get(index).map_or("1", |(number, _)| number))
            })
            .collect();
        let list = match views.is_empty() {
            true => views,
            false => format!("<customWorkbookViews>{views}</customWorkbookViews>"),
        };
        let book = parts.text(BOOK)?;
        let new = with_child(&book, &workbook::ORDER, "customWorkbookViews", &list)?;
        if new != book {
            parts.put(BOOK, new);
        }
    }
    for (own, (_, path)) in wb.sheets.iter().zip(&sheets) {
        if own.views.states.is_empty() && !is_new {
            continue;
        }
        if !is_new && !wb.rewrites_views(own) {
            continue;
        }
        let xml = parts.text(path)?;
        let list = own.views_xml(&wb.custom_views);
        if list.is_empty() && !xml.contains("customSheetViews") {
            continue;
        }
        let new = with_child(&xml, &sheet::ORDER, "customSheetViews", &list)?;
        parts.put(path, new);
    }
    tracing::debug!(
        custom_views = wb.custom_views.len(),
        sheets = sheets.len(),
        "wrote named views"
    );
    Some(())
}
