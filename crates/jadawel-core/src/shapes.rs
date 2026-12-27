// SPDX-License-Identifier: MPL-2.0
//! Worksheet DrawingML. A view of the original anchors, rebuilt after a change.
use crate::{
    chart_look::{child, color},
    chart_parts,
    layout::{DisplayCommand, Rect},
    model::*,
    picture::Picture,
    security::resolve_ooxml_target,
    text::{is_rtl_text, TextStyleSpec},
    EditSession, JadawelError, Result,
};
use roxmltree::{Document, Node};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Rectangle,
    TextBox,
    Ellipse,
    Diamond,
    Triangle,
    Arrow,
    Line,
    Preview,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub id: u32,
    pub name: String,
    pub kind: Kind,
    pub anchor: DrawingAnchor,
    pub text: String,
    pub rtl: bool,
    pub fill: Option<Color>,
    pub stroke: Option<Color>,
    pub ink: Color,
    pub width: f32,
    pub editable: bool,
    pub fraction: [f32; 4],
    pub flip: (bool, bool),
    pub ends: (bool, bool),
    picture: Option<Picture>,
}

const BLUE: Color = Color::rgb(40, 87, 156);
const BLACK: Color = Color::rgb(25, 33, 45);

impl Sheet {
    pub fn shapes(&self) -> &[Shape] {
        self.drawing_parts.as_ref().map_or(&[], |d| &d.shapes)
    }
}

fn find<'a, 'b>(n: Node<'a, 'b>, tag: &str) -> Option<Node<'a, 'b>> {
    n.descendants()
        .find(|v| v.is_element() && v.tag_name().name() == tag)
}
fn flag(n: Node<'_, '_>, key: &str) -> bool {
    matches!(n.attribute(key), Some("true" | "1"))
}
fn number(n: Node<'_, '_>, key: &str) -> f32 {
    n.attribute(key)
        .and_then(|x| x.parse::<i64>().ok())
        .unwrap_or(0) as f32
}

fn paint(n: Node<'_, '_>, theme: &[Color], default: Option<Color>) -> Option<Color> {
    if child(n, "noFill").is_some() {
        return None;
    }
    child(n, "solidFill")
        .and_then(|f| f.children().find_map(|v| color(v, theme)))
        .or(default)
}

type BoxPart = [f32; 4];
fn bounds(xfrm: Node<'_, '_>, inside: bool) -> Option<BoxPart> {
    let off = child(xfrm, if inside { "chOff" } else { "off" })?;
    let ext = child(xfrm, if inside { "chExt" } else { "ext" })?;
    Some([
        number(off, "x"),
        number(off, "y"),
        number(ext, "cx"),
        number(ext, "cy"),
    ])
}

struct Reader<'a> {
    theme: &'a [Color],
    images: HashMap<String, Arc<[u8]>>,
    shapes: Vec<Shape>,
}

impl DrawingParts {
    pub(crate) fn read_shapes(&mut self) {
        let Ok(doc) = Document::parse(&self.xml) else {
            return;
        };
        let mut reader = Reader {
            theme: &self.shape_theme,
            images: HashMap::new(),
            shapes: Vec::new(),
        };
        if let Ok(rels) = Document::parse(&self.rels) {
            for link in rels.root_element().children().filter(Node::is_element) {
                if link.attribute("TargetMode") == Some("External") {
                    continue;
                }
                let (Some(id), Some(target)) = (link.attribute("Id"), link.attribute("Target"))
                else {
                    continue;
                };
                if let Ok(path) = resolve_ooxml_target("xl/drawings", target) {
                    if let Some(bytes) = self.files.get(&path) {
                        reader.images.insert(id.into(), bytes.clone());
                    }
                }
            }
        }
        for node in doc.root_element().children().filter(Node::is_element) {
            let alternate = node.tag_name().name() == "AlternateContent";
            let container = if alternate {
                child(node, "Fallback").unwrap_or(node)
            } else {
                node
            };
            for a in std::iter::once(container).chain(container.children().filter(Node::is_element))
            {
                if !matches!(
                    a.tag_name().name(),
                    "oneCellAnchor" | "twoCellAnchor" | "absoluteAnchor"
                ) {
                    continue;
                }
                let anchor = crate::parser::xlsx::parse_drawing_anchor(a);
                for item in a.children().filter(Node::is_element) {
                    if alternate || item.tag_name().name() != "pic" {
                        reader.visit(item, &anchor, [0., 0., 1., 1.], usize::from(alternate));
                    }
                }
            }
        }
        self.shapes = reader.shapes.into();
    }
}

impl Reader<'_> {
    fn visit(&mut self, n: Node<'_, '_>, anchor: &DrawingAnchor, part: BoxPart, depth: usize) {
        if depth > 32 || self.shapes.len() >= 65536 {
            return;
        }
        let tag = n.tag_name().name();
        if tag == "AlternateContent" {
            // An extended chart already has a live model. Its picture would
            // cover the plot and would intercept clicks after reopening.
            if depth == 0 && crate::chart_ex::frame(n).is_some() {
                return;
            }
            if let Some(fallback) = child(n, "Fallback") {
                for item in fallback.children().filter(Node::is_element) {
                    self.visit(item, anchor, part, depth + 1)
                }
            }
            return;
        }
        if !matches!(tag, "sp" | "cxnSp" | "grpSp" | "pic" | "graphicFrame") {
            return;
        }
        let meta = find(n, "cNvPr").unwrap_or(n);
        if flag(meta, "hidden") {
            return;
        }
        if tag == "grpSp" {
            let [x, y, w, h] = part;
            let [ox, oy, cw, ch] = child(n, "grpSpPr")
                .and_then(|p| child(p, "xfrm"))
                .and_then(|t| bounds(t, true))
                .unwrap_or([0., 0., 1., 1.]);
            for item in n.children().filter(Node::is_element) {
                let props = child(item, "grpSpPr").or_else(|| child(item, "spPr"));
                let pos = props
                    .and_then(|p| child(p, "xfrm"))
                    .and_then(|t| bounds(t, false));
                let area = pos.map_or(part, |[l, t, a, b]| {
                    [
                        x + w * (l - ox) / cw.max(1.),
                        y + h * (t - oy) / ch.max(1.),
                        w * a / cw.max(1.),
                        h * b / ch.max(1.),
                    ]
                });
                if area.iter().all(|v| v.abs() < 1e5) {
                    self.visit(item, anchor, area, depth + 1)
                }
            }
            return;
        }
        let mut picture = None;
        let props = child(n, "spPr").unwrap_or(n);
        let preset = child(props, "prstGeom")
            .and_then(|g| g.attribute("prst"))
            .unwrap_or("rect");
        let kind = if matches!(tag, "pic" | "graphicFrame") || child(props, "blipFill").is_some() {
            let Some(blip) = find(n, "blip") else { return };
            let Some(bytes) = blip
                .attributes()
                .find(|a| a.name() == "embed")
                .and_then(|a| self.images.get(a.value()))
            else {
                return;
            };
            let mut image = Picture::new(bytes.clone());
            image.read_look(n);
            picture = Some(image);
            Kind::Preview
        } else if find(n, "cNvSpPr").is_some_and(|p| flag(p, "txBox")) {
            Kind::TextBox
        } else if tag == "cxnSp" {
            Kind::Line
        } else {
            match preset {
                "line" | "straightConnector1" => Kind::Line,
                "ellipse" => Kind::Ellipse,
                "diamond" => Kind::Diamond,
                "triangle" => Kind::Triangle,
                "rightArrow" | "leftArrow" => Kind::Arrow,
                _ => Kind::Rectangle,
            }
        };
        let text = child(n, "txBody")
            .map(|body| {
                body.children()
                    .filter(|p| p.tag_name().name() == "p")
                    .map(|p| {
                        p.descendants()
                            .filter(|t| t.tag_name().name() == "t")
                            .filter_map(|t| t.text())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let rtl = is_rtl_text(&text) || find(n, "pPr").is_some_and(|p| flag(p, "rtl"));
        let ln = child(props, "ln");
        let end = |name| {
            ln.and_then(|l| child(l, name))
                .and_then(|e| e.attribute("type"))
                .is_some_and(|v| v != "none")
        };
        let flip = |key| child(props, "xfrm").is_some_and(|t| flag(t, key));
        let style = |key| {
            child(n, "style")
                .and_then(|s| child(s, key))
                .and_then(|v| v.children().find_map(|c| color(c, self.theme)))
        };
        let fill = paint(
            props,
            self.theme,
            style("fillRef").or_else(|| {
                (!matches!(kind, Kind::TextBox | Kind::Line)).then_some(Color::rgb(215, 232, 250))
            }),
        );
        let stroke = style("lnRef").or(Some(BLUE));
        let ink = find(n, "rPr")
            .and_then(|r| paint(r, self.theme, None))
            .or_else(|| style("fontRef"))
            .unwrap_or(BLACK);
        let id = meta
            .attribute("id")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        self.shapes.push(Shape {
            id,
            name: meta
                .attribute("descr")
                .or_else(|| meta.attribute("name"))
                .unwrap_or_default()
                .into(),
            kind,
            anchor: anchor.clone(),
            text,
            rtl,
            fill,
            stroke: ln.map_or(stroke, |l| paint(l, self.theme, stroke)),
            ink,
            width: ln.map_or(1.5, |l| (number(l, "w") / 9525.).clamp(0.1, 100.)),
            editable: depth == 0 && kind != Kind::Preview && id != 0,
            fraction: part,
            flip: (flip("flipH") ^ (preset == "leftArrow"), flip("flipV")),
            ends: (end("headEnd"), end("tailEnd")),
            picture,
        });
    }
}
impl Shape {
    pub fn new(kind: Kind) -> Self {
        Self {
            id: 0,
            name: String::new(),
            kind,
            anchor: DrawingAnchor::default(),
            text: String::new(),
            rtl: false,
            fill: (!matches!(kind, Kind::TextBox | Kind::Line))
                .then_some(Color::rgb(215, 232, 250)),
            stroke: Some(BLUE),
            ink: BLACK,
            width: 2.,
            editable: true,
            fraction: [0., 0., 1., 1.],
            flip: (false, false),
            ends: (false, false),
            picture: None,
        }
    }

    fn xml(&self, id: u32, place: [f64; 4]) -> String {
        let [x, y, w, h] = place.map(|v| (v * 9525.).round() as i64);
        let preset = match self.kind {
            Kind::Line => "line",
            Kind::Ellipse => "ellipse",
            Kind::Diamond => "diamond",
            Kind::Arrow => "rightArrow",
            Kind::Triangle => "triangle",
            _ => "rect",
        };
        let name = if self.name.is_empty() {
            format!("Shape {id}")
        } else {
            crate::table_xml::escape_xml_attr(&self.name)
        };
        let tx = u8::from(self.kind == Kind::TextBox);
        let solid = |c: Option<Color>| {
            c.map_or_else(
                || "<a:noFill/>".into(),
                |v| {
                    format!(
                        r#"<a:solidFill><a:srgbClr val="{:02X}{:02X}{:02X}"/></a:solidFill>"#,
                        v.r, v.g, v.b
                    )
                },
            )
        };
        let (fill, stroke, ink) = (solid(self.fill), solid(self.stroke), solid(Some(self.ink)));
        let width = (self.width * 9525.).round() as u32;
        let (fx, fy) = (u8::from(self.flip.0), u8::from(self.flip.1));
        let head = if self.ends.0 {
            r#"<a:headEnd type="triangle"/>"#
        } else {
            ""
        };
        let tail = if self.ends.1 {
            r#"<a:tailEnd type="triangle"/>"#
        } else {
            ""
        };
        let mut body = String::new();
        for line in self.text.split('\n') {
            let rtl = self.rtl || is_rtl_text(line);
            let align = if rtl { "r" } else { "l" };
            let rtl = u8::from(rtl);
            let text = chart_parts::escape(line);
            body.push_str(&format!(r#"<a:p><a:pPr rtl="{rtl}" algn="{align}"/><a:r><a:rPr sz="1100">{ink}</a:rPr><a:t>{text}</a:t></a:r></a:p>"#));
        }
        format!(
            r#"<xdr:absoluteAnchor xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><xdr:pos x="{x}" y="{y}"/><xdr:ext cx="{w}" cy="{h}"/><xdr:sp><xdr:nvSpPr><xdr:cNvPr id="{id}" name="{name}"/><xdr:cNvSpPr txBox="{tx}"/></xdr:nvSpPr><xdr:spPr><a:xfrm flipH="{fx}" flipV="{fy}"><a:off x="{x}" y="{y}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="{preset}"><a:avLst/></a:prstGeom>{fill}<a:ln w="{width}">{stroke}{head}{tail}</a:ln></xdr:spPr><xdr:txBody><a:bodyPr anchor="ctr"/><a:lstStyle/>{body}</xdr:txBody></xdr:sp><xdr:clientData/></xdr:absoluteAnchor>"#
        )
    }

    pub(crate) fn draw(&self, outer: Rect, clip: Rect, zoom: f32, out: &mut Vec<DisplayCommand>) {
        let [u, v, w, h] = self.fraction;
        let rect = Rect::new(
            outer.x + u * outer.w,
            outer.y + v * outer.h,
            w * outer.w,
            h * outer.h,
        );
        let mut area = rect;
        if self.kind == Kind::Line {
            area.w = area.w.max(1.);
            area.h = area.h.max(1.);
        }
        if area.w <= 0. || area.h <= 0. || !area.intersects(clip) {
            return;
        }
        if let Some(picture) = &self.picture {
            out.push(DisplayCommand::DrawPicture {
                rect,
                picture: picture.clone(),
                in_cell: None,
                name: self.name.clone(),
                description: None,
            });
            return;
        }
        out.push(DisplayCommand::DrawShape {
            rect,
            kind: self.kind,
            fill: self.fill,
            stroke: self.stroke,
            width: self.width * zoom,
            flip: self.flip,
            ends: self.ends,
        });
        if !self.text.is_empty() {
            out.push(DisplayCommand::DrawText {
                rect,
                clip_rect: rect,
                text: self.text.clone(),
                runs: None,
                style: TextStyleSpec {
                    rtl: self.rtl,
                    font_size_pt: 11. * zoom,
                    ..Default::default()
                },
                color: Some(self.ink),
                theme_text: false,
                background: self.fill,
                other_fill: false,
                h_align: if self.rtl {
                    HorizontalAlign::Right
                } else {
                    HorizontalAlign::Left
                },
                v_align: VerticalAlign::Center,
                wrap: true,
                effects: Default::default(),
                underline: false,
                strikethrough: false,
                rotation_deg: 0,
                is_hyperlink: false,
                by_rule: false,
            });
        }
    }
}

fn invalid() -> JadawelError {
    JadawelError::MalformedContent("Cannot change this shape.".into())
}

impl EditSession {
    /// Insert (id zero) or replace one independent shape. Coordinates are pixels at 100%.
    pub fn put_shape(&mut self, index: usize, shape: &Shape, place: [f64; 4]) -> Result<u32> {
        if !shape.editable
            || shape.kind == Kind::Preview
            || shape.text.len() > 131068
            || !place.iter().all(|p| (0.0..=1_000_000.).contains(p))
            || !(0.1..=100.).contains(&shape.width)
            || (shape.kind != Kind::Line && (place[2] == 0. || place[3] == 0.))
        {
            return Err(invalid());
        }
        self.edit_shape(index, shape.id, Some((shape, place)))
    }
    pub fn delete_shape(&mut self, index: usize, id: u32) -> Result<()> {
        if id == 0 {
            return Err(invalid());
        }
        self.edit_shape(index, id, None).map(|_| ())
    }
    fn edit_shape(
        &mut self,
        index: usize,
        id: u32,
        change: Option<(&Shape, [f64; 4])>,
    ) -> Result<u32> {
        self.ensure_editable()?;
        let book = self.workbook();
        let sheet = book.sheets.get(index).ok_or_else(invalid)?;
        self.check_permission(index, crate::edit::SheetPermission::Objects)?;
        if id != 0 && !sheet.shapes().iter().any(|s| s.editable && s.id == id) {
            return Err(invalid());
        }
        let mut parts = sheet.drawing_parts.as_deref().cloned().unwrap_or_else(|| {
            let (xml, rels) = chart_parts::empty_drawing();
            DrawingParts {
                xml: xml.into(),
                rels: rels.into(),
                shape_theme: book.theme_colors.clone().into(),
                ..Default::default()
            }
        });
        let doc = Document::parse(&parts.xml).map_err(|_| invalid())?;
        let ids = doc
            .descendants()
            .filter(|n| n.tag_name().name() == "cNvPr")
            .filter_map(|n| Some((n, n.attribute("id")?.parse::<u32>().ok()?)));
        let (xml, new_id) = if id == 0 {
            let next = ids
                .map(|(_, i)| i)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(invalid)?;
            let (mut start, end, _) = chart_parts::open_root(&parts.xml).ok_or_else(invalid)?;
            let (shape, place) = change.ok_or_else(invalid)?;
            start.push_str(&shape.xml(next, place));
            start.push_str(&end);
            (start, next)
        } else {
            let mut matching = ids.filter(|(_, i)| *i == id);
            let (meta, _) = matching.next().ok_or_else(invalid)?;
            if matching.next().is_some() {
                return Err(invalid());
            }
            let anchor = meta
                .ancestors()
                .find(|a| a.parent() == Some(doc.root_element()))
                .ok_or_else(invalid)?;
            let replacement =
                change.map_or_else(String::new, |(shape, place)| shape.xml(id, place));
            let mut xml = parts.xml.to_string();
            xml.replace_range(anchor.range(), &replacement);
            (xml, id)
        };
        let old_size = sheet
            .drawing_parts
            .as_ref()
            .map_or(0, |d| d.xml.len() + d.rels.len());
        let growth = (xml.len() + parts.rels.len()).saturating_sub(old_size);
        if xml.len() > chart_parts::MAX_PART_BYTES
            || chart_parts::stored_bytes(book).saturating_add(growth)
                > chart_parts::MAX_STORED_BYTES
        {
            return Err(crate::edit::drawings_too_large());
        }
        Document::parse(&xml).map_err(|_| invalid())?;
        parts.xml = xml.into();
        parts.read_shapes();
        if change.is_some() && !parts.shapes.iter().any(|s| s.id == new_id) {
            return Err(invalid());
        }
        self.replace_sheet(index, |sheet| sheet.drawing_parts = Some(Arc::new(parts)));
        Ok(new_id)
    }
}
