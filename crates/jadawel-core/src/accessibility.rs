// SPDX-License-Identifier: MPL-2.0
//! Workbook accessibility checks and single-step repairs.
use super::*;
use crate::StylePatch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Picture(usize),
    Chart(usize),
    Merge,
    Contrast,
    Name,
    Direction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Finding {
    pub sheet: usize,
    pub row: u32,
    pub col: u32,
    pub problem: Problem,
}

fn generic(name: &str) -> bool {
    let name = name.trim().to_lowercase();
    ["sheet", "ورقة", "worksheet", "ورقة عمل"]
        .into_iter()
        .any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|tail| tail.trim().chars().all(char::is_numeric))
        })
        || name.is_empty()
}

fn arabic(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c,'\u{600}'..='\u{6ff}'|'\u{750}'..='\u{77f}'|'\u{8a0}'..='\u{8ff}')
            && c.is_alphabetic()
    })
}

fn luminance(color: Color) -> f64 {
    let linear = |v: u8| {
        let x = f64::from(v) / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn weak(style: &CellStyle) -> bool {
    let a = luminance(style.font.color.unwrap_or(Color::rgb(0, 0, 0)));
    let b = luminance(style.fill.background.unwrap_or(Color::rgb(255, 255, 255)));
    let large = style.font.size_pt >= 18. || (style.font.bold && style.font.size_pt >= 14.);
    (a.max(b) + 0.05) / (a.min(b) + 0.05) < if large { 3. } else { 4.5 }
}

fn props<'a, 'b>(node: Node<'a, 'b>) -> Option<Node<'a, 'b>> {
    node.descendants().find(|n| n.has_tag_name("cNvPr"))
}

// Match charts by relationship, skipping unsupported frames just as with_anchor does.
pub fn chart_descriptions(sheet: &Sheet) -> Vec<Option<String>> {
    let mut found = Vec::new();
    if sheet.charts.is_empty() {
        return found;
    }
    let Some(d) = &sheet.drawing_parts else {
        return found;
    };
    let (Ok(doc), Ok(rels)) = (Document::parse(&d.xml), Document::parse(&d.rels)) else {
        return found;
    };
    for frame in doc
        .root_element()
        .children()
        .filter(is_anchor)
        .flat_map(|n| n.children())
        .filter(|n| n.has_tag_name("graphicFrame"))
    {
        let Some(path) = chart_id(frame).and_then(|id| target(&rels, id, "xl/drawings")) else {
            continue;
        };
        if sheet.chart_paths.get(found.len()) == Some(&path) {
            found.push(props(frame).and_then(|p| {
                ["descr", "title"]
                    .into_iter()
                    .filter_map(|k| p.attribute(k))
                    .find(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            }));
        }
    }
    found
}

impl Workbook {
    pub fn accessibility_findings(&self) -> Vec<Finding> {
        let mut list = Vec::new();
        for (index, s) in self.sheets.iter().enumerate() {
            let mut add = |row, col, problem| {
                list.push(Finding {
                    sheet: index,
                    row,
                    col,
                    problem,
                })
            };
            if generic(&s.name) {
                add(0, 0, Problem::Name);
            }
            let mut has_arabic = arabic(&s.name);
            for (&(r, c), cell) in &s.cells {
                if matches!(cell.value, CellValue::Empty) && cell.formula.is_none() {
                    continue;
                }
                has_arabic |= match &cell.value {
                    CellValue::Text(t) => arabic(t),
                    CellValue::RichText(runs) => runs.iter().any(|run| arabic(&run.text)),
                    _ => false,
                };
                if weak(&self.effective_cell_style(s, r, c)) {
                    add(r, c, Problem::Contrast);
                }
            }
            if has_arabic && !s.right_to_left {
                add(0, 0, Problem::Direction);
            }
            for m in &s.merged_cells {
                if s.tables.iter().any(|t| {
                    let a = &t.range;
                    a.start_row <= m.end_row
                        && a.end_row >= m.start_row
                        && a.start_col <= m.end_col
                        && a.end_col >= m.start_col
                }) {
                    add(m.start_row, m.start_col, Problem::Merge);
                }
            }
            for (i, p) in s.images.iter().enumerate() {
                if !p.is_hidden
                    && p.description
                        .as_deref()
                        .unwrap_or_default()
                        .trim()
                        .is_empty()
                {
                    add(p.anchor.from_row, p.anchor.from_col, Problem::Picture(i));
                }
            }
            let known = chart_descriptions(s);
            for (i, p) in s.charts.iter().enumerate() {
                if known.get(i).and_then(Option::as_ref).is_none() {
                    add(p.anchor.from_row, p.anchor.from_col, Problem::Chart(i));
                }
            }
        }
        list
    }
}

fn describe(xml: &str, node: Node<'_, '_>, text: &str) -> Result<Arc<str>> {
    let p = props(node).ok_or_else(gone)?;
    let mut edits = crate::keep::Edits::new(xml);
    edits.attribute(p, "descr", Some(text));
    let out = edits.finish();
    if out.len() > MAX_PART_BYTES {
        return Err(crate::edit::drawings_too_large());
    }
    Document::parse(&out).map_err(|_| gone())?;
    Ok(out.into())
}

impl EditSession {
    /// Apply a finding from the current revision.
    pub fn fix_accessibility(&mut self, f: Finding, text: &str) -> Result<()> {
        self.ensure_editable()?;
        let Finding {
            sheet: i,
            row: r,
            col: c,
            problem,
        } = f;
        let text = text.trim();
        if matches!(
            problem,
            Problem::Picture(_) | Problem::Chart(_) | Problem::Name
        ) && text.is_empty()
        {
            return Err(refused("Enter a description or sheet name."));
        }
        let sheet = self.workbook().sheets.get(i).ok_or_else(gone)?;
        match problem {
            Problem::Name => self.rename_sheet(i, text),
            Problem::Direction => self.set_sheet_rtl(i, true),
            Problem::Merge => self.unmerge_cells(i, r, c, r, c),
            Problem::Contrast => {
                let bg = self
                    .workbook()
                    .effective_cell_style(sheet, r, c)
                    .fill
                    .background
                    .unwrap_or(Color::rgb(255, 255, 255));
                let ink = if luminance(bg) > 0.179 { 0 } else { 255 };
                self.set_range_style(
                    i,
                    r,
                    c,
                    r,
                    c,
                    &StylePatch {
                        text_color: Some(Some(Color::rgb(ink, ink, ink))),
                        ..Default::default()
                    },
                )
            }
            Problem::Chart(at) => self.change_charts(i, |_, _, charts| {
                let xml = charts
                    .with_anchor(at, |doc, node| describe(doc.input_text(), node, text))??;
                Arc::make_mut(charts.drawing.as_mut().ok_or_else(gone)?).xml = xml;
                Ok(())
            }),
            Problem::Picture(at) => {
                let drawing = sheet.drawing_parts.as_ref().ok_or_else(gone)?;
                let doc = Document::parse(&drawing.xml).map_err(|_| gone())?;
                let pic = doc
                    .root_element()
                    .children()
                    .filter(is_anchor)
                    .flat_map(|n| n.children())
                    .filter(|n| n.has_tag_name("pic"))
                    .nth(at)
                    .ok_or_else(gone)?;
                sheet.images.get(at).ok_or_else(gone)?;
                let xml = describe(&drawing.xml, pic, text)?;
                let grown = xml.len().saturating_sub(drawing.xml.len());
                if chart_parts::stored_bytes(self.workbook()) + grown > MAX_STORED_BYTES {
                    return Err(crate::edit::drawings_too_large());
                }
                let mut updated = drawing.clone();
                Arc::make_mut(&mut updated).xml = xml;
                self.replace_sheet(i, |s| {
                    s.drawing_parts = Some(updated);
                    s.images[at].description = Some(text.into());
                });
                Ok(())
            }
        }
    }
}
