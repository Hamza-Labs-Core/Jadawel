// SPDX-License-Identifier: MPL-2.0
//! A formula that is not finished is not stored. The cell stays open and says what is missing.
use super::*;
use jadawel_core::formula::{missing, Missing};

const TEXT_QUOTE: &str = "The formula needs a \" at the end of the text.";
const SHEET_QUOTE: &str = "The formula needs a ' at the end of the name of the sheet.";
const CLOSING: &str = "The formula needs a ) at the end.";
const OPENING: &str = "The formula has a ) without a (.";
const SQUARE: &str = "The formula needs a ] at the end.";
const BRACE: &str = "The formula needs a } at the end.";
const CELL: &str = "The formula needs a cell after the name of the sheet, such as B2.";
const VALUE: &str = "The formula needs a cell or a number here.";

fn message(missing: Missing) -> &'static str {
    match missing {
        Missing::TextQuote => TEXT_QUOTE,
        Missing::SheetQuote => SHEET_QUOTE,
        Missing::Closing(_) => CLOSING,
        Missing::Opening => OPENING,
        Missing::SquareBracket => SQUARE,
        Missing::Brace => BRACE,
        Missing::Cell => CELL,
        Missing::Value => VALUE,
    }
}

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        TEXT_QUOTE => "تنقص الصيغة علامة \" في آخر النص.",
        SHEET_QUOTE => "تنقص الصيغة علامة ' في آخر اسم الورقة.",
        CLOSING => "ينقص الصيغة قوس إغلاق في آخرها.",
        OPENING => "في الصيغة قوس إغلاق بلا قوس فتح.",
        SQUARE => "ينقص الصيغة قوس ‎]‎ في آخرها.",
        BRACE => "ينقص الصيغة قوس ‎}‎ في آخرها.",
        CELL => "تنقص الصيغة خلية بعد اسم الورقة، مثل B2.",
        VALUE => "تنقص الصيغة هنا خلية أو رقم.",
        _ => return None,
    })
}

impl Editor {
    /// Only formula cells can start a sheet visit. The format on the visited sheet
    /// belongs to the reference, so it cannot make the draft literal.
    pub(super) fn treats_equals_as_text(&self) -> bool {
        if self.home.is_some() {
            return false;
        }
        let (row, col) = self.active();
        let cell = self.current().get_cell(row, col);
        // There a formula is a text, unless the cell has one already.
        let is_text = self.format_code() == "@" && cell.is_none_or(|cell| cell.formula.is_none());
        // The name of a column is a text, too.
        let table = self.current().table_at(row, col);
        is_text || table.is_some_and(|table| table.is_header_row(row))
    }

    /// Close the brackets that are missing at the end, and refuse what needs more than that.
    pub(super) fn finish_formula(&self, w: &Window) -> Result<()> {
        let draft = w.get_draft();
        let Some((what, at)) = missing(&draft).filter(|_| !self.treats_equals_as_text()) else {
            return Ok(());
        };
        if let Missing::Closing(count) = what {
            w.set_draft(format!("{}{}", &draft[..at], ")".repeat(count)).into());
            return Ok(());
        }
        w.invoke_show_caret(at as i32);
        Err(invalid(message(what)))
    }
}
