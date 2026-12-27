// SPDX-License-Identifier: MPL-2.0
//! The preview and final import use the same bytes, even if the file changes.
use crate::TextPreview;
use jadawel_core::{
    parser::csv::{self, Coding, ColumnType, TextImport},
    typing::Region,
    JadawelError, Result,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc};

const SEPARATORS: [char; 5] = [',', ';', '\t', '|', ' '];
const TYPES: [ColumnType; 6] = [
    ColumnType::General,
    ColumnType::Text,
    ColumnType::Dmy,
    ColumnType::Mdy,
    ColumnType::Ymd,
    ColumnType::Skip,
];
const CODINGS: [Coding; 9] = [
    Coding::Auto,
    Coding::Utf8,
    Coding::Utf8Bom,
    Coding::Utf16Le,
    Coding::Utf16Be,
    Coding::Windows1256,
    Coding::Windows1252,
    Coding::Latin1,
    Coding::ArabicIso,
];

pub(crate) fn separator(index: i32, custom: &str) -> Option<char> {
    if let Some(ch) = SEPARATORS.get(index as usize) {
        return Some(*ch);
    }
    let mut chars = custom.chars();
    let ch = chars.next()?;
    (index == 5 && chars.next().is_none() && csv::valid_separator(ch)).then_some(ch)
}

fn options(w: &TextPreview, columns: Vec<ColumnType>) -> TextImport {
    let numbers = w.get_numbers();
    TextImport {
        coding: CODINGS
            .get(w.get_coding() as usize)
            .copied()
            .unwrap_or_default(),
        delimiter: separator(w.get_separator(), w.get_custom().as_str()),
        start_row: w.get_first_line() as usize,
        columns,
        region: Some(Region {
            dates: None,
            has_decimal_comma: Some(matches!(numbers, 1 | 2)),
            thousands: match numbers {
                2 | 3 => Some(' '),
                _ => None,
            },
        }),
    }
}

struct Preview {
    bytes: Rc<Vec<u8>>,
    decoded: String,
    encoding: &'static str,
    coding: Coding,
    columns: Vec<ColumnType>,
}

impl Preview {
    fn refresh(&mut self, w: &TextPreview) {
        let opts = options(w, self.columns.clone());
        if opts.coding != self.coding {
            self.coding = opts.coding;
            (self.decoded, self.encoding) = self.coding.decode(&self.bytes);
        }
        let offset = w.get_offset() as usize;
        w.set_kinds(ModelRc::new(VecModel::from_iter((offset..offset + 4).map(
            |i| {
                let kind = self.columns.get(i).copied().unwrap_or_default();
                TYPES.iter().position(|t| *t == kind).unwrap_or_default() as i32
            },
        ))));
        let mut cells = vec![SharedString::default(); 32];
        let ar = w.get_ar();
        let mut ready = false;
        let message = if opts.delimiter.is_none() {
            if ar {
                "اختر حرفًا واحدًا غير علامة الاقتباس"
            } else {
                "Choose one separator other than a double quote"
            }
            .to_owned()
        } else if let Ok(book) = csv::preview(&self.decoded, &opts) {
            let sheet = &book.sheets[0];
            for (i, cell) in cells.iter_mut().enumerate() {
                let value =
                    sheet.formatted_cell_text((i / 4) as u32, (offset + i % 4) as u32, &book);
                *cell = value.chars().take(200).collect::<String>().into();
            }
            ready = true;
            if ar {
                format!(
                    "{} · معاينة الأعمدة {} إلى {} · الأعمدة الباهتة لن تُستورد",
                    self.encoding,
                    offset + 1,
                    offset + 4
                )
            } else {
                format!(
                    "{} · Preview of columns {}–{} · Dimmed columns will be skipped",
                    self.encoding,
                    offset + 1,
                    offset + 4
                )
            }
        } else if ar {
            "تعذرت المعاينة ضمن حدود الاستيراد".into()
        } else {
            "Preview exceeds import limits".into()
        };
        w.set_cells(ModelRc::new(VecModel::from(cells)));
        w.set_summary(message.into());
        w.set_ready(ready);
    }
}

fn bind(w: &TextPreview, bytes: Rc<Vec<u8>>, comma: bool) -> Rc<RefCell<Preview>> {
    let (decoded, encoding) = csv::decode_text_auto(&bytes);
    let delimiter = csv::detect_delimiter(&decoded);
    w.set_separator(
        SEPARATORS
            .iter()
            .position(|&c| c == delimiter)
            .unwrap_or_default() as i32,
    );
    w.set_numbers(
        if comma
            && crate::region::region()
                .thousands
                .is_some_and(char::is_whitespace)
        {
            2
        } else {
            i32::from(comma)
        },
    );
    let state = Rc::new(RefCell::new(Preview {
        bytes,
        decoded,
        encoding,
        coding: Coding::Auto,
        columns: vec![],
    }));
    let weak = w.as_weak();
    let preview = state.clone();
    w.on_refresh(move || {
        if let Some(w) = weak.upgrade() {
            preview.borrow_mut().refresh(&w)
        }
    });
    let weak = w.as_weak();
    let preview = state.clone();
    w.on_choose(move |index, kind| {
        let Some(&kind) = TYPES.get(kind as usize) else {
            return;
        };
        if !(0..16384).contains(&index) {
            return;
        }
        let mut preview = preview.borrow_mut();
        let index = index as usize;
        if index >= preview.columns.len() {
            preview.columns.resize(index + 1, ColumnType::General);
        }
        preview.columns[index] = kind;
        if let Some(w) = weak.upgrade() {
            preview.refresh(&w)
        }
    });
    w.invoke_refresh();
    state
}

pub(crate) fn prompt(bytes: Rc<Vec<u8>>, ar: bool, comma: bool) -> Result<Option<TextImport>> {
    let w = TextPreview::new().map_err(|_| JadawelError::UnsupportedFormat)?;
    w.set_ar(ar);
    let preview = bind(&w, bytes, comma);
    let answer = Rc::new(RefCell::new(None));
    let slot = answer.clone();
    let weak = w.as_weak();
    w.on_answer(move |accepted| {
        if let Some(w) = weak.upgrade() {
            if accepted && w.get_ready() {
                *slot.borrow_mut() = Some(options(&w, preview.borrow().columns.clone()));
            }
            let _ = w.hide();
        }
    });
    w.run().map_err(|_| JadawelError::UnsupportedFormat)?;
    let selection = answer.borrow_mut().take();
    tracing::debug!(accepted = selection.is_some(), "text import preview closed");
    Ok(selection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::{
        platform::{Key, WindowEvent},
        Model,
    };
    #[test]
    fn preview_changes_and_escape_cancels() {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions {
                mock_time: true,
                threading: false,
                renderer_name: Some("software".into()),
            },
        )))
        .unwrap();
        let w = TextPreview::new().unwrap();
        w.set_ar(true);
        let data = Rc::new(b"banner\n\xc7\xe1\xcd\xd3\xc7\xc8|00123|007".to_vec());
        let state = bind(&w, data, false);
        w.set_first_line(2);
        w.invoke_refresh();
        assert_eq!(w.get_separator(), 3);
        assert_eq!(w.get_cells().row_data(0).unwrap(), "الحساب");
        w.invoke_choose(1, 1);
        assert_eq!(w.get_cells().row_data(1).unwrap(), "00123");
        assert_eq!(state.borrow().columns[1], ColumnType::Text);
        w.set_separator(5);
        w.set_custom("::".into());
        w.invoke_refresh();
        assert!(!w.get_ready());
        w.set_custom("|".into());
        w.invoke_refresh();
        assert!(w.get_ready());
        let answer = Rc::new(std::cell::Cell::new(None));
        let slot = answer.clone();
        w.on_answer(move |accepted| slot.set(Some(accepted)));
        w.show().unwrap();
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        assert_eq!(answer.get(), Some(false));
        w.hide().unwrap();

        let editor = crate::JadawelEditor::new().unwrap();
        crate::bind_editor(&editor, jadawel_core::EditSession::new_blank(true), None).unwrap();
        editor.set_ui_rtl(true);
        editor.show().unwrap();
        editor.invoke_text_export("output.csv".into(), false);
        assert_eq!(editor.get_dialog(), "text-export");
        editor.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        assert!(editor.get_dialog().is_empty());
        editor.hide().unwrap();
    }
}
