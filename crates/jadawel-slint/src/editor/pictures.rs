// SPDX-License-Identifier: MPL-2.0
//! Pictures of the sheet for the keyboard and the screen reader.
use super::*;
use jadawel_core::picture::{CellPicture, INVALID_PICTURE, MAX_INSERT_BYTES, NO_SELECTION};
use std::io::Read;

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    win.on_template_names(|arabic| {
        ModelRc::new(VecModel::from_iter(
            jadawel_core::templates::Template::ALL.map(|t| SharedString::from(t.title(arabic))),
        ))
    });
    let model = editor.clone();
    let weak = win.as_weak();
    win.on_picture_file(move |path| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e
            .commit_here(&w)
            .and_then(|()| e.insert_picture(Path::new(path.as_str()), w.get_ui_rtl()));
        e.finish(&w, result)
    });
    let model = editor.clone();
    let weak = win.as_weak();
    win.on_picture_alt(move || {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let e = model.borrow();
        let Some(at) = e.chosen_picture() else {
            w.set_message(editor_error(&invalid(NO_SELECTION), w.get_ui_rtl()).into());
            return false;
        };
        w.set_parameter(
            e.current().images[at]
                .description
                .as_deref()
                .unwrap_or_default()
                .into(),
        );
        true
    });
    let model = editor.clone();
    let weak = win.as_weak();
    win.on_describe_picture(move |text| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let before = e.place();
        let sheet = e.sheet;
        let result = e
            .chosen_picture()
            .ok_or_else(|| invalid(NO_SELECTION))
            .and_then(|i| {
                e.session.set_picture_description(sheet, i, &text)?;
                e.choose_picture(Some(i));
                e.remember_place(before);
                Ok(())
            });
        e.finish(&w, result)
    });
}

type Reading = ((u32, u32), String, Option<usize>);

type List = Rc<Vec<Reading>>;
#[derive(Default)]
pub(super) struct ReadingCache(RefCell<Option<((u64, usize), List)>>);
impl ReadingCache {
    fn get(&self, key: (u64, usize), scan: impl FnOnce() -> Vec<Reading>) -> List {
        let mut slot = self.0.borrow_mut();
        if let Some((_, items)) = slot.as_ref().filter(|(of, _)| *of == key) {
            return items.clone();
        }
        let items = Rc::new(scan());
        tracing::trace!(pictures = items.len(), "collected sheet pictures");
        *slot = Some((key, items.clone()));
        items
    }
}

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
    fn insert_picture(&mut self, path: &Path, ar: bool) -> Result<()> {
        let bad = || invalid(INVALID_PICTURE);
        let file = std::fs::File::open(path).map_err(|_| bad())?;
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err(bad());
        }
        let mut bytes = Vec::new();
        file.take(MAX_INSERT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| bad())?;
        let (bytes, size) = jadawel_render::prepare_picture(bytes).ok_or_else(bad)?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(if ar {
            "صورة"
        } else {
            "Picture"
        });
        let cell = self.active();
        let before = self.place();
        let i = self
            .session
            .insert_picture(self.sheet, cell, name, bytes, size)?;
        self.choose_picture(Some(i));
        self.remember_place(before);
        self.info = Some(
            if ar {
                "أُدرجت الصورة. حرّكها بالأسهم، وغيّر حجمها مع Shift، واكتب النص البديل بمفتاح F2."
            } else {
                "Picture inserted. Use arrows to move, Shift+arrows to resize and F2 for alt text."
            }
            .into(),
        );
        Ok(())
    }

    /// The pictures that are not hidden, with the cell in which each one begins and what it
    /// shows, in the order in which somebody reads them.
    fn pictures(&self) -> List {
        self.picture_readings
            .get((self.session.revision(), self.sheet), || {
                self.collect_pictures()
            })
    }

    fn collect_pictures(&self) -> Vec<Reading> {
        let sheet = self.current();
        let images = sheet
            .images
            .iter()
            .enumerate()
            .filter(|(_, i)| !i.is_hidden);
        let mut found: Vec<_> = images
            .filter_map(|(i, image)| {
                let [x, y, w, h] = self.layout.place_of(&image.anchor);
                let cell = (self.layout.row_at_y(y), self.layout.col_at_x(x));
                let shows = || describe(&image.name, image.description.as_deref());
                (w > 0. && h > 0.).then(|| (cell, shows(), Some(i)))
            })
            .collect();
        if self.session.workbook().has_cell_pictures() {
            let cells = sheet.cells.iter().filter_map(|(&(row, col), cell)| {
                let picture = cell.picture()?;
                let is_shown = sheet.row_height_px(row) > 0. && sheet.col_width_px(col) > 0.;
                let name = format_cell_ref(row, col);
                let shows = || describe(&name, picture.description.as_deref());
                is_shown.then(|| ((row, col), shows(), None))
            });
            found.extend(cells);
        }
        found.sort_by_key(|(cell, _, _)| *cell);
        found
    }

    /// What a screen reader says about them.
    pub(super) fn picture_summary(&self, ar: bool) -> String {
        let pictures = self.pictures();
        let told = pictures.iter().take(TOLD).map(|((row, col), shows, _)| {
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
                let after = pictures.iter().position(|(cell, _, _)| *cell > here);
                after.unwrap_or(0)
            }
        };
        let Some((cell, shows, object)) = pictures.get(next) else {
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
        self.choose_picture(*object);
        self.told_picture = Some((self.active(), next));
        self.info = Some(text);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_reuses_the_list_until_the_sheet_or_revision_changes() {
        let cache = ReadingCache::default();
        let first = cache.get((3, 0), Vec::new);
        let next = cache.get((3, 0), || panic!("scanned twice"));
        assert!(Rc::ptr_eq(&first, &next));
        assert!(!Rc::ptr_eq(&first, &cache.get((4, 0), Vec::new)));
        assert!(!Rc::ptr_eq(&next, &cache.get((4, 1), Vec::new)));
    }
}
