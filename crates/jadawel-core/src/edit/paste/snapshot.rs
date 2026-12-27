// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::chart_parts::{empty_drawing, escape, open_root, reserved};
use crate::model::{DrawingAnchor, ImagePlaceholder};
use crate::picture::Picture;
use std::fmt::Write;

impl Clip {
    /// Freeze the copied results before rendering so references never recalculate at the destination.
    pub fn render_snapshot(
        &self,
        rtl: bool,
        transpose: bool,
        render: impl FnOnce(&Workbook, &crate::layout::Viewport) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        if self.too_large
            || self.rows > 1024
            || self.cols > 1024
            || u64::from(self.rows) * u64::from(self.cols) > 16384
        {
            return too_large();
        }
        let mut values = self.clone();
        values.keep_values();
        values.merges.clone_from(&self.merges);
        let mut session = EditSession::new_blank(rtl);
        session.paste_special(
            0,
            MergedRange::clamped(0, 0, 0, 0),
            &values,
            PasteOptions {
                transpose,
                ..Default::default()
            },
        )?;
        let sheet = &mut session.wb.sheets[0];
        if !transpose {
            for (i, &width) in self.widths.iter().enumerate() {
                sheet.columns.entry(i as u32).or_default().width_px = Some(width);
            }
        }
        let (rows, cols) = if transpose {
            (self.cols, self.rows)
        } else {
            (self.rows, self.cols)
        };
        let width = (0..cols).map(|c| sheet.col_width_px(c)).sum::<f32>().ceil();
        let height = (0..rows)
            .map(|r| sheet.row_height_px(r))
            .sum::<f32>()
            .ceil();
        if width > 8192. || height > 8192. || width * height > 16_000_000. {
            return too_large();
        }
        let view = crate::layout::Viewport {
            width,
            height,
            show_headers: false,
            selection: None,
            ..Default::default()
        };
        let png = render(session.workbook(), &view)?;
        let mut clip = self.clone();
        clip.snapshot = Some((png.into(), width as u32, height as u32));
        Ok(clip)
    }
}

impl EditSession {
    pub(super) fn paste_snapshot(
        &mut self,
        index: usize,
        target: MergedRange,
        clip: &Clip,
    ) -> Result<()> {
        let sheet = &self.wb.sheets[index];
        if clip.rows > 1024 || clip.cols > 256 || clip.rows * clip.cols > 16384 {
            return too_large();
        }
        let (bytes, width, height, ext, mime) = if let Some((png, w, h)) = &clip.snapshot {
            (png.clone(), *w, *h, "png", "image/png")
        } else {
            let (width, height) = (clip.cols * 112, clip.rows * 26);
            let mut svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect width="100%" height="100%" fill="white"/>"#
            );
            for r in 0..clip.rows {
                for c in 0..clip.cols {
                    let x = 112
                        * if sheet.right_to_left {
                            clip.cols - 1 - c
                        } else {
                            c
                        };
                    let y = r * 26;
                    let mut text = String::new();
                    let mut fill = String::from("white");
                    let mut ink = String::from("black");
                    let mut weight = "normal";
                    if let Some(cell) = clip.cells.get(&(r, c)) {
                        let style = &clip.styles[cell.style];
                        if style.font.bold {
                            weight = "bold";
                        }
                        if let Some(color) = style.fill.background {
                            fill = format!("#{}", crate::chart_parts::rgb(color));
                        }
                        if let Some(color) = style.font.color {
                            ink = format!("#{}", crate::chart_parts::rgb(color));
                        }
                        if let ClipContent::Value(value) =
                            header_text(cell, &clip.styles[cell.style], &self.wb).content
                        {
                            text = escape(
                                &value.to_plain_string().chars().take(80).collect::<String>(),
                            );
                        }
                    }
                    write!(svg,r#"<svg x="{x}" y="{y}" width="112" height="26"><rect width="112" height="26" fill="{fill}" stroke="lightgray"/><text x="5" y="18" font-size="14" fill="{ink}" font-weight="{weight}">{text}</text></svg>"#).unwrap();
                }
            }
            svg.push_str("</svg>");
            (
                Arc::<[u8]>::from(svg.into_bytes()),
                width,
                height,
                "svg",
                "image/svg+xml",
            )
        };
        let mut parts = sheet.drawing_parts.as_deref().cloned().unwrap_or_default();
        let (xml, rels) = empty_drawing();
        if parts.xml.is_empty() {
            parts.xml = xml.into();
            parts.rel_id = "rIdDrawing".into();
        }
        if parts.rels.is_empty() {
            parts.rels = rels.into();
        }
        let invalid =
            || JadawelError::MalformedContent("Cannot add a picture to this drawing.".into());
        let (head, tail, _) = open_root(&parts.xml).ok_or_else(invalid)?;
        let (rh, rt, prefix) = open_root(&parts.rels).ok_or_else(invalid)?;
        let used = reserved(&self.wb);
        let ids: HashSet<u32> = roxmltree::Document::parse(&parts.xml)
            .map_err(|_| invalid())?
            .descendants()
            .filter_map(|node| node.attribute("id")?.parse().ok())
            .collect();
        let rel_ids: HashSet<String> = roxmltree::Document::parse(&parts.rels)
            .map_err(|_| invalid())?
            .descendants()
            .filter_map(|node| node.attribute("Id").map(str::to_ascii_lowercase))
            .collect();
        let id = (1..u32::MAX)
            .find(|n| {
                !ids.contains(n)
                    && !rel_ids.contains(&format!("ridpaste{n}"))
                    && !used.contains(&format!("xl/media/paste{n}.{ext}"))
            })
            .ok_or_else(invalid)?;
        let path = format!("xl/media/paste{id}.{ext}");
        let (row, col) = (target.start_row, target.start_col);
        let (cx, cy) = (width * 9525, height * 9525);
        parts.xml=format!(r#"{head}<xdr:oneCellAnchor xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><xdr:from><xdr:col>{col}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:ext cx="{cx}" cy="{cy}"/><xdr:pic><xdr:nvPicPr><xdr:cNvPr id="{id}" name="Snapshot {id}"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="rIdPaste{id}"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic><xdr:clientData/></xdr:oneCellAnchor>{tail}"#).into();
        parts.rels=format!(r#"{rh}<{prefix}Relationship Id="rIdPaste{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/paste{id}.{ext}"/>{rt}"#).into();
        parts.files.insert(path.clone(), bytes.clone());
        parts.types.insert(format!("/{path}"), mime.into());
        self.edit_cells(&[], ArrayBudgetProjection::None, |wb| {
            if wb.drawing_change == DrawingChange::None {
                wb.drawing_change = DrawingChange::Rewritten;
            }
            let sheet = &mut wb.sheets[index];
            sheet.drawing_parts = Some(Arc::new(parts));
            sheet.images.push(ImagePlaceholder {
                name: format!("Snapshot {id}"),
                target_part: Some(path),
                picture: Some(Picture::new(bytes)),
                anchor: DrawingAnchor {
                    from_row: row,
                    from_col: col,
                    to_row: target.end_row,
                    to_col: target.end_col,
                    width_px: Some(width as f32),
                    height_px: Some(height as f32),
                    ..Default::default()
                },
                ..Default::default()
            });
        })?;
        Ok(())
    }
}
