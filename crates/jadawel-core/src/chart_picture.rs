// SPDX-License-Identifier: MPL-2.0
//! Legacy DrawingML readers see a PNG in place of an extended chart.
use crate::{
    chart_ex,
    chart_look::child,
    chart_parts,
    drawing_shift::apply_edits,
    layout::Rect,
    model::{ChartModel, Color, Sheet},
    modern_chart::{self, Canvas, SkiaOutline},
    JadawelError, Result,
};
use nosos_text::{ttf_parser::GlyphId, Font, Options, Span, Style};
use roxmltree::Document;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const X: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const CX1: &str = "http://schemas.microsoft.com/office/drawing/2015/9/8/chartex";

struct Image(Pixmap);

impl Canvas for Image {
    fn shape(&mut self, path: Path, c: Color, width: f32) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(c.r, c.g, c.b, c.a);
        if width == 0. {
            self.0.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        } else {
            self.0.stroke_path(
                &path,
                &paint,
                &Stroke {
                    width,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }
    fn label(&mut self, r: Rect, text: &str, bold: bool) {
        let text: String = text.chars().take(160).collect();
        let rtl = crate::text::is_rtl_text(&text);
        let span = Span {
            range: 0..text.len(),
            style: Style {
                font: Font::resolve("Alexandria", bold, false),
                size: (r.h * 0.68).min(17.),
                rtl,
                ..Style::default()
            },
        };
        let Ok(line) = nosos_text::measure(
            &text,
            &[span],
            Options {
                width: r.w,
                rtl: Some(rtl),
                ..Options::default()
            },
        ) else {
            return;
        };
        let fit = (r.w / line.width).min(1.);
        let x = r.x + (r.w - line.width * fit) / 2.;
        let y = r.y + r.h / 2. + (line.metrics.ascent - line.metrics.descent) * fit / 2.;
        let mut paint = Paint::default();
        paint.set_color_rgba8(33, 48, 66, 255);
        for g in &line.glyphs {
            let Some(face) = g.font.try_face() else {
                continue;
            };
            let k = fit * g.size / f32::from(face.units_per_em());
            let mut outline = SkiaOutline(PathBuilder::new());
            let _ = face.outline_glyph(GlyphId(g.id), &mut outline);
            if let Some(path) = outline.0.finish() {
                let tf = Transform::from_row(k, 0., 0., -k, x + g.x * fit, y + g.y * fit);
                self.0.fill_path(&path, &paint, FillRule::Winding, tf, None);
            }
        }
    }
}

pub(crate) fn render(chart: &ChartModel, rtl: bool) -> Result<Vec<u8>> {
    let mut image = Image(Pixmap::new(800, 420).ok_or_else(crate::edit::drawings_too_large)?);
    image.0.fill(tiny_skia::Color::WHITE);
    if let Some(title) = chart.title.as_deref() {
        image.label(Rect::new(20., 8., 760., 32.), title, true);
    }
    modern_chart::draw(
        &mut image,
        chart,
        Rect::new(16., 44., 768., 360.),
        1.25,
        rtl,
        rtl,
        false,
        Color::rgb(33, 48, 66),
        Color::rgb(255, 255, 255),
    );
    image
        .0
        .encode_png()
        .map_err(|e| JadawelError::MalformedContent(e.to_string()))
}

/// Work on the outgoing drawing only. Editing, copying or undoing a chart
/// must not add pictures to the sheet's object collection or the undo log.
pub(crate) fn attach(
    sheet: &Sheet,
    paths: &[String],
    xml: &mut String,
    rels: &mut String,
    used: &mut HashSet<String>,
    next: &mut usize,
) -> Result<Vec<(usize, String)>> {
    let mut pictures = Vec::new();
    if !sheet.charts.iter().any(|c| c.kind.modern()) {
        return Ok(pictures);
    }
    let bad = || JadawelError::MalformedContent("Invalid chart drawing".into());
    let doc = Document::parse(xml).map_err(|_| bad())?;
    let links = Document::parse(rels).map_err(|_| bad())?;
    let mut targets = HashMap::new();
    for n in links.root_element().children().filter(|n| n.is_element()) {
        if let (Some(id), Some(target)) = (n.attribute("Id"), n.attribute("Target")) {
            if let Ok(path) = crate::security::resolve_ooxml_target("xl/drawings", target) {
                targets.insert(id, path);
            }
        }
    }
    let mut ids: HashSet<_> = targets.keys().map(|s| s.to_ascii_lowercase()).collect();
    let by_path: HashMap<_, _> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i))
        .collect();
    let (mut head, tail, prefix) = chart_parts::open_root(rels).ok_or_else(bad)?;
    let mut edits = Vec::new();
    let mut objects: HashSet<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("cNvPr"))
        .filter_map(|n| n.attribute("id")?.parse::<u32>().ok())
        .collect();
    let mut pic_id = 1;
    for object in doc
        .root_element()
        .children()
        .flat_map(|a| a.children())
        .filter(|n| n.is_element())
    {
        let Some(frame) = chart_ex::frame(object) else {
            continue;
        };
        let Some(chart) = frame
            .descendants()
            .find(|n| n.has_tag_name((chart_ex::CX, "chart")))
        else {
            continue;
        };
        let Some(target) = chart.attribute((R, "id")).and_then(|id| targets.get(id)) else {
            continue;
        };
        let Some(&at) = by_path.get(target.as_str()) else {
            continue;
        };
        if !sheet.charts[at].kind.modern() {
            continue;
        }
        let fallback = child(object, "Fallback");
        if let Some(pic) = fallback.and_then(|f| child(f, "pic")) {
            let id = pic
                .descendants()
                .find(|n| n.has_tag_name("blip"))
                .and_then(|n| n.attribute((R, "embed")));
            // Leave pictures supplied by other programs alone. Refresh our own
            // picture in place after edits, including changes to source cells.
            if let Some(path) = id
                .filter(|i| i.starts_with("rIdPreview"))
                .and_then(|i| targets.get(i))
            {
                if path.starts_with("xl/media/chartEx") && path.ends_with(".png") {
                    pictures.push((at, path.clone()));
                }
            }
            continue;
        }
        let (rid, file) = loop {
            let n = *next;
            *next += 1;
            let rid = format!("rIdPreview{n}");
            let file = format!("chartEx{n}.png");
            if ids.insert(rid.to_ascii_lowercase())
                && used.insert(format!("xl/media/{file}").to_ascii_lowercase())
            {
                break (rid, file);
            }
        };
        while !objects.insert(pic_id) {
            pic_id += 1;
        }
        let pic = format!(
            r#"<xdr:pic xmlns:xdr="{X}" xmlns:a="{A}" xmlns:r="{R}"><xdr:nvPicPr><xdr:cNvPr id="{pic_id}" name="Chart {pic_id}"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic>"#
        );
        let fallback_xml = format!(r#"<mc:Fallback xmlns:mc="{MC}">{pic}</mc:Fallback>"#);
        if let Some(f) = fallback {
            edits.push((f.range(), fallback_xml));
        } else if object.has_tag_name("AlternateContent") {
            let end = object.range().start + xml[object.range()].rfind("</").ok_or_else(bad)?;
            edits.push((end..end, fallback_xml));
        } else {
            let inner = &xml[frame.range()];
            let wrapped = format!(
                r#"<mc:AlternateContent xmlns:mc="{MC}" xmlns:cx1="{CX1}"><mc:Choice Requires="cx1">{inner}</mc:Choice>{fallback_xml}</mc:AlternateContent>"#
            );
            edits.push((frame.range(), wrapped));
        }
        write!(
            head,
            r#"<{prefix}Relationship Id="{rid}" Type="{R}/image" Target="../media/{file}"/>"#
        )
        .unwrap();
        pictures.push((at, format!("xl/media/{file}")));
    }
    *xml = apply_edits(xml, edits);
    head.push_str(&tail);
    *rels = head;
    Ok(pictures)
}
