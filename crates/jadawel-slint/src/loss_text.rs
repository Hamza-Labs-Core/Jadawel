// SPDX-License-Identifier: MPL-2.0
//! What saving leaves out, in words.
use jadawel_core::losses::{losses_on_save_as, sheets_macros_may_miss, Loss, LossKind};
use jadawel_core::{ExcelKind, Workbook};

/// Content that an OpenDocument spreadsheet writer (ODS/OTS/FODS) cannot reproduce. What it
/// keeps is not mentioned, so that people still read the message.
pub(crate) fn for_odf(book: &Workbook, missing: &[LossKind], label: &str, arabic: bool) -> String {
    let gaps = jadawel_core::losses::ods_gaps(book);
    let lines = [
        (
            gaps.formats,
            "Some cell formatting, such as underlines, rotated text and special number formats",
            "بعض تنسيقات الخلايا، مثل التسطير وتدوير النص وتنسيقات الأرقام الخاصة",
        ),
        (
            gaps.hidden_sheets,
            "Hidden sheets become visible",
            "تصبح الأوراق المخفية ظاهرة",
        ),
        (
            gaps.layout,
            "Some settings of whole rows and columns",
            "بعض إعدادات الصفوف والأعمدة الكاملة",
        ),
        (
            gaps.charts,
            "Charts and pictures in cells",
            "المخططات والصور داخل الخلايا",
        ),
        (gaps.tables, "Tables and filters", "الجداول وعوامل التصفية"),
        (
            gaps.protection,
            "The password of sheet protection",
            "كلمة مرور حماية الأوراق",
        ),
        (
            gaps.formulas,
            "Excel-only functions and array formulas may give different results",
            "قد تختلف نتائج دوال Excel الخاصة وصيغ الصفائف",
        ),
        (
            gaps.filled_cells,
            "Formulas that fill several cells: in other programs only the first cell keeps the \
             formula, and the others become fixed values. Here too, results in more than 250,000 \
             cells or in a very large file can become fixed values",
            "الصيغ التي تملأ عدة خلايا: في البرامج الأخرى تبقى الصيغة في الخلية الأولى فقط، وتصبح بقية الخلايا قيمًا ثابتة. وهنا أيضًا قد تصبح النتائج قيمًا ثابتة إذا ملأت أكثر من 250,000 خلية أو كان الملف كبيرًا جدًا",
        ),
        (
            gaps.covered_cells,
            "Hidden values or formulas inside merged cells",
            "القيم أو الصيغ المخفية داخل الخلايا المدمجة",
        ),
        (
            gaps.page_setup,
            "Page setup, print areas and repeating print titles",
            "إعداد الصفحة ونطاقات الطباعة وعناوين الطباعة المتكررة",
        ),
    ];
    let lines = lines.into_iter().filter(|(lost, ..)| *lost);
    let mut items: Vec<_> = lines
        .map(|(_, en, ar)| if arabic { ar } else { en })
        .collect();
    let mut features = jadawel_core::losses::ods_omissions(book);
    if !book.external_references.is_empty() {
        features.push(LossKind::ExternalLinks);
    }
    features.extend_from_slice(missing);
    features.sort_unstable();
    features.dedup();
    items.extend(names(&features, arabic));
    if items.is_empty() {
        return String::new();
    }
    let title = if arabic {
        format!("قد تفقد ما يلي عند الحفظ بصيغة \u{2066}{label}\u{2069}")
    } else {
        format!("Saving as {label} may lose the following")
    };
    format!("{title}\n• {}", items.join("\n• "))
}

fn has_unpreserved_flat_style(book: &Workbook, style_id: usize, preserve_halign: bool) -> bool {
    if style_id == 0 {
        return false;
    }
    let Some(style) = book.styles.get(style_id) else {
        return false;
    };
    let mut normalized = style.clone();
    if preserve_halign {
        normalized.alignment.horizontal = jadawel_core::model::HorizontalAlign::General;
    }
    normalized != jadawel_core::model::CellStyle::default()
}

/// Content that a flat single-sheet text/table format (CSV/TSV/Markdown) cannot reproduce.
pub(crate) fn for_flat_text(
    book: &Workbook,
    missing: &[LossKind],
    label: &str,
    arabic: bool,
) -> String {
    let mut items = Vec::new();
    let mut add = |en: &'static str, ar: &'static str| items.push(if arabic { ar } else { en });
    let preserve_halign = label.eq_ignore_ascii_case("MD");
    if book.sheets.len() > 1 {
        add("Only the active sheet is saved", "تُحفظ الورقة النشطة فقط");
    }
    if book
        .sheets
        .iter()
        .any(|s| s.cells.busy().any(|(_, c)| c.formula.is_some()))
    {
        add("Formulas are saved as their values", "تُحفظ الصيغ كقيم فقط");
    }
    if book.sheets.iter().any(|s| {
        !s.columns.is_empty()
            || !s.rows.is_empty()
            || !s.merged_cells.is_empty()
            || !s.hidden_row_ranges.is_empty()
            || !s.comments.is_empty()
            || s.cells.scan().any(|(_, c)| {
                has_unpreserved_flat_style(book, c.style_id, preserve_halign)
                    || matches!(c.value, jadawel_core::model::CellValue::RichText(_))
                    || c.hyperlink.is_some()
            })
    }) {
        add(
            "Cell formatting, merged cells, comments, links and layout",
            "تنسيق الخلايا ودمجها والتعليقات والروابط والتخطيط",
        );
    }
    if book.sheets.iter().any(|s| {
        !s.charts.is_empty()
            || !s.images.is_empty()
            || s.cells.busy().any(|(_, c)| c.picture.is_some())
    }) {
        add("Charts and pictures", "المخططات والصور");
    }
    if !book.defined_names.is_empty()
        || !book.external_references.is_empty()
        || book
            .sheets
            .iter()
            .any(|s| !s.tables.is_empty() || s.auto_filter.is_some() || s.protected)
    {
        add(
            "Names, tables, filters, protection and external references",
            "الأسماء والجداول وعوامل التصفية والحماية والمراجع الخارجية",
        );
    }
    let mut features = jadawel_core::losses::ods_omissions(book);
    features.extend_from_slice(missing);
    features.sort_unstable();
    features.dedup();
    items.extend(names(&features, arabic));
    if items.is_empty() {
        return String::new();
    }
    let title = if arabic {
        format!("قد تفقد ما يلي عند الحفظ بصيغة \u{2066}{label}\u{2069}")
    } else {
        format!("Saving as {label} may lose the following")
    };
    format!("{title}\n• {}", items.join("\n• "))
}

/// Sheets named one by one. The others are counted.
const NAMED_SHEETS: usize = 3;

/// The message above a file name. Empty if nothing is lost. `missing` is what restored work
/// has lost already.
pub(crate) fn for_copy(
    book: &Workbook,
    kind: ExcelKind,
    missing: &[LossKind],
    arabic: bool,
) -> String {
    let list = list(book, kind, missing, arabic);
    let macros = macros(book, kind, arabic);
    if list.is_empty() {
        return macros;
    }
    let name = kind.extension().to_uppercase();
    let head = if arabic {
        format!(
            "لا يستطيع جداول حفظ كل ما في هذا المصنف. لن يحتوي ملف \u{2066}{name}\u{2069} الجديد على:"
        )
    } else {
        format!(
            "Jadawel cannot save everything in this workbook. The new {name} file will not have:"
        )
    };
    let gap = if macros.is_empty() { "" } else { "\n" };
    format!("{head}\n{list}{gap}{macros}")
}

/// The question before the open file is replaced.
pub(crate) fn for_replacing(
    book: &Workbook,
    kind: ExcelKind,
    missing: &[LossKind],
    arabic: bool,
) -> String {
    let list = list(book, kind, missing, arabic);
    let macros = macros(book, kind, arabic);
    if list.is_empty() {
        return macros;
    }
    let gap = if macros.is_empty() { "" } else { "\n" };
    let list = crate::save_text::replacing(&list, arabic);
    format!("{list}{gap}{macros}")
}

/// A line about macros that stay, but may not work any more.
fn macros(book: &Workbook, kind: ExcelKind, arabic: bool) -> String {
    let missing = sheets_macros_may_miss(book, kind);
    if missing.is_empty() {
        return String::new();
    }
    let names: Vec<_> = missing.iter().map(String::as_str).collect();
    let names = sheet_names(&names, arabic);
    if arabic {
        format!(
            "تبقى وحدات الماكرو، لكنها قد لا تعمل إذا كانت تستخدم أوراقًا غيّرت اسمها أو حذفتها: {names}"
        )
    } else {
        format!(
            "The macros stay, but may not work if they use sheets that you renamed or deleted: {names}"
        )
    }
}

/// What a copy of a sheet does not have. Nothing if it has everything.
pub(crate) fn for_sheet_copy(missing: &[LossKind], arabic: bool) -> Option<String> {
    if missing.is_empty() {
        return None;
    }
    let names = names(missing, arabic).join(" · ");
    Some(match arabic {
        true => format!("ليس في النسخة كل ما في الورقة. ينقصها: {names}"),
        false => format!("The copy does not have everything. Missing: {names}"),
    })
}

/// What a copy of unsaved work does not have. Nothing if it has everything.
pub(crate) fn for_recovered(missing: &[LossKind], arabic: bool) -> Option<String> {
    let names = names(missing, arabic).join(" · ");
    (!names.is_empty()).then(|| match arabic {
        true => format!("ليس في النسخة كل ما في المصنف. ينقصها: {names}"),
        false => format!("The copy does not have everything. Missing: {names}"),
    })
}

/// A line for each of these kinds of content.
pub(crate) fn kinds(missing: &[LossKind], arabic: bool) -> String {
    let lines = names(missing, arabic).into_iter();
    let lines: Vec<_> = lines.map(|name| format!("• {name}")).collect();
    lines.join("\n")
}

fn names(kinds: &[LossKind], arabic: bool) -> Vec<&'static str> {
    let names = kinds.iter().map(|&kind| name(kind));
    names.map(|(en, ar)| if arabic { ar } else { en }).collect()
}

/// A line for each kind of content that saving leaves out, with its sheets, and for what is
/// `missing` already. A kind that is in both is named once, without
/// sheets: nobody knows which ones had it.
fn list(book: &Workbook, kind: ExcelKind, missing: &[LossKind], arabic: bool) -> String {
    let losses = losses_on_save_as(book, kind);
    let losses = losses.iter().filter(|loss| !missing.contains(&loss.kind));
    let mut lines: Vec<_> = losses.map(|loss| line(loss, book, arabic)).collect();
    if !missing.is_empty() {
        lines.push(kinds(missing, arabic));
    }
    lines.join("\n")
}

fn line(loss: &Loss, book: &Workbook, arabic: bool) -> String {
    let (en, ar) = name(loss.kind);
    let kind = if arabic { ar } else { en };
    if loss.sheets.is_empty() {
        return format!("• {kind}");
    }
    let count = loss.sheets.len();
    let sheets = if count == book.sheets.len() && count > NAMED_SHEETS {
        if arabic {
            "كل الأوراق"
        } else {
            "all sheets"
        }
        .to_owned()
    } else {
        let names = loss.sheets.iter().map(|&index| &*book.sheets[index].name);
        sheet_names(&names.collect::<Vec<_>>(), arabic)
    };
    format!("• {kind}: {sheets}")
}

/// The first few names, and how many more there are.
fn sheet_names(names: &[&str], arabic: bool) -> String {
    let count = names.len();
    // One more is as short as saying so.
    let named = if count == NAMED_SHEETS + 1 {
        count
    } else {
        count.min(NAMED_SHEETS)
    };
    let list: Vec<_> = names[..named].iter().map(|name| sheet_name(name)).collect();
    let mut text = list.join(if arabic { "، " } else { ", " });
    if count > named {
        text.push_str(&more_sheets(count - named, arabic));
    }
    text
}

/// A name from the file, which must not change the order or the lines of the message.
fn sheet_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(31)
        .collect();
    format!("\u{2068}{clean}\u{2069}")
}

fn more_sheets(count: usize, arabic: bool) -> String {
    if !arabic {
        let s = if count == 1 { "" } else { "s" };
        return format!(" and {count} more sheet{s}");
    }
    // Arabic counts one and two without a number, then changes the noun.
    match (count, count % 100) {
        (1, _) => " وورقة أخرى".into(),
        (2, _) => " وورقتين أخريين".into(),
        (_, 3..=10) => format!(" و{count} أوراق أخرى"),
        _ => format!(" و{count} ورقة أخرى"),
    }
}

fn name(kind: LossKind) -> (&'static str, &'static str) {
    use LossKind::*;
    match kind {
        Macros => ("Macros", "وحدات الماكرو"),
        Signature => (
            "The digital signature, which is valid only for the original file",
            "التوقيع الرقمي، لأنه لا يصح إلا للملف الأصلي",
        ),
        Comments => ("Notes and comments", "الملاحظات والتعليقات"),
        ConditionalFormatting => (
            "Colors and icons by rule (conditional formatting)",
            "الألوان والأيقونات حسب القواعد (التنسيق الشرطي)",
        ),
        DataValidation => (
            "Drop-down lists and typing rules (data validation)",
            "القوائم المنسدلة وقواعد الإدخال (التحقق من البيانات)",
        ),
        Links => ("Links in cells", "الروابط في الخلايا"),
        PivotTables => (
            "Pivot tables (their numbers stay)",
            "الجداول المحورية (تبقى أرقامها)",
        ),
        Slicers => ("Slicers and timelines", "مقسّمات العرض والمخططات الزمنية"),
        Sparklines => (
            "Small charts in cells (sparklines)",
            "المخططات الصغيرة داخل الخلايا (خطوط المؤشر)",
        ),
        Controls => (
            "Buttons and other form controls",
            "الأزرار وعناصر النماذج الأخرى",
        ),
        EmbeddedObjects => (
            "Files and objects from other programs",
            "ملفات وكائنات من برامج أخرى",
        ),
        Drawings => (
            "Pictures, charts or shapes that cannot be kept",
            "صور أو مخططات أو أشكال لا يمكن الاحتفاظ بها",
        ),
        ExternalLinks => ("Links to other workbooks", "الارتباطات بمصنفات أخرى"),
        DataConnections => ("Data connections and queries", "اتصالات البيانات والاستعلامات"),
        WhatIfTables => (
            "What-if data tables (their numbers stay)",
            "جداول بيانات تحليل الاحتمالات (تبقى أرقامها)",
        ),
        SpilledFormulas => (
            "Formulas that fill neighboring cells by themselves",
            "الصيغ التي تملأ الخلايا المجاورة تلقائيًا",
        ),
        RichValues => (
            "Pictures inside cells and linked data types",
            "الصور داخل الخلايا وأنواع البيانات المرتبطة",
        ),
        Scenarios => ("Scenarios", "السيناريوهات"),
        Consolidation => (
            "Settings for combining data",
            "إعدادات دمج البيانات من عدة نطاقات",
        ),
        OtherSheets => (
            "Chart sheets and other special sheets",
            "أوراق المخططات والأوراق الخاصة الأخرى",
        ),
        PrinterSettings => ("Settings of one printer", "الإعدادات الخاصة بطابعة معينة"),
        HeaderPictures => (
            "Pictures in headers and footers",
            "الصور في رؤوس الصفحات وتذييلاتها",
        ),
        Background => ("Background pictures", "صور الخلفية"),
        CellProtection => (
            "Which cells are unlocked and which formulas are hidden",
            "تحديد الخلايا غير المقفلة والصيغ المخفية",
        ),
        ProtectedRanges => (
            "Ranges that some people may edit",
            "النطاقات المسموح لبعض الأشخاص بتعديلها",
        ),
        SheetPassword => ("The password of sheet protection", "كلمة مرور حماية الأوراق"),
        WorkbookProtection => ("Protection of the workbook", "حماية المصنف"),
        Groups => ("Groups of rows and columns", "مجموعات الصفوف والأعمدة"),
        TabColours => ("Colors of sheet tabs", "ألوان ألسنة الأوراق"),
        View => (
            "Zoom, split windows and other view settings",
            "التكبير وتقسيم النافذة وإعدادات العرض الأخرى",
        ),
        CustomViews => ("Custom views", "طرق العرض المخصصة"),
        RowsColumns => (
            "Some default sizes of rows and columns",
            "بعض المقاسات الافتراضية للصفوف والأعمدة",
        ),
        Theme => (
            "The workbook theme (colors stay as they look now)",
            "نسق المصنف (تبقى الألوان كما تظهر الآن)",
        ),
        NamedStyles => ("Named styles", "الأنماط المسماة"),
        TextEffects => (
            "Double underlines, superscript and other text effects",
            "التسطير المزدوج والنص المرتفع وتأثيرات النص الأخرى",
        ),
        Fills => (
            "Pattern and gradient fills",
            "التعبئة بالنقوش والتدرّجات اللونية",
        ),
        Borders => (
            "Diagonal borders and some line styles",
            "الحدود المائلة وبعض أنماط الخطوط",
        ),
        Alignment => (
            "Shrink to fit and some other alignments",
            "الاحتواء ضمن عرض الخلية وبعض أنواع المحاذاة الأخرى",
        ),
        CellCheckboxes => ("Check boxes in cells", "مربعات الاختيار في الخلايا"),
        CalcSettings => ("Calculation settings", "إعدادات الحساب"),
        Names => (
            "Details of defined names, such as notes",
            "تفاصيل الأسماء المعرّفة، مثل الملاحظات",
        ),
        IgnoredErrors => (
            "Error warnings that were turned off",
            "تحذيرات الأخطاء التي أُوقفت",
        ),
        Watches => ("Watched cells", "الخلايا المراقَبة"),
        Phonetic => (
            "Reading aids above East Asian text",
            "علامات النطق فوق النصوص الآسيوية",
        ),
        CustomXml => (
            "Data that other programs added",
            "بيانات أضافتها برامج أخرى",
        ),
        ChangeHistory => ("The history of changes", "سجل التغييرات"),
        Other => (
            "Other content that Jadawel does not know",
            "محتوى آخر لا يعرفه جداول",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jadawel_core::edit::{SheetPermission, StylePatch};
    use jadawel_core::model::MergedRange;
    use jadawel_core::{EditSession, Sheet, SourceFormat};

    /// The lines of the message before a workbook with this change becomes an ODS file.
    fn lost_in_ods(change: impl Fn(&mut EditSession), arabic: bool) -> Vec<String> {
        let mut s = EditSession::new_blank(false);
        for (row, text) in ["Item", "Fig", "Date"].into_iter().enumerate() {
            s.set_cell_input(0, row as u32, 0, text).unwrap();
            s.set_cell_input(0, row as u32, 1, "4.5").unwrap();
        }
        change(&mut s);
        let text = for_odf(s.workbook(), &[], "ODS", arabic);
        let lines = text.lines().skip(1);
        lines
            .map(|line| line.trim_start_matches("• ").to_owned())
            .collect()
    }

    fn restyle(s: &mut EditSession, patch: StylePatch) {
        s.set_range_style(0, 1, 1, 1, 1, &patch).unwrap();
    }

    fn number_format(s: &mut EditSession, code: &str) {
        let num_fmt_code = Some(Some(code.into()));
        restyle(
            s,
            StylePatch {
                num_fmt_code,
                ..Default::default()
            },
        );
    }

    #[test]
    fn what_an_open_document_keeps_is_no_reason_to_warn() {
        type Change = fn(&mut EditSession);
        let kept: &[(&str, Change)] = &[
            ("nothing", |_| {}),
            ("a name", |s| {
                s.set_name(None, None, "Prices", "Sheet1!$B$2:$B$3", "")
                    .unwrap()
            }),
            ("protection", |s| {
                use SheetPermission::*;
                let usual = [SelectLockedCells, SelectUnlockedCells, Objects, Scenarios];
                s.protect_sheet(0, &usual, "").unwrap()
            }),
            ("merged cells", |s| s.merge_cells(0, 4, 0, 5, 2).unwrap()),
            ("a width", |s| s.set_col_width(0, 0, 144.).unwrap()),
            ("a height", |s| s.set_row_height(0, 0, 36.).unwrap()),
            ("a hidden column", |s| s.hide_cols(0, 3..=3).unwrap()),
            ("a hidden row", |s| s.hide_rows(0, 7..=7).unwrap()),
            ("a date", |s| {
                s.set_cell_input(0, 1, 2, "2026-05-15").unwrap();
            }),
            ("bold text", |s| {
                restyle(
                    s,
                    StylePatch {
                        bold: Some(true),
                        font_size_pt: Some(14.),
                        wrap_text: Some(true),
                        ..Default::default()
                    },
                )
            }),
            ("a date format", |s| number_format(s, "yyyy-mm-dd")),
            ("one format under merged cells", |s| {
                let bold = Some(true);
                let patch = StylePatch {
                    bold,
                    ..Default::default()
                };
                s.set_range_style(0, 4, 0, 5, 2, &patch).unwrap();
                s.merge_cells(0, 4, 0, 5, 2).unwrap()
            }),
            ("decimals", |s| number_format(s, "#,##0.00")),
            ("percent", |s| number_format(s, "0.0%")),
            ("riyals", |s| number_format(s, "\"ر.س\"#,##0.00")),
            ("dollars", |s| number_format(s, "$#,##0")),
        ];
        for (what, change) in kept {
            for arabic in [false, true] {
                assert_eq!(lost_in_ods(change, arabic), [""; 0], "{what}");
            }
        }
    }

    #[test]
    fn what_an_open_document_loses_is_named_and_nothing_else() {
        type Change = fn(&mut EditSession);
        let lost: &[(Change, &str, &str)] = &[
            (
                |s| {
                    let underline = Some(true);
                    restyle(
                        s,
                        StylePatch {
                            underline,
                            ..Default::default()
                        },
                    )
                },
                "formatting",
                "تنسيقات",
            ),
            (
                |s| number_format(s, "0.00;[Red](0.00)"),
                "formatting",
                "تنسيقات",
            ),
            (|s| number_format(s, "0.00E+00"), "formatting", "تنسيقات"),
            (|s| number_format(s, "0"), "formatting", "تنسيقات"),
            // They all become `yyyy-mm-dd`.
            (
                |s| number_format(s, "yyyy-mm-dd hh:mm"),
                "formatting",
                "تنسيقات",
            ),
            (
                |s| number_format(s, "yyyy-mm-dd hh:mm:ss"),
                "formatting",
                "تنسيقات",
            ),
            (|s| number_format(s, "dd/mm/yyyy"), "formatting", "تنسيقات"),
            (|s| number_format(s, "m/d/yyyy"), "formatting", "تنسيقات"),
            (|s| number_format(s, "hh:mm:ss"), "formatting", "تنسيقات"),
            (
                |s| number_format(s, "[~hijri]yyyy-mm-dd"),
                "formatting",
                "تنسيقات",
            ),
            (
                |s| number_format(s, "B2dd/mm/yyyy"),
                "formatting",
                "تنسيقات",
            ),
            (
                |s| {
                    s.set_cell_input(0, 5, 1, "7").unwrap();
                    s.merge_cells(0, 4, 0, 5, 2).unwrap()
                },
                "Hidden values or formulas inside merged cells",
                "القيم أو الصيغ المخفية داخل الخلايا المدمجة",
            ),
            (
                |s| {
                    s.set_cell_input(0, 5, 1, "=1+1").unwrap();
                    s.merge_cells(0, 4, 0, 5, 2).unwrap()
                },
                "Hidden values or formulas inside merged cells",
                "القيم أو الصيغ المخفية داخل الخلايا المدمجة",
            ),
            (
                |s| {
                    s.set_comment(0, 5, 1, Some("under")).unwrap();
                    s.merge_cells(0, 4, 0, 5, 2).unwrap()
                },
                "Notes",
                "الملاحظات",
            ),
            (
                |s| {
                    s.set_cell_input(0, 0, 3, "=INDEX(B2:B3,E1)").unwrap();
                },
                "in other programs only the first cell keeps the formula, and the others become \
                 fixed values",
                "في البرامج الأخرى تبقى الصيغة في الخلية الأولى فقط، وتصبح بقية الخلايا قيمًا ثابتة",
            ),
            (
                |s| {
                    s.set_cell_input(0, 0, 3, "=INDEX(B2:B3,E1)").unwrap();
                },
                "Here too, results in more than 250,000 cells or in a very large file can become \
                 fixed values",
                "وهنا أيضًا قد تصبح النتائج قيمًا ثابتة إذا ملأت أكثر من 250,000 خلية أو كان الملف كبيرًا جدًا",
            ),
            (
                |s| {
                    s.add_sheet("Two", false).unwrap();
                    s.hide_sheet(1).unwrap()
                },
                "Hidden sheets",
                "المخفية",
            ),
            (
                |s| s.protect_sheet(0, &[], "secret").unwrap(),
                "protection",
                "حماية",
            ),
            (
                |s| {
                    let area = MergedRange::clamped(0, 0, 2, 1);
                    s.set_print_area(0, &[area]).unwrap()
                },
                "Page setup, print areas and repeating print titles",
                "إعداد الصفحة ونطاقات الطباعة وعناوين الطباعة المتكررة",
            ),
            (
                |s| {
                    let mut page = s.workbook().sheets[0].page_settings();
                    page.landscape = true;
                    page.rows = "1:1".into();
                    s.set_page_settings(0, &page).unwrap()
                },
                "Page setup, print areas and repeating print titles",
                "إعداد الصفحة ونطاقات الطباعة وعناوين الطباعة المتكررة",
            ),
        ];
        for (change, en, ar) in lost {
            for (arabic, word) in [(false, en), (true, ar)] {
                let lines = lost_in_ods(change, arabic);
                assert!(
                    matches!(&lines[..], [line] if line.contains(word)),
                    "{word}: {lines:?}"
                );
            }
        }
        // A report also has columns of its own width.
        for (arabic, word) in [(false, "Pivot"), (true, "المحورية")] {
            let lines = lost_in_ods(
                |s| {
                    let range = MergedRange::clamped(0, 0, 2, 1);
                    s.create_pivot(0, range, "rows=1 values=2", false).unwrap();
                },
                arabic,
            );
            assert!(lines.iter().any(|line| line.contains(word)), "{lines:?}");
        }
    }

    fn linked_line(names: &[&str], count: usize, arabic: bool) -> String {
        let mut book = Workbook::new("b.xlsx", SourceFormat::Xlsx);
        for name in names {
            book.sheets.push(Sheet::new(*name));
        }
        if count == 0 {
            return String::new();
        }
        line(
            &Loss {
                kind: LossKind::Links,
                sheets: (0..count).collect(),
            },
            &book,
            arabic,
        )
    }

    #[test]
    fn every_kind_has_words_of_its_own_in_both_languages() {
        let mut seen = std::collections::HashSet::new();
        for &kind in LossKind::ALL {
            let (en, ar) = name(kind);
            assert!(en.is_ascii() && seen.insert(en), "{en}");
            assert!(ar.chars().any(|c| ('\u{0621}'..='\u{064a}').contains(&c)));
            assert!(seen.insert(ar), "{ar}");
        }
    }

    #[test]
    fn a_copy_says_what_it_does_not_have() {
        assert_eq!(for_sheet_copy(&[], false), None);
        let missing = [LossKind::Comments, LossKind::Slicers];
        assert_eq!(
            for_sheet_copy(&missing, false).unwrap(),
            "The copy does not have everything. Missing: Notes and comments · Slicers and timelines"
        );
        let arabic = for_sheet_copy(&missing, true).unwrap();
        assert!(arabic.contains("النسخة") && arabic.contains("الملاحظات والتعليقات"));
    }

    #[test]
    fn sheets_are_named_and_the_rest_are_counted() {
        let names: Vec<_> = (1..=9).map(|n| format!("ورقة{n}")).collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let text = |linked, arabic| linked_line(&names, linked, arabic);
        assert_eq!(text(0, false), "");
        assert_eq!(text(1, false), "• Links in cells: \u{2068}ورقة1\u{2069}");
        assert!(!text(4, false).contains("more"));
        assert!(text(5, false).ends_with(" and 2 more sheets"));
        assert!(text(5, true).ends_with(" وورقتين أخريين"));
        assert!(text(8, true).ends_with(" و5 أوراق أخرى"));
        assert_eq!(text(9, false), "• Links in cells: all sheets");
        assert_eq!(text(9, true), "• الروابط في الخلايا: كل الأوراق");
    }

    #[test]
    fn arabic_counts_change_the_noun() {
        for (count, expected) in [
            (1, " وورقة أخرى"),
            (2, " وورقتين أخريين"),
            (3, " و3 أوراق أخرى"),
            (10, " و10 أوراق أخرى"),
            (11, " و11 ورقة أخرى"),
            (99, " و99 ورقة أخرى"),
            (100, " و100 ورقة أخرى"),
            (103, " و103 أوراق أخرى"),
            (111, " و111 ورقة أخرى"),
        ] {
            assert_eq!(more_sheets(count, true), expected);
        }
        assert_eq!(more_sheets(1, false), " and 1 more sheet");
    }

    #[test]
    fn a_sheet_name_cannot_rearrange_the_message() {
        let text = linked_line(&["a\n\u{202e}b\u{2069}"], 1, false);
        assert_eq!(text, "• Links in cells: \u{2068}ab\u{2069}");
    }
}
