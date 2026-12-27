// SPDX-License-Identifier: MPL-2.0
//! What a formatting rule says, in the way that people pick it.
use crate::model::{BorderEdge, BorderLineStyle, Color, MergedRange};
use crate::table::{DxfStyle, TableBorders};

/// Shown when a rule needs a value that is not there.
pub const VALUE_MESSAGE: &str = "Type a value for the rule.";
pub const NUMBER_MESSAGE: &str = "Type a number for the rule.";
/// Shown when it is not clear which number or date is meant.
pub const NUMBER_LIKE_MESSAGE: &str =
    "Write a number like 1234.5 and a date like 2026-12-31. For a text, start with an apostrophe (').";
pub const PERCENT_MESSAGE: &str = "Type a number from 0 to 100.";
pub const RANK_MESSAGE: &str = "Type a whole number from 1 to 1000.";
pub const PERCENT_RANK_MESSAGE: &str = "Type a whole number from 1 to 100.";
pub const FORMULA_MESSAGE: &str = "This formula does not work. Check it and try again.";
pub const OTHER_SHEET_MESSAGE: &str = "Use only cells of this sheet, without its name.";
pub const TEXT_LENGTH_MESSAGE: &str = "This text is too long. Excel allows 255 characters here.";
pub const TABLE_NAME_MESSAGE: &str = "Use cells such as A1 instead of the name of a table.";
/// For limits of color scales, data bars and icons.
pub const ABSOLUTE_MESSAGE: &str = "Use cells with $ here, such as $A$1.";
pub const LOOK_MESSAGE: &str = "Pick a format for the rule.";
pub const AREAS_MESSAGE: &str = "Type the cells of the rule, such as A1:B10.";
pub const PIVOT_MESSAGE: &str = "This rule belongs to a pivot table. Change it in Excel.";
pub const OTHER_RULE_MESSAGE: &str =
    "This kind of rule can only be moved or deleted here. Change it in Excel.";
pub const CLEAR_MESSAGE: &str =
    "A rule here cannot do without these cells. Change its cells or delete it.";
pub const TOO_MANY_MESSAGE: &str = "This sheet has too many formatting rules.";
pub const RULE_GONE_MESSAGE: &str = "This rule is not there any more.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    Greater,
    Less,
    Between,
    NotBetween,
    Equal,
    NotEqual,
    GreaterOrEqual,
    LessOrEqual,
}

impl Compare {
    pub const ALL: [Self; 8] = [
        Self::Greater,
        Self::Less,
        Self::Between,
        Self::NotBetween,
        Self::Equal,
        Self::NotEqual,
        Self::GreaterOrEqual,
        Self::LessOrEqual,
    ];

    pub fn needs_two(self) -> bool {
        matches!(self, Self::Between | Self::NotBetween)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Greater => "greaterThan",
            Self::Less => "lessThan",
            Self::Between => "between",
            Self::NotBetween => "notBetween",
            Self::Equal => "equal",
            Self::NotEqual => "notEqual",
            Self::GreaterOrEqual => "greaterThanOrEqual",
            Self::LessOrEqual => "lessThanOrEqual",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTest {
    Contains,
    NotContains,
    Begins,
    Ends,
}

impl TextTest {
    pub const ALL: [Self; 4] = [Self::Contains, Self::NotContains, Self::Begins, Self::Ends];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Yesterday,
    Today,
    Tomorrow,
    Last7Days,
    LastWeek,
    ThisWeek,
    NextWeek,
    LastMonth,
    ThisMonth,
    NextMonth,
}

impl Period {
    pub const ALL: [Self; 10] = [
        Self::Yesterday,
        Self::Today,
        Self::Tomorrow,
        Self::Last7Days,
        Self::LastWeek,
        Self::ThisWeek,
        Self::NextWeek,
        Self::LastMonth,
        Self::ThisMonth,
        Self::NextMonth,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Yesterday => "yesterday",
            Self::Today => "today",
            Self::Tomorrow => "tomorrow",
            Self::Last7Days => "last7Days",
            Self::LastWeek => "lastWeek",
            Self::ThisWeek => "thisWeek",
            Self::NextWeek => "nextWeek",
            Self::LastMonth => "lastMonth",
            Self::ThisMonth => "thisMonth",
            Self::NextMonth => "nextMonth",
        }
    }
}

/// Where a color, a bar or an icon starts. What is typed is a number, or a formula after
/// an equals sign.
#[derive(Debug, Clone, PartialEq)]
pub enum Limit {
    Lowest,
    Highest,
    /// Only for bars, which then start at zero unless there are values below it.
    Automatic,
    Number(String),
    Percent(String),
    Percentile(String),
}

/// What a rule looks for, or what it draws. Values are as people type them: a number, a
/// text, or a formula after an equals sign.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleTest {
    Compare(Compare, String, String),
    Text(TextTest, String),
    Date(Period),
    /// Whether the cells are blank, or are not.
    Blank(bool),
    Error(bool),
    /// More than once, or only once.
    Same(bool),
    Top {
        rank: u32,
        is_percent: bool,
        is_bottom: bool,
    },
    Average {
        is_above: bool,
        or_equal: bool,
        deviations: u32,
    },
    Formula(String),
    Scale(Vec<(Limit, Color)>),
    Bar {
        low: Limit,
        high: Limit,
        color: Color,
        negative: Color,
        axis: super::Axis,
        fades: bool,
        hides_value: bool,
        /// From an older version of Excel: from 10 to 90 percent of the cell, with no border
        /// and no axis.
        is_older: bool,
    },
    Icons {
        set: String,
        /// Where each icon after the first one starts, and whether with that value.
        limits: Vec<(Limit, bool)>,
        is_reversed: bool,
        hides_value: bool,
    },
    /// Something else, which stays as it is.
    Other,
}

impl RuleTest {
    /// Whether the rule gives cells a format. The others draw something of their own.
    pub fn has_format(&self) -> bool {
        !matches!(self, Self::Scale(_) | Self::Bar { .. } | Self::Icons { .. })
    }

    /// Icons that share the values evenly, as Excel starts them.
    pub fn icons(set: &str) -> Self {
        let count = super::set_icons(set).len();
        let limit = |at: usize| {
            let share = (at as f64 * 100. / count as f64).round();
            (Limit::Percent(share.to_string()), true)
        };
        Self::Icons {
            set: set.to_owned(),
            limits: (1..count).map(limit).collect(),
            is_reversed: false,
            hides_value: false,
        }
    }

    pub fn bar(color: Color) -> Self {
        Self::Bar {
            low: Limit::Automatic,
            high: Limit::Automatic,
            color,
            negative: Color::rgb(255, 0, 0),
            axis: super::Axis::Automatic,
            fades: false,
            hides_value: false,
            is_older: false,
        }
    }

    /// Colors from the lowest values to the highest.
    pub fn scale(colors: &[Color]) -> Self {
        let last = colors.len().saturating_sub(1);
        let limits = colors.iter().enumerate().map(|(at, color)| {
            let limit = match at {
                0 => Limit::Lowest,
                at if at == last => Limit::Highest,
                _ => Limit::Percentile("50".into()),
            };
            (limit, *color)
        });
        Self::Scale(limits.collect())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuleSpec {
    pub test: RuleTest,
    pub format: DxfStyle,
    /// The rules after it leave these cells alone.
    pub stop: bool,
}

/// A rule of a sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleInfo {
    pub id: usize,
    pub spec: RuleSpec,
    pub areas: Vec<MergedRange>,
    /// The cell that its formulas are written for.
    pub anchor: Option<(u32, u32)>,
    /// It belongs to a pivot table, and stays as it is.
    pub is_pivot: bool,
}

impl RuleInfo {
    /// Whether any part of this rule applies to the selected cells.
    pub fn intersects(&self, selection: &[MergedRange]) -> bool {
        self.areas.iter().any(|a| {
            selection.iter().any(|b| {
                a.start_row <= b.end_row
                    && b.start_row <= a.end_row
                    && a.start_col <= b.end_col
                    && b.start_col <= a.end_col
            })
        })
    }
}

/// The formats that Excel offers first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyLook {
    RedFillDarkText,
    YellowFillDarkText,
    GreenFillDarkText,
    RedFill,
    RedText,
    RedBorder,
}

impl ReadyLook {
    pub const ALL: [Self; 6] = [
        Self::RedFillDarkText,
        Self::YellowFillDarkText,
        Self::GreenFillDarkText,
        Self::RedFill,
        Self::RedText,
        Self::RedBorder,
    ];

    pub fn format(self) -> DxfStyle {
        let both = |fill, text| DxfStyle {
            fill_color: Some(fill),
            text_color: Some(text),
            ..DxfStyle::default()
        };
        let dark_red = Color::rgb(0x9C, 0, 0x06);
        match self {
            Self::RedFillDarkText => both(Color::rgb(0xFF, 0xC7, 0xCE), dark_red),
            Self::YellowFillDarkText => {
                both(Color::rgb(0xFF, 0xEB, 0x9C), Color::rgb(0x9C, 0x57, 0))
            }
            Self::GreenFillDarkText => both(Color::rgb(0xC6, 0xEF, 0xCE), Color::rgb(0, 0x61, 0)),
            Self::RedFill => DxfStyle {
                fill_color: Some(Color::rgb(0xFF, 0xC7, 0xCE)),
                ..DxfStyle::default()
            },
            Self::RedText => DxfStyle {
                text_color: Some(dark_red),
                ..DxfStyle::default()
            },
            Self::RedBorder => DxfStyle {
                borders: all_around(Some(BorderEdge {
                    style: BorderLineStyle::Thin,
                    color: Some(dark_red),
                })),
                ..DxfStyle::default()
            },
        }
    }
}

/// The same line on every side of a cell.
pub fn all_around(edge: Option<BorderEdge>) -> TableBorders {
    TableBorders {
        left: edge,
        right: edge,
        top: edge,
        bottom: edge,
        ..TableBorders::default()
    }
}
