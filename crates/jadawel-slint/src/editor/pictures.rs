// SPDX-License-Identifier: MPL-2.0
//! Pictures of the sheet for the keyboard and the screen reader.
use super::*;
use jadawel_core::picture::CellPicture;

/// More pictures than this are not told with every cell.
const TOLD: usize = 16;

pub(super) const NO_PICTURES: &str = "There are no pictures on this sheet.";

/// Draw again when a picture is there. A window without events to wait for draws all
/// pictures at once.
pub(super) fn renderer(win: &Window) -> Renderer {
    let renderer = Renderer::new().with_selection_outline(SELECTION);
    if slint::invoke_from_event_loop(|| {}).is_err() {
        return renderer;
    }
    let weak = win.as_weak();
    renderer.with_later_pictures(move || {
        let _ = weak.upgrade_in_event_loop(|w| w.invoke_redraw(0., 0.));
    })
}

/// The name of a picture and what it shows, in the direction of the language around it.
fn describe(name: &str, description: Option<&str>) -> String {
    match description.unwrap_or_default().trim() {
        "" => format!("\u{2068}{name}\u{2069}"),
        shows => format!("\u{2068}{shows}\u{2069}"),
    }
}

/// What stands for the picture of a cell where there is only text.
pub(super) fn told(picture: &CellPicture, ar: bool) -> String {
    let kind = if ar { "صورة" } else { "Picture" };
    match picture.description.as_deref().unwrap_or_default().trim() {
        "" => kind.to_owned(),
        shows => format!("{kind}: {shows}"),
    }
}

impl Editor {
    /// The pictures that are not hidden, with the cell in which each one begins and what it
    /// shows, in the order in which somebody reads them.
    fn pictures(&self) -> Vec<((u32, u32), String)> {
        let sheet = self.current();
        let images = sheet.images.iter().filter(|i| !i.is_hidden);
        let mut found: Vec<_> = images
            .filter_map(|image| {
                let [x, y, w, h] = self.layout.place_of(&image.anchor);
                let cell = (self.layout.row_at_y(y), self.layout.col_at_x(x));
                let shows = || describe(&image.name, image.description.as_deref());
                (w > 0. && h > 0.).then(|| (cell, shows()))
            })
            .collect();
        if self.session.workbook().has_cell_pictures() {
            let cells = sheet.cells.iter().filter_map(|(&(row, col), cell)| {
                let picture = cell.picture()?;
                let is_shown = sheet.row_height_px(row) > 0. && sheet.col_width_px(col) > 0.;
                let name = format_cell_ref(row, col);
                let shows = || describe(&name, picture.description.as_deref());
                is_shown.then(|| ((row, col), shows()))
            });
            found.extend(cells);
        }
        found.sort_by_key(|(cell, _)| *cell);
        found
    }

    /// What a screen reader says about them.
    pub(super) fn picture_summary(&self, ar: bool) -> String {
        let pictures = self.pictures();
        let told = pictures.iter().take(TOLD).map(|((row, col), shows)| {
            let kind = if ar { "صورة" } else { "Picture" };
            let cell = format_cell_ref(*row, *col);
            format!("{kind} {shows} (\u{2066}{cell}\u{2069})")
        });
        told.collect::<Vec<_>>().join(" · ")
    }

    /// Go to the cell of the picture after this one, and say what it shows.
    pub(super) fn next_picture(&mut self, ar: bool) -> Result<()> {
        let pictures = self.pictures();
        // Several pictures can begin in one cell. The last one told says which is next.
        let here = self.active();
        let last = self.told_picture.filter(|(cell, _)| *cell == here);
        let next = match last {
            Some((_, index)) if index + 1 < pictures.len() => index + 1,
            Some(_) => 0,
            None => {
                let after = pictures.iter().position(|(cell, _)| *cell > here);
                after.unwrap_or(0)
            }
        };
        let Some((cell, shows)) = pictures.get(next) else {
            return Err(invalid(NO_PICTURES));
        };
        let (at, all) = (next + 1, pictures.len());
        let text = match ar {
            false => format!("Picture {at} of {all}: {shows}"),
            true => format!("الصورة {at} من {all}: {shows}"),
        };
        let cell = *cell;
        let area = jadawel_core::model::MergedRange::clamped(cell.0, cell.1, cell.0, cell.1);
        self.select_all_of(&[area]);
        self.told_picture = Some((self.active(), next));
        self.notice = Some(text);
        Ok(())
    }
}
