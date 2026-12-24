// SPDX-License-Identifier: MPL-2.0
//! The icons that a rule puts in cells, by the names that files use.
use crate::model::Color;

/// What an icon looks like. It is drawn as lines and areas, so that it is sharp at any size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Turned by this many degrees to the right from pointing up.
    Arrow(u16),
    Flag,
    Disc,
    /// A disc in a dark frame.
    Lamp,
    Diamond,
    Warning,
    /// A mark, on a disc or without it.
    Check(bool),
    Exclamation(bool),
    Cross(bool),
    /// So many of four bars are filled.
    Bars(u8),
    /// So many quarters of a disc are filled.
    Quarters(u8),
    /// So many halves of a star are filled.
    Star(u8),
    Up,
    Dash,
    Down,
    /// So many of four boxes are filled.
    Boxes(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Icon {
    pub shape: Shape,
    pub color: Color,
    /// Its place in the rule, from 1 for the lowest values, and how many there are.
    pub place: (u8, u8),
}

const GREEN: Color = Color::rgb(56, 158, 92);
const YELLOW: Color = Color::rgb(230, 172, 36);
const RED: Color = Color::rgb(214, 73, 62);
const GRAY: Color = Color::rgb(125, 130, 138);
const PINK: Color = Color::rgb(238, 156, 146);
const BLACK: Color = Color::rgb(52, 56, 62);
const BLUE: Color = Color::rgb(72, 126, 190);

/// The sets that a rule can be given. Three more need the newer form of a rule, which is
/// only read.
pub const SETS: [&str; 17] = [
    "3Arrows",
    "3ArrowsGray",
    "4Arrows",
    "4ArrowsGray",
    "5Arrows",
    "5ArrowsGray",
    "3TrafficLights1",
    "3TrafficLights2",
    "4TrafficLights",
    "4RedToBlack",
    "3Signs",
    "3Symbols",
    "3Symbols2",
    "3Flags",
    "4Rating",
    "5Rating",
    "5Quarters",
];

/// The icons of a set, from the lowest values to the highest.
pub fn set_icons(set: &str) -> Vec<(Shape, Color)> {
    let all = 0..len(set).unwrap_or(0);
    all.filter_map(|index| icon(set, index)).collect()
}

/// How many icons a set has.
pub(super) fn len(set: &str) -> Option<usize> {
    let known = [
        "3Arrows",
        "3ArrowsGray",
        "3Flags",
        "3TrafficLights1",
        "3TrafficLights2",
        "3Signs",
        "3Symbols",
        "3Symbols2",
        "3Stars",
        "3Triangles",
        "4Arrows",
        "4ArrowsGray",
        "4RedToBlack",
        "4Rating",
        "4TrafficLights",
        "5Arrows",
        "5ArrowsGray",
        "5Rating",
        "5Quarters",
        "5Boxes",
    ];
    known
        .contains(&set)
        .then(|| usize::from(set.as_bytes()[0] - b'0'))
}

/// An icon of a set, from 0 for the lowest values.
pub(super) fn icon(set: &str, index: usize) -> Option<(Shape, Color)> {
    use Shape::*;
    let count = len(set)?;
    if index >= count {
        return None;
    }
    let step = index as u8;
    let three = [RED, YELLOW, GREEN];
    Some(match set {
        "3Arrows" => (Arrow([180, 90, 0][index]), three[index]),
        "3ArrowsGray" => (Arrow([180, 90, 0][index]), GRAY),
        "4Arrows" => (
            Arrow([180, 135, 45, 0][index]),
            [RED, YELLOW, YELLOW, GREEN][index],
        ),
        "4ArrowsGray" => (Arrow([180, 135, 45, 0][index]), GRAY),
        "5Arrows" => (
            Arrow([180, 135, 90, 45, 0][index]),
            [RED, YELLOW, YELLOW, YELLOW, GREEN][index],
        ),
        "5ArrowsGray" => (Arrow([180, 135, 90, 45, 0][index]), GRAY),
        "3Flags" => (Flag, three[index]),
        "3TrafficLights1" => (Disc, three[index]),
        "3TrafficLights2" => (Lamp, three[index]),
        "4TrafficLights" => (Disc, [BLACK, RED, YELLOW, GREEN][index]),
        "4RedToBlack" => (Disc, [BLACK, GRAY, PINK, RED][index]),
        "3Signs" => ([Diamond, Warning, Disc][index], three[index]),
        "3Symbols" => (
            [Cross(true), Exclamation(true), Check(true)][index],
            three[index],
        ),
        "3Symbols2" => (
            [Cross(false), Exclamation(false), Check(false)][index],
            three[index],
        ),
        "3Stars" => (Star(step), YELLOW),
        "3Triangles" => ([Down, Dash, Up][index], three[index]),
        "4Rating" => (Bars(step + 1), BLUE),
        "5Rating" => (Bars(step), BLUE),
        "5Quarters" => (Quarters(step), BLACK),
        _ => (Boxes(step), BLUE),
    })
}
