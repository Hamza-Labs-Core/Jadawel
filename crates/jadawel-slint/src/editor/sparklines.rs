// SPDX-License-Identifier: MPL-2.0
use super::*;
use jadawel_core::sparkline::{Kind, Style};

fn hex(c: Color) -> SharedString {
    format!("{:02X}{:02X}{:02X}", c.r, c.g, c.b).into()
}

impl Editor {
    pub(super) fn sync_sparkline(&self, w: &Window) {
        let current = self.current().sparkline(self.active());
        let default = Style::default();
        let (s, range) = current.unwrap_or((&default, ""));
        let note = current
            .map(|(s, f)| {
                let name = match (w.get_ui_rtl(), s.kind) {
                    (true, Kind::Line) => "خط مؤشر خطي",
                    (true, Kind::Column) => "خط مؤشر بالأعمدة",
                    (true, Kind::WinLoss) => "خط مؤشر للربح والخسارة",
                    (false, Kind::Line) => "Line sparkline",
                    (false, Kind::Column) => "Column sparkline",
                    (false, Kind::WinLoss) => "Win/loss sparkline",
                };
                format!("{name} {f}")
            })
            .unwrap_or_default();
        w.set_spark_note(note.into());
        w.set_spark_range(range.into());
        w.set_spark_weight(s.weight.to_string().into());
        w.set_spark_color(hex(s.series));
        w.set_spark_mark(hex(s.colors[5]));
        w.set_spark_high(s.markers[0]);
        w.set_spark_low(s.markers[1]);
        w.set_spark_first(s.markers[2]);
        w.set_spark_last(s.markers[3]);
        w.set_spark_negative(s.markers[4]);
        w.set_spark_all(s.markers[5]);
        w.set_spark_shared(s.shared_min && s.shared_max);
        w.set_spark_rtl(s.rtl);
    }
    pub(super) fn apply_sparkline(&mut self, w: &Window, arg: i32) -> Result<()> {
        let at = self.active();
        if arg == 3 {
            return self.session.clear_sparkline(self.sheet, at);
        }
        let bad = || {
            invalid(if w.get_ui_rtl() {
                "تحقق من اللون والسُمك."
            } else {
                "Check the RGB colours and weight."
            })
        };
        let kind = match arg {
            0 => Kind::Line,
            1 => Kind::Column,
            2 => Kind::WinLoss,
            _ => return Err(bad()),
        };
        let marker = format::parse_colour(&w.get_spark_mark()).ok_or_else(bad)?;
        let mut colors = self
            .current()
            .sparkline(at)
            .map(|(s, _)| s.colors)
            .unwrap_or_else(|| Style::default().colors);
        if colors[5] != marker {
            colors.fill(marker)
        }
        let style = Style {
            kind,
            series: format::parse_colour(&w.get_spark_color()).ok_or_else(bad)?,
            colors,
            weight: format::number(&w.get_spark_weight()).ok_or_else(bad)?,
            markers: [
                w.get_spark_high(),
                w.get_spark_low(),
                w.get_spark_first(),
                w.get_spark_last(),
                w.get_spark_negative(),
                w.get_spark_all(),
            ],
            shared_min: w.get_spark_shared(),
            shared_max: w.get_spark_shared(),
            rtl: w.get_spark_rtl(),
        };
        self.session
            .set_sparklines(self.sheet, at, &w.get_spark_range(), style)
    }
}
