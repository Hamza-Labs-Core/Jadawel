// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::chart_parts::{escape, reserved};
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
        let (bytes, width, height, ext) = if let Some((png, w, h)) = &clip.snapshot {
            (png.clone(), *w, *h, "png")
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
            (Arc::<[u8]>::from(svg.into_bytes()), width, height, "svg")
        };
        // Use the same anchor order and media allocation as Insert Picture.
        let mut image = ImagePlaceholder {
            name: format!("Snapshot {}", sheet.images.len() + 1),
            target_part: Some(format!("snapshot.{ext}")),
            picture: Some(Picture::new(bytes)),
            anchor: DrawingAnchor {
                from_row: target.start_row,
                from_col: target.start_col,
                to_row: target.end_row,
                to_col: target.end_col,
                width_px: Some(width as f32),
                height_px: Some(height as f32),
                ..Default::default()
            },
            ..Default::default()
        };
        let (at, parts) = crate::chart_edit::worksheet_pictures::append(
            &self.wb,
            sheet,
            &mut reserved(&self.wb),
            std::iter::once(&mut image),
        )?;
        if at > sheet.images.len() {
            return refuse("Cannot add a picture to this drawing.");
        }
        self.edit_cells(&[], ArrayBudgetProjection::None, |wb| {
            if wb.drawing_change == DrawingChange::None {
                wb.drawing_change = DrawingChange::Rewritten;
            }
            let sheet = &mut wb.sheets[index];
            sheet.drawing_parts = Some(Arc::new(parts));
            sheet.images.insert(at, image);
        })?;
        Ok(())
    }
}
