// SPDX-License-Identifier: MPL-2.0
//! What each function is for, in English and Arabic: for the list and the hints that are shown
//! while a formula is typed. Only functions that are worked out here are in it.

/// What a function is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Financial,
    Math,
    Logic,
    Lookup,
    Text,
    Date,
    Hijri,
    Statistics,
    Lists,
    About,
    Engineering,
}

impl Kind {
    pub const ALL: [Kind; 11] = [
        Kind::Math,
        Kind::Logic,
        Kind::Lookup,
        Kind::Text,
        Kind::Date,
        Kind::Hijri,
        Kind::Statistics,
        Kind::Lists,
        Kind::About,
        Kind::Financial,
        Kind::Engineering,
    ];

    pub fn label(self, arabic: bool) -> &'static str {
        let (en, ar) = match self {
            Kind::Financial => ("Financial", "المالية"),
            Kind::Math => ("Math", "الرياضيات"),
            Kind::Logic => ("Logic", "المنطق"),
            Kind::Lookup => ("Lookup", "البحث"),
            Kind::Text => ("Text", "النصوص"),
            Kind::Date => ("Date and time", "التاريخ والوقت"),
            Kind::Hijri => ("Hijri dates", "التاريخ الهجري"),
            Kind::Statistics => ("Statistics", "الإحصاء"),
            Kind::Lists => ("Lists", "القوائم"),
            Kind::Engineering => ("Engineering", "الهندسة"),
            Kind::About => ("Information", "المعلومات"),
        };
        if arabic {
            ar
        } else {
            en
        }
    }
}

/// One function, and how it is used.
#[derive(Debug)]
pub struct Function {
    pub name: &'static str,
    pub kind: Kind,
    /// Those in square brackets can be left out. With `...` at the end the last one comes
    /// again and again, and with `...2` the last two do.
    args: &'static str,
    /// It is worked out on the sheet of [`EXAMPLE_SHEET`].
    pub example: &'static str,
    en: &'static str,
    ar: &'static str,
}

/// One argument of a function, as a hint shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argument {
    pub name: String,
    pub is_optional: bool,
}

impl Function {
    /// These calls are documented, but recalculation must leave their caches intact.
    pub fn requires_external_source(&self) -> bool {
        self.name.starts_with("CUBE")
            || matches!(
                self.name,
                "CALL" | "IMAGE" | "RTD" | "STOCKHISTORY" | "TRANSLATE" | "WEBSERVICE"
            )
    }

    pub fn note(&self, arabic: bool) -> &'static str {
        if arabic {
            self.ar
        } else {
            self.en
        }
    }

    pub fn has_arguments(&self) -> bool {
        !self.args.is_empty()
    }

    /// The names, and how many of them come again at the end.
    fn names(&self) -> (Vec<&'static str>, usize) {
        let mut names: Vec<_> = self.args.split(',').filter(|a| !a.is_empty()).collect();
        let again = names
            .last()
            .and_then(|last| last.strip_prefix("..."))
            .map(|count| count.parse().unwrap_or(1));
        if again.is_some() {
            names.pop();
        }
        let again = again.unwrap_or(0).min(names.len());
        (names, again)
    }

    /// The arguments, up to the one with this number if they come again. A number after them
    /// goes on: `number1`, `number2`, `number3`.
    pub fn arguments(&self, upto: usize, arabic: bool) -> Vec<Argument> {
        let (names, again) = self.names();
        let mut all: Vec<Argument> = names.iter().map(|n| argument(n, 0, arabic)).collect();
        let first = names.len() - again;
        // A formula has at most 255 of them.
        while again > 0 && all.len() <= upto.min(255) {
            let round = (all.len() - first) / again;
            all.extend((names[first..].iter()).map(|name| argument(name, round, arabic)));
        }
        all
    }

    /// Whether more of the last arguments can follow.
    pub fn goes_on(&self) -> bool {
        self.names().1 > 0
    }
}

fn argument(name: &str, round: usize, arabic: bool) -> Argument {
    let bare = name.trim_start_matches('[').trim_end_matches(']');
    let word = bare.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = bare[word.len()..].parse::<usize>().ok();
    let shown = if arabic { in_arabic(word) } else { word };
    Argument {
        name: match number {
            Some(number) => format!("{shown}{}", number + round),
            None => shown.to_owned(),
        },
        is_optional: name.starts_with('['),
    }
}

/// The cells that the examples are about, from A1 on.
pub const EXAMPLE_SHEET: [[&str; 4]; 6] = [
    ["Name", "Amount", "City", "Paid on"],
    ["Mona", "120", "Riyadh", "2026-01-05"],
    ["Omar", "80", "Cairo", "2026-01-12"],
    ["Sara", "200", "Riyadh", "2026-02-02"],
    ["Ali", "80", "Amman", "2026-02-16"],
    ["Huda", "150", "Cairo", "2026-03-01"],
];

/// Those that are used most often. They come first in a list.
pub const COMMON: &[&str] = &[
    "SUM",
    "AVERAGE",
    "IF",
    "COUNT",
    "MAX",
    "MIN",
    "VLOOKUP",
    "XLOOKUP",
    "COUNTIF",
    "SUMIF",
    "SUMIFS",
    "COUNTIFS",
    "COUNTA",
    "ROUND",
    "INDEX",
    "MATCH",
    "IFERROR",
    "AND",
    "OR",
    "TODAY",
    "DATE",
    "TEXT",
    "LEFT",
    "MID",
    "RIGHT",
    "FILTER",
    "SORT",
    "UNIQUE",
    "HIJRI.TEXT",
];

/// All functions, sorted by name.
pub fn functions() -> &'static [Function] {
    FUNCTIONS
}

/// A function by its name, in any case.
pub fn function(name: &str) -> Option<&'static Function> {
    let name = name.to_ascii_uppercase();
    let at = FUNCTIONS.binary_search_by(|f| f.name.cmp(name.as_str()));
    at.ok().map(|at| &FUNCTIONS[at])
}

/// Other names that a formula may call a function by, each with the one in the list.
const ALIASES: &[(&str, &str)] = &[
    ("GREGORIAN.FROM.HIJRI", "HIJRI.DATE"),
    ("HIJRI.TO.GREGORIAN", "HIJRI.DATE"),
    ("HIJRI_DATE", "HIJRI.DATE"),
    ("HIJRI_DAY", "HIJRI.DAY"),
    ("HIJRI_DAYS_IN_MONTH", "HIJRI.DAYS.IN.MONTH"),
    ("HIJRI_MONTH", "HIJRI.MONTH"),
    ("HIJRI_MONTH_NAME", "HIJRI.MONTH.NAME"),
    ("HIJRI_TEXT", "HIJRI.TEXT"),
    ("HIJRI_TODAY", "HIJRI.TODAY"),
    ("HIJRI_YEAR", "HIJRI.YEAR"),
];

/// Functions of Excel that are not offered while typing.
const NOT_LISTED: &[&str] = &[
    "ANCHORARRAY",
    "DETECTLANGUAGE",
    "FIELDVALUE",
    "INFO",
    "SINGLE",
];

/// The function that a call by this name means, in any case, under the one name that it is
/// worked out by. The evaluator knows no function without this, and a value that `LET` or
/// `LAMBDA` gives such a name does not take its calls.
pub(crate) fn built_in(name: &str) -> Option<&'static str> {
    let upper = || name.bytes().map(|b| b.to_ascii_uppercase());
    if let Ok(at) = FUNCTIONS.binary_search_by(|f| f.name.bytes().cmp(upper())) {
        return Some(FUNCTIONS[at].name);
    }
    if let Ok(at) = ALIASES.binary_search_by(|(alias, _)| alias.bytes().cmp(upper())) {
        return Some(ALIASES[at].1);
    }
    let at = NOT_LISTED.binary_search_by(|other| other.bytes().cmp(upper()));
    at.ok().map(|at| NOT_LISTED[at])
}

/// A value that an argument can have, with what it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub value: &'static str,
    en: &'static str,
    ar: &'static str,
}

impl Choice {
    pub fn note(&self, arabic: bool) -> &'static str {
        if arabic {
            self.ar
        } else {
            self.en
        }
    }
}

const fn c(value: &'static str, en: &'static str, ar: &'static str) -> Choice {
    Choice { value, en, ar }
}

/// The values to choose from for an argument, counted from 0. Empty if it can be anything.
pub fn choices(name: &str, index: usize) -> &'static [Choice] {
    match (name.to_ascii_uppercase().as_str(), index) {
        ("NETWORKDAYS.INTL" | "WORKDAY.INTL", 2) => WEEKENDS,
        ("DATEDIF", 2) => UNITS,
        ("TOCOL" | "TOROW", 1) => IGNORE,
        ("TOCOL" | "TOROW", 2) => SCAN,
        ("TRIMRANGE", 1 | 2) => TRIM_EDGES,
        ("VLOOKUP" | "HLOOKUP", 3) => NEAREST,
        ("MATCH", 2) => MATCHES,
        ("XLOOKUP", 4) | ("XMATCH", 2) => FINDS,
        ("XLOOKUP", 5) | ("XMATCH", 3) => DIRECTIONS,
        ("SORT", 2) | ("SORTBY", 2 | 4 | 6) => ORDERS,
        ("RANK" | "RANK.EQ" | "RANK.AVG", 2) => RANKS,
        ("WEEKDAY", 1) => DAY_NUMBERS,
        ("WEEKNUM", 1) => WEEK_STARTS,
        ("SUBTOTAL", 0) => TOTALS,
        ("HIJRI.MONTH.NAME", 1) => LANGUAGES,
        ("HIJRI.TEXT", 1) => HIJRI_LOOKS,
        ("CELL", 0) => FACTS,
        ("TEXTJOIN", 1) => SKIPS,
        ("DAYS360", 2) => METHODS,
        ("YEARFRAC", 2) => YEARS,
        ("ADDRESS", 2) => FIXED_PARTS,
        ("UNIQUE", 1) | ("SORT", 3) => LINES,
        (other, i) => match function(other).and_then(|f| f.args.split(',').nth(i)) {
            Some("[type]" | "type")
                if matches!(
                    other,
                    "PMT"
                        | "PV"
                        | "FV"
                        | "RATE"
                        | "NPER"
                        | "IPMT"
                        | "PPMT"
                        | "CUMIPMT"
                        | "CUMPRINC"
                ) =>
            {
                PAYMENT_TIMES
            }
            Some("[no_switch]") => SWITCHING,
            Some("[basis]") => YEARS,
            Some("frequency") => FREQUENCIES,
            _ => &[],
        },
    }
}

const PAYMENT_TIMES: &[Choice] = &[
    c("0", "End of the period", "نهاية الفترة"),
    c("1", "Beginning of the period", "بداية الفترة"),
];
const SWITCHING: &[Choice] = &[
    c(
        "FALSE",
        "Switch to straight-line when greater",
        "التحول إلى القسط الثابت عندما يكون أكبر",
    ),
    c(
        "TRUE",
        "Keep the declining balance method",
        "الاستمرار بطريقة الرصيد المتناقص",
    ),
];

/// Friday and Saturday first, and then the other ones that are common.
const WEEKENDS: &[Choice] = &[
    c("7", "Friday and Saturday", "الجمعة والسبت"),
    c("1", "Saturday and Sunday", "السبت والأحد"),
    c("6", "Thursday and Friday", "الخميس والجمعة"),
    c("16", "Friday only", "الجمعة فقط"),
    c("11", "Sunday only", "الأحد فقط"),
    c("17", "Saturday only", "السبت فقط"),
    c("2", "Sunday and Monday", "الأحد والاثنين"),
    c("3", "Monday and Tuesday", "الاثنين والثلاثاء"),
    c("4", "Tuesday and Wednesday", "الثلاثاء والأربعاء"),
    c("5", "Wednesday and Thursday", "الأربعاء والخميس"),
    c("12", "Monday only", "الاثنين فقط"),
    c("13", "Tuesday only", "الثلاثاء فقط"),
    c("14", "Wednesday only", "الأربعاء فقط"),
    c("15", "Thursday only", "الخميس فقط"),
];
const UNITS: &[Choice] = &[
    c("\"Y\"", "Full years", "السنوات الكاملة"),
    c("\"M\"", "Full months", "الأشهر الكاملة"),
    c("\"D\"", "Days", "الأيام"),
    c(
        "\"YM\"",
        "Months after the full years",
        "الأشهر بعد السنوات الكاملة",
    ),
    c(
        "\"YD\"",
        "Days after the full years",
        "الأيام بعد السنوات الكاملة",
    ),
];
const NEAREST: &[Choice] = &[
    c("FALSE", "Exactly this value", "هذه القيمة بالضبط"),
    c(
        "TRUE",
        "The next smaller one, in a sorted list",
        "الأصغر الأقرب، في قائمة مرتبة",
    ),
];
const MATCHES: &[Choice] = &[
    c("0", "Exactly this value", "هذه القيمة بالضبط"),
    c(
        "1",
        "The next smaller one, sorted upward",
        "الأصغر الأقرب، والترتيب تصاعدي",
    ),
    c(
        "-1",
        "The next larger one, sorted downward",
        "الأكبر الأقرب، والترتيب تنازلي",
    ),
];
const FINDS: &[Choice] = &[
    c("0", "Exactly this value", "هذه القيمة بالضبط"),
    c(
        "-1",
        "This value or the next smaller one",
        "هذه القيمة أو الأصغر الأقرب",
    ),
    c(
        "1",
        "This value or the next larger one",
        "هذه القيمة أو الأكبر الأقرب",
    ),
    c(
        "2",
        "With * and ? for any characters",
        "مع * و? بدل أي أحرف",
    ),
];
const DIRECTIONS: &[Choice] = &[
    c("1", "From the first one", "من البداية"),
    c("-1", "From the last one", "من النهاية"),
];
const ORDERS: &[Choice] = &[
    c("1", "Smallest first", "الأصغر أولًا"),
    c("-1", "Largest first", "الأكبر أولًا"),
];
const RANKS: &[Choice] = &[
    c("0", "The largest one is number 1", "الأكبر هو رقم 1"),
    c("1", "The smallest one is number 1", "الأصغر هو رقم 1"),
];
const DAY_NUMBERS: &[Choice] = &[
    c("1", "Sunday is 1, Saturday is 7", "الأحد 1 والسبت 7"),
    c("16", "Saturday is 1, Friday is 7", "السبت 1 والجمعة 7"),
    c("2", "Monday is 1, Sunday is 7", "الاثنين 1 والأحد 7"),
    c("3", "Monday is 0, Sunday is 6", "الاثنين 0 والأحد 6"),
];
const WEEK_STARTS: &[Choice] = &[
    c("1", "Weeks start on Sunday", "الأسبوع يبدأ بالأحد"),
    c("16", "Weeks start on Saturday", "الأسبوع يبدأ بالسبت"),
    c("2", "Weeks start on Monday", "الأسبوع يبدأ بالاثنين"),
    c("21", "ISO weeks", "أسابيع ISO"),
];
const TOTALS: &[Choice] = &[
    c("9", "Sum", "المجموع"),
    c("1", "Average", "المتوسط"),
    c("2", "Count of numbers", "عدد الأرقام"),
    c("3", "Count of filled cells", "عدد الخلايا المملوءة"),
    c("4", "Largest", "الأكبر"),
    c("5", "Smallest", "الأصغر"),
    c(
        "109",
        "Sum, without hidden rows",
        "المجموع دون الصفوف المخفية",
    ),
    c(
        "101",
        "Average, without hidden rows",
        "المتوسط دون الصفوف المخفية",
    ),
    c(
        "103",
        "Count of filled cells, without hidden rows",
        "عدد الخلايا المملوءة دون الصفوف المخفية",
    ),
];
const LANGUAGES: &[Choice] = &[
    c("\"ar\"", "In Arabic", "بالعربية"),
    c("\"en\"", "In English", "بالإنجليزية"),
];
const HIJRI_LOOKS: &[Choice] = &[
    c(
        "\"ar\"",
        "In Arabic, with the name of the month",
        "بالعربية مع اسم الشهر",
    ),
    c(
        "\"en\"",
        "In English, with the name of the month",
        "بالإنجليزية مع اسم الشهر",
    ),
    c(
        "\"iso\"",
        "Year, month and day as numbers",
        "السنة والشهر واليوم أرقامًا",
    ),
];
const FACTS: &[Choice] = &[
    c("\"address\"", "The address of the cell", "عنوان الخلية"),
    c("\"row\"", "The number of the row", "رقم الصف"),
    c("\"col\"", "The number of the column", "رقم العمود"),
    c("\"contents\"", "What is in the cell", "محتوى الخلية"),
    c(
        "\"type\"",
        "Empty (b), text (l) or a value (v)",
        "فارغة (b) أو نص (l) أو قيمة (v)",
    ),
];
const SKIPS: &[Choice] = &[
    c("TRUE", "Leave out empty cells", "تجاهل الخلايا الفارغة"),
    c("FALSE", "Include empty cells", "أدخل الخلايا الفارغة"),
];
const METHODS: &[Choice] = &[
    c("FALSE", "The American way", "الطريقة الأمريكية"),
    c("TRUE", "The European way", "الطريقة الأوروبية"),
];
const FREQUENCIES: &[Choice] = &[
    c("1", "Annual", "سنوي"),
    c("2", "Semiannual", "نصف سنوي"),
    c("4", "Quarterly", "ربع سنوي"),
];
const YEARS: &[Choice] = &[
    c(
        "0",
        "Months of 30 days, American",
        "أشهر من 30 يومًا، أمريكي",
    ),
    c("1", "The real days", "الأيام الفعلية"),
    c(
        "2",
        "Real days, years of 360",
        "أيام فعلية وسنة من 360 يومًا",
    ),
    c(
        "3",
        "Real days, years of 365",
        "أيام فعلية وسنة من 365 يومًا",
    ),
    c(
        "4",
        "Months of 30 days, European",
        "أشهر من 30 يومًا، أوروبي",
    ),
];
const FIXED_PARTS: &[Choice] = &[
    c("1", "$A$1", "$A$1"),
    c("2", "A$1", "A$1"),
    c("3", "$A1", "$A1"),
    c("4", "A1", "A1"),
];
const IGNORE: &[Choice] = &[
    c("0", "Keep all", "الاحتفاظ بالكل"),
    c("1", "Skip blanks", "تخطي الفراغات"),
    c("2", "Skip errors", "تخطي الأخطاء"),
    c("3", "Skip blanks and errors", "تخطي الفراغات والأخطاء"),
];
const SCAN: &[Choice] = &[
    c("FALSE", "Read by row", "القراءة حسب الصف"),
    c("TRUE", "Read by column", "القراءة حسب العمود"),
];
const TRIM_EDGES: &[Choice] = &[
    c("0", "Keep both edges", "الاحتفاظ بالطرفين"),
    c("1", "Trim the start", "قص البداية"),
    c("2", "Trim the end", "قص النهاية"),
    c("3", "Trim both edges", "قص الطرفين"),
];
const LINES: &[Choice] = &[
    c("FALSE", "Compare rows", "قارن الصفوف"),
    c("TRUE", "Compare columns", "قارن الأعمدة"),
];

/// The name of an argument in Arabic.
fn in_arabic(word: &str) -> &str {
    match word {
        "bottom" => "الحد_الأدنى",
        "coefficients" => "المعاملات",
        "denominator" => "المقام",
        "dimension" => "البعد",
        "form" => "الصيغة",
        "m" => "خطوة_الأس",
        "max" => "الأعلى",
        "min" => "الأدنى",
        "mode" => "النمط",
        "n" => "الأس_الأول",
        "numerator" => "البسط",
        "options" => "الخيارات",
        "significance" => "المضاعف",
        "top" => "الحد_الأعلى",
        "whole_number" => "عدد_صحيح",
        "y" => "ص",
        "connection" => "الاتصال",
        "member" => "العضو",
        "caption" => "التسمية",
        "property" => "الخاصية",
        "rank" => "الرتبة",
        "set" => "المجموعة",
        "url" => "الرابط",
        "xml" => "نص_إكس_إم_إل",
        "xpath" => "المسار",
        "alt_text" => "النص_البديل",
        "sizing" => "التحجيم",
        "stock" => "السهم",
        "interval" => "الفترة",
        "program" => "البرنامج",
        "server" => "الخادم",
        "topic" => "الموضوع",
        "module" => "الوحدة",
        "procedure" => "الإجراء",
        "type_text" => "نص_النوع",
        "source_language" => "لغة_المصدر",
        "target_language" => "لغة_الهدف",
        "kpi" => "مؤشر_الأداء",
        "sort_by" => "الترتيب_حسب",
        "values" => "القيم",
        "upper" => "الحد_الأعلى",
        "trials" => "المحاولات",
        "timeline" => "المحور_الزمني",
        "test_type" => "نوع_الاختبار",
        "target" => "الوقت_المطلوب",
        "tails" => "الأطراف",
        "successes" => "النجاحات",
        "stats" => "الإحصاءات",
        "statistic" => "رقم_الإحصاء",
        "seasonality" => "الموسمية",
        "sd" => "الانحراف_المعياري",
        "sample" => "حجم_العينة",
        "rate" => "المعدل",
        "probability" => "الاحتمال",
        "probabilities" => "الاحتمالات",
        "population" => "حجم_المجتمع",
        "pop_success" => "نجاحات_المجتمع",
        "mean" => "المتوسط",
        "lower" => "الحد_الأدنى",
        "failures" => "الإخفاقات",
        "expected" => "المتوقع",
        "df_b" => "درجات_الحرية_الثانية",
        "df_a" => "درجات_الحرية_الأولى",
        "df" => "درجات_الحرية",
        "cumulative" => "تراكمي",
        "confidence" => "الثقة",
        "completion" => "ملء_الفراغات",
        "chosen" => "عدد_المختارات",
        "beta" => "بيتا",
        "array_b" => "العينة_الثانية",
        "array_a" => "العينة_الأولى",
        "alpha" => "ألفا",
        "aggregation" => "التجميع",
        "actual" => "المشاهد",
        "from_unit" => "الوحدة_الأصلية",
        "to_unit" => "الوحدة_المطلوبة",
        "places" => "عدد_الخانات",
        "shift_count" => "مقدار_الإزاحة",
        "real_part" => "الجزء_الحقيقي",
        "imaginary_part" => "الجزء_التخيلي",
        "suffix" => "اللاحقة",
        "inumber" => "العدد_المركب",
        "bessel_order" => "الرتبة",
        "threshold" => "الحد",
        "lower_limit" => "الحد_الأدنى",
        "upper_limit" => "الحد_الأعلى",
        "whole" => "الكل",
        "filter" => "التصفية",
        "total" => "الإجمالي",
        "headers" => "العناوين",
        "initial" => "البداية",
        "function" => "الدالة",
        "a1_style" => "نمط_a1",
        "abs_num" => "نوع_المرجع",
        "columns" => "الأعمدة",
        "col_num" => "رقم_العمود",
        "row_num" => "رقم_الصف",
        "ignore" => "تجاهل",
        "scan_by_column" => "القراءة_حسب_العمود",
        "vector" => "صف_أو_عمود",
        "wrap_count" => "عدد_القيم",
        "trim_rows" => "قص_الصفوف",
        "trim_cols" => "قص_الأعمدة",
        "array" => "النطاق",
        "average_range" => "نطاق_المتوسط",
        "base" => "الأساس",
        "basis" => "طريقة_العد",
        "bins" => "الفئات",
        "by_array" => "رتب_حسب",
        "by_col" => "حسب_الأعمدة",
        "case" => "حالة_الأحرف",
        "col" => "العمود",
        "col_delimiter" => "فاصل_الأعمدة",
        "cols" => "الأعمدة",
        "const" => "الثابت",
        "database" => "قاعدة_البيانات",
        "field" => "الحقل",
        "criteria" => "الشرط",
        "criteria_range" => "نطاق_الشرط",
        "date" => "التاريخ",
        "date_text" => "نص_التاريخ",
        "day" => "اليوم",
        "days" => "الأيام",
        "decimal" => "الفاصلة_العشرية",
        "decimals" => "المنازل_العشرية",
        "delimiter" => "الفاصل",
        "digits" => "عدد_الخانات",
        "divisor" => "المقسوم_عليه",
        "end_date" => "تاريخ_النهاية",
        "error" => "الخطأ",
        "exactly_once" => "مرة_واحدة_فقط",
        "expression" => "التعبير",
        "find_text" => "النص_المطلوب",
        "format" => "التنسيق",
        "function_num" => "رقم_العملية",
        "group" => "فاصل_الآلاف",
        "height" => "الارتفاع",
        "holidays" => "العطل",
        "hour" => "الساعة",
        "if_empty" => "إذا_لم_يوجد",
        "if_not_found" => "إذا_لم_يوجد",
        "ignore_empty" => "تجاهل_الفارغ",
        "include" => "ما_يبقى",
        "index" => "الرقم",
        "info_type" => "نوع_المعلومة",
        "instance" => "رقم_التكرار",
        "k" => "الترتيب",
        "known_xs" => "قيم_س_المعروفة",
        "known_ys" => "قيم_ص_المعروفة",
        "language" => "اللغة",
        "length" => "الطول",
        "link" => "الرابط",
        "logical" => "الشرط",
        "lookup_array" => "نطاق_البحث",
        "lookup_value" => "القيمة_المطلوبة",
        "match_end" => "طابق_النهاية",
        "match_mode" => "نوع_المطابقة",
        "max_range" => "نطاق_الأكبر",
        "method" => "الطريقة",
        "min_range" => "نطاق_الأصغر",
        "minute" => "الدقيقة",
        "month" => "الشهر",
        "months" => "عدد_الأشهر",
        "multiple" => "المضاعف",
        "name" => "الاسم",
        "name_value" => "قيمة_الاسم",
        "new_text" => "النص_الجديد",
        "new_xs" => "قيم_س_الجديدة",
        "no_commas" => "دون_فواصل",
        "number" => "الرقم",
        "old_text" => "النص_القديم",
        "order" => "نوع_الترتيب",
        "pad_with" => "املأ_بـ",
        "part" => "النسبة",
        "pattern" => "النمط",
        "power" => "الأس",
        "range" => "النطاق",
        "ref" => "المرجع",
        "ref_text" => "نص_المرجع",
        "replacement" => "البديل",
        "result" => "النتيجة",
        "result_array" => "نطاق_النتيجة",
        "return_mode" => "نوع_النتيجة",
        "return_type" => "نوع_الترقيم",
        "row" => "الصف",
        "row_delimiter" => "فاصل_الصفوف",
        "rows" => "الصفوف",
        "search_mode" => "اتجاه_البحث",
        "second" => "الثانية",
        "sheet" => "الورقة",
        "shown_text" => "النص_الظاهر",
        "sort_index" => "رقم_العمود",
        "start" => "البداية",
        "start_date" => "تاريخ_البداية",
        "step" => "الخطوة",
        "sum_range" => "نطاق_الجمع",
        "table" => "الجدول",
        "test" => "الاختبار",
        "text" => "النص",
        "time" => "الوقت",
        "time_text" => "نص_الوقت",
        "times" => "عدد_المرات",
        "unit" => "الوحدة",
        "value" => "القيمة",
        "value_if_error" => "القيمة_عند_الخطأ",
        "value_if_false" => "القيمة_إذا_خطأ",
        "value_if_na" => "القيمة_إذا_لم_يوجد",
        "value_if_true" => "القيمة_إذا_صحيح",
        "weekend" => "عطلة_الأسبوع",
        "width" => "العرض",
        "x" => "س",
        "xs" => "قيم_س",
        "year" => "السنة",
        "ys" => "قيم_ص",
        "issue" => "الإصدار",
        "first_interest" => "الفائدة_الأولى",
        "settlement" => "التسوية",
        "par" => "القيمة_الاسمية",
        "frequency" => "التكرار",
        "calc_method" => "طريقة_الحساب",
        "purchased" => "الشراء",
        "first_period" => "نهاية_الفترة_الأولى",
        "salvage" => "القيمة_المتبقية",
        "period" => "الفترة",
        "cost" => "التكلفة",
        "maturity" => "الاستحقاق",
        "price" => "السعر",
        "redemption" => "قيمة_الاسترداد",
        "fractional" => "السعر_الكسري",
        "fraction" => "المقام",
        "coupon" => "القسيمة",
        "yld" => "العائد",
        "investment" => "الاستثمار",
        "periods" => "عدد_الفترات",
        "nper" => "عدد_الفترات",
        "pmt" => "القسط",
        "fv" => "القيمة_المستقبلية",
        "type" => "موعد_الدفع",
        "guess" => "التقدير_الأولي",
        "start_period" => "فترة_البداية",
        "end_period" => "فترة_النهاية",
        "finance_rate" => "معدل_التمويل",
        "reinvest_rate" => "معدل_إعادة_الاستثمار",
        "dates" => "التواريخ",
        "nominal_rate" => "المعدل_الاسمي",
        "effect_rate" => "المعدل_الفعلي",
        "npery" => "عدد_مرات_التركيب_سنويًا",
        "principal" => "المبلغ_الأصلي",
        "schedule" => "جدول_المعدلات",
        "life" => "العمر_الإنتاجي",
        "factor" => "المعامل",
        "no_switch" => "منع_التحول",
        "pv" => "القيمة_الحالية",
        "first_coupon" => "القسيمة_الأولى",
        "last_interest" => "الفائدة_الأخيرة",
        "discount" => "الخصم",
        word => word,
    }
}

const fn f(
    name: &'static str,
    kind: Kind,
    args: &'static str,
    example: &'static str,
    en: &'static str,
    ar: &'static str,
) -> Function {
    Function {
        name,
        kind,
        args,
        example,
        en,
        ar,
    }
}

use Kind::{
    About, Date, Engineering, Financial, Hijri, Lists, Logic, Lookup, Math, Statistics, Text,
};

const SAVED_EN: &str =
    "Keeps the saved result. Refreshing it requires Excel or an internet connection.";
const SAVED_AR: &str = "يحتفظ بالنتيجة المحفوظة. يتطلب تحديثها إكسل أو اتصالًا بالإنترنت.";

#[rustfmt::skip]
const FUNCTIONS: &[Function] = &[
    f("ABS", Math, "number", "ABS(-5)", "The number without its sign.", "الرقم دون إشارته."),
    f("ACCRINT", Financial, "issue,first_interest,settlement,rate,[par],frequency,[basis],[calc_method]", "ACCRINT(39508,39691,39569,0.1,1000,2)", "Accrued interest on a security with periodic payments.", "الفائدة المستحقة على ورقة مالية دورية الدفع."),
    f("ACCRINTM", Financial, "issue,settlement,rate,[par],[basis]", "ACCRINTM(45292,45658,0.05)", "Interest accrued on a security paying at maturity.", "الفائدة المتراكمة على ورقة تدفع الفائدة عند الاستحقاق."),
    f("ACOS", Math, "number", "ACOS(1)", "Inverse cosine in radians.", "جيب التمام العكسي بالراديان."),
    f("ACOSH", Math, "number", "ACOSH(1)", "Inverse hyperbolic cosine.", "جيب التمام الزائدي العكسي."),
    f("ACOT", Math, "number", "ACOT(1)", "Inverse cotangent in radians.", "ظل التمام العكسي بالراديان."),
    f("ACOTH", Math, "number", "ACOTH(2)", "Inverse hyperbolic cotangent.", "ظل التمام الزائدي العكسي."),
    f("ADDRESS", Lookup, "row,col,[abs_num],[a1_style],[sheet]", "ADDRESS(2,3)", "The address of a cell as a text.", "عنوان خلية على شكل نص."),
    f("AGGREGATE", Math, "function_num,options,ref1,[ref2],...", "AGGREGATE(9,3,B2:B6)", "Choose a statistic and which hidden rows, errors or nested totals to skip. For 14–19 supply k after the array.", "اختر العملية والصفوف المخفية والأخطاء والمجاميع الفرعية التي تريد تجاهلها. للعمليات من 14 إلى 19 أضف قيمة الترتيب أو النسبة بعد النطاق."),
    f("AMORDEGRC", Financial, "cost,purchased,first_period,salvage,period,rate,[basis]", "AMORDEGRC(2400,39679,39813,300,1,0.15,1)", "Accelerated depreciation for an accounting period.", "الإهلاك المعجل لفترة محاسبية."),
    f("AMORLINC", Financial, "cost,purchased,first_period,salvage,period,rate,[basis]", "AMORLINC(2400,39679,39813,300,1,0.15,1)", "Straight-line depreciation for an accounting period.", "الإهلاك الخطي لفترة محاسبية."),
    f("AND", Logic, "logical1,[logical2],...", "AND(B2>100,B3>100)", "TRUE if every condition is true.", "‏TRUE إذا تحققت كل الشروط."),
    f("ARABIC", Math, "text", "ARABIC(\"MCMXCIX\")", "Converts Roman numeral text to a number you can calculate with.", "تحوّل الأرقام الرومانية المكتوبة بحروف لاتينية مثل MCMXCIX إلى القيمة العددية 1999 التي تدخل في الحساب. لا تنتج حروفًا عربية ولا نصًا بالأرقام المشرقية مثل ١٩٩٩."),
    f("AREAS", Lookup, "ref", "AREAS(B2:B6)", "How many areas a reference has.", "عدد المناطق في المرجع."),
    f("ARRAYTOTEXT", Text, "array,[format]", "ARRAYTOTEXT(A2:A6)", "All values of a range in one text.", "كل قيم النطاق في نص واحد."),
    f("ASC", Text, "text", "ASC(\"ABC\")", "Makes full-width letters half-width.", "يحول الأحرف العريضة إلى أحرف بنصف العرض."),
    f("ASIN", Math, "number", "ASIN(0)", "Inverse sine in radians.", "الجيب العكسي بالراديان."),
    f("ASINH", Math, "number", "ASINH(0)", "Inverse hyperbolic sine.", "الجيب الزائدي العكسي."),
    f("ATAN", Math, "number", "ATAN(0)", "Inverse tangent in radians.", "الظل العكسي بالراديان."),
    f("ATAN2", Math, "x,y", "ATAN2(1,0)", "Angle in radians from the positive x-axis to the point (x,y).", "الزاوية بالراديان من محور س الموجب إلى النقطة المحددة."),
    f("ATANH", Math, "number", "ATANH(0)", "Inverse hyperbolic tangent.", "الظل الزائدي العكسي."),
    f("AVEDEV", Statistics, "number1,[number2],...", "AVEDEV(B2:B6)", "How far the numbers are from their average, on average.", "متوسط بُعد الأرقام عن متوسطها."),
    f("AVERAGE", Statistics, "number1,[number2],...", "AVERAGE(B2:B6)", "The average of the numbers.", "متوسط الأرقام."),
    f("AVERAGEA", Statistics, "value1,[value2],...", "AVERAGEA(B2:B6)", "The average, where a text counts as 0 and TRUE as 1.", "المتوسط، والنص يُحسب 0 و‏TRUE‏ تُحسب 1."),
    f("AVERAGEIF", Statistics, "range,criteria,[average_range]", "AVERAGEIF(C2:C6,\"Cairo\",B2:B6)", "The average of the cells that meet a condition.", "متوسط الخلايا التي تحقق شرطًا."),
    f("AVERAGEIFS", Statistics, "average_range,criteria_range1,criteria1,[criteria_range2],[criteria2],...2", "AVERAGEIFS(B2:B6,C2:C6,\"Cairo\",B2:B6,\">100\")", "The average of the cells that meet several conditions.", "متوسط الخلايا التي تحقق عدة شروط."),
    f("BAHTTEXT", Text, "number", "BAHTTEXT(42)", "Writes a number in Thai baht and satang.", "يكتب المبلغ بالكلمات التايلاندية بالبات والساتانغ."),
    f("BASE", Math, "number,base,[digits]", "BASE(31,16,4)", "Write an integer in base 2 to 36, padding with zeros.", "يكتب العدد الصحيح بأساس من 2 إلى 36 ويضيف أصفارًا إلى اليسار عند الحاجة."),
    f("BESSELI", Engineering, "number,bessel_order", "BESSELI(1,2)", "Bessel function of the modified first kind at the given order.", "دالة بيسل من النوع الأول المعدّلة بالرتبة المحددة."),
    f("BESSELJ", Engineering, "number,bessel_order", "BESSELJ(1,2)", "Bessel function of the first kind at the given order.", "دالة بيسل من النوع الأول بالرتبة المحددة."),
    f("BESSELK", Engineering, "number,bessel_order", "BESSELK(1,2)", "Bessel function of the modified second kind at the given order.", "دالة بيسل من النوع الثاني المعدّلة بالرتبة المحددة."),
    f("BESSELY", Engineering, "number,bessel_order", "BESSELY(1,2)", "Bessel function of the second kind at the given order.", "دالة بيسل من النوع الثاني بالرتبة المحددة."),
    f("BETA.DIST", Statistics, "x,alpha,beta,cumulative,[lower],[upper]", "BETA.DIST(0.5,2,2,TRUE)", "Beta distribution on an interval.", "توزيع بيتا على فترة."),
    f("BETA.INV", Statistics, "probability,alpha,beta,[lower],[upper]", "BETA.INV(0.5,2,2)", "Beta quantile.", "معكوس توزيع بيتا."),
    f("BETADIST", Statistics, "x,alpha,beta,[lower],[upper]", "BETADIST(0.5,2,2)", "Cumulative beta probability.", "الاحتمال التراكمي لتوزيع بيتا."),
    f("BETAINV", Statistics, "probability,alpha,beta,[lower],[upper]", "BETAINV(0.5,2,2)", "Beta quantile.", "معكوس توزيع بيتا."),
    f("BIN2DEC", Engineering, "number", "BIN2DEC(101)", "Converts a binary number to decimal.", "يحوّل من النظام الثنائي إلى النظام العشري."),
    f("BIN2HEX", Engineering, "number,[places]", "BIN2HEX(101)", "Converts a binary number to hexadecimal.", "يحوّل من النظام الثنائي إلى النظام السداسي عشر."),
    f("BIN2OCT", Engineering, "number,[places]", "BIN2OCT(101)", "Converts a binary number to octal.", "يحوّل من النظام الثنائي إلى النظام الثماني."),
    f("BINOM.DIST", Statistics, "successes,trials,probability,cumulative", "BINOM.DIST(1,2,0.5,FALSE)", "Binomial distribution.", "توزيع ثنائي الحدين."),
    f("BINOM.DIST.RANGE", Statistics, "trials,probability,successes,[upper]", "BINOM.DIST.RANGE(2,0.5,1,2)", "Probability of a range of success counts.", "احتمال وقوع عدد النجاحات ضمن نطاق."),
    f("BINOM.INV", Statistics, "trials,probability,alpha", "BINOM.INV(2,0.5,0.5)", "First success count reaching the given cumulative probability.", "أصغر عدد نجاحات يبلغ الاحتمال التراكمي المحدد."),
    f("BINOMDIST", Statistics, "successes,trials,probability,cumulative", "BINOMDIST(1,2,0.5,FALSE)", "Binomial distribution.", "توزيع ثنائي الحدين."),
    f("BITAND", Engineering, "number1,number2", "BITAND(6,3)", "Keeps bits set in both numbers.", "يحتفظ بالبتات المفعّلة في العددين معًا."),
    f("BITLSHIFT", Engineering, "number,shift_count", "BITLSHIFT(8,2)", "Shifts bits left for a positive count.", "يزيح البتات إلى اليسار إذا كان العدد موجبًا."),
    f("BITOR", Engineering, "number1,number2", "BITOR(6,3)", "Keeps bits set in either or both numbers.", "يحتفظ بالبتات المفعّلة في أحد العددين أو كليهما."),
    f("BITRSHIFT", Engineering, "number,shift_count", "BITRSHIFT(8,2)", "Shifts bits right for a positive count.", "يزيح البتات إلى اليمين إذا كان العدد موجبًا."),
    f("BITXOR", Engineering, "number1,number2", "BITXOR(6,3)", "Keeps bits set in exactly one number.", "يحتفظ بالبتات المفعّلة في عدد واحد فقط."),
    f("BYCOL", Lists, "array,function", "BYCOL({2;3},SUM)", "Calculates one result per column.", "تحسب نتيجة لكل عمود."),
    f("BYROW", Lists, "array,function", "BYROW({2,3},SUM)", "Calculates one result per row.", "تحسب نتيجة لكل صف."),
    f("CALL", About, "module,procedure,type_text,[value1],...", "CALL(\"Library\",\"Example\",\"J\")", SAVED_EN, SAVED_AR),
    f("CEILING", Math, "number,multiple", "CEILING(7,5)", "Rounds up to a multiple.", "يقرّب إلى أعلى حتى مضاعف."),
    f("CEILING.MATH", Math, "number,[significance],[mode]", "CEILING.MATH(-5,2,1)", "Round up to a multiple. A nonzero mode rounds negatives away from zero.", "يقرّب إلى المضاعف الأعلى. النمط غير الصفري يبعد السالب عن الصفر."),
    f("CEILING.PRECISE", Math, "number,[significance]", "CEILING.PRECISE(-5,2)", "Round up using the absolute multiple.", "يقرّب للأعلى باستخدام القيمة المطلقة للمضاعف."),
    f("CELL", About, "info_type,ref", "CELL(\"address\",B2)", "Something about a cell, such as its address.", "معلومة عن خلية، مثل عنوانها."),
    f("CHAR", Text, "number", "CHAR(65)", "The character with this number.", "الحرف الذي له هذا الرقم."),
    f("CHIDIST", Statistics, "x,df", "CHIDIST(2,2)", "Right tail of chi-square.", "الطرف الأيمن لتوزيع كاي تربيع."),
    f("CHIINV", Statistics, "probability,df", "CHIINV(0.5,2)", "Right-tail critical chi-square value.", "القيمة الحرجة للطرف الأيمن لتوزيع كاي تربيع."),
    f("CHISQ.DIST", Statistics, "x,df,cumulative", "CHISQ.DIST(2,2,TRUE)", "Chi-square distribution.", "توزيع كاي تربيع."),
    f("CHISQ.DIST.RT", Statistics, "x,df", "CHISQ.DIST.RT(2,2)", "Right tail of chi-square.", "الطرف الأيمن لتوزيع كاي تربيع."),
    f("CHISQ.INV", Statistics, "probability,df", "CHISQ.INV(0.5,2)", "Chi-square quantile.", "معكوس توزيع كاي تربيع."),
    f("CHISQ.INV.RT", Statistics, "probability,df", "CHISQ.INV.RT(0.5,2)", "Right-tail critical chi-square value.", "القيمة الحرجة للطرف الأيمن لتوزيع كاي تربيع."),
    f("CHISQ.TEST", Statistics, "actual,expected", "CHISQ.TEST({1,2},{1,2})", "Chi-square test of observed and expected counts.", "اختبار كاي تربيع للتكرارات المشاهدة والمتوقعة."),
    f("CHITEST", Statistics, "actual,expected", "CHITEST({1,2},{1,2})", "Chi-square test of observed and expected counts.", "اختبار كاي تربيع للتكرارات المشاهدة والمتوقعة."),
    f("CHOOSE", Lookup, "index,value1,[value2],...", "CHOOSE(2,A2,A3,A4)", "Picks one of the values by its number.", "يختار إحدى القيم برقمها."),
    f("CHOOSECOLS", Lists, "array,col_num1,[col_num2],...", "CHOOSECOLS(A2:C6,-1,1)", "Returns columns in the given order. Negative numbers count from the end.", "تعرض الأعمدة بالترتيب المحدد. يبدأ العد من النهاية للأرقام السالبة."),
    f("CHOOSEROWS", Lists, "array,row_num1,[row_num2],...", "CHOOSEROWS(A2:C6,1,-1)", "Returns rows in the given order. Negative numbers count from the end.", "تعرض الصفوف بالترتيب المحدد. يبدأ العد من النهاية للأرقام السالبة."),
    f("CLEAN", Text, "text", "CLEAN(A2)", "Removes characters that can't be printed.", "يحذف الأحرف التي لا تُطبع."),
    f("CODE", Text, "text", "CODE(\"A\")", "The number of the first character.", "رقم الحرف الأول."),
    f("COLUMN", Lookup, "[ref]", "COLUMN(C2)", "The number of the column.", "رقم العمود."),
    f("COLUMNS", Lookup, "array", "COLUMNS(A2:C6)", "How many columns a range has.", "عدد أعمدة النطاق."),
    f("COMBIN", Math, "number,chosen", "COMBIN(5,2)", "Count combinations without repetition.", "عدد التوافيق دون تكرار."),
    f("COMBINA", Math, "number,chosen", "COMBINA(5,2)", "Count combinations with repetition.", "عدد التوافيق مع التكرار."),
    f("COMPLEX", Engineering, "real_part,imaginary_part,[suffix]", "COMPLEX(3,4,\"j\")", "Builds a complex number with i or j.", "يكتب عددًا مركبًا باللاحقة i أو j."),
    f("CONCAT", Text, "text1,[text2],...", "CONCAT(A2,\" - \",C2)", "Joins texts and ranges.", "يصل النصوص والنطاقات."),
    f("CONCATENATE", Text, "text1,[text2],...", "CONCATENATE(A2,\" \",C2)", "Joins texts.", "يصل النصوص."),
    f("CONFIDENCE", Statistics, "alpha,sd,sample", "CONFIDENCE(0.05,1,4)", "Normal confidence interval half-width.", "نصف عرض فترة الثقة الطبيعية."),
    f("CONFIDENCE.NORM", Statistics, "alpha,sd,sample", "CONFIDENCE.NORM(0.05,1,4)", "Normal confidence interval half-width.", "نصف عرض فترة الثقة الطبيعية."),
    f("CONFIDENCE.T", Statistics, "alpha,sd,sample", "CONFIDENCE.T(0.5,1,2)", "Student t confidence interval half-width.", "نصف عرض فترة الثقة لتوزيع ستيودنت."),
    f("CONVERT", Engineering, "number,from_unit,to_unit", "CONVERT(2,\"km\",\"m\")", "Converts a measurement between units with case-sensitive symbols.", "يحوّل القياس بين وحدتين مع مراعاة حالة الأحرف."),
    f("CORREL", Statistics, "ys,xs", "CORREL(B2:B6,D2:D6)", "How closely two lists move together, from -1 to 1.", "مدى ارتباط قائمتين، من ‎-1 إلى 1."),
    f("COS", Math, "number", "COS(0)", "Cosine of an angle in radians.", "جيب تمام زاوية بالراديان."),
    f("COSH", Math, "number", "COSH(0)", "Hyperbolic cosine.", "جيب التمام الزائدي."),
    f("COT", Math, "number", "COT(1)", "Cotangent of an angle in radians.", "ظل تمام زاوية بالراديان."),
    f("COTH", Math, "number", "COTH(1)", "Hyperbolic cotangent.", "ظل التمام الزائدي."),
    f("COUNT", Statistics, "value1,[value2],...", "COUNT(B2:B6)", "How many cells have a number.", "عدد الخلايا التي فيها أرقام."),
    f("COUNTA", Statistics, "value1,[value2],...", "COUNTA(A2:A6)", "How many cells are not empty.", "عدد الخلايا غير الفارغة."),
    f("COUNTBLANK", Statistics, "range", "COUNTBLANK(A2:D6)", "How many cells are empty.", "عدد الخلايا الفارغة."),
    f("COUNTIF", Statistics, "range,criteria", "COUNTIF(C2:C6,\"Cairo\")", "How many cells meet a condition.", "عدد الخلايا التي تحقق شرطًا."),
    f("COUNTIFS", Statistics, "criteria_range1,criteria1,[criteria_range2],[criteria2],...2", "COUNTIFS(C2:C6,\"Cairo\",B2:B6,\">100\")", "How many rows meet several conditions.", "عدد الصفوف التي تحقق عدة شروط."),
    f("COUPDAYBS", Financial, "settlement,maturity,frequency,[basis]", "COUPDAYBS(45292,45658,1)", "Days from the previous coupon to settlement.", "الأيام من القسيمة السابقة إلى التسوية."),
    f("COUPDAYS", Financial, "settlement,maturity,frequency,[basis]", "COUPDAYS(45292,45658,1)", "Days in the coupon period containing settlement.", "عدد أيام فترة القسيمة التي تقع فيها التسوية."),
    f("COUPDAYSNC", Financial, "settlement,maturity,frequency,[basis]", "COUPDAYSNC(45292,45658,1)", "Days from settlement to the next coupon.", "الأيام من التسوية إلى القسيمة التالية."),
    f("COUPNCD", Financial, "settlement,maturity,frequency,[basis]", "COUPNCD(45292,45658,1)", "Date of the next coupon after settlement.", "تاريخ القسيمة التالية للتسوية."),
    f("COUPNUM", Financial, "settlement,maturity,frequency,[basis]", "COUPNUM(45292,45658,2)", "Coupons remaining until maturity.", "عدد القسائم المتبقية حتى الاستحقاق."),
    f("COUPPCD", Financial, "settlement,maturity,frequency,[basis]", "COUPPCD(45292,45658,1)", "Coupon date on or before settlement.", "تاريخ القسيمة في يوم التسوية أو قبله."),
    f("COVAR", Statistics, "ys,xs", "COVAR(B2:B6,D2:D6)", "The covariance of two whole lists.", "التغاير بين قائمتين كاملتين."),
    f("COVARIANCE.P", Statistics, "ys,xs", "COVARIANCE.P(B2:B6,D2:D6)", "The covariance of two whole lists.", "التغاير بين قائمتين كاملتين."),
    f("COVARIANCE.S", Statistics, "ys,xs", "COVARIANCE.S(B2:B6,D2:D6)", "The covariance of two samples.", "التغاير بين عينتين."),
    f("CRITBINOM", Statistics, "trials,probability,alpha", "CRITBINOM(2,0.5,0.5)", "First success count reaching the given cumulative probability.", "أصغر عدد نجاحات يبلغ الاحتمال التراكمي المحدد."),
    f("CSC", Math, "number", "CSC(1)", "Cosecant of an angle in radians.", "قاطع تمام زاوية بالراديان."),
    f("CSCH", Math, "number", "CSCH(1)", "Hyperbolic cosecant.", "قاطع التمام الزائدي."),
    f("CUBEKPIMEMBER", About, "connection,kpi,property,[caption]", "CUBEKPIMEMBER(\"Sales\",\"Profit\",1)", SAVED_EN, SAVED_AR),
    f("CUBEMEMBER", About, "connection,member,[caption]", "CUBEMEMBER(\"Sales\",\"[Year].[2026]\")", SAVED_EN, SAVED_AR),
    f("CUBEMEMBERPROPERTY", About, "connection,member,property", "CUBEMEMBERPROPERTY(\"Sales\",\"[Year].[2026]\",\"Name\")", SAVED_EN, SAVED_AR),
    f("CUBERANKEDMEMBER", About, "connection,set,rank,[caption]", "CUBERANKEDMEMBER(\"Sales\",\"[Year].Members\",1)", SAVED_EN, SAVED_AR),
    f("CUBESET", About, "connection,set,[caption],[order],[sort_by]", "CUBESET(\"Sales\",\"[Year].Members\")", SAVED_EN, SAVED_AR),
    f("CUBESETCOUNT", About, "set", "CUBESETCOUNT(\"Years\")", SAVED_EN, SAVED_AR),
    f("CUBEVALUE", About, "connection,[member1],...", "CUBEVALUE(\"Sales\",\"[Year].[2026]\")", SAVED_EN, SAVED_AR),
    f("CUMIPMT", Financial, "rate,nper,pv,start_period,end_period,type", "CUMIPMT(0.1,2,210,1,2,0)", "Interest paid from the first specified period through the last.", "مجموع الفائدة المدفوعة من فترة البداية حتى فترة النهاية."),
    f("CUMPRINC", Financial, "rate,nper,pv,start_period,end_period,type", "CUMPRINC(0.1,2,210,1,2,0)", "Principal paid over an inclusive range of periods.", "مجموع أصل القرض المسدد خلال الفترات المحددة."),
    f("DATE", Date, "year,month,day", "DATE(2026,3,1)", "A date from its year, month and day.", "تاريخ من السنة والشهر واليوم."),
    f("DATEDIF", Date, "start_date,end_date,unit", "DATEDIF(D2,D6,\"M\")", "The years, months or days between two dates.", "السنوات أو الأشهر أو الأيام بين تاريخين."),
    f("DATEVALUE", Date, "date_text", "DATEVALUE(\"2026-03-01\")", "Makes a date of a text.", "يحول نصًا إلى تاريخ."),
    f("DAVERAGE", Statistics, "database,field,criteria", "DAVERAGE(A1:D6,2,C1:C2)", "Average of matching numbers.", "متوسط الأرقام المطابقة."),
    f("DAY", Date, "date", "DAY(D2)", "The day of the month, from 1 to 31.", "اليوم من الشهر، من 1 إلى 31."),
    f("DAYS", Date, "end_date,start_date", "DAYS(D6,D2)", "The days between two dates.", "عدد الأيام بين تاريخين."),
    f("DAYS360", Date, "start_date,end_date,[method]", "DAYS360(D2,D6)", "The days between two dates, with 30 days in every month.", "الأيام بين تاريخين، وكل شهر 30 يومًا."),
    f("DB", Financial, "cost,salvage,life,period,[month]", "DB(1000,100,5,1)", "Fixed declining balance with optional months in the first year.", "إهلاك الرصيد المتناقص بمعدل ثابت مع تحديد اختياري لأشهر السنة الأولى."),
    f("DBCS", Text, "text", "DBCS(\"ABC\")", "Makes half-width letters and kana full-width.", "يحوّل الأحرف والكانا من نصف العرض إلى العرض الكامل."),
    f("DCOUNT", Statistics, "database,field,criteria", "DCOUNT(A1:D6,2,C1:C2)", "Counts matching numbers.", "يعد الأرقام المطابقة."),
    f("DCOUNTA", Statistics, "database,field,criteria", "DCOUNTA(A1:D6,2,C1:C2)", "Counts nonempty matching cells.", "يعد الخلايا المطابقة غير الفارغة."),
    f("DDB", Financial, "cost,salvage,life,period,[factor]", "DDB(1000,100,5,1)", "Declining balance depreciation with a default factor of 2.", "إهلاك الرصيد المتناقص بمعامل افتراضي قدره 2."),
    f("DEC2BIN", Engineering, "number,[places]", "DEC2BIN(12,5)", "Converts a decimal number to binary.", "يحوّل من النظام العشري إلى النظام الثنائي."),
    f("DEC2HEX", Engineering, "number,[places]", "DEC2HEX(12)", "Converts a decimal number to hexadecimal.", "يحوّل من النظام العشري إلى النظام السداسي عشر."),
    f("DEC2OCT", Engineering, "number,[places]", "DEC2OCT(12)", "Converts a decimal number to octal.", "يحوّل من النظام العشري إلى النظام الثماني."),
    f("DECIMAL", Math, "text,base", "DECIMAL(\"FF\",16)", "Read a number written in base 2 to 36.", "يقرأ عددًا مكتوبًا بأساس من 2 إلى 36 ويعيد قيمته العشرية."),
    f("DEGREES", Math, "number", "DEGREES(PI())", "Convert radians to degrees.", "يحوّل الراديان إلى درجات."),
    f("DELTA", Engineering, "number1,[number2]", "DELTA(5,5)", "Returns 1 for equal numbers and 0 otherwise.", "يعطي 1 إذا تساوى العددان وإلا يعطي 0."),
    f("DEVSQ", Statistics, "number1,[number2],...", "DEVSQ(B2:B6)", "The sum of the squared distances from the average.", "مجموع مربعات الفروق عن المتوسط."),
    f("DGET", Statistics, "database,field,criteria", "DGET(A1:D6,2,A1:A2)", "Returns the field of a single matching record.", "يعيد قيمة الحقل من سجل مطابق واحد."),
    f("DISC", Financial, "settlement,maturity,price,redemption,[basis]", "DISC(45292,45658,95,100)", "Annual discount rate for a security.", "معدل الخصم السنوي للورقة المالية."),
    f("DMAX", Statistics, "database,field,criteria", "DMAX(A1:D6,2,C1:C2)", "Largest matching number.", "أكبر رقم مطابق."),
    f("DMIN", Statistics, "database,field,criteria", "DMIN(A1:D6,2,C1:C2)", "Smallest matching number.", "أصغر رقم مطابق."),
    f("DOLLAR", Text, "number,[decimals]", "DOLLAR(1234.567,1)", "Rounds a number and writes it as a dollar amount.", "يقرّب الرقم ويكتبه كمبلغ بالدولار."),
    f("DOLLARDE", Financial, "fractional,fraction", "DOLLARDE(1.02,16)", "Converts a fractional quote to decimal.", "تحوّل السعر الكسري إلى عشري."),
    f("DOLLARFR", Financial, "decimal,fraction", "DOLLARFR(1.125,16)", "Converts a decimal quote to fractional form.", "تحوّل السعر العشري إلى كسري."),
    f("DPRODUCT", Statistics, "database,field,criteria", "DPRODUCT(A1:D6,2,C1:C2)", "Product of matching numbers.", "حاصل ضرب الأرقام المطابقة."),
    f("DROP", Lists, "array,rows,[columns]", "DROP(A1:C6,1)", "Removes rows or columns from the start, or from the end for negative counts.", "تحذف صفوفًا أو أعمدة من البداية، أو من النهاية إذا كان العدد سالبًا."),
    f("DSTDEV", Statistics, "database,field,criteria", "DSTDEV(A1:D6,2,C1:C2)", "Sample standard deviation of matching numbers.", "الانحراف المعياري لعينة الأرقام المطابقة."),
    f("DSTDEVP", Statistics, "database,field,criteria", "DSTDEVP(A1:D6,2,C1:C2)", "Population standard deviation of matching numbers.", "الانحراف المعياري لمجتمع الأرقام المطابقة."),
    f("DSUM", Statistics, "database,field,criteria", "DSUM(A1:D6,2,C1:C2)", "Sum of matching numbers.", "مجموع الأرقام المطابقة."),
    f("DURATION", Financial, "settlement,maturity,coupon,yld,frequency,[basis]", "DURATION(45292,45658,0.05,0.05,1)", "Macaulay duration in years.", "مدة ماكولي بالسنوات."),
    f("DVAR", Statistics, "database,field,criteria", "DVAR(A1:D6,2,C1:C2)", "Sample variance of matching numbers.", "تباين عينة الأرقام المطابقة."),
    f("DVARP", Statistics, "database,field,criteria", "DVARP(A1:D6,2,C1:C2)", "Population variance of matching numbers.", "تباين مجتمع الأرقام المطابقة."),
    f("EDATE", Date, "start_date,months", "EDATE(D2,3)", "The same day some months later or earlier.", "اليوم نفسه بعد عدد من الأشهر أو قبله."),
    f("EFFECT", Financial, "nominal_rate,npery", "EFFECT(0.1,2)", "Effective annual rate after compounding.", "المعدل السنوي الفعلي بعد تركيب الفائدة."),
    f("ENCODEURL", Text, "text", "ENCODEURL(\"a b\")", "Encodes text for a URL using UTF-8.", "يرمّز النص لاستخدامه في رابط."),
    f("EOMONTH", Date, "start_date,months", "EOMONTH(D2,0)", "The last day of a month.", "آخر يوم في الشهر."),
    f("ERF", Engineering, "lower_limit,[upper_limit]", "ERF(0,1)", "Integrates the error function kernel between limits or from zero.", "يحسب تكامل دالة الخطأ بين حدين أو من الصفر."),
    f("ERF.PRECISE", Engineering, "number", "ERF.PRECISE(1)", "Returns the error function from zero.", "يحسب دالة الخطأ من الصفر."),
    f("ERFC", Engineering, "number", "ERFC(1)", "Returns the complementary error function.", "يحسب دالة الخطأ المتممة."),
    f("ERFC.PRECISE", Engineering, "number", "ERFC.PRECISE(1)", "Returns the complementary error function.", "يحسب دالة الخطأ المتممة."),
    f("ERROR.TYPE", About, "error", "ERROR.TYPE(NA())", "The number of an error.", "رقم نوع الخطأ."),
    f("EVEN", Math, "number", "EVEN(-3)", "Round away from zero to an even integer.", "يقرّب بعيدًا عن الصفر إلى عدد زوجي."),
    f("EXACT", Text, "text1,text2", "EXACT(\"Cairo\",C3)", "TRUE if two texts are the same, with upper and lower case.", "‏TRUE إذا تطابق نصان، مع مراعاة حالة الأحرف."),
    f("EXP", Math, "number", "EXP(1)", "The number e raised to a power.", "العدد e مرفوعًا إلى أس."),
    f("EXPAND", Lists, "array,rows,[columns],[pad_with]", "EXPAND(A2:B6,6,3,0)", "Extends a range and fills the new cells with the chosen value or #N/A.", "توسّع النطاق وتملأ الخلايا الجديدة بالقيمة المحددة أو بالخطأ #N/A."),
    f("EXPON.DIST", Statistics, "x,rate,cumulative", "EXPON.DIST(1,1,TRUE)", "Exponential distribution.", "التوزيع الأسي."),
    f("EXPONDIST", Statistics, "x,rate,cumulative", "EXPONDIST(1,1,TRUE)", "Exponential distribution.", "التوزيع الأسي."),
    f("F.DIST", Statistics, "x,df_a,df_b,cumulative", "F.DIST(1,2,2,TRUE)", "F distribution.", "توزيع فيشر."),
    f("F.DIST.RT", Statistics, "x,df_a,df_b", "F.DIST.RT(1,2,2)", "Right tail of the F distribution.", "الطرف الأيمن لتوزيع فيشر."),
    f("F.INV", Statistics, "probability,df_a,df_b", "F.INV(0.5,2,2)", "F quantile.", "معكوس توزيع فيشر."),
    f("F.INV.RT", Statistics, "probability,df_a,df_b", "F.INV.RT(0.5,2,2)", "Right-tail critical F value.", "القيمة الحرجة للطرف الأيمن لتوزيع فيشر."),
    f("F.TEST", Statistics, "array_a,array_b", "F.TEST({1,2,3},{1,2,3})", "Two-tailed test of equal variances.", "اختبار تساوي التباين بطرفين."),
    f("FACT", Math, "number", "FACT(5)", "Factorial of an integer.", "مضروب العدد الصحيح."),
    f("FACTDOUBLE", Math, "number", "FACTDOUBLE(7)", "Multiply every other integer down to 1 or 2.", "يحسب المضروب المزدوج بضرب العدد في الأعداد الأصغر منه بخطوة مقدارها اثنان."),
    f("FALSE", Logic, "", "FALSE()", "The value FALSE.", "القيمة FALSE."),
    f("FDIST", Statistics, "x,df_a,df_b", "FDIST(1,2,2)", "Right tail of the F distribution.", "الطرف الأيمن لتوزيع فيشر."),
    f("FILTER", Lists, "array,include,[if_empty]", "FILTER(A2:B6,B2:B6>100)", "The rows that meet a condition.", "الصفوف التي تحقق شرطًا."),
    f("FILTERXML", Text, "xml,xpath", "FILTERXML(\"<r><a>Mona</a></r>\",\"//a\")", "Returns matching XML values in a column.", "يعرض قيم العناصر المطابقة للمسار في عمود."),
    f("FIND", Text, "find_text,text,[start]", "FIND(\"a\",A2)", "Where a text stands in another one, with upper and lower case.", "موضع نص داخل نص آخر، مع مراعاة حالة الأحرف."),
    f("FINDB", Text, "find_text,text,[start]", "FINDB(\"a\",A2)", "Like FIND, counted in bytes.", "مثل FIND، والعد بالبايت."),
    f("FINV", Statistics, "probability,df_a,df_b", "FINV(0.5,2,2)", "Right-tail critical F value.", "القيمة الحرجة للطرف الأيمن لتوزيع فيشر."),
    f("FISHER", Statistics, "x", "FISHER(0)", "Fisher transformation.", "تحويل فيشر."),
    f("FISHERINV", Statistics, "x", "FISHERINV(0)", "Inverse Fisher transformation.", "معكوس تحويل فيشر."),
    f("FIXED", Text, "number,[decimals],[no_commas]", "FIXED(1234.567,1)", "A number as a text with a fixed number of decimals and the signs of this computer's region.", "رقم على شكل نص بعدد ثابت من المنازل العشرية وبعلامات منطقة هذا الحاسوب."),
    f("FLOOR", Math, "number,multiple", "FLOOR(7,5)", "Rounds down to a multiple.", "يقرّب إلى أسفل حتى مضاعف."),
    f("FLOOR.MATH", Math, "number,[significance],[mode]", "FLOOR.MATH(-5,2,1)", "Round down to a multiple. A nonzero mode rounds negatives toward zero.", "يقرّب إلى المضاعف الأدنى. النمط غير الصفري يقرّب السالب نحو الصفر."),
    f("FLOOR.PRECISE", Math, "number,[significance]", "FLOOR.PRECISE(-5,2)", "Round down using the absolute multiple.", "يقرّب للأسفل باستخدام القيمة المطلقة للمضاعف."),
    f("FORECAST", Statistics, "x,known_ys,known_xs", "FORECAST(6,{2,4,6},{1,2,3})", "What comes next on a straight line through the known values.", "القيمة المتوقعة على خط مستقيم عبر القيم المعروفة."),
    f("FORECAST.ETS", Statistics, "target,values,timeline,[seasonality],[completion],[aggregation]", "FORECAST.ETS(5,{2,4,6,8},{1,2,3,4},0)", "Forecast by exponential smoothing.", "التنبؤ بالتمهيد الأسي."),
    f("FORECAST.ETS.CONFINT", Statistics, "target,values,timeline,[confidence],[seasonality],[completion],[aggregation]", "FORECAST.ETS.CONFINT(5,{2,4,6,8},{1,2,3,4},0.95,0)", "Forecast confidence interval half-width.", "نصف عرض فترة الثقة للتنبؤ."),
    f("FORECAST.ETS.SEASONALITY", Statistics, "values,timeline,[completion],[aggregation]", "FORECAST.ETS.SEASONALITY({2,4,6,8},{1,2,3,4})", "Length of the repeating pattern.", "طول الدورة الموسمية."),
    f("FORECAST.ETS.STAT", Statistics, "values,timeline,statistic,[seasonality],[completion],[aggregation]", "FORECAST.ETS.STAT({2,4,6,8},{1,2,3,4},8)", "Smoothing parameter or forecast error measure.", "معامل التمهيد أو مقياس خطأ التنبؤ."),
    f("FORECAST.LINEAR", Statistics, "x,known_ys,known_xs", "FORECAST.LINEAR(6,{2,4,6},{1,2,3})", "What comes next on a straight line through the known values.", "القيمة المتوقعة على خط مستقيم عبر القيم المعروفة."),
    f("FORMULATEXT", Lookup, "ref", "FORMULATEXT(F1)", "The formula of a cell as a text.", "صيغة خلية على شكل نص."),
    f("FREQUENCY", Statistics, "array,bins", "FREQUENCY(B2:B6,{100,150})", "How many numbers fall between the limits.", "عدد الأرقام بين الحدود."),
    f("FTEST", Statistics, "array_a,array_b", "FTEST({1,2,3},{1,2,3})", "Two-tailed test of equal variances.", "اختبار تساوي التباين بطرفين."),
    f("FV", Financial, "rate,nper,pmt,[pv],[type]", "FV(0.1,2,-100)", "Future value after regular payments.", "القيمة المستقبلية بعد دفعات منتظمة."),
    f("FVSCHEDULE", Financial, "principal,schedule", "FVSCHEDULE(100,{0.1,0.2})", "Future value with a different rate each period.", "القيمة المستقبلية عند تغير المعدل كل فترة."),
    f("GAMMA", Statistics, "number", "GAMMA(5)", "Gamma function.", "دالة غاما."),
    f("GAMMA.DIST", Statistics, "x,alpha,beta,cumulative", "GAMMA.DIST(1,1,1,TRUE)", "Gamma distribution.", "توزيع غاما."),
    f("GAMMA.INV", Statistics, "probability,alpha,beta", "GAMMA.INV(0.5,1,1)", "Gamma quantile.", "معكوس توزيع غاما."),
    f("GAMMADIST", Statistics, "x,alpha,beta,cumulative", "GAMMADIST(1,1,1,TRUE)", "Gamma distribution.", "توزيع غاما."),
    f("GAMMAINV", Statistics, "probability,alpha,beta", "GAMMAINV(0.5,1,1)", "Gamma quantile.", "معكوس توزيع غاما."),
    f("GAMMALN", Statistics, "number", "GAMMALN(4)", "Natural logarithm of gamma.", "اللوغاريتم الطبيعي لدالة غاما."),
    f("GAMMALN.PRECISE", Statistics, "number", "GAMMALN.PRECISE(4)", "Natural logarithm of gamma.", "اللوغاريتم الطبيعي لدالة غاما."),
    f("GAUSS", Statistics, "x", "GAUSS(0)", "Normal probability between zero and x.", "الاحتمال الطبيعي بين الصفر والقيمة."),
    f("GCD", Math, "number1,[number2],...", "GCD(12,18)", "Greatest common divisor.", "القاسم المشترك الأكبر."),
    f("GEOMEAN", Statistics, "number1,[number2],...", "GEOMEAN(B2:B6)", "The geometric mean, for growth rates.", "المتوسط الهندسي، لمعدلات النمو."),
    f("GESTEP", Engineering, "number,[threshold]", "GESTEP(4,5)", "Returns 1 at or above the threshold and 0 below it.", "يعطي 1 إذا بلغ العدد الحد أو تجاوزه وإلا يعطي 0."),
    f("GROUPBY", Lists, "rows,array,function,[headers],[total],[order],[filter]", "GROUPBY({1;1},{2;3},SUM,0,0)", "Summarizes values by group.", "تلخص القيم حسب المجموعة."),
    f("GROWTH", Statistics, "known_ys,[known_xs],[new_xs],[const]", "GROWTH({2,4,8},{1,2,3},4)", "Predictions along an exponential curve.", "القيم المتوقعة على منحنى أسي."),
    f("HARMEAN", Statistics, "number1,[number2],...", "HARMEAN(B2:B6)", "The harmonic mean, for speeds and rates.", "المتوسط التوافقي، للسرعات والمعدلات."),
    f("HEX2BIN", Engineering, "number,[places]", "HEX2BIN(\"F\",5)", "Converts a hexadecimal number to binary.", "يحوّل من النظام السداسي عشر إلى النظام الثنائي."),
    f("HEX2DEC", Engineering, "number", "HEX2DEC(\"F\")", "Converts a hexadecimal number to decimal.", "يحوّل من النظام السداسي عشر إلى النظام العشري."),
    f("HEX2OCT", Engineering, "number,[places]", "HEX2OCT(\"F\")", "Converts a hexadecimal number to octal.", "يحوّل من النظام السداسي عشر إلى النظام الثماني."),
    f("HIJRI.DATE", Hijri, "year,month,day", "HIJRI.DATE(1447,9,1)", "The date of a Hijri year, month and day. Only in Jadawel.", "التاريخ من السنة والشهر واليوم بالهجري. في جداول فقط."),
    f("HIJRI.DAY", Hijri, "date", "HIJRI.DAY(D2)", "The Hijri day of a date. Only in Jadawel.", "اليوم الهجري لتاريخ. في جداول فقط."),
    f("HIJRI.DAYS.IN.MONTH", Hijri, "year,month", "HIJRI.DAYS.IN.MONTH(1447,9)", "How many days a Hijri month has, 29 or 30. Only in Jadawel.", "عدد أيام الشهر الهجري، 29 أو 30. في جداول فقط."),
    f("HIJRI.MONTH", Hijri, "date", "HIJRI.MONTH(D2)", "The Hijri month of a date, from 1 to 12. Only in Jadawel.", "الشهر الهجري لتاريخ، من 1 إلى 12. في جداول فقط."),
    f("HIJRI.MONTH.NAME", Hijri, "date,[language]", "HIJRI.MONTH.NAME(D2)", "The name of the Hijri month of a date. Only in Jadawel.", "اسم الشهر الهجري لتاريخ. في جداول فقط."),
    f("HIJRI.TEXT", Hijri, "date,[format]", "HIJRI.TEXT(D2,\"en\")", "A date written in the Hijri calendar. Only in Jadawel.", "تاريخ مكتوب بالتقويم الهجري. في جداول فقط."),
    f("HIJRI.TODAY", Hijri, "", "HIJRI.TODAY()", "The date of today, to use with the other Hijri functions. Only in Jadawel.", "تاريخ اليوم، ويُستعمل مع بقية الدوال الهجرية. في جداول فقط."),
    f("HIJRI.YEAR", Hijri, "date", "HIJRI.YEAR(D2)", "The Hijri year of a date. Only in Jadawel.", "السنة الهجرية لتاريخ. في جداول فقط."),
    f("HLOOKUP", Lookup, "lookup_value,table,row,[match_mode]", "HLOOKUP(\"City\",A1:D6,2,FALSE)", "Finds a value in the first row, and gives the cell some rows below.", "يبحث عن قيمة في الصف الأول، ويعطي الخلية التي تحتها بعدد من الصفوف."),
    f("HOUR", Date, "time", "HOUR(0.75)", "The hour of a time, from 0 to 23.", "الساعة من الوقت، من 0 إلى 23."),
    f("HSTACK", Lists, "array1,[array2],...", "HSTACK(A2:A6,C2:C6)", "Places ranges side by side and fills gaps with #N/A.", "تضع النطاقات جنبًا إلى جنب وتملأ الفجوات بالخطأ #N/A."),
    f("HYPERLINK", Lookup, "link,[shown_text]", "HYPERLINK(\"https://example.com\",\"Example\")", "A text that opens a link.", "نص يفتح رابطًا."),
    f("HYPGEOM.DIST", Statistics, "successes,sample,pop_success,population,cumulative", "HYPGEOM.DIST(1,2,2,4,FALSE)", "Hypergeometric distribution.", "التوزيع فوق الهندسي."),
    f("HYPGEOMDIST", Statistics, "successes,sample,pop_success,population", "HYPGEOMDIST(1,2,2,4)", "Probability when sampling without replacement.", "احتمال السحب دون إرجاع."),
    f("IF", Logic, "test,value_if_true,[value_if_false]", "IF(B2>100,\"High\",\"Low\")", "One value if a condition is true, and another one if not.", "قيمة إذا تحقق الشرط، وقيمة أخرى إذا لم يتحقق."),
    f("IFERROR", Logic, "value,value_if_error", "IFERROR(1/0,0)", "Another value in place of an error.", "قيمة أخرى بدل الخطأ."),
    f("IFNA", Logic, "value,value_if_na", "IFNA(NA(),\"None\")", "Another value in place of #N/A.", "قيمة أخرى بدل ‎#N/A."),
    f("IFS", Logic, "test1,value_if_true1,[test2],[value_if_true2],...2", "IFS(B2>150,\"High\",B2>100,\"Medium\")", "The value of the first condition that is true.", "قيمة أول شرط يتحقق."),
    f("IMABS", Engineering, "inumber", "IMABS(\"3+4i\")", "Returns the magnitude of a complex number.", "يحسب المقياس للعدد المركب."),
    f("IMAGE", About, "url,[alt_text],[sizing],[height],[width]", "IMAGE(\"https://example.org/photo.png\",\"Photo\")", "Press F9 on the cell to review the HTTPS link before opening the picture in your browser.", "اضغط \u{2066}F9\u{2069} على الخلية لمراجعة الرابط قبل فتح الصورة في المتصفح."),
    f("IMAGINARY", Engineering, "inumber", "IMAGINARY(\"3+4j\")", "Returns the imaginary coefficient of a complex number.", "يحسب معامل الجزء التخيلي للعدد المركب."),
    f("IMARGUMENT", Engineering, "inumber", "IMARGUMENT(\"i\")", "Returns the angle in radians of a complex number.", "يحسب الزاوية بالراديان للعدد المركب."),
    f("IMCONJUGATE", Engineering, "inumber", "IMCONJUGATE(\"3-4j\")", "Returns the complex conjugate of a complex number.", "يحسب المرافق للعدد المركب."),
    f("IMCOS", Engineering, "inumber", "IMCOS(\"0\")", "Returns the cosine of a complex number.", "يحسب جيب التمام للعدد المركب."),
    f("IMCOSH", Engineering, "inumber", "IMCOSH(\"0\")", "Returns the hyperbolic cosine of a complex number.", "يحسب جيب التمام الزائدي للعدد المركب."),
    f("IMCOT", Engineering, "inumber", "IMCOT(\"1\")", "Returns the cotangent of a complex number.", "يحسب ظل التمام للعدد المركب."),
    f("IMCSC", Engineering, "inumber", "IMCSC(\"1\")", "Returns the cosecant of a complex number.", "يحسب قاطع التمام للعدد المركب."),
    f("IMCSCH", Engineering, "inumber", "IMCSCH(\"1\")", "Returns the hyperbolic cosecant of a complex number.", "يحسب قاطع التمام الزائدي للعدد المركب."),
    f("IMDIV", Engineering, "inumber1,inumber2", "IMDIV(\"4+2i\",2)", "Divides complex numbers.", "يقسم عددًا مركبًا على آخر."),
    f("IMEXP", Engineering, "inumber", "IMEXP(\"0\")", "Returns the exponential of a complex number.", "يحسب القيمة الأسية للعدد المركب."),
    f("IMLN", Engineering, "inumber", "IMLN(\"1\")", "Returns the natural logarithm of a complex number.", "يحسب اللوغاريتم الطبيعي للعدد المركب."),
    f("IMLOG10", Engineering, "inumber", "IMLOG10(\"10\")", "Returns the base-10 logarithm of a complex number.", "يحسب اللوغاريتم العشري للعدد المركب."),
    f("IMLOG2", Engineering, "inumber", "IMLOG2(\"2\")", "Returns the base-2 logarithm of a complex number.", "يحسب اللوغاريتم الثنائي للعدد المركب."),
    f("IMPOWER", Engineering, "inumber,power", "IMPOWER(\"2\",3)", "Raises a complex number to a real power.", "يرفع عددًا مركبًا إلى أس حقيقي."),
    f("IMPRODUCT", Engineering, "inumber1,[inumber2],...", "IMPRODUCT(\"4+2i\",2)", "Multiplies complex numbers.", "يضرب الأعداد المركبة."),
    f("IMREAL", Engineering, "inumber", "IMREAL(\"3+4i\")", "Returns the real part of a complex number.", "يحسب الجزء الحقيقي للعدد المركب."),
    f("IMSEC", Engineering, "inumber", "IMSEC(\"0\")", "Returns the secant of a complex number.", "يحسب القاطع للعدد المركب."),
    f("IMSECH", Engineering, "inumber", "IMSECH(\"0\")", "Returns the hyperbolic secant of a complex number.", "يحسب القاطع الزائدي للعدد المركب."),
    f("IMSIN", Engineering, "inumber", "IMSIN(\"0\")", "Returns the sine of a complex number.", "يحسب الجيب للعدد المركب."),
    f("IMSINH", Engineering, "inumber", "IMSINH(\"0\")", "Returns the hyperbolic sine of a complex number.", "يحسب الجيب الزائدي للعدد المركب."),
    f("IMSQRT", Engineering, "inumber", "IMSQRT(\"4\")", "Returns the principal square root of a complex number.", "يحسب الجذر التربيعي الرئيسي للعدد المركب."),
    f("IMSUB", Engineering, "inumber1,inumber2", "IMSUB(\"4+2i\",2)", "Subtracts complex numbers.", "يطرح العدد المركب الثاني من الأول."),
    f("IMSUM", Engineering, "inumber1,[inumber2],...", "IMSUM(\"4+2i\",2)", "Adds complex numbers.", "يجمع الأعداد المركبة."),
    f("IMTAN", Engineering, "inumber", "IMTAN(\"0\")", "Returns the tangent of a complex number.", "يحسب الظل للعدد المركب."),
    f("INDEX", Lookup, "array,row,[col]", "INDEX(A2:C6,2,3)", "The cell in this row and column of a range.", "الخلية في هذا الصف والعمود من النطاق."),
    f("INDIRECT", Lookup, "ref_text,[a1_style]", "INDIRECT(\"B2\")", "The cell whose address is written in a text.", "الخلية التي عنوانها مكتوب في نص."),
    f("INT", Math, "number", "INT(7.8)", "Rounds down to a whole number.", "يقرّب إلى أسفل حتى عدد صحيح."),
    f("INTERCEPT", Statistics, "known_ys,known_xs", "INTERCEPT({3,5,7},{1,2,3})", "Where a straight line through the values crosses the axis.", "نقطة تقاطع الخط المستقيم مع المحور."),
    f("INTRATE", Financial, "settlement,maturity,investment,redemption,[basis]", "INTRATE(45292,45658,100,105)", "Annual interest rate on a fully invested security.", "معدل الفائدة السنوي على مبلغ مستثمر بالكامل."),
    f("IPMT", Financial, "rate,period,nper,pv,[fv],[type]", "IPMT(0.1,1,2,210)", "Interest portion of a payment, starting at period 1.", "جزء الفائدة من القسط بدءًا من الفترة الأولى."),
    f("IRR", Financial, "values,[guess]", "IRR({-100,60,55})", "Internal rate of return for regular intervals. The default guess is 10%.", "معدل العائد الداخلي لفترات منتظمة. التقدير الافتراضي 10٪."),
    f("ISBLANK", About, "value", "ISBLANK(A2)", "TRUE for an empty cell.", "‏TRUE إذا كانت الخلية فارغة."),
    f("ISERR", About, "value", "ISERR(1/0)", "TRUE for an error other than #N/A.", "‏TRUE لأي خطأ غير ‎#N/A."),
    f("ISERROR", About, "value", "ISERROR(1/0)", "TRUE for an error.", "‏TRUE إذا كانت القيمة خطأ."),
    f("ISEVEN", About, "number", "ISEVEN(4)", "TRUE for an even number.", "‏TRUE إذا كان الرقم زوجيًا."),
    f("ISFORMULA", About, "ref", "ISFORMULA(F1)", "TRUE for a cell with a formula.", "‏TRUE إذا كانت في الخلية صيغة."),
    f("ISLOGICAL", About, "value", "ISLOGICAL(TRUE)", "TRUE for TRUE or FALSE.", "‏TRUE إذا كانت القيمة TRUE أو FALSE."),
    f("ISNA", About, "value", "ISNA(NA())", "TRUE for #N/A.", "‏TRUE إذا كانت القيمة ‎#N/A."),
    f("ISNONTEXT", About, "value", "ISNONTEXT(B2)", "TRUE for anything but a text.", "‏TRUE لكل ما ليس نصًا."),
    f("ISNUMBER", About, "value", "ISNUMBER(B2)", "TRUE for a number.", "‏TRUE إذا كانت القيمة رقمًا."),
    f("ISO.CEILING", Math, "number,[significance]", "ISO.CEILING(-5,2)", "Round toward positive infinity to a multiple.", "يقرّب إلى مضاعف باتجاه اللانهاية الموجبة."),
    f("ISODD", About, "number", "ISODD(4)", "TRUE for an odd number.", "‏TRUE إذا كان الرقم فرديًا."),
    f("ISOMITTED", Lists, "value", "ISOMITTED(1)", "Tests whether an argument was omitted.", "تتحقق من ترك وسيطة فارغة."),
    f("ISOWEEKNUM", Date, "date", "ISOWEEKNUM(D2)", "The ISO week of the year.", "رقم الأسبوع من السنة حسب ISO."),
    f("ISPMT", Financial, "rate,period,periods,pv", "ISPMT(0.05,1,5,1000)", "Interest for a zero-based period with equal principal payments.", "فائدة فترة تبدأ من الصفر مع أقساط متساوية من أصل القرض."),
    f("ISREF", About, "value", "ISREF(B2)", "TRUE for a reference to cells.", "‏TRUE إذا كانت القيمة مرجعًا لخلايا."),
    f("ISTEXT", About, "value", "ISTEXT(A2)", "TRUE for a text.", "‏TRUE إذا كانت القيمة نصًا."),
    f("KURT", Statistics, "number1,[number2],...", "KURT(1,2,3,4)", "Sample excess kurtosis.", "التفرطح الزائد للعينة."),
    f("LAMBDA", Lists, "name,result", "LAMBDA(x,x+1)(2)", "Defines a function using names and a formula.", "تعرّف دالة بأسماء وصيغة."),
    f("LARGE", Statistics, "array,k", "LARGE(B2:B6,2)", "The second largest number, the third, and so on.", "ثاني أكبر رقم أو ثالثه وهكذا."),
    f("LCM", Math, "number1,[number2],...", "LCM(12,18)", "Least common multiple.", "المضاعف المشترك الأصغر."),
    f("LEFT", Text, "text,[length]", "LEFT(A2,2)", "The first characters of a text.", "الأحرف الأولى من النص."),
    f("LEFTB", Text, "text,[length]", "LEFTB(A2,2)", "Like LEFT, counted in bytes.", "مثل LEFT، والعد بالبايت."),
    f("LEN", Text, "text", "LEN(A2)", "How many characters a text has.", "عدد أحرف النص."),
    f("LENB", Text, "text", "LENB(A2)", "Like LEN, counted in bytes.", "مثل LEN، والعد بالبايت."),
    f("LET", Lists, "name1,name_value1,[name2],[name_value2],...2", "LET(x,B2,x*2)", "Gives names to values. The last argument is the result.", "يعطي القيم أسماء، والوسيطة الأخيرة هي النتيجة."),
    f("LINEST", Statistics, "known_ys,[known_xs],[const],[stats]", "LINEST({3,5,7})", "Linear regression coefficients and optional statistics.", "معاملات الانحدار الخطي وإحصاءاته الاختيارية."),
    f("LN", Math, "number", "LN(10)", "The natural logarithm.", "اللوغاريتم الطبيعي."),
    f("LOG", Math, "number,[base]", "LOG(8,2)", "The logarithm to a base, 10 if it is left out.", "اللوغاريتم لأساس، وهو 10 إذا تُرك."),
    f("LOG10", Math, "number", "LOG10(1000)", "The logarithm to base 10.", "اللوغاريتم للأساس 10."),
    f("LOGEST", Statistics, "known_ys,[known_xs],[const],[stats]", "LOGEST({2,4,8})", "Exponential regression coefficients and optional statistics.", "معاملات الانحدار الأسي وإحصاءاته الاختيارية."),
    f("LOGINV", Statistics, "probability,mean,sd", "LOGINV(0.5,0,1)", "Lognormal quantile.", "معكوس التوزيع اللوغاريتمي الطبيعي."),
    f("LOGNORM.DIST", Statistics, "x,mean,sd,cumulative", "LOGNORM.DIST(1,0,1,TRUE)", "Lognormal distribution.", "التوزيع اللوغاريتمي الطبيعي."),
    f("LOGNORM.INV", Statistics, "probability,mean,sd", "LOGNORM.INV(0.5,0,1)", "Lognormal quantile.", "معكوس التوزيع اللوغاريتمي الطبيعي."),
    f("LOGNORMDIST", Statistics, "x,mean,sd", "LOGNORMDIST(1,0,1)", "Lognormal cumulative probability.", "الاحتمال التراكمي اللوغاريتمي الطبيعي."),
    f("LOOKUP", Lookup, "lookup_value,lookup_array,[result_array]", "LOOKUP(2,{1,2,3},{10,20,30})", "Finds a value in a sorted list, and gives the one beside it.", "يبحث عن قيمة في قائمة مرتبة، ويعطي القيمة المقابلة."),
    f("LOWER", Text, "text", "LOWER(A2)", "In lower case.", "بأحرف صغيرة."),
    f("MAKEARRAY", Lists, "rows,cols,function", "MAKEARRAY(2,2,LAMBDA(i,j,i*j))", "Builds an array from row and column numbers.", "تنشئ نطاقًا من أرقام الصفوف والأعمدة."),
    f("MAP", Lists, "array,function", "MAP({2,3},LAMBDA(x,x*2))", "Applies a function to each value.", "تطبق دالة على كل قيمة."),
    f("MATCH", Lookup, "lookup_value,lookup_array,[match_mode]", "MATCH(\"Sara\",A2:A6,0)", "Where a value stands in a list.", "موضع القيمة في القائمة."),
    f("MAX", Statistics, "number1,[number2],...", "MAX(B2:B6)", "The largest number.", "أكبر رقم."),
    f("MAXA", Statistics, "value1,[value2],...", "MAXA(B2:B6)", "The largest value, where a text counts as 0 and TRUE as 1.", "أكبر قيمة، والنص يُحسب 0 و‏TRUE‏ تُحسب 1."),
    f("MAXIFS", Statistics, "max_range,criteria_range1,criteria1,[criteria_range2],[criteria2],...2", "MAXIFS(B2:B6,C2:C6,\"Cairo\")", "The largest number of the cells that meet conditions.", "أكبر رقم في الخلايا التي تحقق شروطًا."),
    f("MDETERM", Math, "array", "MDETERM({1,2;3,4})", "Determinant of a square matrix.", "محدّد المصفوفة المربعة."),
    f("MDURATION", Financial, "settlement,maturity,coupon,yld,frequency,[basis]", "MDURATION(45292,45658,0.05,0.05,1)", "Modified duration in years.", "المدة المعدلة بالسنوات."),
    f("MEDIAN", Statistics, "number1,[number2],...", "MEDIAN(B2:B6)", "The number in the middle.", "الرقم الأوسط."),
    f("MID", Text, "text,start,length", "MID(A2,2,2)", "Characters from the middle of a text.", "أحرف من وسط النص."),
    f("MIDB", Text, "text,start,length", "MIDB(A2,2,2)", "Like MID, counted in bytes.", "مثل MID، والعد بالبايت."),
    f("MIN", Statistics, "number1,[number2],...", "MIN(B2:B6)", "The smallest number.", "أصغر رقم."),
    f("MINA", Statistics, "value1,[value2],...", "MINA(B2:B6)", "The smallest value, where a text counts as 0 and TRUE as 1.", "أصغر قيمة، والنص يُحسب 0 و‏TRUE‏ تُحسب 1."),
    f("MINIFS", Statistics, "min_range,criteria_range1,criteria1,[criteria_range2],[criteria2],...2", "MINIFS(B2:B6,C2:C6,\"Cairo\")", "The smallest number of the cells that meet conditions.", "أصغر رقم في الخلايا التي تحقق شروطًا."),
    f("MINUTE", Date, "time", "MINUTE(0.76)", "The minute of a time, from 0 to 59.", "الدقيقة من الوقت، من 0 إلى 59."),
    f("MINVERSE", Math, "array", "MINVERSE({2,0;0,4})", "Inverse of a nonsingular square matrix.", "معكوس مصفوفة مربعة محدّدها غير صفري."),
    f("MIRR", Financial, "values,finance_rate,reinvest_rate", "MIRR({-100,50,66},0.05,0.1)", "Return allowing for financing and reinvestment rates.", "العائد مع مراعاة معدلي التمويل وإعادة الاستثمار."),
    f("MMULT", Math, "array_a,array_b", "MMULT({1,2},{3;4})", "Matrix product, multiplying rows by columns.", "حاصل ضرب المصفوفتين بضرب الصفوف في الأعمدة."),
    f("MOD", Math, "number,divisor", "MOD(7,5)", "What is left after dividing.", "باقي القسمة."),
    f("MODE", Statistics, "number1,[number2],...", "MODE(B2:B6)", "The most frequent number. Ties go to the first encountered.", "الرقم الأكثر تكرارًا."),
    f("MODE.MULT", Statistics, "number1,[number2],...", "MODE.MULT(B2:B6)", "All the most frequent numbers in order of first appearance.", "كل الأرقام الأكثر تكرارًا."),
    f("MODE.SNGL", Statistics, "number1,[number2],...", "MODE.SNGL(B2:B6)", "The most frequent number. Ties go to the first encountered.", "الرقم الأكثر تكرارًا."),
    f("MONTH", Date, "date", "MONTH(D2)", "The month of a date, from 1 to 12.", "الشهر من التاريخ، من 1 إلى 12."),
    f("MROUND", Math, "number,significance", "MROUND(7,2)", "Round to the nearest multiple.", "يقرّب إلى أقرب مضاعف."),
    f("MULTINOMIAL", Math, "number1,[number2],...", "MULTINOMIAL(2,3,4)", "Factorial of the sum divided by the product of factorials.", "مضروب المجموع مقسومًا على حاصل ضرب المضروبات."),
    f("MUNIT", Math, "dimension", "MUNIT(3)", "Square identity matrix of the requested size.", "مصفوفة الوحدة المربعة بالحجم المطلوب."),
    f("N", About, "value", "N(TRUE)", "The value as a number.", "القيمة على شكل رقم."),
    f("NA", About, "", "NA()", "The error #N/A, for a value that is missing.", "الخطأ ‎#N/A، لقيمة غير متوفرة."),
    f("NEGBINOM.DIST", Statistics, "failures,successes,probability,cumulative", "NEGBINOM.DIST(1,1,0.5,FALSE)", "Negative binomial distribution.", "توزيع ثنائي الحدين السالب."),
    f("NEGBINOMDIST", Statistics, "failures,successes,probability", "NEGBINOMDIST(1,1,0.5)", "Probability of failures before the last success.", "احتمال عدد الإخفاقات قبل النجاح الأخير."),
    f("NETWORKDAYS", Date, "start_date,end_date,[holidays]", "NETWORKDAYS(D2,D6)", "The working days between two dates, with Saturday and Sunday off.", "أيام العمل بين تاريخين، والعطلة السبت والأحد."),
    f("NETWORKDAYS.INTL", Date, "start_date,end_date,[weekend],[holidays]", "NETWORKDAYS.INTL(D2,D6,7)", "The working days between two dates, with your own weekend.", "أيام العمل بين تاريخين، مع عطلة الأسبوع التي تختارها."),
    f("NOMINAL", Financial, "effect_rate,npery", "NOMINAL(0.1025,2)", "Nominal annual rate for a given effective rate.", "المعدل السنوي الاسمي المقابل للمعدل الفعلي."),
    f("NORM.DIST", Statistics, "x,mean,sd,cumulative", "NORM.DIST(0,0,1,TRUE)", "Normal distribution.", "التوزيع الطبيعي."),
    f("NORM.INV", Statistics, "probability,mean,sd", "NORM.INV(0.5,2,1)", "Normal quantile.", "القيمة المقابلة لاحتمال في التوزيع الطبيعي."),
    f("NORM.S.DIST", Statistics, "x,cumulative", "NORM.S.DIST(0,TRUE)", "Standard normal distribution.", "التوزيع الطبيعي المعياري."),
    f("NORM.S.INV", Statistics, "probability", "NORM.S.INV(0.5)", "Standard normal quantile.", "معكوس التوزيع الطبيعي المعياري."),
    f("NORMDIST", Statistics, "x,mean,sd,cumulative", "NORMDIST(0,0,1,TRUE)", "Normal distribution.", "التوزيع الطبيعي."),
    f("NORMINV", Statistics, "probability,mean,sd", "NORMINV(0.5,2,1)", "Normal quantile.", "القيمة المقابلة لاحتمال في التوزيع الطبيعي."),
    f("NORMSDIST", Statistics, "x", "NORMSDIST(0)", "Standard normal cumulative probability.", "الاحتمال التراكمي الطبيعي المعياري."),
    f("NORMSINV", Statistics, "probability", "NORMSINV(0.5)", "Standard normal quantile.", "معكوس التوزيع الطبيعي المعياري."),
    f("NOT", Logic, "logical", "NOT(B2>100)", "TRUE becomes FALSE, and FALSE becomes TRUE.", "تصبح TRUE‏ FALSE، وتصبح FALSE‏ TRUE."),
    f("NOW", Date, "", "NOW()", "The date and time now.", "التاريخ والوقت الآن."),
    f("NPER", Financial, "rate,pmt,pv,[fv],[type]", "NPER(0.1,-121,210)", "Number of periods for fixed payments.", "عدد الفترات اللازمة عند ثبات القسط."),
    f("NPV", Financial, "rate,value1,[value2],...", "NPV(0.1,110,121)", "Present value of cash flows starting one period from now.", "القيمة الحالية لتدفقات نقدية تبدأ بعد فترة واحدة."),
    f("NUMBERVALUE", Text, "text,[decimal],[group]", "NUMBERVALUE(\"1.234,5\",\",\",\".\")", "Makes a number of a text, with the signs that you say.", "يحول نصًا إلى رقم، بالفواصل التي تحددها."),
    f("OCT2BIN", Engineering, "number,[places]", "OCT2BIN(17,5)", "Converts an octal number to binary.", "يحوّل من النظام الثماني إلى النظام الثنائي."),
    f("OCT2DEC", Engineering, "number", "OCT2DEC(17)", "Converts an octal number to decimal.", "يحوّل من النظام الثماني إلى النظام العشري."),
    f("OCT2HEX", Engineering, "number,[places]", "OCT2HEX(17)", "Converts an octal number to hexadecimal.", "يحوّل من النظام الثماني إلى النظام السداسي عشر."),
    f("ODD", Math, "number", "ODD(2)", "Round away from zero to an odd integer.", "يقرّب بعيدًا عن الصفر إلى عدد فردي."),
    f("ODDFPRICE", Financial, "settlement,maturity,issue,first_coupon,rate,yld,redemption,frequency,[basis]", "ODDFPRICE(45292,45658,44927,45474,0,0,100,2)", "Price per 100 with an irregular first coupon.", "السعر لكل مئة عند اختلاف مدة القسيمة الأولى."),
    f("ODDFYIELD", Financial, "settlement,maturity,issue,first_coupon,rate,price,redemption,frequency,[basis]", "ODDFYIELD(45292,45658,44927,45474,0,100,100,2)", "Annual yield with an irregular first coupon.", "العائد السنوي عند اختلاف مدة القسيمة الأولى."),
    f("ODDLPRICE", Financial, "settlement,maturity,last_interest,rate,yld,redemption,frequency,[basis]", "ODDLPRICE(45292,45658,44927,0.05,0,100,2)", "Price per 100 with an irregular last coupon.", "السعر لكل مئة عند اختلاف مدة القسيمة الأخيرة."),
    f("ODDLYIELD", Financial, "settlement,maturity,last_interest,rate,price,redemption,frequency,[basis]", "ODDLYIELD(45292,45658,44927,0.05,105,100,2)", "Annual yield with an irregular last coupon.", "العائد السنوي عند اختلاف مدة القسيمة الأخيرة."),
    f("OFFSET", Lookup, "ref,rows,cols,[height],[width]", "OFFSET(A2,1,1)", "The cells some rows and columns away.", "الخلايا التي تبعد عددًا من الصفوف والأعمدة."),
    f("OR", Logic, "logical1,[logical2],...", "OR(B2>100,B3>100)", "TRUE if one condition is true.", "‏TRUE إذا تحقق شرط واحد على الأقل."),
    f("PDURATION", Financial, "rate,pv,fv", "PDURATION(0.1,100,121)", "Periods needed to reach a target value.", "عدد الفترات اللازمة لبلوغ القيمة المستهدفة."),
    f("PEARSON", Statistics, "ys,xs", "PEARSON(B2:B6,D2:D6)", "How closely two lists move together, from -1 to 1.", "مدى ارتباط قائمتين، من ‎-1 إلى 1."),
    f("PERCENTILE", Statistics, "array,part", "PERCENTILE(B2:B6,0.9)", "The number that this part of the list is not above.", "الرقم الذي لا تتجاوزه هذه النسبة من القائمة."),
    f("PERCENTILE.EXC", Statistics, "array,part", "PERCENTILE.EXC(B2:B6,0.5)", "Like PERCENTILE.INC, without the ends 0 and 1.", "مثل PERCENTILE.INC، دون الطرفين 0 و1."),
    f("PERCENTILE.INC", Statistics, "array,part", "PERCENTILE.INC(B2:B6,0.9)", "The number that this part of the list is not above.", "الرقم الذي لا تتجاوزه هذه النسبة من القائمة."),
    f("PERCENTOF", Lists, "part,whole", "PERCENTOF(2,4)", "Divides the sum of the part by the sum of the whole.", "تقسم مجموع الجزء على مجموع الكل."),
    f("PERCENTRANK", Statistics, "array,x,[digits]", "PERCENTRANK(B2:B6,120)", "Where a number stands in a list, from 0 to 1.", "موقع الرقم في القائمة، من 0 إلى 1."),
    f("PERCENTRANK.EXC", Statistics, "array,x,[digits]", "PERCENTRANK.EXC(B2:B6,120)", "Like PERCENTRANK.INC, without the ends 0 and 1.", "مثل PERCENTRANK.INC، دون الطرفين 0 و1."),
    f("PERCENTRANK.INC", Statistics, "array,x,[digits]", "PERCENTRANK.INC(B2:B6,120)", "Where a number stands in a list, from 0 to 1.", "موقع الرقم في القائمة، من 0 إلى 1."),
    f("PERMUT", Statistics, "number,chosen", "PERMUT(5,2)", "Ordered selections without repetition.", "التباديل دون تكرار."),
    f("PERMUTATIONA", Statistics, "number,chosen", "PERMUTATIONA(5,2)", "Ordered selections with repetition.", "التباديل مع التكرار."),
    f("PHI", Statistics, "x", "PHI(0)", "Standard normal density.", "كثافة التوزيع الطبيعي المعياري."),
    f("PHONETIC", Text, "ref", "PHONETIC(A2)", "Reads phonetic guides from cells, keeping text without a guide.", "يستخرج النطق من الخلايا ويُبقي النص الذي لا دليل نطق له."),
    f("PI", Math, "", "PI()", "The number π.", "العدد π."),
    f("PIVOTBY", Lists, "rows,cols,array,function,[headers],[total1],[order1],[total2],[order2],[filter]", "PIVOTBY(A1:A6,C1:C6,B1:B6,SUM,3)", "Summarizes values by row and column groups.", "تلخص القيم حسب مجموعات الصفوف والأعمدة."),
    f("PMT", Financial, "rate,nper,pv,[fv],[type]", "PMT(0.1,2,210)", "Fixed payment per period.", "القسط الثابت لكل فترة."),
    f("POISSON", Statistics, "x,mean,cumulative", "POISSON(1,1,FALSE)", "Poisson distribution.", "توزيع بواسون."),
    f("POISSON.DIST", Statistics, "x,mean,cumulative", "POISSON.DIST(1,1,FALSE)", "Poisson distribution.", "توزيع بواسون."),
    f("POWER", Math, "number,power", "POWER(2,10)", "A number raised to a power.", "رقم مرفوع إلى أس."),
    f("PPMT", Financial, "rate,period,nper,pv,[fv],[type]", "PPMT(0.1,1,2,210)", "Principal portion of a payment, starting at period 1.", "الجزء المسدد من أصل القرض بدءًا من الفترة الأولى."),
    f("PRICE", Financial, "settlement,maturity,rate,yld,redemption,frequency,[basis]", "PRICE(45292,45658,0.05,0.05,100,2)", "Price per 100 face value of a coupon bond.", "سعر السند الدوري لكل مئة من القيمة الاسمية."),
    f("PRICEDISC", Financial, "settlement,maturity,discount,redemption,[basis]", "PRICEDISC(45292,45658,0.05,100)", "Price per 100 of a discounted security.", "سعر الورقة المخصومة لكل مئة من القيمة الاسمية."),
    f("PRICEMAT", Financial, "settlement,maturity,issue,rate,yld,[basis]", "PRICEMAT(45292,45658,44927,0.05,0)", "Price per 100 when interest is paid at maturity.", "السعر لكل مئة عند دفع الفائدة في تاريخ الاستحقاق."),
    f("PROB", Statistics, "array,probabilities,[lower],[upper]", "PROB({1,2},{0.4,0.6},2)", "Probability of values in an interval.", "احتمال القيم ضمن فترة."),
    f("PRODUCT", Math, "number1,[number2],...", "PRODUCT(2,3,4)", "Multiplies the numbers.", "يضرب الأرقام."),
    f("PROPER", Text, "text", "PROPER(\"new cairo\")", "Starts each word with a capital letter.", "يبدأ كل كلمة بحرف كبير."),
    f("PV", Financial, "rate,nper,pmt,[fv],[type]", "PV(0.1,2,-121)", "Present value of a series of payments.", "القيمة الحالية لسلسلة دفعات."),
    f("QUARTILE", Statistics, "array,k", "QUARTILE(B2:B6,1)", "The number at a quarter, half or three quarters of the list.", "الرقم عند ربع القائمة أو نصفها أو ثلاثة أرباعها."),
    f("QUARTILE.EXC", Statistics, "array,k", "QUARTILE.EXC(B2:B6,1)", "Like QUARTILE.INC, without the ends 0 and 1.", "مثل QUARTILE.INC، دون الطرفين 0 و1."),
    f("QUARTILE.INC", Statistics, "array,k", "QUARTILE.INC(B2:B6,1)", "The number at a quarter, half or three quarters of the list.", "الرقم عند ربع القائمة أو نصفها أو ثلاثة أرباعها."),
    f("QUOTIENT", Math, "numerator,denominator", "QUOTIENT(17,5)", "Integer part of a division.", "الجزء الصحيح من ناتج القسمة."),
    f("RADIANS", Math, "number", "RADIANS(180)", "Convert degrees to radians.", "يحوّل الدرجات إلى راديان."),
    f("RAND", Math, "", "RAND()", "Random number from zero up to but excluding one, renewed on recalculation.", "عدد عشوائي من صفر إلى أقل من واحد يتغير عند إعادة الحساب."),
    f("RANDARRAY", Math, "[rows],[cols],[min],[max],[whole_number]", "RANDARRAY(2,3)", "Fill a rectangle with fresh random values on recalculation.", "يملأ نطاقًا مستطيلًا بقيم عشوائية جديدة عند إعادة الحساب."),
    f("RANDBETWEEN", Math, "bottom,top", "RANDBETWEEN(1,6)", "Random integer between the two limits, inclusive.", "عدد صحيح عشوائي بين الحدين بما فيهما."),
    f("RANK", Statistics, "number,ref,[order]", "RANK(B2,B2:B6)", "The place of a number in a list. Equal numbers share the best place.", "ترتيب الرقم في القائمة. الأرقام المتساوية لها أفضل ترتيب."),
    f("RANK.AVG", Statistics, "number,ref,[order]", "RANK.AVG(B3,B2:B6)", "The place of a number in a list. Equal numbers get the average place.", "ترتيب الرقم في القائمة. الأرقام المتساوية لها متوسط الترتيب."),
    f("RANK.EQ", Statistics, "number,ref,[order]", "RANK.EQ(B2,B2:B6)", "The place of a number in a list. Equal numbers share the best place.", "ترتيب الرقم في القائمة. الأرقام المتساوية لها أفضل ترتيب."),
    f("RATE", Financial, "nper,pmt,pv,[fv],[type],[guess]", "RATE(2,-121,210)", "Interest rate per payment period. The initial guess defaults to 10%.", "معدل الفائدة لكل فترة سداد. التقدير الأولي الافتراضي 10٪."),
    f("RECEIVED", Financial, "settlement,maturity,investment,discount,[basis]", "RECEIVED(45292,45658,95,0.05)", "Amount received at maturity.", "المبلغ المقبوض عند الاستحقاق."),
    f("REDUCE", Lists, "[initial],array,function", "REDUCE(0,{2,3},LAMBDA(a,x,a+x))", "Combines values into one result.", "تجمع القيم في نتيجة واحدة."),
    f("REGEXEXTRACT", Text, "text,pattern,[return_mode],[case]", "REGEXEXTRACT(\"Order 125\",\"[0-9]+\")", "The part of a text that fits a pattern.", "جزء النص الذي يطابق نمطًا."),
    f("REGEXREPLACE", Text, "text,pattern,replacement,[instance],[case]", "REGEXREPLACE(\"Order 125\",\"[0-9]+\",\"200\")", "Replaces what fits a pattern.", "يستبدل ما يطابق نمطًا."),
    f("REGEXTEST", Text, "text,pattern,[case]", "REGEXTEST(\"Order 125\",\"[0-9]+\")", "TRUE if a text fits a pattern.", "‏TRUE إذا طابق النص نمطًا."),
    f("REPLACE", Text, "old_text,start,length,new_text", "REPLACE(A2,1,1,\"D\")", "Replaces characters by their place.", "يستبدل أحرفًا حسب موضعها."),
    f("REPLACEB", Text, "old_text,start,length,new_text", "REPLACEB(A2,1,1,\"D\")", "Like REPLACE, counted in bytes.", "مثل REPLACE، والعد بالبايت."),
    f("REPT", Text, "text,times", "REPT(\"*\",5)", "Repeats a text.", "يكرر النص."),
    f("RIGHT", Text, "text,[length]", "RIGHT(A2,2)", "The last characters of a text.", "الأحرف الأخيرة من النص."),
    f("RIGHTB", Text, "text,[length]", "RIGHTB(A2,2)", "Like RIGHT, counted in bytes.", "مثل RIGHT، والعد بالبايت."),
    f("ROMAN", Math, "number,[form]", "ROMAN(1999)", "Write a number as Roman numerals in Latin letters. Forms 0–4 range from classic to simplified.", "تحوّل العدد مثل 1999 إلى نص بالأرقام الرومانية بحروف لاتينية مثل I وV وX، فتكتب MCMXCIX. اختر 0 للصيغة التقليدية أو 1 إلى 4 للتبسيط. لا تكتب العدد بحروف عربية أو بأرقام مشرقية مثل ١٩٩٩."),
    f("ROUND", Math, "number,digits", "ROUND(3.14159,2)", "Rounds to a number of decimals.", "يقرّب إلى عدد من المنازل العشرية."),
    f("ROUNDDOWN", Math, "number,digits", "ROUNDDOWN(3.99,1)", "Rounds toward zero.", "يقرّب نحو الصفر."),
    f("ROUNDUP", Math, "number,digits", "ROUNDUP(3.01,1)", "Rounds away from zero.", "يقرّب بعيدًا عن الصفر."),
    f("ROW", Lookup, "[ref]", "ROW(B5)", "The number of the row.", "رقم الصف."),
    f("ROWS", Lookup, "array", "ROWS(A2:A6)", "How many rows a range has.", "عدد صفوف النطاق."),
    f("RRI", Financial, "nper,pv,fv", "RRI(2,100,121)", "Equivalent growth rate per period.", "معدل النمو المكافئ لكل فترة."),
    f("RSQ", Statistics, "known_ys,known_xs", "RSQ(B2:B6,D2:D6)", "How well a straight line fits, from 0 to 1.", "مدى ملاءمة الخط المستقيم، من 0 إلى 1."),
    f("RTD", About, "program,server,topic1,[topic2],...", "RTD(\"Example\",\"\",\"Sales\")", SAVED_EN, SAVED_AR),
    f("SCAN", Lists, "[initial],array,function", "SCAN(0,{2,3},LAMBDA(a,x,a+x))", "Shows each running result.", "تعرض كل نتيجة تراكمية."),
    f("SEARCH", Text, "find_text,text,[start]", "SEARCH(\"A\",A2)", "Where a text stands in another one. Upper and lower case are the same.", "موضع نص داخل نص آخر، دون مراعاة حالة الأحرف."),
    f("SEARCHB", Text, "find_text,text,[start]", "SEARCHB(\"A\",A2)", "Like SEARCH, counted in bytes.", "مثل SEARCH، والعد بالبايت."),
    f("SEC", Math, "number", "SEC(0)", "Secant of an angle in radians.", "قاطع زاوية بالراديان."),
    f("SECH", Math, "number", "SECH(0)", "Hyperbolic secant.", "القاطع الزائدي."),
    f("SECOND", Date, "time", "SECOND(0.7601)", "The second of a time, from 0 to 59.", "الثانية من الوقت، من 0 إلى 59."),
    f("SEQUENCE", Lists, "rows,[cols],[start],[step]", "SEQUENCE(5)", "A list of numbers that count up.", "قائمة أرقام متسلسلة."),
    f("SERIESSUM", Math, "x,n,m,coefficients", "SERIESSUM(2,1,2,{1,2,3})", "Sum powers of x starting at exponent n and stepping by m, weighted by coefficients.", "يجمع قوى س مضروبة في معاملاتها بدءًا من الأس الأول وبالخطوة المحددة."),
    f("SHEET", About, "[value]", "SHEET()", "The number of a sheet.", "رقم الورقة."),
    f("SHEETS", About, "", "SHEETS()", "How many sheets the file has.", "عدد أوراق الملف."),
    f("SIGN", Math, "number", "SIGN(-5)", "1, 0 or -1, for the sign of a number.", "‏1 أو 0 أو ‎-1 حسب إشارة الرقم."),
    f("SIN", Math, "number", "SIN(0)", "Sine of an angle in radians.", "جيب زاوية بالراديان."),
    f("SINH", Math, "number", "SINH(0)", "Hyperbolic sine.", "الجيب الزائدي."),
    f("SKEW", Statistics, "number1,[number2],...", "SKEW(1,2,3)", "Sample skewness.", "التواء العينة."),
    f("SKEW.P", Statistics, "number1,[number2],...", "SKEW.P(1,2,3)", "Population skewness.", "التواء المجتمع."),
    f("SLN", Financial, "cost,salvage,life", "SLN(1000,100,5)", "Straight-line depreciation per period.", "الإهلاك بالقسط الثابت لكل فترة."),
    f("SLOPE", Statistics, "known_ys,known_xs", "SLOPE({3,5,7},{1,2,3})", "How steep a straight line through the values is.", "ميل الخط المستقيم عبر القيم."),
    f("SMALL", Statistics, "array,k", "SMALL(B2:B6,2)", "The second smallest number, the third, and so on.", "ثاني أصغر رقم أو ثالثه وهكذا."),
    f("SORT", Lists, "array,[sort_index],[order],[by_col]", "SORT(A2:B6,2,-1)", "Sorts the rows of a range.", "يرتب صفوف النطاق."),
    f("SORTBY", Lists, "array,by_array1,[order1],[by_array2],[order2],...2", "SORTBY(A2:A6,B2:B6,-1)", "Sorts a range by another one.", "يرتب نطاقًا حسب نطاق آخر."),
    f("SQRT", Math, "number", "SQRT(16)", "The square root.", "الجذر التربيعي."),
    f("SQRTPI", Math, "number", "SQRTPI(1)", "Square root of the number times pi.", "الجذر التربيعي لحاصل ضرب العدد في ط."),
    f("STANDARDIZE", Statistics, "x,mean,sd", "STANDARDIZE(5,3,2)", "Distance from the mean in standard deviations.", "البعد عن المتوسط بالانحرافات المعيارية."),
    f("STDEV", Statistics, "number1,[number2],...", "STDEV(B2:B6)", "The standard deviation of a sample.", "الانحراف المعياري لعينة."),
    f("STDEV.P", Statistics, "number1,[number2],...", "STDEV.P(B2:B6)", "The standard deviation of all values.", "الانحراف المعياري لكل القيم."),
    f("STDEV.S", Statistics, "number1,[number2],...", "STDEV.S(B2:B6)", "The standard deviation of a sample.", "الانحراف المعياري لعينة."),
    f("STDEVA", Statistics, "value1,[value2],...", "STDEVA(B2:B6)", "Like STDEV.S, where a text counts as 0 and TRUE as 1.", "مثل STDEV.S، والنص يُحسب 0 و‏TRUE‏ تُحسب 1."),
    f("STDEVP", Statistics, "number1,[number2],...", "STDEVP(B2:B6)", "The standard deviation of all values.", "الانحراف المعياري لكل القيم."),
    f("STDEVPA", Statistics, "value1,[value2],...", "STDEVPA(B2:B6)", "Like STDEV.P, where a text counts as 0 and TRUE as 1.", "مثل STDEV.P، والنص يُحسب 0 و‏TRUE‏ تُحسب 1."),
    f("STEYX", Statistics, "known_ys,known_xs", "STEYX({3,5,7},{1,2,3})", "Standard error of predicted y.", "الخطأ المعياري للقيم المتوقعة."),
    f("STOCKHISTORY", About, "stock,start_date,[end_date],[interval],[headers],[property1],...", "STOCKHISTORY(\"MSFT\",46023)", SAVED_EN, SAVED_AR),
    f("SUBSTITUTE", Text, "text,old_text,new_text,[instance]", "SUBSTITUTE(C2,\"Ri\",\"RI\")", "Replaces one text with another.", "يستبدل نصًا بنص آخر."),
    f("SUBTOTAL", Math, "function_num,ref1,[ref2],...", "SUBTOTAL(9,B2:B6)", "A total of the rows that a filter shows.", "إجمالي الصفوف التي تظهر بعد التصفية."),
    f("SUM", Math, "number1,[number2],...", "SUM(B2:B6)", "Adds the numbers.", "يجمع الأرقام."),
    f("SUMIF", Math, "range,criteria,[sum_range]", "SUMIF(C2:C6,\"Cairo\",B2:B6)", "Adds the cells that meet a condition.", "يجمع الخلايا التي تحقق شرطًا."),
    f("SUMIFS", Math, "sum_range,criteria_range1,criteria1,[criteria_range2],[criteria2],...2", "SUMIFS(B2:B6,C2:C6,\"Cairo\",B2:B6,\">100\")", "Adds the cells that meet several conditions.", "يجمع الخلايا التي تحقق عدة شروط."),
    f("SUMPRODUCT", Math, "array1,[array2],...", "SUMPRODUCT(B2:B4,{1;2;3})", "Multiplies the lists row by row, and adds the results.", "يضرب القوائم صفًا بصف ثم يجمع النتائج."),
    f("SUMSQ", Math, "number1,[number2],...", "SUMSQ(3,4)", "Sum of squares.", "مجموع المربعات."),
    f("SUMX2MY2", Math, "array_a,array_b", "SUMX2MY2({3,4},{1,2})", "Sum of differences of squares of paired values.", "مجموع فروق مربعات القيم المتناظرة."),
    f("SUMX2PY2", Math, "array_a,array_b", "SUMX2PY2({3,4},{1,2})", "Sum of squares of both members of each pair.", "مجموع مربعات القيم في كل زوج."),
    f("SUMXMY2", Math, "array_a,array_b", "SUMXMY2({3,4},{1,2})", "Sum of squared differences of paired values.", "مجموع مربعات الفروق بين القيم المتناظرة."),
    f("SWITCH", Logic, "expression,value1,result1,[value2],[result2],...2", "SWITCH(C2,\"Riyadh\",\"SA\",\"Cairo\",\"EG\")", "The result beside the first value that is equal. One more argument at the end is for all others.", "النتيجة المقابلة لأول قيمة مساوية. وسيطة إضافية في النهاية تكون لما سواها."),
    f("SYD", Financial, "cost,salvage,life,period", "SYD(1000,100,5,1)", "Depreciation by the sum of the years’ digits.", "الإهلاك بطريقة مجموع أرقام السنوات."),
    f("T", Text, "value", "T(A2)", "The value if it is a text, and nothing if not.", "القيمة إذا كانت نصًا، ولا شيء إذا لم تكن."),
    f("T.DIST", Statistics, "x,df,cumulative", "T.DIST(0,5,TRUE)", "Student t distribution.", "توزيع ستيودنت."),
    f("T.DIST.2T", Statistics, "x,df", "T.DIST.2T(1,1)", "Both tails of Student t.", "احتمالية الطرفين لتوزيع ستيودنت."),
    f("T.DIST.RT", Statistics, "x,df", "T.DIST.RT(0,5)", "Right tail of Student t.", "الطرف الأيمن لتوزيع ستيودنت."),
    f("T.INV", Statistics, "probability,df", "T.INV(0.75,1)", "Student t quantile.", "معكوس توزيع ستيودنت."),
    f("T.INV.2T", Statistics, "probability,df", "T.INV.2T(0.5,1)", "Two-tailed critical t value.", "القيمة الحرجة لتوزيع ستيودنت بطرفين."),
    f("T.TEST", Statistics, "array_a,array_b,tails,test_type", "T.TEST({1,2,3},{1,2,3},2,2)", "Student t-test probability for two samples.", "احتمال اختبار ستيودنت لعينتين."),
    f("TAKE", Lists, "array,rows,[columns]", "TAKE(A2:C6,-2)", "Keeps rows or columns from the start, or from the end for negative counts.", "تحتفظ بصفوف أو أعمدة من البداية، أو من النهاية إذا كان العدد سالبًا."),
    f("TAN", Math, "number", "TAN(0)", "Tangent of an angle in radians.", "ظل زاوية بالراديان."),
    f("TANH", Math, "number", "TANH(0)", "Hyperbolic tangent.", "الظل الزائدي."),
    f("TBILLEQ", Financial, "settlement,maturity,discount", "TBILLEQ(45000,45090,0.04)", "Bond-equivalent yield of a Treasury bill.", "عائد إذن الخزانة المكافئ لعائد السند."),
    f("TBILLPRICE", Financial, "settlement,maturity,discount", "TBILLPRICE(45000,45090,0.04)", "Treasury bill price per 100.", "سعر إذن الخزانة لكل مئة."),
    f("TBILLYIELD", Financial, "settlement,maturity,price", "TBILLYIELD(45000,45090,99)", "Annual yield of a Treasury bill.", "العائد السنوي لإذن الخزانة."),
    f("TDIST", Statistics, "x,df,tails", "TDIST(1,1,2)", "One or two tails of Student t.", "احتمال طرف أو طرفين لتوزيع ستيودنت."),
    f("TEXT", Text, "value,format", "TEXT(1234.5,\"#,##0.00\")", "A number or date as a text with a format.", "رقم أو تاريخ على شكل نص بتنسيق."),
    f("TEXTAFTER", Text, "text,delimiter,[instance],[match_mode],[match_end],[if_not_found]", "TEXTAFTER(\"Mona - Cairo\",\" - \")", "What stands after a separator.", "ما يأتي بعد فاصل."),
    f("TEXTBEFORE", Text, "text,delimiter,[instance],[match_mode],[match_end],[if_not_found]", "TEXTBEFORE(\"Mona - Cairo\",\" - \")", "What stands before a separator.", "ما يأتي قبل فاصل."),
    f("TEXTJOIN", Text, "delimiter,ignore_empty,text1,[text2],...", "TEXTJOIN(\", \",TRUE,A2:A6)", "Joins texts with a separator between them.", "يصل النصوص بفاصل بينها."),
    f("TEXTSPLIT", Text, "text,col_delimiter,[row_delimiter],[ignore_empty],[match_mode],[pad_with]", "TEXTSPLIT(\"Mona,Omar,Sara\",\",\")", "Splits a text into several cells.", "يقسم النص على عدة خلايا."),
    f("TIME", Date, "hour,minute,second", "TIME(14,30,0)", "A time from its hour, minute and second.", "وقت من الساعة والدقيقة والثانية."),
    f("TIMEVALUE", Date, "time_text", "TIMEVALUE(\"14:30\")", "Makes a time of a text.", "يحول نصًا إلى وقت."),
    f("TINV", Statistics, "probability,df", "TINV(0.5,1)", "Two-tailed critical t value.", "القيمة الحرجة لتوزيع ستيودنت بطرفين."),
    f("TOCOL", Lists, "array,[ignore],[scan_by_column]", "TOCOL(A2:B6,1,TRUE)", "Lists values in one column, optionally skipping blanks or errors.", "تسرد القيم في عمود واحد مع إمكانية تخطي الفراغات أو الأخطاء."),
    f("TODAY", Date, "", "TODAY()", "The date of today.", "تاريخ اليوم."),
    f("TOROW", Lists, "array,[ignore],[scan_by_column]", "TOROW(A2:B3,3)", "Lists values in one row, optionally skipping blanks or errors.", "تسرد القيم في صف واحد مع إمكانية تخطي الفراغات أو الأخطاء."),
    f("TRANSLATE", About, "text,[source_language],[target_language]", "TRANSLATE(\"Hello\",\"en\",\"ar\")", SAVED_EN, SAVED_AR),
    f("TRANSPOSE", Lists, "array", "TRANSPOSE(A2:B6)", "Turns rows into columns.", "يحول الصفوف إلى أعمدة."),
    f("TREND", Statistics, "known_ys,[known_xs],[new_xs],[const]", "TREND({3;5;7},{1;2;3},{4;5})", "Several values on a straight line through the known ones.", "عدة قيم على خط مستقيم عبر القيم المعروفة."),
    f("TRIM", Text, "text", "TRIM(\"  Mona   Ali \")", "Removes spaces that are not needed.", "يحذف المسافات الزائدة."),
    f("TRIMMEAN", Statistics, "array,part", "TRIMMEAN(B2:B6,0.4)", "The average without the smallest and largest numbers.", "المتوسط دون أصغر الأرقام وأكبرها."),
    f("TRIMRANGE", Lists, "range,[trim_rows],[trim_cols]", "TRIMRANGE(A2:C8)", "Removes empty rows and columns at the edges of a range.", "تزيل الصفوف والأعمدة الفارغة من أطراف النطاق."),
    f("TRUE", Logic, "", "TRUE()", "The value TRUE.", "القيمة TRUE."),
    f("TRUNC", Math, "number,[digits]", "TRUNC(7.89,1)", "Cuts off decimals without rounding.", "يقطع المنازل العشرية دون تقريب."),
    f("TTEST", Statistics, "array_a,array_b,tails,test_type", "TTEST({1,2,3},{1,2,3},2,2)", "Student t-test probability for two samples.", "احتمال اختبار ستيودنت لعينتين."),
    f("TYPE", About, "value", "TYPE(B2)", "The kind of a value: 1 is a number, 2 a text, 4 TRUE or FALSE.", "نوع القيمة: 1 رقم، 2 نص، 4 قيمة TRUE أو FALSE."),
    f("UNICHAR", Text, "number", "UNICHAR(1580)", "The Unicode character with this number.", "حرف Unicode الذي له هذا الرقم."),
    f("UNICODE", Text, "text", "UNICODE(\"ج\")", "The Unicode number of the first character.", "رقم Unicode للحرف الأول."),
    f("UNIQUE", Lists, "array,[by_col],[exactly_once]", "UNIQUE(C2:C6)", "Each value once.", "كل قيمة مرة واحدة."),
    f("UPPER", Text, "text", "UPPER(A2)", "In upper case.", "بأحرف كبيرة."),
    f("VALUE", Text, "text", "VALUE(\"125\")", "Makes a number of a text.", "يحول نصًا إلى رقم."),
    f("VALUETOTEXT", Text, "value,[format]", "VALUETOTEXT(B2)", "Any value as a text.", "أي قيمة على شكل نص."),
    f("VAR", Statistics, "number1,[number2],...", "VAR(B2:B6)", "The variance of a sample.", "التباين لعينة."),
    f("VAR.P", Statistics, "number1,[number2],...", "VAR.P(B2:B6)", "The variance of all values.", "التباين لكل القيم."),
    f("VAR.S", Statistics, "number1,[number2],...", "VAR.S(B2:B6)", "The variance of a sample.", "التباين لعينة."),
    f("VARA", Statistics, "value1,[value2],...", "VARA(B2:B6)", "Like VAR.S, where a text counts as 0 and TRUE as 1.", "مثل VAR.S، والنص يُحسب 0 و‏TRUE‏ تُحسب 1."),
    f("VARP", Statistics, "number1,[number2],...", "VARP(B2:B6)", "The variance of all values.", "التباين لكل القيم."),
    f("VARPA", Statistics, "value1,[value2],...", "VARPA(B2:B6)", "Like VAR.P, where a text counts as 0 and TRUE as 1.", "مثل VAR.P، والنص يُحسب 0 و‏TRUE‏ تُحسب 1."),
    f("VDB", Financial, "cost,salvage,life,start_period,end_period,[factor],[no_switch]", "VDB(1000,0,5,3,5)", "Depreciation over an interval, switching to straight-line unless disabled.", "الإهلاك خلال فترة مع التحول إلى القسط الثابت ما لم يُعطّل."),
    f("VLOOKUP", Lookup, "lookup_value,table,col,[match_mode]", "VLOOKUP(\"Sara\",A2:C6,3,FALSE)", "Finds a value in the first column, and gives another cell of its row.", "يبحث عن قيمة في العمود الأول، ويعطي خلية أخرى من صفها."),
    f("VSTACK", Lists, "array1,[array2],...", "VSTACK(A2:B3,A5:B6)", "Places ranges one below another and fills gaps with #N/A.", "تضع النطاقات بعضها تحت بعض وتملأ الفجوات بالخطأ #N/A."),
    f("WEBSERVICE", About, "url", "WEBSERVICE(\"https://example.org/\")", SAVED_EN, SAVED_AR),
    f("WEEKDAY", Date, "date,[return_type]", "WEEKDAY(D2)", "The day of the week as a number.", "يوم الأسبوع على شكل رقم."),
    f("WEEKNUM", Date, "date,[return_type]", "WEEKNUM(D2)", "The week of the year.", "رقم الأسبوع من السنة."),
    f("WEIBULL", Statistics, "x,alpha,beta,cumulative", "WEIBULL(1,2,1,TRUE)", "Weibull distribution.", "توزيع وايبل."),
    f("WEIBULL.DIST", Statistics, "x,alpha,beta,cumulative", "WEIBULL.DIST(1,2,1,TRUE)", "Weibull distribution.", "توزيع وايبل."),
    f("WORKDAY", Date, "start_date,days,[holidays]", "WORKDAY(D2,10)", "The date after some working days, with Saturday and Sunday off.", "التاريخ بعد عدد من أيام العمل، والعطلة السبت والأحد."),
    f("WORKDAY.INTL", Date, "start_date,days,[weekend],[holidays]", "WORKDAY.INTL(D2,10,7)", "The date after some working days, with your own weekend.", "التاريخ بعد عدد من أيام العمل، مع عطلة الأسبوع التي تختارها."),
    f("WRAPCOLS", Lists, "vector,wrap_count,[pad_with]", "WRAPCOLS(A2:A6,3,0)", "Starts a new column after the given number of values.", "تبدأ عمودًا جديدًا بعد العدد المحدد من القيم."),
    f("WRAPROWS", Lists, "vector,wrap_count,[pad_with]", "WRAPROWS(A2:A6,3,0)", "Starts a new row after the given number of values.", "تبدأ صفًا جديدًا بعد العدد المحدد من القيم."),
    f("XIRR", Financial, "values,dates,[guess]", "XIRR({-100,110},{45000,45365})", "Annual return on dated cash flows. The default guess is 10%.", "العائد السنوي لتدفقات مؤرخة. التقدير الافتراضي 10٪."),
    f("XLOOKUP", Lookup, "lookup_value,lookup_array,result_array,[if_not_found],[match_mode],[search_mode]", "XLOOKUP(\"Sara\",A2:A6,C2:C6)", "Finds a value in one range, and gives the cell beside it in another.", "يبحث عن قيمة في نطاق، ويعطي الخلية المقابلة من نطاق آخر."),
    f("XMATCH", Lookup, "lookup_value,lookup_array,[match_mode],[search_mode]", "XMATCH(\"Sara\",A2:A6)", "Where a value stands in a list.", "موضع القيمة في القائمة."),
    f("XNPV", Financial, "rate,values,dates", "XNPV(0.1,{-100,121},{45000,45365})", "Present value on the first date using a 365-day year.", "القيمة الحالية في أول تاريخ على أساس سنة من 365 يومًا."),
    f("XOR", Logic, "logical1,[logical2],...", "XOR(B2>100,B3>100)", "TRUE if an odd number of conditions is true.", "‏TRUE إذا كان عدد الشروط المتحققة فرديًا."),
    f("YEAR", Date, "date", "YEAR(D2)", "The year of a date.", "السنة من التاريخ."),
    f("YEARFRAC", Date, "start_date,end_date,[basis]", "YEARFRAC(D2,D6)", "The part of a year between two dates.", "الجزء من السنة بين تاريخين."),
    f("YIELD", Financial, "settlement,maturity,rate,price,redemption,frequency,[basis]", "YIELD(45292,45658,0.05,100,100,2)", "Annual yield of a coupon bond.", "العائد السنوي لسند دوري الفائدة."),
    f("YIELDDISC", Financial, "settlement,maturity,price,redemption,[basis]", "YIELDDISC(45292,45658,100,105)", "Annual yield of a discounted security.", "العائد السنوي للورقة المخصومة."),
    f("YIELDMAT", Financial, "settlement,maturity,issue,rate,price,[basis]", "YIELDMAT(45292,45658,44927,0.05,105)", "Annual yield when interest is paid at maturity.", "العائد السنوي عند دفع الفائدة في تاريخ الاستحقاق."),
    f("Z.TEST", Statistics, "array,x,[sd]", "Z.TEST({1,2,3},2)", "One-tailed z-test probability.", "احتمال اختبار القيمة المعيارية أحادي الطرف."),
    f("ZTEST", Statistics, "array,x,[sd]", "ZTEST({1,2,3},2)", "One-tailed z-test probability.", "احتمال اختبار القيمة المعيارية أحادي الطرف."),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_are_found_by_name() {
        assert!(FUNCTIONS.windows(2).all(|two| two[0].name < two[1].name));
        assert_eq!(function("sum").unwrap().name, "SUM");
        assert!(function("SUMX").is_none());
        for name in COMMON {
            assert!(function(name).is_some(), "{name}");
        }
    }

    #[test]
    fn every_name_of_a_function_is_built_in() {
        assert!(ALIASES.windows(2).all(|two| two[0].0 < two[1].0));
        assert!(NOT_LISTED.windows(2).all(|two| two[0] < two[1]));
        for (alias, name) in ALIASES {
            assert!(function(alias).is_none(), "{alias}");
            assert!(function(name).is_some(), "{alias}");
            assert_eq!(built_in(&alias.to_lowercase()), Some(*name));
        }
        for name in NOT_LISTED {
            assert!(function(name).is_none(), "{name}");
            assert_eq!(built_in(name), Some(*name));
        }
        for function in FUNCTIONS {
            assert_eq!(built_in(function.name), Some(function.name));
        }
        for name in crate::formula::excel_names::PREFIXED {
            assert_eq!(built_in(name), Some(*name));
        }
        for name in ["", "f", "SUMX", "HIJRI_", "HIJRI_YEARS", "ضعف"] {
            assert_eq!(built_in(name), None, "{name}");
        }
    }

    #[test]
    fn every_argument_has_an_arabic_name() {
        for function in FUNCTIONS {
            for (en, ar) in function
                .arguments(0, false)
                .iter()
                .zip(function.arguments(0, true))
            {
                let is_arabic = ar.name.chars().any(|c| ('ء'..='ي').contains(&c));
                assert!(is_arabic, "{} {}", function.name, en.name);
                assert_eq!(en.is_optional, ar.is_optional);
            }
            assert!(function
                .note(true)
                .chars()
                .any(|c| ('ء'..='ي').contains(&c)));
        }
    }

    #[test]
    fn arguments_go_on() {
        let names = |name: &str, upto: usize| {
            let all = function(name).unwrap().arguments(upto, false);
            let shown: Vec<_> = all.into_iter().map(|a| a.name).collect();
            shown.join(" ")
        };
        assert_eq!(names("SUM", 0), "number1 number2");
        assert_eq!(names("SUM", 3), "number1 number2 number3 number4");
        assert_eq!(
            names("COUNTIFS", 4),
            "criteria_range1 criteria1 criteria_range2 criteria2 criteria_range3 criteria3"
        );
        // One that does not go on has no more of them.
        assert_eq!(names("ABS", 9), "number");
        assert_eq!(names("PI", 9), "");
        assert!(names("SUM", usize::MAX).ends_with("number256"));
    }

    #[test]
    fn shaping_choices_follow_the_argument_order() {
        for name in ["TOCOL", "TOROW"] {
            assert!(choices(name, 0).is_empty());
            assert_eq!(choices(name, 1)[3].note(false), "Skip blanks and errors");
            assert_eq!(choices(name, 2)[1].value, "TRUE");
        }
        for index in [1, 2] {
            assert_eq!(
                choices("TRIMRANGE", index)[3].note(false),
                "Trim both edges"
            );
        }
    }

    #[test]
    fn payment_hints_in_both_languages() {
        let rate = function("RATE").unwrap();
        assert_eq!(rate.arguments(0, false)[5].name, "guess");
        assert_eq!(rate.arguments(0, true)[5].name, "التقدير_الأولي");
        assert_eq!(choices("PMT", 4)[1].note(true), "بداية الفترة");
        assert_eq!(choices("VDB", 6)[1].value, "TRUE");
    }

    #[test]
    fn choices_are_for_arguments_that_exist() {
        for function in FUNCTIONS {
            let count = function.arguments(0, false).len();
            for index in count..count + 8 {
                let is_there = function.goes_on() || choices(function.name, index).is_empty();
                assert!(is_there, "{} {index}", function.name);
            }
        }
        assert_eq!(choices("workday.intl", 2)[0].value, "7");
        assert_eq!(choices("WORKDAY.INTL", 2)[0].note(true), "الجمعة والسبت");
    }
}
