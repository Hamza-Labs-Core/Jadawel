// SPDX-License-Identifier: MPL-2.0
//! Only successful edits from the allowlist enter the recording.
use super::*;
use jadawel_core::edit::automation::{Scalar, Script, SheetAction};

#[derive(Default)]
pub(super) struct Recorder {
    draft: Option<(String, Script)>,
}

fn bad() -> JadawelError {
    invalid("Sheet action unavailable")
}

fn description(script: &Script, ar: bool) -> String {
    let say = |en: &'static str, arabic: &'static str| if ar { arabic } else { en };
    let area =
        |[r, c, y, x]: [u32; 4]| format!("{}:{}", format_cell_ref(r, c), format_cell_ref(y, x));
    let mut lines = Vec::new();
    for action in script.actions() {
        let line = match action {
            SheetAction::Set { row, col, value } => {
                let shown = match value {
                    Scalar::Text(s) => format!("{s:?}"),
                    Scalar::Number(n) => n.to_string(),
                    Scalar::Bool(true) => say("True", "صحيح").into(),
                    Scalar::Bool(false) => say("False", "خطأ").into(),
                };
                format!(
                    "{} {} ← \u{2068}{shown}\u{2069}",
                    say("Set", "إدخال"),
                    format_cell_ref(*row, *col)
                )
            }
            SheetAction::Clear { area: a } => format!("{} {}", say("Clear", "مسح"), area(*a)),
            SheetAction::Format {
                area: a,
                bold,
                italic,
            } => {
                let mut changes = Vec::new();
                for (name, value) in [(say("Bold", "غامق"), bold), (say("Italic", "مائل"), italic)]
                {
                    if let Some(on) = value {
                        let state = if *on {
                            say("on", "تشغيل")
                        } else {
                            say("off", "إيقاف")
                        };
                        changes.push(format!("{name} {state}"));
                    }
                }
                format!("{} {}", area(*a), changes.join(" · "))
            }
            SheetAction::SortRows {
                first,
                last,
                key,
                descending,
            } => {
                let direction = if *descending {
                    say("Descending", "تنازلي")
                } else {
                    say("Ascending", "تصاعدي")
                };
                format!(
                    "{} {direction} {}:{}",
                    say("Sort entire rows by", "فرز الصفوف كاملة حسب"),
                    format_cell_ref(*first, *key),
                    format_cell_ref(*last, *key)
                )
            }
        };
        lines.push(format!("{}. {line}", lines.len() + 1));
    }
    lines.join("\n")
}

impl Editor {
    pub(super) fn record_action(&mut self, action: SheetAction, ar: bool) {
        let Some((name, script)) = &mut self.recorder.draft else {
            return;
        };
        if *name != self.session.workbook().sheets[self.sheet].name
            || script.record(action).is_err()
        {
            self.recorder.draft = None;
            self.notice = Some(
                if ar {
                    "أُلغي التسجيل لتغيّر الورقة أو تجاوز الحد."
                } else {
                    "Recording cancelled because the sheet changed or a limit was reached."
                }
                .into(),
            );
        }
    }

    pub(super) fn record_cell(&mut self, row: u32, col: u32, ar: bool) {
        if self.recorder.draft.is_none() {
            return;
        }
        let action = match self.current().get_cell(row, col) {
            Some(cell) if cell.formula.is_some() => return,
            Some(cell) if !cell.value.is_empty() => {
                let value = match &cell.value {
                    CellValue::Text(s) => Scalar::Text(s.to_string()),
                    CellValue::Number(n) => Scalar::Number(*n),
                    CellValue::Bool(b) => Scalar::Bool(*b),
                    _ => return,
                };
                SheetAction::Set { row, col, value }
            }
            _ => SheetAction::Clear {
                area: [row, col, row, col],
            },
        };
        self.record_action(action, ar);
    }

    fn script_command(&mut self, kind: &str, name: &str, ar: bool) -> Result<()> {
        let sheet = self.sheet;
        let before = self.place();
        let notice = match kind {
            "start" if self.recorder.draft.is_none() => {
                self.recorder.draft = Some((self.current().name.clone(), Script::default()));
                if ar {
                    "بدأ تسجيل القيم والمسح والخط الغامق والمائل وفرز الصفوف. استخدم «حفظ التسجيل» عند الانتهاء."
                } else {
                    "Recording values, clear, bold, italic and row sorts. Choose Save recording when finished."
                }
            }
            "cancel" => {
                self.recorder.draft = None;
                if ar {
                    "أُلغي التسجيل."
                } else {
                    "Recording cancelled."
                }
            }
            "save" => {
                let (source, script) = self.recorder.draft.as_ref().ok_or_else(bad)?;
                if source != &self.current().name {
                    return Err(bad());
                }
                self.session.save_script(sheet, name, script)?;
                self.recorder.draft = None;
                if ar {
                    "حُفظ التسجيل في الورقة."
                } else {
                    "Recording saved on this sheet."
                }
            }
            "run" if self.recorder.draft.is_none() => {
                let scripts = self.current().scripts()?;
                self.session
                    .replay_script(sheet, scripts.get(name).ok_or_else(bad)?)?;
                self.lay_out();
                if ar {
                    "نُفذت الإجراءات. يمكنك التراجع عنها بخطوة واحدة."
                } else {
                    "Actions applied. Undo reverses the whole recording."
                }
            }
            _ => return Err(bad()),
        };
        self.remember_place(before);
        self.notice = Some(notice.into());
        Ok(())
    }
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let model = editor.clone();
    win.on_script_list(move |draft, ar| {
        let e = model.borrow();
        if draft {
            return e
                .recorder
                .draft
                .as_ref()
                .map(|(_, script)| description(script, ar))
                .unwrap_or_default()
                .into();
        }
        let scripts = e.current().scripts().unwrap_or_default();
        if scripts.is_empty() {
            return if ar {
                "لا توجد تسجيلات في هذه الورقة."
            } else {
                "No recordings on this sheet."
            }
            .into();
        }
        scripts
            .iter()
            .map(|(name, script)| format!("\u{2068}{name}\u{2069}\n{}", description(script, ar)))
            .collect::<Vec<_>>()
            .join("\n\n")
            .into()
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_sheet_script(move |kind, name| {
        let Some(w) = weak.upgrade().filter(can_change) else { return false; };
        if w.get_read_only() { return false; }
        let mut e=model.borrow_mut();
        let ar=w.get_ui_rtl();
        let result=e.commit_here(&w).and_then(|()| e.script_command(kind.as_str(),name.trim(),ar));
        if result.is_err() {
            let message=if ar {
                "تعذر تنفيذ الأمر. تحقق من اسم التسجيل والورقة والحدود. احفظ التسجيل الحالي أو ألغِه قبل التشغيل."
            } else {
                "Check the recording name, sheet and limits. Save or cancel an active recording before replay."
            };
            e.told=Some(message.into());
        }
        e.finish(&w,result)
    });
}
