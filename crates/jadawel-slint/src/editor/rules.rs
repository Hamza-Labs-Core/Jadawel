// SPDX-License-Identifier: MPL-2.0
//! The pane for conditional formatting: the rules of the sheet, and the form for one.
use super::format::shown;
use super::*;
use crate::{RuleField, RuleForm, RulePoint, RuleRow, RuleToggle, TableTile};
use jadawel_core::model::{
    BorderEdge, BorderLineStyle, Cell, ColumnSpec, MergedRange, RowSpec, Workbook, MIN_CELL_SIZE_PX,
};
use jadawel_core::rules::*;
use jadawel_core::table::DxfStyle;
use jadawel_core::{read_rule_areas, rule_areas_text, SourceFormat};

/// More rules than this are counted, but not listed.
const LISTED: usize = 200;

// Excel built-ins. An empty choice inherits the underlying cell's number format.
const NUMBER_FORMATS: [(u32, &str); 6] = [
    (1, "0"),
    (2, "0.00"),
    (3, "#,##0"),
    (4, "#,##0.00"),
    (9, "0%"),
    (10, "0.00%"),
];
/// The size of the pictures, in logical pixels.
const ROW_PICTURE: (f32, f32) = (56., 22.);
const CHOICE_PICTURE: (f32, f32) = (97., 22.);
const PREVIEW: (f32, f32) = (216., 28.);

/// The kinds of rules, in the order of the list.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Compare,
    Text,
    Date,
    Blank,
    Same,
    Top,
    Average,
    Scale,
    Bar,
    Icons,
    Formula,
}

const KINDS: [Kind; 11] = [
    Kind::Compare,
    Kind::Text,
    Kind::Date,
    Kind::Blank,
    Kind::Same,
    Kind::Top,
    Kind::Average,
    Kind::Scale,
    Kind::Bar,
    Kind::Icons,
    Kind::Formula,
];

const RED: Color = Color::rgb(0xF8, 0x69, 0x6B);
const YELLOW: Color = Color::rgb(0xFF, 0xEB, 0x84);
const GREEN: Color = Color::rgb(0x63, 0xBE, 0x7B);
const BLUE: Color = Color::rgb(0x5A, 0x8A, 0xC6);
const WHITE: Color = Color::rgb(255, 255, 255);

/// From the lowest values to the highest.
const SCALES: [&[Color]; 8] = [
    &[RED, YELLOW, GREEN],
    &[GREEN, YELLOW, RED],
    &[RED, WHITE, GREEN],
    &[RED, WHITE, BLUE],
    &[WHITE, GREEN],
    &[WHITE, RED],
    &[WHITE, BLUE],
    &[YELLOW, GREEN],
];

const BARS: [Color; 6] = [
    Color::rgb(0x63, 0x8E, 0xC6),
    Color::rgb(0x63, 0xC3, 0x84),
    Color::rgb(0xFF, 0x55, 0x5A),
    Color::rgb(0xFF, 0xB6, 0x28),
    Color::rgb(0x00, 0x8A, 0xEF),
    Color::rgb(0xD6, 0x00, 0x7B),
];

fn average(is_above: bool, or_equal: bool, deviations: u32) -> RuleTest {
    RuleTest::Average {
        is_above,
        or_equal,
        deviations,
    }
}

fn averages() -> [RuleTest; 10] {
    [
        average(true, false, 0),
        average(false, false, 0),
        average(true, true, 0),
        average(false, true, 0),
        average(true, false, 1),
        average(false, false, 1),
        average(true, false, 2),
        average(false, false, 2),
        average(true, false, 3),
        average(false, false, 3),
    ]
}

/// A value inside a sentence, which keeps its own direction.
pub(super) fn apart(text: &str) -> String {
    format!("\u{2068}{text}\u{2069}")
}

impl Kind {
    fn of(test: &RuleTest) -> Option<Self> {
        Some(match test {
            RuleTest::Compare(..) => Self::Compare,
            RuleTest::Text(..) => Self::Text,
            RuleTest::Date(_) => Self::Date,
            RuleTest::Blank(_) | RuleTest::Error(_) => Self::Blank,
            RuleTest::Same(_) => Self::Same,
            RuleTest::Top { .. } => Self::Top,
            RuleTest::Average { .. } => Self::Average,
            RuleTest::Scale(_) => Self::Scale,
            RuleTest::Bar { .. } => Self::Bar,
            RuleTest::Icons { .. } => Self::Icons,
            RuleTest::Formula(_) => Self::Formula,
            RuleTest::Other => return None,
        })
    }

    fn name(self, ar: bool) -> &'static str {
        let (english, arabic) = match self {
            Self::Compare => ("Compare values", "مقارنة القيم"),
            Self::Text => ("Text in the cell", "نص في الخلية"),
            Self::Date => ("Dates", "التواريخ"),
            Self::Blank => ("Blanks and errors", "الفراغات والأخطاء"),
            Self::Same => ("Duplicate values", "القيم المكررة"),
            Self::Top => ("Top and bottom", "الأعلى والأدنى"),
            Self::Average => ("Above or below average", "فوق المتوسط أو تحته"),
            Self::Scale => ("Color scale", "تدرّج لوني"),
            Self::Bar => ("Data bars", "أشرطة البيانات"),
            Self::Icons => ("Icons", "أيقونات"),
            Self::Formula => ("Formula", "صيغة"),
        };
        if ar {
            arabic
        } else {
            english
        }
    }

    /// The rule that the form starts with.
    fn start(self) -> RuleTest {
        match self {
            Self::Compare => RuleTest::Compare(Compare::Greater, String::new(), String::new()),
            Self::Text => RuleTest::Text(TextTest::Contains, String::new()),
            Self::Date => RuleTest::Date(Period::Today),
            Self::Blank => RuleTest::Blank(true),
            Self::Same => RuleTest::Same(true),
            Self::Top => RuleTest::Top {
                rank: 10,
                is_percent: false,
                is_bottom: false,
            },
            Self::Average => average(true, false, 0),
            Self::Scale => RuleTest::scale(SCALES[0]),
            Self::Bar => RuleTest::bar(BARS[0]),
            Self::Icons => RuleTest::icons(SETS[0]),
            Self::Formula => RuleTest::Formula("=".into()),
        }
    }

    /// The choices of the form, each with the rule that it makes out of `now`.
    fn choices(self, now: &RuleTest, ar: bool) -> Vec<(String, RuleTest)> {
        let name = |(english, arabic): (&str, &str)| if ar { arabic } else { english }.to_owned();
        match self {
            Self::Compare => {
                let (one, two) = match now {
                    RuleTest::Compare(_, one, two) => (one.clone(), two.clone()),
                    _ => Default::default(),
                };
                let make = |c| {
                    (
                        name(compare(c)),
                        RuleTest::Compare(c, one.clone(), two.clone()),
                    )
                };
                Compare::ALL.map(make).into()
            }
            Self::Text => {
                let text = match now {
                    RuleTest::Text(_, text) => text.clone(),
                    _ => String::new(),
                };
                let make = |t| (name(text_test(t)), RuleTest::Text(t, text.clone()));
                TextTest::ALL.map(make).into()
            }
            Self::Date => Period::ALL
                .map(|p| (name(period(p)), RuleTest::Date(p)))
                .into(),
            Self::Blank => [
                RuleTest::Blank(true),
                RuleTest::Blank(false),
                RuleTest::Error(true),
                RuleTest::Error(false),
            ]
            .map(|test| (describe(&test, ar), test))
            .into(),
            Self::Same => [true, false]
                .map(|same| (describe(&RuleTest::Same(same), ar), RuleTest::Same(same)))
                .into(),
            Self::Top => {
                let rank = match now {
                    RuleTest::Top { rank, .. } => *rank,
                    _ => 10,
                };
                [
                    (("Top items", "أعلى القيم"), false, false),
                    (("Bottom items", "أدنى القيم"), false, true),
                    (("Top percent", "أعلى نسبة مئوية"), true, false),
                    (("Bottom percent", "أدنى نسبة مئوية"), true, true),
                ]
                .map(|(names, is_percent, is_bottom)| {
                    let test = RuleTest::Top {
                        rank,
                        is_percent,
                        is_bottom,
                    };
                    (name(names), test)
                })
                .into()
            }
            Self::Average => averages().map(|test| (describe(&test, ar), test)).into(),
            Self::Scale => {
                let make = |colors: &&[Color]| (scale_name(colors, ar), RuleTest::scale(colors));
                SCALES.iter().map(make).collect()
            }
            Self::Bar => {
                let names = [
                    ("Blue", "أزرق"),
                    ("Green", "أخضر"),
                    ("Red", "أحمر"),
                    ("Orange", "برتقالي"),
                    ("Light blue", "أزرق فاتح"),
                    ("Purple", "بنفسجي"),
                ];
                let make = |(names, color): ((&str, &str), Color)| {
                    let mut test = now.clone();
                    if let RuleTest::Bar { color: old, .. } = &mut test {
                        *old = color;
                    }
                    (name(names), test)
                };
                names.into_iter().zip(BARS).map(make).collect()
            }
            Self::Icons => {
                let make = |set: &str| {
                    let mut test = RuleTest::icons(set);
                    if let (
                        RuleTest::Icons {
                            limits,
                            is_reversed,
                            hides_value,
                            ..
                        },
                        RuleTest::Icons {
                            limits: old,
                            is_reversed: reversed,
                            hides_value: hides,
                            ..
                        },
                    ) = (&mut test, now)
                    {
                        // What was typed stays while there are as many icons.
                        if limits.len() == old.len() {
                            limits.clone_from(old);
                        }
                        (*is_reversed, *hides_value) = (*reversed, *hides);
                    }
                    (name(set_name(set)), test)
                };
                SETS.map(make).into()
            }
            Self::Formula => Vec::new(),
        }
    }
}

pub(super) fn compare(compare: Compare) -> (&'static str, &'static str) {
    match compare {
        Compare::Greater => ("Greater than", "أكبر من"),
        Compare::Less => ("Less than", "أصغر من"),
        Compare::Between => ("Between", "بين"),
        Compare::NotBetween => ("Not between", "ليس بين"),
        Compare::Equal => ("Equal to", "يساوي"),
        Compare::NotEqual => ("Not equal to", "لا يساوي"),
        Compare::GreaterOrEqual => ("Greater than or equal to", "أكبر من أو يساوي"),
        Compare::LessOrEqual => ("Less than or equal to", "أصغر من أو يساوي"),
    }
}

fn text_test(test: TextTest) -> (&'static str, &'static str) {
    match test {
        TextTest::Contains => ("Contains", "يحتوي على"),
        TextTest::NotContains => ("Does not contain", "لا يحتوي على"),
        TextTest::Begins => ("Begins with", "يبدأ بـ"),
        TextTest::Ends => ("Ends with", "ينتهي بـ"),
    }
}

fn period(period: Period) -> (&'static str, &'static str) {
    match period {
        Period::Yesterday => ("Yesterday", "أمس"),
        Period::Today => ("Today", "اليوم"),
        Period::Tomorrow => ("Tomorrow", "غدًا"),
        Period::Last7Days => ("Last 7 days", "آخر 7 أيام"),
        Period::LastWeek => ("Last week", "الأسبوع الماضي"),
        Period::ThisWeek => ("This week", "هذا الأسبوع"),
        Period::NextWeek => ("Next week", "الأسبوع القادم"),
        Period::LastMonth => ("Last month", "الشهر الماضي"),
        Period::ThisMonth => ("This month", "هذا الشهر"),
        Period::NextMonth => ("Next month", "الشهر القادم"),
    }
}

fn set_name(set: &str) -> (&'static str, &'static str) {
    match set {
        "3Arrows" => ("3 arrows", "3 أسهم"),
        "3ArrowsGray" => ("3 gray arrows", "3 أسهم رمادية"),
        "4Arrows" => ("4 arrows", "4 أسهم"),
        "4ArrowsGray" => ("4 gray arrows", "4 أسهم رمادية"),
        "5Arrows" => ("5 arrows", "5 أسهم"),
        "5ArrowsGray" => ("5 gray arrows", "5 أسهم رمادية"),
        "3TrafficLights1" => ("3 traffic lights", "3 إشارات ضوئية"),
        "3TrafficLights2" => ("3 framed traffic lights", "3 إشارات ضوئية بإطار"),
        "4TrafficLights" => ("4 traffic lights", "4 إشارات ضوئية"),
        "4RedToBlack" => ("Red to black", "من الأحمر إلى الأسود"),
        "3Signs" => ("3 signs", "3 علامات"),
        "3Symbols" => ("3 marks in circles", "3 رموز داخل دوائر"),
        "3Symbols2" => ("3 marks", "3 رموز"),
        "3Flags" => ("3 flags", "3 أعلام"),
        "4Rating" => ("4 ratings", "4 مستويات"),
        "5Rating" => ("5 ratings", "5 مستويات"),
        "3Stars" => ("3 stars", "٣ نجوم"),
        "3Triangles" => ("3 triangles", "٣ مثلثات"),
        "5Boxes" => ("5 boxes", "٥ مربعات"),
        "5Quarters" => ("5 quarters", "5 أرباع"),
        _ => ("Icons", "أيقونات"),
    }
}

fn look_name(look: ReadyLook) -> (&'static str, &'static str) {
    match look {
        ReadyLook::RedFillDarkText => ("Red fill, dark red text", "تعبئة حمراء ونص أحمر داكن"),
        ReadyLook::YellowFillDarkText => {
            ("Yellow fill, dark yellow text", "تعبئة صفراء ونص أصفر داكن")
        }
        ReadyLook::GreenFillDarkText => {
            ("Green fill, dark green text", "تعبئة خضراء ونص أخضر داكن")
        }
        ReadyLook::RedFill => ("Red fill", "تعبئة حمراء"),
        ReadyLook::RedText => ("Red text", "نص أحمر"),
        ReadyLook::RedBorder => ("Red border", "حدود حمراء"),
    }
}

fn scale_name(colors: &[Color], ar: bool) -> String {
    let name = |color: &Color| match *color {
        RED => ("Red", "أحمر"),
        YELLOW => ("Yellow", "أصفر"),
        GREEN => ("Green", "أخضر"),
        BLUE => ("Blue", "أزرق"),
        _ => ("White", "أبيض"),
    };
    let names = colors.iter().map(|color| {
        let (english, arabic) = name(color);
        if ar {
            arabic
        } else {
            english
        }
    });
    names.collect::<Vec<_>>().join(" – ")
}

/// A rule in a few words.
fn describe(test: &RuleTest, ar: bool) -> String {
    let pick = |(english, arabic): (&'static str, &'static str)| if ar { arabic } else { english };
    let plain = match test {
        RuleTest::Compare(kind, one, two) => {
            let name = pick(compare(*kind));
            let and = if ar { "و" } else { "and " };
            return match kind.needs_two() {
                true => format!("{name} {} {and}{}", apart(one), apart(two)),
                false => format!("{name} {}", apart(one)),
            };
        }
        RuleTest::Text(kind, text) => {
            return format!("{} {}", pick(text_test(*kind)), apart(text));
        }
        RuleTest::Date(when) => pick(period(*when)),
        RuleTest::Blank(true) => pick(("Blank cells", "الخلايا الفارغة")),
        RuleTest::Blank(false) => pick(("Cells that are not blank", "الخلايا غير الفارغة")),
        RuleTest::Error(true) => pick(("Cells with errors", "الخلايا التي فيها أخطاء")),
        RuleTest::Error(false) => pick(("Cells without errors", "الخلايا التي بلا أخطاء")),
        RuleTest::Same(true) => pick(("Duplicate values", "القيم المكررة")),
        RuleTest::Same(false) => pick(("Unique values", "القيم الفريدة")),
        RuleTest::Top {
            rank,
            is_percent,
            is_bottom,
        } => {
            let sign = if *is_percent { "%" } else { "" };
            let name = match is_bottom {
                false => pick(("Top", "أعلى")),
                true => pick(("Bottom", "أدنى")),
            };
            return format!("{name} {}", apart(&format!("{rank}{sign}")));
        }
        RuleTest::Average {
            is_above,
            or_equal,
            deviations: 0,
        } => match (is_above, or_equal) {
            (true, false) => pick(("Above average", "فوق المتوسط")),
            (false, false) => pick(("Below average", "تحت المتوسط")),
            (true, true) => pick(("Average or above", "المتوسط أو فوقه")),
            (false, true) => pick(("Average or below", "المتوسط أو تحته")),
        },
        RuleTest::Average {
            is_above,
            deviations,
            ..
        } => {
            let side = match is_above {
                true => pick(("above average", "فوق المتوسط")),
                false => pick(("below average", "تحت المتوسط")),
            };
            return match (ar, deviations) {
                (false, 1) => format!("1 standard deviation {side}"),
                (false, n) => format!("{n} standard deviations {side}"),
                (true, 1) => format!("{side} بانحراف معياري واحد"),
                (true, 2) => format!("{side} بانحرافين معياريين"),
                (true, n) => format!("{side} بمقدار {n} انحرافات معيارية"),
            };
        }
        RuleTest::Formula(formula) => return apart(formula),
        RuleTest::Scale(_) => Kind::Scale.name(ar),
        RuleTest::Bar { .. } => Kind::Bar.name(ar),
        RuleTest::Icons { set, .. } => pick(set_name(set)),
        RuleTest::Other => pick(("A rule from another app", "قاعدة من تطبيق آخر")),
    };
    plain.to_owned()
}

/// A kind of limit without its value.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Lowest,
    Highest,
    Automatic,
    Number,
    Percent,
    Percentile,
    Formula,
}

impl At {
    fn of(limit: &Limit) -> Self {
        match limit {
            Limit::Lowest => Self::Lowest,
            Limit::Highest => Self::Highest,
            Limit::Automatic => Self::Automatic,
            Limit::Number(value) if value.trim_start().starts_with('=') => Self::Formula,
            Limit::Number(_) => Self::Number,
            Limit::Percent(_) => Self::Percent,
            Limit::Percentile(_) => Self::Percentile,
        }
    }

    fn name(self, ar: bool) -> &'static str {
        let (english, arabic) = match self {
            Self::Lowest => ("Lowest", "أدنى قيمة"),
            Self::Highest => ("Highest", "أعلى قيمة"),
            Self::Automatic => ("Automatic", "تلقائي"),
            Self::Formula => ("Formula", "صيغة"),
            Self::Number => ("Number", "رقم"),
            Self::Percent => ("Percent", "نسبة مئوية"),
            Self::Percentile => ("Percentile", "مئين"),
        };
        if ar {
            arabic
        } else {
            english
        }
    }

    fn with(self, old: &Limit) -> Limit {
        let value = value_of(old)
            .trim_start()
            .trim_start_matches('=')
            .to_owned();
        match self {
            Self::Lowest => Limit::Lowest,
            Self::Highest => Limit::Highest,
            Self::Automatic => Limit::Automatic,
            Self::Formula => Limit::Number(format!("={value}")),
            Self::Number => Limit::Number(value),
            Self::Percent => Limit::Percent(value),
            Self::Percentile => Limit::Percentile(value),
        }
    }
}

fn value_of(limit: &Limit) -> &str {
    match limit {
        Limit::Number(text) | Limit::Percent(text) | Limit::Percentile(text) => text,
        _ => "",
    }
}

fn typed_value(limit: &mut Limit) -> Option<&mut String> {
    match limit {
        Limit::Number(text) | Limit::Percent(text) | Limit::Percentile(text) => Some(text),
        _ => None,
    }
}

const TYPED: [At; 4] = [At::Number, At::Percent, At::Percentile, At::Formula];

/// The kinds as the list shows them: up to two of its own, and then those with a value.
fn slots(kinds: &[At]) -> [Option<At>; 6] {
    let own = &kinds[..kinds.len() - TYPED.len()];
    let [number, percent, percentile, formula] = TYPED.map(Some);
    let own = |at: usize| own.get(at).copied();
    [own(0), own(1), number, percent, percentile, formula]
}

/// The limits of a rule, and what each one can be.
fn limits(test: &mut RuleTest) -> Vec<(&mut Limit, Vec<At>)> {
    let with = |first: &[At]| [first, &TYPED].concat();
    match test {
        RuleTest::Scale(points) => {
            let last = points.len() - 1;
            let each = points.iter_mut().enumerate();
            each.map(|(at, (limit, _))| match at {
                0 => (limit, with(&[At::Lowest])),
                at if at == last => (limit, with(&[At::Highest])),
                _ => (limit, with(&[])),
            })
            .collect()
        }
        RuleTest::Bar { low, high, .. } => vec![
            (low, with(&[At::Automatic, At::Lowest])),
            (high, with(&[At::Automatic, At::Highest])),
        ],
        // The highest icon comes first, as in Excel.
        RuleTest::Icons { limits, .. } => {
            let each = limits.iter_mut().rev();
            each.map(|(limit, _)| (limit, with(&[]))).collect()
        }
        _ => Vec::new(),
    }
}

/// The form for a rule, while it is open.
#[derive(Clone)]
pub(super) struct Form {
    /// The rule that is changed. A new one has none yet.
    id: Option<usize>,
    kind: Kind,
    spec: RuleSpec,
    cells: String,
    /// The cells are the selected ones until somebody types others.
    follows: bool,
    /// The revision and the sheet that it is for.
    of: (u64, usize),
    /// The rule before it was changed.
    was: Option<RuleInfo>,
    /// How many cells or percent, as it is typed.
    rank: Option<String>,
    /// The rule and its cells when the form came up.
    opened: (RuleSpec, String),
}

impl Form {
    /// Somebody changed it, and it waits for its button.
    fn is_changed(&self) -> bool {
        self.spec != self.opened.0 || (!self.follows && self.cells != self.opened.1)
    }
}

/// What was drawn for the rules in the list.
type Pictures = Vec<(RuleSpec, Image)>;

/// The open pane.
#[derive(Default)]
pub(super) struct Pane {
    form: Option<Form>,
    selection: Option<Vec<MergedRange>>,
    /// What the list shows: the revision, the sheet, the language and the page.
    listed: Option<(u64, usize, bool, bool, i32)>,
    /// The pictures of the list, and the page and direction that they are for.
    drawn: (Option<(bool, bool, i32)>, Pictures),
}

/// Put new rows in a model and keep those that are there, so that a field which has the
/// keyboard does not lose it.
pub(super) fn fill<T: Clone + PartialEq + 'static>(
    model: &ModelRc<T>,
    rows: Vec<T>,
) -> Option<ModelRc<T>> {
    let Some(list) = model.as_any().downcast_ref::<VecModel<T>>() else {
        return Some(ModelRc::from(Rc::new(VecModel::from(rows))));
    };
    while list.row_count() > rows.len() {
        list.remove(list.row_count() - 1);
    }
    for (at, row) in rows.into_iter().enumerate() {
        match list.row_data(at) {
            Some(old) if old == row => {}
            Some(_) => list.set_row_data(at, row),
            None => list.push(row),
        }
    }
    None
}

fn text_of(form: &Form) -> Vec<String> {
    match &form.spec.test {
        RuleTest::Top { .. } if form.rank.is_some() => form.rank.iter().cloned().collect(),
        RuleTest::Compare(kind, one, two) if kind.needs_two() => vec![one.clone(), two.clone()],
        RuleTest::Compare(_, one, _) => vec![one.clone()],
        RuleTest::Text(_, text) | RuleTest::Formula(text) => vec![text.clone()],
        RuleTest::Top { rank, .. } if *rank == 0 => vec![String::new()],
        RuleTest::Top { rank, .. } => vec![rank.to_string()],
        _ => Vec::new(),
    }
}

fn field_names(test: &RuleTest, ar: bool) -> Vec<&'static str> {
    let names: &[(&str, &str)] = match test {
        RuleTest::Compare(kind, ..) if kind.needs_two() => &[("From", "من"), ("To", "إلى")],
        RuleTest::Compare(..) => &[("Value or formula", "قيمة أو صيغة")],
        RuleTest::Text(..) => &[("Text", "النص")],
        RuleTest::Formula(_) => &[("Formula that is true", "صيغة نتيجتها TRUE")],
        RuleTest::Top {
            is_percent: true, ..
        } => &[("Percent", "النسبة المئوية")],
        RuleTest::Top { .. } => &[("How many", "العدد")],
        _ => &[],
    };
    let pick =
        |(english, arabic): &(&'static str, &'static str)| if ar { *arabic } else { *english };
    names.iter().map(pick).collect()
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<RuleForm>();
    let weak = win.as_weak();
    let model = editor.clone();
    form.on_run(move |kind, index, value| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        // A letter in a field changes nothing else.
        if e.type_in_form(&kind, index, &value) {
            w.global::<RuleForm>().set_message("".into());
            return true;
        }
        if matches!(kind.as_str(), "show" | "cancel" | "scope") {
            // Nothing in the workbook changes, and somebody may be typing in a cell.
            match kind.as_str() {
                "show" => e.rules.listed = None,
                "scope" => {
                    let pane = w.global::<RuleForm>();
                    pane.set_selection_only(!pane.get_selection_only());
                    e.rules.listed = None;
                }
                _ => e.rules.form = None,
            }
            w.global::<RuleForm>().set_message("".into());
            e.sync_rules(&w);
            return true;
        }
        let result = e.run_rules(&w, &kind, index);
        w.global::<RuleForm>().set_message(match &result {
            Err(error) => editor_error(error, w.get_ui_rtl()).into(),
            Ok(()) => "".into(),
        });
        e.finish(&w, result)
    });
}

impl Editor {
    /// The form has something that waits for its button. Then it shows, for what there is to
    /// say about it.
    pub(super) fn brings_changed_rule(&mut self, w: &Window) -> bool {
        if !w.global::<RuleForm>().get_open() || !self.has_changed_rule() {
            return false;
        }
        w.set_inspector_open(true);
        // The rule may be gone by now.
        self.sync_rules(w);
        self.has_changed_rule()
    }

    /// Somebody changed the rule in the form, and it waits for its button.
    pub(super) fn has_changed_rule(&self) -> bool {
        self.rules.form.as_ref().is_some_and(Form::is_changed)
    }

    fn form(&mut self) -> Option<&mut Form> {
        self.rules.form.as_mut()
    }

    /// Keep what is typed. `false` when it is something else to do.
    fn type_in_form(&mut self, kind: &str, index: i32, value: &str) -> bool {
        let Some(form) = self.form() else {
            return false;
        };
        let index = index as usize;
        match kind {
            "cells" => {
                form.cells = value.to_owned();
                form.follows = false;
            }
            "field" => match &mut form.spec.test {
                RuleTest::Compare(_, one, two) => {
                    *(if index == 0 { one } else { two }) = value.to_owned();
                }
                RuleTest::Text(_, text) | RuleTest::Formula(text) => *text = value.to_owned(),
                RuleTest::Top { rank, .. } => {
                    let typed = typed_number(value, crate::region::region())
                        .filter(|n| n.fract() == 0. && *n > 0.);
                    *rank = typed.map_or(0, |n| n as u32);
                    form.rank = Some(value.to_owned());
                }
                _ => {}
            },
            "limit" => {
                let mut limits = limits(&mut form.spec.test);
                let limit = limits.get_mut(index).map(|(limit, _)| &mut **limit);
                if let Some(text) = limit.and_then(typed_value) {
                    *text = value.to_owned();
                }
            }
            _ => return false,
        }
        true
    }

    fn run_rules(&mut self, w: &Window, kind: &str, index: i32) -> Result<()> {
        self.commit_here(w)?;
        if self.viewport.selection.is_none() {
            return Err(invalid("No visible cells"));
        }
        self.session.ensure_editable()?;
        let before = self.place();
        let of = (self.session.revision(), self.sheet);
        let sheet = self.sheet;
        let id = index as usize;
        match kind {
            "new" => {
                let kind = *KINDS
                    .get(id)
                    .ok_or_else(|| invalid("Invalid number format"))?;
                let test = kind.start();
                let format = match test.has_format() {
                    true => ReadyLook::RedFillDarkText.format(),
                    false => DxfStyle::default(),
                };
                if let Some(form) = self.form() {
                    // Another kind for the same cells.
                    if form.kind != kind {
                        if form.spec.test.has_format() != test.has_format() {
                            form.spec.format = format;
                        }
                        (form.kind, form.spec.test) = (kind, test);
                        form.rank = None;
                    }
                    return Ok(());
                }
                let spec = RuleSpec {
                    test,
                    format,
                    stop: false,
                };
                let cells = rule_areas_text(&self.selected_areas());
                self.rules.form = Some(Form {
                    id: None,
                    kind,
                    opened: (spec.clone(), cells.clone()),
                    spec,
                    cells,
                    follows: true,
                    of,
                    was: None,
                    rank: None,
                });
            }
            "edit" => {
                let mut rules = self.session.format_rules(sheet).into_iter();
                let rule = rules.find(|rule| rule.id == id);
                let rule = rule.ok_or_else(|| invalid(RULE_GONE_MESSAGE))?;
                if rule.is_pivot {
                    return Err(invalid(PIVOT_MESSAGE));
                }
                let kind = Kind::of(&rule.spec.test).ok_or_else(|| invalid(OTHER_RULE_MESSAGE))?;
                self.rules.form = Some(Form {
                    opened: (rule.spec.clone(), rule_areas_text(&rule.areas)),
                    was: Some(rule.clone()),
                    rank: None,
                    id: Some(id),
                    kind,
                    cells: rule_areas_text(&rule.areas),
                    spec: rule.spec,
                    follows: false,
                    of,
                });
            }
            "up" | "down" => {
                let selected = w
                    .global::<RuleForm>()
                    .get_selection_only()
                    .then(|| self.selected_areas());
                self.session
                    .move_format_rule_in(sheet, id, kind == "up", selected.as_deref())?;
            }
            "duplicate" => self.session.duplicate_format_rule(sheet, id)?,
            "delete" => self.session.remove_format_rule(sheet, id)?,
            "clear-cells" => {
                let areas = self.selected_areas();
                if !self.session.clear_format_rules(sheet, &areas)? {
                    return Err(invalid(NO_RULES_MESSAGE));
                }
            }
            "clear-sheet" => {
                if !self.session.clear_sheet_format_rules(sheet)? {
                    return Err(invalid(NO_RULES_MESSAGE));
                }
            }
            "apply" => {
                let form = self
                    .form()
                    .ok_or_else(|| invalid(RULE_GONE_MESSAGE))?
                    .clone();
                let areas = read_rule_areas(&form.cells).ok_or_else(|| invalid(AREAS_MESSAGE))?;
                match form.id {
                    None => self.session.add_format_rule(sheet, &areas, &form.spec)?,
                    Some(id) => {
                        (self.session).change_format_rule(sheet, id, &areas, &form.spec)?;
                    }
                }
                tracing::debug!(
                    editing = form.id.is_some(),
                    areas = areas.len(),
                    "applied conditional formatting"
                );
                self.rules.form = None;
            }
            _ => self.change_form(kind, id),
        }
        self.remember_place(before);
        Ok(())
    }

    /// Everything in the form that is not typed.
    fn change_form(&mut self, kind: &str, index: usize) {
        let Some(form) = self.form() else {
            return;
        };
        let (spec, format) = (&mut form.spec.test, &mut form.spec.format);
        let swatch = SWATCHES.get(index).copied().flatten();
        match kind {
            "choice" => {
                let choices = form.kind.choices(spec, false);
                if let Some((_, test)) = choices.into_iter().nth(index) {
                    *spec = test;
                }
            }
            // The limit, and then what it is to be.
            "limit-kind" => {
                let mut limits = limits(spec);
                if let Some((limit, kinds)) = limits.get_mut(index / 10) {
                    if let Some(at) = slots(kinds).get(index % 10).copied().flatten() {
                        **limit = at.with(limit);
                    }
                }
            }
            "or-equal" => {
                if let RuleTest::Icons { limits, .. } = spec {
                    if let Some((_, or_equal)) = limits.iter_mut().rev().nth(index) {
                        *or_equal = !*or_equal;
                    }
                }
            }
            "axis" => {
                if let RuleTest::Bar { axis, is_older, .. } = spec {
                    *is_older = false;
                    *axis = match axis {
                        Axis::Automatic => Axis::Middle,
                        Axis::Middle => Axis::Without,
                        Axis::Without => Axis::Automatic,
                    };
                }
            }
            "toggle" => match (spec, index) {
                (RuleTest::Bar { fades, .. }, 0) => *fades = !*fades,
                (RuleTest::Icons { is_reversed, .. }, 0) => *is_reversed = !*is_reversed,
                (RuleTest::Bar { hides_value, .. } | RuleTest::Icons { hides_value, .. }, _) => {
                    *hides_value = !*hides_value
                }
                _ => form.spec.stop = !form.spec.stop,
            },
            "look" => {
                if let Some(look) = ReadyLook::ALL.get(index) {
                    *format = look.format();
                }
            }
            // Off is what the cell has itself, not the opposite.
            "bold" => format.bold = (format.bold != Some(true)).then_some(true),
            "italic" => format.italic = (format.italic != Some(true)).then_some(true),
            "underline" => format.underline = (format.underline != Some(true)).then_some(true),
            "strike" => format.strikethrough = (format.strikethrough != Some(true)).then_some(true),
            "number" => {
                let choice = index.checked_sub(1).and_then(|i| NUMBER_FORMATS.get(i));
                format.num_fmt_id = choice.map(|&(id, _)| id);
                format.num_fmt_code = choice.map(|&(_, code)| code.into());
            }
            "border" => {
                let line = BorderEdge {
                    style: BorderLineStyle::Thin,
                    color: Some(format.text_color.unwrap_or(Color::rgb(0, 0, 0))),
                };
                format.borders = all_around(format.borders.is_empty().then_some(line));
            }
            "fill-swatch" => format.fill_color = swatch,
            "ink-swatch" => {
                format.text_color = swatch;
                format.theme_text = false;
            }
            _ => {}
        }
    }

    /// A color from the dialog for a part of the rule in the form.
    pub(super) fn color_rule(&mut self, part: &str, color: Color) {
        let Some(form) = self.form() else {
            return;
        };
        match (part, &mut form.spec.test) {
            ("fill", _) => form.spec.format.fill_color = Some(color),
            ("ink", _) => {
                form.spec.format.text_color = Some(color);
                form.spec.format.theme_text = false;
            }
            (
                "negative",
                RuleTest::Bar {
                    negative, is_older, ..
                },
            ) => {
                *negative = color;
                *is_older = false;
            }
            (
                "bar",
                RuleTest::Bar {
                    color: old,
                    negative,
                    is_older,
                    ..
                },
            ) => {
                if *is_older && *negative == *old {
                    *negative = color;
                }
                *old = color;
            }
            (point, RuleTest::Scale(points)) => {
                let point = point.parse().ok().and_then(|at: usize| points.get_mut(at));
                if let Some((_, old)) = point {
                    *old = color;
                }
            }
            _ => {}
        }
    }

    pub(super) fn sync_rules(&mut self, w: &Window) {
        let pane = w.global::<RuleForm>();
        if !pane.get_open() || !w.get_inspector_open() {
            return;
        }
        let ar = w.get_ui_rtl();
        let now = (self.session.revision(), self.sheet);
        // The rule may be another one now.
        if let Some(form) = self.rules.form.as_mut().filter(|form| form.of != now) {
            let mut rules = self.session.format_rules(self.sheet).into_iter();
            let is_same = form.of.1 == now.1
                && (form.was.as_ref()).is_none_or(|was| rules.any(|rule| rule == *was));
            form.of = now;
            if !is_same {
                self.rules.form = None;
            }
        }
        let cells = self
            .viewport
            .selection
            .map(|_| rule_areas_text(&self.selected_areas()));
        if let (Some(form), Some(cells)) = (self.form().filter(|form| form.follows), cells) {
            form.cells = cells;
        }
        pane.set_editing(self.rules.form.is_some());
        let key = (now.0, now.1, ar, w.get_page_dark(), w.get_page_shade());
        let selection = pane.get_selection_only().then(|| {
            self.viewport
                .selection
                .map(|_| self.selected_areas())
                .unwrap_or_default()
        });
        if self.rules.listed != Some(key) || self.rules.selection != selection {
            let mut rules = self.session.format_rules(self.sheet);
            if let Some(areas) = &selection {
                rules.retain(|rule| rule.intersects(areas));
            }
            self.rules.selection = selection;
            let last = rules.len().saturating_sub(1);
            // Most of what is done in the cells leaves the rules alone.
            let page = (self.current().right_to_left, key.3, key.4);
            let old = std::mem::take(&mut self.rules.drawn);
            let picture = |spec: &RuleSpec, size, numbers: &[f64]| {
                self.picture(w, spec, size, numbers).unwrap_or_default()
            };
            let old = if old.0 == Some(page) {
                old.1
            } else {
                Vec::new()
            };
            let mut drawn: Vec<(RuleSpec, Image)> = Vec::new();
            let mut draw = |at: usize, rule: &RuleInfo| {
                let spec = plain(&rule.spec);
                let same = old.get(at).filter(|(other, _)| *other == spec);
                let same = same.or_else(|| old.iter().find(|(other, _)| *other == spec));
                let image = match same {
                    Some((_, image)) => image.clone(),
                    None => picture(&spec, ROW_PICTURE, &numbers_for(&rule.spec.test)),
                };
                drawn.push((spec, image.clone()));
                image
            };
            let row = |(at, rule): (usize, &RuleInfo)| {
                let is_known = rule.spec.test != RuleTest::Other;
                RuleRow {
                    id: rule.id as i32,
                    text: describe(&rule.spec.test, ar).into(),
                    cells: rule_areas_text(&rule.areas).into(),
                    picture: match is_known {
                        true => draw(at, rule),
                        false => Image::default(),
                    },
                    can_edit: is_known && !rule.is_pivot,
                    can_delete: !rule.is_pivot,
                    can_rise: at > 0 && !rule.is_pivot && !rules[at - 1].is_pivot,
                    can_sink: at < last && !rule.is_pivot && !rules[at + 1].is_pivot,
                }
            };
            let rows: Vec<RuleRow> = rules.iter().enumerate().take(LISTED).map(row).collect();
            if let Some(new) = fill(&pane.get_rows(), rows) {
                pane.set_rows(new);
            }
            self.rules.drawn = (Some(page), drawn);
            let more = rules.len().saturating_sub(LISTED);
            pane.set_more(match (more, ar) {
                (0, _) => "".into(),
                (n, true) => format!("وقواعد أخرى عددها {n}").into(),
                (n, false) => format!("and {n} more").into(),
            });
        }
        let kinds = KINDS.map(|kind| SharedString::from(kind.name(ar)));
        if let Some(new) = fill(&pane.get_kinds(), kinds.to_vec()) {
            pane.set_kinds(new);
        }
        if let Some(form) = &self.rules.form {
            self.show_form(w, &pane, form, ar);
        }
        self.rules.listed = Some(key);
    }

    fn show_form(&self, w: &Window, pane: &RuleForm<'_>, form: &Form, ar: bool) {
        let picture = |spec: &RuleSpec, size, numbers: &[f64]| {
            self.picture(w, spec, size, numbers).unwrap_or_default()
        };
        let test = &form.spec.test;
        let pick = |english: &'static str, arabic: &'static str| if ar { arabic } else { english };
        pane.set_is_new(form.id.is_none());
        pane.set_title(form.kind.name(ar).into());
        pane.set_cells(form.cells.as_str().into());
        let has_pictures = !test.has_format();
        let choices = form.kind.choices(test, ar);
        let is_chosen = |other: &RuleTest| match (other, test) {
            (RuleTest::Compare(a, ..), RuleTest::Compare(b, ..)) => a == b,
            (RuleTest::Text(a, _), RuleTest::Text(b, _)) => a == b,
            (RuleTest::Icons { set: a, .. }, RuleTest::Icons { set: b, .. }) => a == b,
            (RuleTest::Scale(a), RuleTest::Scale(b)) => {
                let colors = |points: &[(Limit, Color)]| -> Vec<Color> {
                    points.iter().map(|(_, color)| *color).collect()
                };
                colors(a) == colors(b)
            }
            (a, b) => a == b,
        };
        let chosen = choices.iter().position(|(_, other)| is_chosen(other));
        pane.set_choice(chosen.map_or(-1, |at| at as i32));
        let choice = |(name, test): &(String, RuleTest)| {
            let spec = RuleSpec {
                test: test.clone(),
                format: DxfStyle::default(),
                stop: false,
            };
            TableTile {
                name: name.as_str().into(),
                picture: match has_pictures {
                    true => picture(&plain(&spec), CHOICE_PICTURE, &numbers_for(test)),
                    false => Image::default(),
                },
            }
        };
        // The pictures are the same as before while only the rest of the form changes.
        let page = (w.get_page_dark(), w.get_page_shade());
        let key = format!("{:?}{ar}{page:?}", form.kind as u8);
        if !has_pictures || pane.get_choices_for() != key.as_str() {
            let rows = choices.iter().map(choice).collect();
            if let Some(new) = fill(&pane.get_choices(), rows) {
                pane.set_choices(new);
            }
            pane.set_choices_for(key.into());
        }
        pane.set_pictures(has_pictures);
        let names = field_names(test, ar).into_iter();
        let fields = names.zip(text_of(form)).map(|(name, value)| RuleField {
            name: name.into(),
            value: value.into(),
        });
        if let Some(new) = fill(&pane.get_fields(), fields.collect()) {
            pane.set_fields(new);
        }
        let colors: Vec<Color> = match test {
            RuleTest::Scale(points) => points.iter().map(|(_, color)| *color).collect(),
            _ => Vec::new(),
        };
        let or_equal: Vec<bool> = match test {
            RuleTest::Icons { limits, .. } => {
                limits.iter().rev().map(|(_, equal)| *equal).collect()
            }
            _ => Vec::new(),
        };
        let mut copy = test.clone();
        let limits = limits(&mut copy);
        let count = limits.len();
        let point = |(at, (limit, kinds)): (usize, (&mut Limit, Vec<At>))| {
            let now = At::of(limit);
            let name = match (form.kind, at) {
                (Kind::Icons, at) => {
                    let place = count + 1 - at;
                    match ar {
                        true => format!("الأيقونة {place}"),
                        false => format!("Icon {place}"),
                    }
                }
                (_, 0) => pick("Lowest", "الأدنى").into(),
                (_, at) if at + 1 == count => pick("Highest", "الأعلى").into(),
                _ => pick("Middle", "الوسط").into(),
            };
            let extra = |at: usize| slots(&kinds)[at].map_or("", |kind| kind.name(ar)).into();
            RulePoint {
                name: name.into(),
                first: extra(0),
                second: extra(1),
                kind: (slots(&kinds).iter().position(|kind| *kind == Some(now)))
                    .map_or(-1, |at| at as i32),
                kind_name: now.name(ar).into(),
                value: value_of(limit).into(),
                typed: TYPED.contains(&now),
                has_color: at < colors.len(),
                color: colors.get(at).copied().map(shown).unwrap_or_default(),
                can_equal: at < or_equal.len(),
                or_equal: or_equal.get(at).copied().unwrap_or(true),
            }
        };
        let points = limits.into_iter().enumerate().map(point).collect();
        if let Some(new) = fill(&pane.get_points(), points) {
            pane.set_points(new);
        }
        let hide = pick("Hide the values", "إخفاء القيم");
        let toggles: Vec<(&str, bool)> = match test {
            RuleTest::Bar {
                fades, hides_value, ..
            } => vec![(pick("Gradient", "تدرّج"), *fades), (hide, *hides_value)],
            RuleTest::Icons {
                is_reversed,
                hides_value,
                ..
            } => vec![
                (pick("Reverse the order", "عكس الترتيب"), *is_reversed),
                (hide, *hides_value),
            ],
            RuleTest::Scale(_) => Vec::new(),
            _ => vec![(
                pick("Skip later rules", "تجاهل القواعد التالية"),
                form.spec.stop,
            )],
        };
        let toggles = toggles.into_iter().map(|(name, on)| RuleToggle {
            name: name.into(),
            on,
        });
        if let Some(new) = fill(&pane.get_toggles(), toggles.collect()) {
            pane.set_toggles(new);
        }
        let format = &form.spec.format;
        pane.set_has_format(test.has_format());
        pane.set_bold(format.bold == Some(true));
        pane.set_italic(format.italic == Some(true));
        pane.set_underline(format.underline == Some(true));
        pane.set_strike(format.strikethrough == Some(true));
        let inherit = if ar {
            "تنسيق الخلية"
        } else {
            "Cell format"
        };
        let number = format
            .number_format(self.session.workbook())
            .unwrap_or(inherit);
        pane.set_number_name(apart(number).into());
        let names = std::iter::once(inherit).chain(NUMBER_FORMATS.map(|(_, code)| code));
        if let Some(new) = fill(&pane.get_numbers(), names.map(SharedString::from).collect()) {
            pane.set_numbers(new);
        }
        pane.set_border(!format.borders.is_empty());
        pane.set_fill(swatch_index(format.fill_color));
        pane.set_ink(swatch_index(format.text_color));
        pane.set_has_fill(format.fill_color.is_some());
        pane.set_has_ink(format.text_color.is_some());
        let light = Color::rgb(0xFF, 0xC7, 0xCE);
        pane.set_fill_color(shown(format.fill_color.unwrap_or(light)));
        pane.set_ink_color(shown(format.text_color.unwrap_or(Color::rgb(8, 8, 8))));
        let look = ReadyLook::ALL
            .iter()
            .position(|look| look.format() == *format);
        pane.set_look(look.map_or(-1, |at| at as i32));
        let key = format!("{ar}{}{}", w.get_page_dark(), w.get_page_shade());
        if pane.get_looks_for() != key.as_str() {
            let looks = ReadyLook::ALL.map(|look| {
                let name = look_name(look);
                let spec = RuleSpec {
                    test: RuleTest::Same(false),
                    format: look.format(),
                    stop: false,
                };
                TableTile {
                    name: pick(name.0, name.1).into(),
                    picture: picture(&spec, ROW_PICTURE, &[]),
                }
            });
            if let Some(new) = fill(&pane.get_looks(), looks.to_vec()) {
                pane.set_looks(new);
            }
            pane.set_looks_for(key.into());
        }
        pane.set_has_bar(form.kind == Kind::Bar);
        if let RuleTest::Bar {
            color,
            negative,
            axis,
            ..
        } = test
        {
            pane.set_bar_color(shown(*color));
            pane.set_negative_color(shown(*negative));
            pane.set_axis_name(
                match axis {
                    Axis::Automatic => pick("Automatic", "تلقائي"),
                    Axis::Middle => pick("Middle", "الوسط"),
                    Axis::Without => pick("None", "بلا محور"),
                }
                .into(),
            );
        }
        pane.set_preview(picture(&form.spec, PREVIEW, &numbers_for(test)));
        // The formulas are written for this cell.
        let first = match &form.was {
            Some(rule) => rule.anchor,
            None => read_rule_areas(&form.cells).map(|a| (a[0].start_row, a[0].start_col)),
        };
        let first = first.map(|(row, col)| format_cell_ref(row, col));
        let says_cell = matches!(test, RuleTest::Formula(_) | RuleTest::Compare(..));
        pane.set_hint(match first.filter(|_| says_cell) {
            Some(cell) if ar => {
                format!("اكتب الصيغة كما لو كانت في الخلية {}.", apart(&cell)).into()
            }
            Some(cell) => format!("Write a formula as if it were in {cell}.").into(),
            None => "".into(),
        });
    }

    /// What a rule makes of a few cells. Without numbers, of one with a text.
    fn picture(
        &self,
        w: &Window,
        spec: &RuleSpec,
        size: (f32, f32),
        numbers: &[f64],
    ) -> Option<Image> {
        let mut wb = Workbook::new("", SourceFormat::Xlsx);
        let mut page = Sheet::new("Sheet1");
        page.show_gridlines = false;
        page.right_to_left = self.current().right_to_left;
        let count = numbers.len().max(1) as u32;
        // A border needs a pixel of room around the cell. The cells before it cannot be that
        // small, so the picture starts inside of them.
        let edge = u32::from(!spec.format.borders.is_empty());
        let room = 2. * edge as f32;
        if edge > 0 {
            page.columns.insert(0, sized(MIN_CELL_SIZE_PX));
            page.rows.insert(
                0,
                RowSpec {
                    height_px: Some(MIN_CELL_SIZE_PX),
                    ..RowSpec::default()
                },
            );
        }
        // Small pictures have no room for the numbers.
        let hidden = wb.add_style(CellStyle {
            num_fmt_code: Some(";;;".into()),
            ..CellStyle::default()
        });
        for col in 0..count {
            let value = match numbers.get(col as usize) {
                Some(number) => CellValue::Number(*number),
                None if size == PREVIEW && spec.format.number_format(&wb).is_some() => {
                    CellValue::Number(1234.56)
                }
                None if size == PREVIEW && w.get_ui_rtl() => CellValue::text("مثال 123"),
                None if size.0 > 100. => CellValue::text("AaBb 123"),
                None => CellValue::text("Ab"),
            };
            page.set_cell(
                edge,
                col + edge,
                Cell {
                    style_id: match numbers.is_empty() || size == PREVIEW {
                        true => 0,
                        false => hidden,
                    },
                    value,
                    ..Cell::default()
                },
            );
            let width = ((size.0 - room) / count as f32).floor();
            page.columns.insert(col + edge, sized(width));
        }
        page.default_row_height_px = size.1 - room;
        wb.sheets.push(page);
        let mut session = EditSession::from_workbook(wb);
        let spec = RuleSpec {
            // What the rule looks for is not in these cells. Its format is what counts.
            test: match spec.test.has_format() {
                true => RuleTest::Formula("=TRUE".into()),
                false => spec.test.clone(),
            },
            format: spec.format.clone(),
            stop: false,
        };
        let cells = MergedRange::clamped(edge, edge, edge, count - 1 + edge);
        // A rule without a format draws the plain cell.
        let _ = session.add_format_rule(0, &[cells], &spec);
        let rules = session.rules(0);
        let wb = session.workbook();
        let mut layout = GridLayout::for_editor(&wb.sheets[0]);
        layout.set_rules(rules);
        let view = Viewport {
            width: size.0,
            height: size.1,
            scroll_x: f64::from(edge) * f64::from(MIN_CELL_SIZE_PX - 1.),
            scroll_y: f64::from(edge) * f64::from(MIN_CELL_SIZE_PX - 1.),
            show_headers: false,
            selection: None,
            ..Viewport::default()
        };
        let list = layout.build_display_list(wb, &wb.sheets[0], &view, self.renderer.shaper());
        let theme = editor_theme(w.get_page_dark(), w.get_page_shade());
        let pixmap = (self.renderer).render(&list, &theme, w.window().scale_factor());
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(pixmap.width(), pixmap.height());
        buffer.make_mut_bytes().copy_from_slice(pixmap.data());
        Some(Image::from_rgba8_premultiplied(buffer))
    }
}

fn sized(width: f32) -> ColumnSpec {
    ColumnSpec {
        width_px: Some(width),
        ..ColumnSpec::default()
    }
}

/// Values that show all that a rule can draw.
fn numbers_for(test: &RuleTest) -> Vec<f64> {
    match test {
        RuleTest::Scale(_) => (1..=5).map(f64::from).collect(),
        RuleTest::Bar { .. } => vec![-2., 4.],
        RuleTest::Icons { limits, .. } => (0..=limits.len()).map(|n| n as f64).collect(),
        _ => Vec::new(),
    }
}

/// The rule as a picture shows it: over all its values, whatever the limits are.
fn plain(spec: &RuleSpec) -> RuleSpec {
    let mut spec = spec.clone();
    match &mut spec.test {
        RuleTest::Icons { limits, .. } => {
            for (at, (limit, or_equal)) in limits.iter_mut().enumerate() {
                (*limit, *or_equal) = (Limit::Number((at + 1).to_string()), true);
            }
        }
        RuleTest::Bar { low, high, .. } => {
            (*low, *high) = (Limit::Number("-3".into()), Limit::Number("5".into()));
        }
        RuleTest::Scale(points) => {
            let colors: Vec<Color> = points.iter().map(|(_, color)| *color).collect();
            spec.test = RuleTest::scale(&colors);
        }
        _ => {}
    }
    spec
}

pub(super) const NO_RULES_MESSAGE: &str = "There are no rules here to clear.";

/// What the messages of the rules say in Arabic.
pub(super) fn arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        NO_RULES_MESSAGE => "لا توجد هنا قواعد لمسحها.",
        VALUE_MESSAGE => "اكتب قيمة للقاعدة.",
        NUMBER_MESSAGE => "اكتب رقمًا للقاعدة.",
        NUMBER_LIKE_MESSAGE => {
            "اكتب الرقم مثل \u{2068}1234.5\u{2069} والتاريخ مثل \u{2068}2026-12-31\u{2069}. وإن أردت نصًا فابدأ بفاصلة عليا \u{2068}(')\u{2069}."
        }
        PERCENT_MESSAGE => "اكتب رقمًا من 0 إلى 100.",
        RANK_MESSAGE => "اكتب عددًا صحيحًا من 1 إلى 1000.",
        PERCENT_RANK_MESSAGE => "اكتب عددًا صحيحًا من 1 إلى 100.",
        FORMULA_MESSAGE => "لا تعمل هذه الصيغة. راجعها وحاول مجددًا.",
        OTHER_SHEET_MESSAGE => "استخدم خلايا هذه الورقة فقط، دون كتابة اسمها.",
        TEXT_LENGTH_MESSAGE => "هذا النص طويل جدًا. أقصى طول يسمح به Excel هنا هو 255 حرفًا.",
        TABLE_NAME_MESSAGE => "استخدم خلايا مثل \u{2068}A1\u{2069} بدلًا من اسم جدول.",
        ABSOLUTE_MESSAGE => "اكتب الخلية هنا مع علامة $، مثل \u{2068}$A$1\u{2069}.",
        LOOK_MESSAGE => "اختر تنسيقًا للقاعدة.",
        AREAS_MESSAGE => "اكتب خلايا القاعدة، مثل \u{2068}A1:B10\u{2069}.",
        PIVOT_MESSAGE => "تخص هذه القاعدة جدولًا محوريًا. غيّرها في Excel.",
        OTHER_RULE_MESSAGE => "يمكن هنا نقل هذا النوع من القواعد أو حذفه فقط. غيّره في Excel.",
        CLEAR_MESSAGE => "لا تعمل إحدى القواعد دون هذه الخلايا. غيّر خلاياها أو احذفها.",
        TOO_MANY_MESSAGE => "في هذه الورقة عدد كبير جدًا من قواعد التنسيق.",
        RULE_GONE_MESSAGE => "لم تعد هذه القاعدة موجودة.",
        jadawel_core::edit::SORT_RULES_MESSAGE => {
            "تشمل إحدى قواعد التنسيق بعض هذه الصفوف فقط. غيّر خلاياها أولًا."
        }
        _ => return None,
    })
}
