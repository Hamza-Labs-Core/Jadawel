// SPDX-License-Identifier: MPL-2.0
//! Built-in workbooks. Formula function names stay in Excel's invariant syntax.
use crate::{model::Color, EditSession, Result, StylePatch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    Budget,
    Invoice,
    Project,
    Expenses,
    Inventory,
}

impl Template {
    pub const ALL: [Self; 5] = [
        Self::Budget,
        Self::Invoice,
        Self::Project,
        Self::Expenses,
        Self::Inventory,
    ];

    pub fn title(self, arabic: bool) -> &'static str {
        (match self {
            Self::Budget => ["Monthly Budget", "الميزانية الشهرية"],
            Self::Invoice => ["Invoice", "فاتورة"],
            Self::Project => ["Project Tracker", "متابعة المشروع"],
            Self::Expenses => ["Expense Report", "تقرير المصروفات"],
            Self::Inventory => ["Inventory", "المخزون"],
        })[usize::from(arabic)]
    }

    /// Create a document without a source path or any setup operations in its history.
    pub fn start(self, arabic: bool) -> Result<EditSession> {
        let lang = usize::from(arabic);
        let mut book = EditSession::new_blank(arabic);
        let title = self.title(arabic);
        book.rename_sheet(0, title)?;
        book.set_cell_input(0, 0, 0, title)?;
        let (headings, examples, amounts, totals): (_, _, &[u32], &[u32]) = match self {
            Self::Budget => (
                [
                    ["Category", "Planned", "Actual", "Remaining"],
                    ["الفئة", "المخطط", "الفعلي", "المتبقي"],
                ],
                [
                    ["Housing", "Food", "Transport"],
                    ["السكن", "الطعام", "النقل"],
                ],
                &[1, 2, 3],
                &[1, 2, 3],
            ),
            Self::Invoice => (
                [
                    ["Item", "Quantity", "Unit price", "Amount"],
                    ["الصنف", "الكمية", "سعر الوحدة", "المبلغ"],
                ],
                [
                    ["Consultation", "Design", "Delivery"],
                    ["استشارة", "تصميم", "توصيل"],
                ],
                &[2, 3],
                &[3],
            ),
            Self::Project => (
                [
                    ["Task", "Hours planned", "Hours logged", "Hours left"],
                    [
                        "المهمة",
                        "الساعات المخططة",
                        "الساعات المسجلة",
                        "الساعات المتبقية",
                    ],
                ],
                [
                    ["Planning", "Development", "Review"],
                    ["التخطيط", "التنفيذ", "المراجعة"],
                ],
                &[],
                &[1, 2, 3],
            ),
            Self::Expenses => (
                [
                    ["Expense", "Paid", "Reimbursed", "Due"],
                    ["المصروف", "المدفوع", "المسترد", "المستحق"],
                ],
                [
                    ["Travel", "Meals", "Supplies"],
                    ["السفر", "الوجبات", "اللوازم"],
                ],
                &[1, 2, 3],
                &[1, 2, 3],
            ),
            Self::Inventory => (
                [
                    ["Product", "On hand", "Unit cost", "Stock value"],
                    ["المنتج", "المتوفر", "تكلفة الوحدة", "قيمة المخزون"],
                ],
                [["Paper", "Pens", "Folders"], ["ورق", "أقلام", "ملفات"]],
                &[2, 3],
                &[1, 3],
            ),
        };
        for (col, heading) in headings[lang].iter().enumerate() {
            book.set_col_width(0, col as u32, if col == 0 { 220. } else { 156. })?;
            book.set_cell_input(0, 2, col as u32, heading)?;
        }
        for (i, name) in examples[lang].iter().enumerate() {
            book.set_cell_input(0, 3 + i as u32, 0, name)?;
        }
        let multiply = matches!(self, Self::Inventory | Self::Invoice);
        for line in 4..=15 {
            let op = if multiply { "*" } else { "-" };
            book.set_cell_input(0, line - 1, 3, &format!("=B{line}{op}C{line}"))?;
            if self == Self::Project {
                let (done, active) = [("Complete", "In progress"), ("مكتملة", "قيد التنفيذ")][lang];
                let state = format!(r#"=IF(B{line}="","",IF(D{line}<=0,"{done}","{active}"))"#);
                book.set_cell_input(0, line - 1, 4, &state)?;
            }
        }
        let last = if self == Self::Project {
            book.set_col_width(0, 4, 156.)?;
            book.set_cell_input(0, 2, 4, ["Status", "الحالة"][lang])?;
            4
        } else {
            3
        };
        book.set_cell_input(0, 15, 0, ["Total", "الإجمالي"][lang])?;
        for &col in totals {
            let letter = ["A", "B", "C", "D"][col as usize];
            book.set_cell_input(0, 15, col, &format!("=SUM({letter}4:{letter}15)"))?;
        }
        let money = [r##""$"#,##0.00"##, r##"[$-2000401]#,##0.00" ر.س""##][lang];
        for col in 1..=3 {
            let code = if amounts.contains(&col) {
                money
            } else if multiply && col == 1 {
                ["#,##0", "[$-2000401]#,##0"][lang]
            } else {
                ["#,##0.00", "[$-2000401]#,##0.00"][lang]
            };
            book.set_range_style(
                0,
                3,
                col,
                15,
                col,
                &StylePatch {
                    num_fmt_code: Some(Some(code.into())),
                    ..Default::default()
                },
            )?;
        }
        for (line, background) in [
            (0, Color::rgb(23, 56, 84)),
            (2, Color::rgb(22, 89, 94)),
            (15, Color::rgb(23, 56, 84)),
        ] {
            book.set_range_style(
                0,
                line,
                0,
                line,
                last,
                &StylePatch {
                    bold: Some(true),
                    text_color: Some(Some(Color::rgb(255, 255, 255))),
                    fill_color: Some(Some(background)),
                    font_size_pt: Some(if line == 0 { 15. } else { 11. }),
                    ..Default::default()
                },
            )?;
            book.set_row_height(0, line, 32.)?;
        }
        Ok(EditSession::from_workbook(book.workbook().clone()))
    }
}
