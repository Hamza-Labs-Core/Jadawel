// SPDX-License-Identifier: MPL-2.0
//! Workbook-scoped formats and theme references.
use crate::{
    model::{default_theme_colors, CellStyle, Color, Workbook},
    EditSession, JadawelError, Result, StylePatch,
};
use std::sync::Arc;

pub const GALLERY: [(&str, &str, u32); 21] = [
    ("Normal", "عادي", 0),
    ("Good", "جيد", 26),
    ("Bad", "سيئ", 27),
    ("Neutral", "محايد", 28),
    ("Input", "إدخال", 20),
    ("Calculation", "حساب", 22),
    ("Output", "نتيجة", 21),
    ("Explanatory", "توضيح", 23),
    ("Heading 1", "عنوان ١", 16),
    ("Heading 2", "عنوان ٢", 17),
    ("Heading 3", "عنوان ٣", 18),
    ("Heading 4", "عنوان ٤", 19),
    ("Title", "العنوان الرئيسي", 15),
    ("Total", "الإجمالي", 25),
    ("Note", "ملاحظة", 10),
    ("Accent 1", "تمييز ١", 29),
    ("Accent 2", "تمييز ٢", 33),
    ("Accent 3", "تمييز ٣", 37),
    ("Accent 4", "تمييز ٤", 41),
    ("Accent 5", "تمييز ٥", 45),
    ("Accent 6", "تمييز ٦", 49),
];
pub const PAIRS: [(&str, &str, &str); 3] = [
    ("Calibri Light", "Calibri", "Arial"),
    ("Cambria", "Georgia", "Traditional Arabic"),
    ("Aptos Display", "Aptos", "Tahoma"),
];

#[derive(Debug, Clone)]
pub struct Named {
    pub name: Arc<str>,
    pub builtin: Option<u32>,
    pub style: CellStyle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub slot: usize,
    pub tint: f64,
}
impl Link {
    pub(crate) fn read(node: roxmltree::Node<'_, '_>) -> Option<Self> {
        let slot = node.attribute("theme")?.parse().ok()?;
        let tint = node
            .attribute("tint")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or_default();
        (slot < 12 && (-1.0..=1.0).contains(&tint)).then_some(Self { slot, tint })
    }
    pub(crate) fn attrs(self) -> String {
        format!(r#"theme="{}" tint="{}""#, self.slot, self.tint)
    }
    fn resolve(self, colors: &[Color]) -> Option<Color> {
        colors.get(self.slot).map(|c| c.with_tint(self.tint))
    }
}

fn refresh(st: &mut CellStyle, colors: &[Color], pair: usize) {
    if let Some(link) = st.theme_fill {
        st.fill.background = link.resolve(colors);
    }
    if let Some(link) = st.theme_ink {
        st.font.color = link.resolve(colors);
    }
    let (major, minor, _) = PAIRS[pair];
    match st.font.effects.scheme.as_deref() {
        Some("major") => st.font.family = major.into(),
        Some("minor") => st.font.family = minor.into(),
        _ => {}
    }
}
pub(crate) fn apply(st: &mut CellStyle, template: &CellStyle) {
    *st = CellStyle {
        checkbox: st.checkbox,
        quote_prefix: st.quote_prefix,
        unlocked: st.unlocked,
        hidden_formula: st.hidden_formula,
        ..template.clone()
    };
}
fn preset(wb: &Workbook, i: usize) -> CellStyle {
    if i == 0 {
        return wb.styles[0].clone();
    }
    let mut s = CellStyle::default();
    let heading = (8..=12).contains(&i);
    s.font.effects.scheme = Some(if heading { "major" } else { "minor" }.into());
    s.font.bold = heading || matches!(i, 6 | 13);
    s.font.italic = i == 7;
    if heading {
        s.font.size_pt = [16., 14., 12., 11., 20.][i - 8];
    }
    let (bg, fg) = match i {
        1 => ("C6EFCE", "006100"),
        2 => ("FFC7CE", "9C0006"),
        3 => ("FFEB9C", "9C6500"),
        4 => ("FFCC99", "3F3F76"),
        5 => ("F2F2F2", "FA7D00"),
        6 => ("D9D9D9", "3F3F3F"),
        7 => ("", "7F7F7F"),
        14 => ("FFFFCC", ""),
        _ => ("", ""),
    };
    s.fill.background = Color::from_hex(bg);
    s.font.color = Color::from_hex(fg);
    let link = |slot| Some(Link { slot, tint: 0. });
    if i >= 15 {
        s.theme_fill = link(i - 11);
        s.theme_ink = link(0);
    }
    if heading || i == 13 {
        s.theme_ink = link(4);
    }
    refresh(&mut s, &wb.theme_colors, wb.theme_pair);
    s
}
fn invalid() -> JadawelError {
    JadawelError::MalformedContent("Invalid or duplicate cell style or theme".into())
}
impl Workbook {
    fn named_index(&self, st: &CellStyle) -> Option<usize> {
        let name = st.named.as_ref()?;
        self.named_styles.iter().position(|n| n.name == *name)
    }
}
impl EditSession {
    pub fn style_patch(&self, name: &str) -> Result<StylePatch> {
        let wb = self.workbook();
        let mut st = if let Some(n) = wb.named_styles.iter().find(|n| &*n.name == name) {
            n.style.clone()
        } else {
            preset(
                wb,
                GALLERY
                    .iter()
                    .position(|g| g.0 == name)
                    .ok_or_else(invalid)?,
            )
        };
        st.named = Some(name.into());
        Ok(StylePatch {
            named: Some(Arc::new(st)),
            ..Default::default()
        })
    }
    pub fn define_style(&mut self, name: &str, id: usize, replace: bool) -> Result<()> {
        let style = self.workbook().styles.get(id).ok_or_else(invalid)?.clone();
        self.capture_style(name, style, replace)
    }
    pub fn capture_style(&mut self, name: &str, mut style: CellStyle, replace: bool) -> Result<()> {
        let name = name.trim();
        if name.is_empty()
            || name.encode_utf16().count() > 255
            || name.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let folded = name.to_lowercase();
        let old = self
            .workbook()
            .named_styles
            .iter()
            .find(|n| n.name.to_lowercase() == folded);
        if GALLERY.iter().any(|g| g.0.eq_ignore_ascii_case(name))
            || old.is_some() != replace
            || old.is_some_and(|n| n.builtin.is_some() || &*n.name != name)
        {
            return Err(invalid());
        }
        style.named = Some(name.into());
        style.origin = Default::default();
        let wb = self.edit_styles()?;
        wb.ensure_normal();
        wb.names_changed = true;
        if let Some(n) = wb.named_styles.iter_mut().find(|n| &*n.name == name) {
            n.style = style.clone();
            for st in &mut wb.styles {
                if st.named.as_deref() == Some(name) {
                    apply(st, &style);
                }
            }
        } else {
            wb.named_styles.push(Named {
                name: name.into(),
                builtin: None,
                style,
            });
        }
        tracing::debug!(replace, "defined cell style");
        Ok(())
    }
    pub fn delete_style(&mut self, name: &str) -> Result<()> {
        let index = self
            .workbook()
            .named_styles
            .iter()
            .position(|n| n.builtin.is_none() && &*n.name == name)
            .ok_or_else(invalid)?;
        let wb = self.edit_styles()?;
        wb.names_changed = true;
        wb.named_styles.remove(index);
        for st in &mut wb.styles {
            if st.named.as_deref() == Some(name) {
                st.named = None;
            }
        }
        Ok(())
    }
    pub fn set_theme(&mut self, palette: usize, pair: usize) -> Result<()> {
        if pair >= PAIRS.len() || palette > 2 {
            return Err(invalid());
        }
        let wb = self.edit_styles()?;
        // New workbooks start with an implicit body font. Explicit families stay fixed.
        if wb.theme_xml.is_none() && wb.styles.first() == Some(&CellStyle::default()) {
            wb.styles[0].font.effects.scheme = Some("minor".into());
        }
        wb.theme_changed = true;
        wb.theme_pair = pair;
        wb.theme_colors = default_theme_colors();
        if palette > 0 {
            let accents = if palette == 1 {
                ["006D77", "E76F51", "264653", "E9C46A", "2A9D8F", "8338EC"]
            } else {
                ["803D58", "BC6C25", "606C38", "DDA15E", "457B9D", "6D597A"]
            };
            for (dst, hex) in wb.theme_colors[4..10].iter_mut().zip(accents) {
                *dst = Color::from_hex(hex).unwrap();
            }
        }
        for st in wb
            .styles
            .iter_mut()
            .chain(wb.named_styles.iter_mut().map(|n| &mut n.style))
        {
            refresh(st, &wb.theme_colors, pair);
        }
        tracing::debug!(palette, pair, "changed workbook theme");
        Ok(())
    }
}
impl Workbook {
    fn ensure_normal(&mut self) {
        if self.named_styles.is_empty() {
            self.names_changed = true;
            self.named_styles.push(Named {
                name: "Normal".into(),
                builtin: Some(0),
                style: self.styles[0].clone(),
            });
        }
    }
    pub(crate) fn register_preset(&mut self, patch: &StylePatch) {
        let Some(st) = &patch.named else { return };
        let Some(name) = &st.named else { return };
        self.ensure_normal();
        if self.named_index(st).is_some() {
            return;
        }

        self.named_styles.push(Named {
            name: name.clone(),
            builtin: GALLERY.iter().find(|g| g.0 == &**name).map(|g| g.2),
            style: (**st).clone(),
        });
        self.names_changed = true;
    }
}

pub(crate) const THEME: &str = "xl/theme/theme1.xml";
pub(crate) const MIME: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
impl Workbook {
    pub(crate) fn theme_part(&self) -> Option<String> {
        if !self.theme_changed && (!self.names_changed || self.theme_xml.is_some()) {
            return self.theme_xml.as_deref().map(str::to_owned);
        }
        let ns = "http://schemas.openxmlformats.org/drawingml/2006/main";
        let mut colors = format!(r#"<a:clrScheme xmlns:a="{ns}" name="Jadawel">"#);
        for (idx, key) in [
            (1, "dk1"),
            (0, "lt1"),
            (3, "dk2"),
            (2, "lt2"),
            (4, "accent1"),
            (5, "accent2"),
            (6, "accent3"),
            (7, "accent4"),
            (8, "accent5"),
            (9, "accent6"),
            (10, "hlink"),
            (11, "folHlink"),
        ] {
            let c = self.theme_colors.get(idx)?;
            colors += &format!(
                r#"<a:{key}><a:srgbClr val="{:02X}{:02X}{:02X}"/></a:{key}>"#,
                c.r, c.g, c.b
            );
        }
        colors += "</a:clrScheme>";
        let &(major, minor, arab) = PAIRS.get(self.theme_pair)?;
        let mut fonts = format!(r#"<a:fontScheme xmlns:a="{ns}" name="{minor}">"#);
        for (kind, face) in [("major", major), ("minor", minor)] {
            fonts += &format!(
                r#"<a:{kind}Font><a:latin typeface="{face}"/><a:ea typeface=""/><a:cs typeface="{arab}"/><a:font script="Arab" typeface="{arab}"/></a:{kind}Font>"#
            );
        }
        fonts += "</a:fontScheme>";
        if let Some((xml, c, f)) = self.theme_xml.as_deref().and_then(|xml| {
            let doc = roxmltree::Document::parse(xml).ok()?;
            let elements = crate::keep::child(doc.root_element(), "themeElements")?;
            Some((
                xml,
                crate::keep::child(elements, "clrScheme")?.range(),
                crate::keep::child(elements, "fontScheme")?.range(),
            ))
        }) {
            let mut edits = crate::keep::Edits::new(xml);
            edits.replace(c, colors);
            edits.replace(f, fonts);
            return Some(edits.finish());
        }
        let solid = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#;
        let fills = solid.repeat(3);
        let lines = [6350, 12700, 19050]
            .map(|w| format!(r#"<a:ln w="{w}">{solid}</a:ln>"#))
            .concat();
        let effects = "<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3);
        Some(format!(
            r#"<a:theme xmlns:a="{ns}" name="Jadawel"><a:themeElements>{colors}{fonts}<a:fmtScheme name="Jadawel"><a:fillStyleLst>{fills}</a:fillStyleLst><a:lnStyleLst>{lines}</a:lnStyleLst><a:effectStyleLst>{effects}</a:effectStyleLst><a:bgFillStyleLst>{fills}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#
        ))
    }
}
