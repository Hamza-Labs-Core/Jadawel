// SPDX-License-Identifier: MPL-2.0
//! Command-field access to drawings, including objects sharing the same cell.
use super::*;
use crate::Places;
use jadawel_core::{
    model::{format_cell_ref, Color, MergedRange},
    shapes::{Kind, Shape},
};

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let model = editor.clone();
    win.global::<Places>().on_shape_value(move |action| {
        let e = model.borrow();
        let Some(shape) = e.chosen_shape().map(|i| &e.current().shapes()[i]) else {
            return SharedString::default();
        };
        let [_, _, w, h] = e.layout.place_of(&shape.anchor);
        let hex = |c: Option<Color>| {
            c.map_or_else(
                || "-".to_owned(),
                |c| format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b),
            )
        };
        match action {
            137 => format!("{w:.0} {h:.0}"),
            138 => shape.text.clone(),
            139 => hex(shape.fill),
            140 => hex(shape.stroke),
            141 => hex(Some(shape.ink)),
            _ => String::new(),
        }
        .into()
    });
    let model = editor.clone();
    let weak = win.as_weak();
    win.global::<Places>().on_shape(move |action, value| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.shape_command(action, &value, w.get_ui_rtl());
        e.finish(&w, result)
    });
}

impl Editor {
    fn chosen_shape(&self) -> Option<usize> {
        let (sheet, rev, i) = self.selected_shape?;
        (sheet == self.sheet && rev == self.session.revision() && i < self.current().shapes().len())
            .then_some(i)
    }
    fn tell_shape(&mut self, i: usize, ar: bool) {
        let shapes = self.current().shapes();
        let shape = &shapes[i];
        let [x, y, w, h] = self.layout.place_of(&shape.anchor);
        let [u, v, a, b] = shape.fraction.map(f64::from);
        let (row, col) = (
            self.layout.row_at_y(y + v * h),
            self.layout.col_at_x(x + u * w),
        );
        let (at, total, cell) = (i + 1, shapes.len(), format_cell_ref(row, col));
        let (w, h) = (a * w, b * h);
        let label = match shape.kind {
            Kind::TextBox => ["Text box", "مربع نص"],
            Kind::Line => ["Line", "خط"],
            Kind::Arrow => ["Arrow", "سهم"],
            Kind::Ellipse => ["Ellipse", "شكل بيضاوي"],
            Kind::Diamond => ["Diamond", "معيّن"],
            Kind::Triangle => ["Triangle", "مثلث"],
            Kind::Preview => ["Picture", "صورة"],
            Kind::Rectangle => ["Rectangle", "مستطيل"],
        }[usize::from(ar)];
        let locked = if shape.editable {
            ""
        } else if ar {
            "، للقراءة فقط"
        } else {
            ", read only"
        };
        let of = if ar { "من" } else { "of" };
        let said=format!("{label} {at} {of} {total}{locked}: \u{2068}{}\u{2069} \u{2068}{}\u{2069} (\u{2066}{cell}, {w:.0} × {h:.0}\u{2069})",shape.name,shape.text);
        self.select_all_of(&[MergedRange::clamped(row, col, row, col)]);
        self.selected_shape = Some((self.sheet, self.session.revision(), i));
        self.info = Some(said);
    }
    fn shape_command(&mut self, action: i32, value: &str, ar: bool) -> Result<()> {
        let shapes = self.current().shapes();
        if action == 130 {
            if shapes.is_empty() {
                return Err(invalid("There are no shapes on this sheet."));
            }
            let i = self.chosen_shape().map_or(0, |i| (i + 1) % shapes.len());
            self.tell_shape(i, ar);
            return Ok(());
        }
        let (row, col) = self.active();
        let (x, y) = (self.layout.col_offset(col), self.layout.row_offset(row));
        let mut place = [x, y, 160., 72.];
        let mut shape = match action {
            131 => Shape::new(Kind::Rectangle),
            132 => Shape::new(Kind::Ellipse),
            133 => Shape::new(Kind::Arrow),
            134 => Shape::new(Kind::Line),
            135 => Shape::new(Kind::TextBox),
            _ => {
                let i = self
                    .chosen_shape()
                    .ok_or_else(|| invalid("Choose Next shape first."))?;
                let shape = shapes[i].clone();
                if !shape.editable {
                    return Err(invalid("Cannot change this shape."));
                }
                place = self.layout.place_of(&shape.anchor);
                shape
            }
        };
        match action {
            135 | 138 => {
                shape.text = value.to_string();
                shape.rtl = jadawel_core::text::is_rtl_text(value);
            }
            136 => {
                place[0] = x;
                place[1] = y;
            }
            137 => {
                let bad = || invalid("Enter width and height in pixels.");
                let mut numbers = value.split_whitespace();
                for dim in &mut place[2..] {
                    *dim = numbers.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
                    if !(0.0..=1_000_000.).contains(dim) {
                        return Err(bad());
                    }
                }
                if numbers.next().is_some() {
                    return Err(bad());
                }
            }
            139..=141 => {
                let value = value.trim().trim_start_matches('#');
                let bad = || invalid("Enter a six-digit RGB color.");
                let color = if value == "-" && action != 141 {
                    None
                } else {
                    if value.len() != 6 {
                        return Err(bad());
                    }
                    Some(Color::from_hex(value).ok_or_else(bad)?)
                };
                match action {
                    139 => shape.fill = color,
                    140 => shape.stroke = color,
                    _ => shape.ink = color.ok_or_else(bad)?,
                }
            }
            142 => {
                self.session.delete_shape(self.sheet, shape.id)?;
                self.selected_shape = None;
                self.info = Some(
                    if ar {
                        "حُذف الشكل."
                    } else {
                        "Shape deleted."
                    }
                    .into(),
                );
                return Ok(());
            }
            _ => {}
        }
        let id = self.session.put_shape(self.sheet, &shape, place)?;
        let i = self
            .current()
            .shapes()
            .iter()
            .position(|s| s.editable && s.id == id)
            .ok_or_else(|| invalid("Cannot change this shape."))?;
        self.tell_shape(i, ar);
        Ok(())
    }
}
