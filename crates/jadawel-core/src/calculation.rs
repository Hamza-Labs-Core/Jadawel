// SPDX-License-Identifier: MPL-2.0
//! Workbook calculation options shared by the editor and file formats.
use roxmltree::Node;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Automatic,
    AutoNoTable,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Calculation {
    pub mode: Mode,
    pub iterate: bool,
    pub count: u32,
    pub delta: f64,
    pub full_precision: bool,
}
impl Default for Calculation {
    fn default() -> Self {
        Self {
            mode: Mode::Automatic,
            iterate: false,
            count: 100,
            delta: 0.001,
            full_precision: true,
        }
    }
}

impl Calculation {
    pub(crate) fn read(root: Node<'_, '_>) -> Self {
        let Some(n) = root.children().find(|n| n.has_tag_name("calcPr")) else {
            return Self::default();
        };
        Self {
            mode: match n.attribute("calcMode") {
                Some("manual") => Mode::Manual,
                Some("autoNoTable") => Mode::AutoNoTable,
                _ => Mode::Automatic,
            },
            iterate: matches!(n.attribute("iterate"), Some("1" | "true")),
            full_precision: !matches!(n.attribute("fullPrecision"), Some("0" | "false")),
            ..Self::limits(n.attribute("iterateCount"), n.attribute("iterateDelta"))
        }
    }
    pub(crate) fn limits(count: Option<&str>, delta: Option<&str>) -> Self {
        let mut c = Self::default();
        if let Some(n) = count.and_then(|v| v.parse().ok()).filter(|v| *v > 0) {
            c.count = n;
        }
        if let Some(d) = delta
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.)
        {
            c.delta = d;
        }
        c
    }
    pub(crate) fn attributes(self) -> [(&'static str, String); 5] {
        [
            (
                "calcMode",
                match self.mode {
                    Mode::Automatic => "auto",
                    Mode::AutoNoTable => "autoNoTable",
                    Mode::Manual => "manual",
                }
                .into(),
            ),
            ("iterate", u8::from(self.iterate).to_string()),
            ("iterateCount", self.count.to_string()),
            ("iterateDelta", self.delta.to_string()),
            ("fullPrecision", u8::from(self.full_precision).to_string()),
        ]
    }
    pub(crate) fn xml(self) -> String {
        let mut tag = String::from(r#"<calcPr fullCalcOnLoad="1""#);
        if self != Self::default() {
            for (k, v) in self.attributes() {
                use std::fmt::Write;
                write!(tag, r#" {k}="{v}""#).unwrap();
            }
        }
        tag.push_str("/>");
        tag
    }
}

use crate::model::{CellValue, Workbook};
impl Workbook {
    pub(crate) fn round_result(&self, (s, r, c): (usize, u32, u32), value: CellValue) -> CellValue {
        if !self.calculation.full_precision {
            if let CellValue::Number(n) = value {
                if let Some(code) = self.sheets[s]
                    .get_cell(r, c)
                    .and_then(|cell| self.format_code_for(cell.style_id))
                {
                    return CellValue::Number(crate::numfmt::as_shown(n, code));
                }
            }
        }
        value
    }
    pub(crate) fn round_inputs(&mut self) {
        if self.calculation.full_precision {
            return;
        }
        for s in 0..self.sheets.len() {
            let changes: Vec<_> = self.sheets[s]
                .cells
                .scan()
                .filter(|(_, cell)| {
                    cell.formula.is_none() && matches!(cell.value, CellValue::Number(_))
                })
                .filter_map(|(&(r, c), cell)| {
                    let rounded = self.round_result((s, r, c), cell.value.clone());
                    (rounded != cell.value).then_some(((r, c), rounded))
                })
                .collect();
            for (key, value) in changes {
                if let Some(cell) = self.sheets[s].cells.get_mut(&key) {
                    cell.value = value;
                }
            }
        }
    }
}
