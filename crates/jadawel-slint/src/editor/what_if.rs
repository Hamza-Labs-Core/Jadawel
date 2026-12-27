// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::WhatIf;
use jadawel_core::edit::{Forecast, GoalSolution};
use jadawel_core::model::{parse_cell_ref, parse_range_ref};
use jadawel_core::what_if::{Address, Scenario};

fn digits(text: &str) -> String {
    text.trim()
        .chars()
        .map(|ch| match ch {
            '٠'..='٩' => char::from(b'0' + (ch as u32 - '٠' as u32) as u8),
            '۰'..='۹' => char::from(b'0' + (ch as u32 - '۰' as u32) as u8),
            '٫' => '.',
            '−' => '-',
            _ => ch,
        })
        .collect()
}

fn bad() -> JadawelError {
    invalid("Check the what-if inputs.")
}
fn number(text: &str) -> Result<f64> {
    digits(text)
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(bad)
}
fn cell(text: &str) -> Result<Address> {
    parse_cell_ref(&digits(text)).ok_or_else(bad)
}
fn optional(text: &str) -> Result<Option<Address>> {
    (!text.trim().is_empty()).then(|| cell(text)).transpose()
}
fn address((r, c): Address) -> String {
    format_cell_ref(r, c)
}

fn load_scenario(form: &WhatIf, e: &Editor, choice: Option<usize>) {
    let scenarios = &e.current().scenarios;
    form.set_count(scenarios.len() as i32);
    if let Some((i, s)) = choice.and_then(|i| scenarios.get(i).map(|s| (i, s))) {
        form.set_selected(i as i32);
        form.set_scenario_name(s.name.as_str().into());
        form.set_comment(s.comment.as_str().into());
        form.set_inputs(
            s.inputs
                .iter()
                .map(|(at, value)| format!("{}={value}", address(*at)))
                .collect::<Vec<_>>()
                .join("; ")
                .into(),
        );
    } else {
        form.set_selected(-1);
        form.set_scenario_name("".into());
        form.set_comment("".into());
        form.set_inputs(address(e.active()).into());
    }
}

fn prepare(form: &WhatIf, e: &Editor, kind: &str) {
    form.set_status("".into());
    form.set_solved(false);
    let (r, c, bottom, right) = e.selected_cells();
    let range = |left, end| {
        format!(
            "{}:{}",
            format_cell_ref(r, left),
            format_cell_ref(bottom, end)
        )
    };
    match kind {
        "goal-seek" => {
            form.set_set_cell(address(e.active()).into());
            form.set_changing("".into());
            form.set_target("".into());
        }
        "data-table" => {
            form.set_selection(range(c, right).into());
            form.set_row_input("".into());
            form.set_column_input("".into());
        }
        "forecast" => {
            form.set_timeline(range(c, c).into());
            form.set_values(range(right, right).into());
            let value = |y| e.current().get_cell(y, c)?.value.as_f64();
            let next = value(bottom)
                .zip(value(r))
                .filter(|_| bottom > r)
                .map(|(last, first)| last + (last - first) / f64::from(bottom - r));
            form.set_until(next.map(|v| v.to_string()).unwrap_or_default().into());
            form.set_confidence("95".into());
            form.set_season("1".into());
        }
        _ => {
            form.set_results("".into());
            load_scenario(form, e, Some(0));
        }
    }
}

fn scenario(form: &WhatIf, sheet: &Sheet) -> Result<Scenario> {
    let inputs = form
        .get_inputs()
        .split([';', '؛'])
        .map(|item| {
            let (at, value) = if let Some((key, val)) = item.split_once('=') {
                (
                    cell(key)?,
                    number(val).map_or_else(|_| val.to_owned(), |v| v.to_string()),
                )
            } else {
                let key = cell(item)?;
                let value = sheet
                    .cells
                    .get(&key)
                    .map(|c| match &c.value {
                        CellValue::Number(n) => n.to_string(),
                        v => v.to_plain_string(),
                    })
                    .unwrap_or_default();
                (key, value)
            };
            Ok((at, value))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Scenario {
        name: form.get_scenario_name().trim().to_owned(),
        comment: form.get_comment().to_string(),
        inputs,
    })
}

fn run(
    w: &Window,
    e: &mut Editor,
    command: &str,
    preview: &mut Option<GoalSolution>,
) -> Result<bool> {
    let form = w.global::<WhatIf>();
    let rtl = w.get_ui_rtl();
    let sheet = e.sheet;
    let selected = usize::try_from(form.get_selected()).ok();
    let count = e.current().scenarios.len();
    form.set_status("".into());
    match command {
        "reset" => {
            *preview = None;
            form.set_solved(false);
            return Ok(false);
        }
        "seek" => {
            *preview = e.session.goal_seek(
                sheet,
                cell(&form.get_set_cell())?,
                number(&form.get_target())?,
                cell(&form.get_changing())?,
            )?;
            form.set_solved(preview.is_some());
            let status = match preview {
                Some(p) if rtl => format!(
                    "القيمة المقترحة {}، والنتيجة {} بعد {} محاولة. اختر تطبيق أو إلغاء.",
                    p.input, p.result, p.iterations
                ),
                Some(p) => format!(
                    "Input {} gives {} after {} trials. Apply or cancel.",
                    p.input, p.result, p.iterations
                ),
                None if rtl => {
                    "لم يتقارب البحث إلى حل. جرّب قيمة ابتدائية أو هدفًا آخر. لم تتغير الخلايا.".into()
                }
                None => {
                    "No solution converged. Try another starting value or target. No cells changed."
                        .into()
                }
            };
            form.set_status(status.into());
            return Ok(false);
        }
        "accept" => e.session.accept_goal(preview.take().ok_or_else(bad)?)?,
        "table" => e.session.create_data_table(
            sheet,
            parse_range_ref(&digits(&form.get_selection())).ok_or_else(bad)?,
            optional(&form.get_row_input())?,
            optional(&form.get_column_input())?,
        )?,
        "forecast" => {
            let end = digits(&form.get_until());
            let season = digits(&form.get_season());
            let spec = Forecast {
                timeline: parse_range_ref(&digits(&form.get_timeline())).ok_or_else(bad)?,
                values: parse_range_ref(&digits(&form.get_values())).ok_or_else(bad)?,
                end: number(&end).or_else(|_| {
                    jadawel_core::hijri::parse_iso_datetime_to_serial(
                        &end,
                        e.session.workbook().date_1904,
                    )
                    .ok_or_else(bad)
                })?,
                confidence: number(form.get_confidence().trim_end_matches(['%', '٪']))? / 100.,
                seasonality: if season.eq_ignore_ascii_case("linear") || season == "خطي" {
                    None
                } else {
                    Some(season.parse().map_err(|_| bad())?)
                },
            };
            let dest = e.session.forecast_sheet(sheet, spec, rtl)?;
            e.open_sheet(dest);
        }
        "previous" | "next" | "new" => {
            let choice = match command {
                "previous" if count > 0 => Some((selected.unwrap_or(0) + count - 1) % count),
                "next" if count > 0 => Some(selected.map_or(0, |i| (i + 1) % count)),
                _ => None,
            };
            load_scenario(&form, e, choice);
            return Ok(false);
        }
        "save" | "delete" => {
            let which = if command == "delete" {
                let i = selected.ok_or_else(bad)?;
                e.session.delete_scenario(sheet, i)?;
                i.min(count.saturating_sub(2))
            } else {
                let s = scenario(&form, e.current())?;
                e.session.save_scenario(sheet, selected, s)?;
                selected.unwrap_or(count)
            };
            load_scenario(&form, e, Some(which));
            form.set_status(
                match (command, rtl) {
                    ("delete", true) => "حُذف السيناريو.",
                    ("delete", false) => "Scenario deleted.",
                    (_, true) => "حُفظ السيناريو. اختر إظهار لتطبيق قيمه.",
                    (_, false) => "Scenario saved. Choose Show to apply its values.",
                }
                .into(),
            );
            e.finish(w, Ok(()));
            return Ok(false);
        }
        "show" => e.session.apply_scenario(sheet, selected.ok_or_else(bad)?)?,
        "summary" => {
            let results = form
                .get_results()
                .split([',', '،', ';', '؛', ' '])
                .filter(|s| !s.is_empty())
                .map(cell)
                .collect::<Result<Vec<_>>>()?;
            let dest = e.session.scenario_summary(sheet, &results, rtl)?;
            e.open_sheet(dest);
        }
        _ => return Err(bad()),
    }
    Ok(e.finish(w, Ok(())))
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<WhatIf>();
    let model = editor.clone();
    let weak = win.as_weak();
    form.on_prepare(move |kind| {
        if let Some(w) = weak.upgrade() {
            prepare(&w.global::<WhatIf>(), &model.borrow(), kind.as_str());
        }
    });
    let model = editor.clone();
    let weak = win.as_weak();
    let preview = RefCell::new(None);
    form.on_run(move |command| {
        let Some(w) = weak
            .upgrade()
            .filter(can_change)
            .filter(|w| !w.get_read_only())
        else {
            return false;
        };
        match run(
            &w,
            &mut model.borrow_mut(),
            command.as_str(),
            &mut preview.borrow_mut(),
        ) {
            Ok(close) => close,
            Err(_) => {
                let form = w.global::<WhatIf>();
                form.set_solved(false);
                form.set_status(message(&w.get_dialog(), w.get_ui_rtl()).into());
                false
            }
        }
    });
}

fn message(dialog: &str, rtl: bool) -> &'static str {
    match (dialog, rtl) {
        ("goal-seek", false) => "Use a formula cell, a numeric target and an editable numeric input.",
        ("goal-seek", true) => "اختر خلية صيغة وهدفًا رقميًا وخلية رقمية قابلة للتحرير.",
        ("data-table", false) => "Check the formula headers, empty results and distinct inputs outside the range. Limit 4,096 results.",
        ("data-table", true) => "تحقق من صيغ العناوين وفراغ النتائج واختلاف خلايا الإدخال خارج النطاق. الحد ٤٠٩٦ نتيجة.",
        ("forecast", false) => "Use matching numeric ranges, at least three evenly spaced points, a later end and confidence between 0 and 100.",
        ("forecast", true) => "استخدم نطاقين رقميين متساويين وثلاث نقاط زمنية منتظمة على الأقل ونهاية لاحقة وثقة بين ٠ و١٠٠.",
        (_, false) => "Check the unique name, up to 32 editable inputs, result addresses and sheet protection.",
        (_, true) => "تحقق من اسم فريد وما لا يزيد عن ٣٢ خلية إدخال قابلة للتعديل ومراجع النتائج وحماية الورقة.",
    }
}
