// SPDX-License-Identifier: MPL-2.0
//! The names that Excel files use for functions newer than Excel 2007. A file says
//! `_xlfn.XLOOKUP(...)` where Excel shows `XLOOKUP(...)`; without the prefix Excel
//! shows `#NAME?`.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

/// Functions that Excel saves with `_xlfn.`, in order. Taken from a workbook that Excel
/// saved. Newer looking ones that are not here, such as `NETWORKDAYS.INTL`, have none.
pub(super) const PREFIXED: &[&str] = &[
    "ACOT",
    "ACOTH",
    "AGGREGATE",
    "ANCHORARRAY",
    "ARABIC",
    "ARRAYTOTEXT",
    "BASE",
    "BETA.DIST",
    "BETA.INV",
    "BINOM.DIST",
    "BINOM.DIST.RANGE",
    "BINOM.INV",
    "BITAND",
    "BITLSHIFT",
    "BITOR",
    "BITRSHIFT",
    "BITXOR",
    "BYCOL",
    "BYROW",
    "CEILING.MATH",
    "CEILING.PRECISE",
    "CHISQ.DIST",
    "CHISQ.DIST.RT",
    "CHISQ.INV",
    "CHISQ.INV.RT",
    "CHISQ.TEST",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "COMBINA",
    "CONCAT",
    "CONFIDENCE.NORM",
    "CONFIDENCE.T",
    "COT",
    "COTH",
    "COVARIANCE.P",
    "COVARIANCE.S",
    "CSC",
    "CSCH",
    "DAYS",
    "DECIMAL",
    "DETECTLANGUAGE",
    "DROP",
    "ENCODEURL",
    "ERF.PRECISE",
    "ERFC.PRECISE",
    "EXPAND",
    "EXPON.DIST",
    "F.DIST",
    "F.DIST.RT",
    "F.INV",
    "F.INV.RT",
    "F.TEST",
    "FIELDVALUE",
    "FILTER",
    "FILTERXML",
    "FLOOR.MATH",
    "FLOOR.PRECISE",
    "FORECAST.ETS",
    "FORECAST.ETS.CONFINT",
    "FORECAST.ETS.SEASONALITY",
    "FORECAST.ETS.STAT",
    "FORECAST.LINEAR",
    "FORMULATEXT",
    "GAMMA",
    "GAMMA.DIST",
    "GAMMA.INV",
    "GAMMALN.PRECISE",
    "GAUSS",
    "GROUPBY",
    "HSTACK",
    "HYPGEOM.DIST",
    "IFNA",
    "IFS",
    "IMAGE",
    "IMCOSH",
    "IMCOT",
    "IMCSC",
    "IMCSCH",
    "IMSEC",
    "IMSECH",
    "IMSINH",
    "IMTAN",
    "ISFORMULA",
    "ISOMITTED",
    "ISOWEEKNUM",
    "LAMBDA",
    "LET",
    "LOGNORM.DIST",
    "LOGNORM.INV",
    "MAKEARRAY",
    "MAP",
    "MAXIFS",
    "MINIFS",
    "MODE.MULT",
    "MODE.SNGL",
    "MUNIT",
    "NEGBINOM.DIST",
    "NORM.DIST",
    "NORM.INV",
    "NORM.S.DIST",
    "NORM.S.INV",
    "NUMBERVALUE",
    "PDURATION",
    "PERCENTILE.EXC",
    "PERCENTILE.INC",
    "PERCENTOF",
    "PERCENTRANK.EXC",
    "PERCENTRANK.INC",
    "PERMUTATIONA",
    "PHI",
    "PIVOTBY",
    "POISSON.DIST",
    "QUARTILE.EXC",
    "QUARTILE.INC",
    "RANDARRAY",
    "RANK.AVG",
    "RANK.EQ",
    "REDUCE",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "RRI",
    "SCAN",
    "SEC",
    "SECH",
    "SEQUENCE",
    "SHEET",
    "SHEETS",
    "SINGLE",
    "SKEW.P",
    "SORT",
    "SORTBY",
    "STDEV.P",
    "STDEV.S",
    "STOCKHISTORY",
    "SWITCH",
    "T.DIST",
    "T.DIST.2T",
    "T.DIST.RT",
    "T.INV",
    "T.INV.2T",
    "T.TEST",
    "TAKE",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TEXTJOIN",
    "TEXTSPLIT",
    "TOCOL",
    "TOROW",
    "TRANSLATE",
    "TRIMRANGE",
    "UNICHAR",
    "UNICODE",
    "UNIQUE",
    "VALUETOTEXT",
    "VAR.P",
    "VAR.S",
    "VSTACK",
    "WEBSERVICE",
    "WEIBULL.DIST",
    "WRAPCOLS",
    "WRAPROWS",
    "XLOOKUP",
    "XMATCH",
    "XOR",
    "Z.TEST",
];

const FUNCTION: &str = "_xlfn.";
/// Before the names of the two functions that Excel had other meanings for.
const WORKSHEET: &str = "_xlws.";
/// Names that `LET` and `LAMBDA` give to their values.
const PARAMETER: &str = "_xlpm.";
/// What Excel itself puts before a function that it does not have.
const USER_DEFINED: &str = "_xludf.";
/// A parameter that may be left out, shown as `[name]`.
const OPTIONAL: &str = "_xlop.";
/// A function that is handed over by its name, as in `BYROW(A1:C3,SUM)`.
const HANDED_OVER: &str = "_xleta.";

fn is_prefixed(name: &str) -> bool {
    PREFIXED
        .binary_search_by(|known| {
            known
                .bytes()
                .cmp(name.bytes().map(|b| b.to_ascii_uppercase()))
        })
        .is_ok()
}

fn without<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let head = name.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &name[prefix.len()..])
}

/// Whether a call of this name is one of Excel, also if `LET` or `LAMBDA` has it for a value.
fn is_function(name: &str) -> bool {
    is_prefixed(name) || super::functions::built_in(name).is_some()
}

/// Whether a call starts here. There can be spaces before the parenthesis.
fn starts_call(rest: &str) -> bool {
    rest.trim_start().starts_with('(')
}

/// A function name without the prefixes of the file.
pub(super) fn plain_function(name: &str) -> &str {
    let name = without(name, FUNCTION).unwrap_or(name);
    without(name, WORKSHEET).unwrap_or(name)
}

fn in_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '\\' | '?' | '$')
}

#[derive(Clone, Copy, PartialEq)]
enum Piece<'a> {
    Name(&'a str),
    /// Texts, sheet names, table columns and constants in braces.
    Closed(&'a str),
    Other(char),
}

/// The next part of a formula. Joined together, the parts are the formula again.
fn piece(rest: &str) -> Option<(Piece<'_>, usize)> {
    let first = rest.chars().next()?;
    let closed = |len: usize| Some((Piece::Closed(&rest[..len]), len));
    match first {
        // A doubled quote inside reads as the start of another text.
        '"' | '\'' => closed(rest[1..].find(first).map_or(rest.len(), |end| end + 2)),
        '[' => closed(crate::table_xml::scan_balanced_brackets(rest, 0).unwrap_or(rest.len())),
        '{' => {
            let mut quoted = false;
            let end = rest.char_indices().find(|&(_, c)| {
                quoted ^= c == '"';
                c == '}' && !quoted
            });
            closed(end.map_or(rest.len(), |(i, _)| i + 1))
        }
        _ if in_name(first) => {
            let len = rest.find(|c| !in_name(c)).unwrap_or(rest.len());
            Some((Piece::Name(&rest[..len]), len))
        }
        _ => Some((Piece::Other(first), first.len_utf8())),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Call {
    Let,
    Lambda,
    Other,
}

/// A name that `LET` or `LAMBDA` gives to a value. It goes before a table and a defined name.
pub(crate) struct Given<'a> {
    name: &'a str,
    /// Where it is given.
    at: usize,
    /// The part of the formula that knows it.
    known: Range<usize>,
}

impl Given<'_> {
    /// Whether `name` is this one in that place of the formula.
    pub(crate) fn is(&self, name: &str, at: usize) -> bool {
        (self.at == at || self.known.contains(&at))
            && self.name.to_lowercase() == name.to_lowercase()
    }

    /// Whether this one is given in that place, where `[rate]` is no column.
    pub(crate) fn is_given_at(&self, at: usize) -> bool {
        self.at == at
    }
}

/// The names that `LET` and `LAMBDA` give in a formula, which are calculated in the same way:
/// `LET` has one from the argument after its value on, `LAMBDA` from its next argument on. One in
/// parentheses, `LET((x),1,x)`, is a name as well. `own` are no functions of Excel.
pub(crate) fn given_names<'a>(formula: &'a str, own: &OwnFunctions) -> Vec<Given<'a>> {
    struct Around {
        call: Call,
        /// What is before the parenthesis.
        before: Option<char>,
        argument: usize,
        /// Where the names of this call are in the result.
        given: Vec<usize>,
        next: Option<usize>,
    }
    let starts = |c: Option<char>| matches!(c, Some('(' | ',' | ';'));
    let mut found: Vec<Given<'_>> = Vec::new();
    let has = |word: &str| {
        let mut parts = formula.as_bytes().windows(word.len());
        parts.any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
    };
    if !has("LET") && !has("LAMBDA") {
        return found;
    }
    let mut open: Vec<Around> = Vec::new();
    let mut last = Call::Other;
    let mut before = None;
    let mut i = 0;
    while let Some((piece, len)) = piece(&formula[i..]) {
        let end = i + len;
        if formula[i..end].trim().is_empty() {
            i = end;
            continue;
        }
        let rest = formula[end..].trim_start();
        let mut call = Call::Other;
        let mut name = None;
        match piece {
            Piece::Name(word) if rest.starts_with('(') => {
                let plain = plain_function(word);
                call = match () {
                    _ if plain == word && own.has(word) => Call::Other,
                    _ if same(plain, "LET") => Call::Let,
                    _ if same(plain, "LAMBDA") => Call::Lambda,
                    _ => Call::Other,
                };
            }
            Piece::Name(word) => {
                let plain = without(word, PARAMETER).or_else(|| without(word, OPTIONAL));
                name = Some((plain.unwrap_or(word), false));
            }
            Piece::Closed(text) => {
                let inner = text.strip_prefix('[').and_then(|t| t.strip_suffix(']'));
                name = inner.map(|inner| (inner, true));
            }
            Piece::Other('(') => open.push(Around {
                call: last,
                before,
                argument: 0,
                given: Vec::new(),
                next: None,
            }),
            Piece::Other(')') => {
                for index in open.pop().into_iter().flat_map(|around| around.given) {
                    found[index].known.end = i;
                }
            }
            Piece::Other(',' | ';') => {
                if let Some(around) = open.last_mut() {
                    around.argument += 1;
                    if around.argument.is_multiple_of(2) {
                        if let Some(index) = around.next.take() {
                            found[index].known.start = end;
                        }
                    }
                }
            }
            Piece::Other(_) => {}
        }
        if let Some((name, is_optional)) = name.filter(|_| starts(before)) {
            // Go out of the parentheses that have only this name in them.
            let mut depth = open.len();
            let mut outside = before;
            let mut rest = Some(rest);
            while outside == Some('(') {
                let Some(around) = depth.checked_sub(1).map(|at| &open[at]) else {
                    break;
                };
                if !starts(around.before) {
                    break;
                }
                outside = around.before;
                depth -= 1;
                rest = rest.and_then(|r| r.strip_prefix(')')).map(str::trim_start);
            }
            let is_whole = rest.is_some_and(|rest| rest.starts_with([',', ';']));
            if let Some(around) = open[..depth].last_mut().filter(|_| is_whole) {
                let start = match around.call {
                    Call::Lambda => Some(end),
                    Call::Let if !is_optional && around.argument.is_multiple_of(2) => {
                        around.next = Some(found.len());
                        Some(formula.len())
                    }
                    _ => None,
                };
                if let Some(start) = start {
                    around.given.push(found.len());
                    found.push(Given {
                        name,
                        at: i,
                        known: start..formula.len(),
                    });
                }
            }
        }
        last = call;
        before = formula[i..end].chars().next_back();
        i = end;
    }
    found
}

/// Functions of the macros in a workbook that have the name of a newer function of Excel,
/// such as `TextJoin`. A file has them without a prefix, and so `TEXTJOIN(...)` is the one
/// of the macros there and `_xlfn.TEXTJOIN(...)` that of Excel. Both can be in one workbook.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnFunctions(Option<Arc<BTreeSet<String>>>);

impl OwnFunctions {
    /// Those that the formulas of an opened file call.
    pub(crate) fn in_formulas<'a>(formulas: impl Iterator<Item = &'a str>) -> Self {
        let mut names = BTreeSet::new();
        for formula in formulas {
            for_each_plain_call(formula, |_, name| {
                if is_prefixed(name) {
                    names.insert(name.to_ascii_uppercase());
                }
            });
        }
        Self((!names.is_empty()).then(|| names.into()))
    }

    fn has(&self, name: &str) -> bool {
        let names = self.0.as_deref();
        names.is_some_and(|names| names.contains(&name.to_ascii_uppercase()))
    }

    /// The formula with a name for these functions that no function of Excel has.
    pub(crate) fn marked<'a>(&self, formula: &'a str) -> Cow<'a, str> {
        if self.0.is_none() {
            return formula.into();
        }
        let mut out = String::new();
        let mut done = 0;
        for_each_plain_call(formula, |at, name| {
            if self.has(name) {
                out.push_str(&formula[done..at]);
                out.push_str(USER_DEFINED);
                out.push_str(name);
                done = at + name.len();
            }
        });
        finish(formula, out, done)
    }
}

/// Find the functions that are called without a prefix, and where their names are.
fn for_each_plain_call(formula: &str, mut found: impl FnMut(usize, &str)) {
    for_each_call(formula, |at, name| {
        if plain_function(name) == name {
            found(at, name);
        }
    });
}

fn for_each_call(formula: &str, mut found: impl FnMut(usize, &str)) {
    if !formula.contains('(') {
        return;
    }
    let mut i = 0;
    let mut before = None;
    while let Some((piece, len)) = piece(&formula[i..]) {
        if let Piece::Name(name) = piece {
            if starts_call(&formula[i + len..]) && before != Some('!') {
                found(i, name);
            }
        }
        before = formula[i..i + len].chars().next_back();
        i += len;
    }
}

/// Store math and modern financial calls as typed. Leave other file spellings
/// intact, including Excel calls that would otherwise resolve to workbook macros.
pub(crate) fn import_math_and_financial_calls(formula: &mut Arc<str>, own: &OwnFunctions) {
    if !formula.contains('_') {
        return;
    }
    let mut out = String::new();
    let mut done = 0;
    for_each_call(formula, |at, name| {
        let Some(plain) = without(name, FUNCTION) else {
            return;
        };
        let math = is_prefixed(plain)
            && super::functions::function(plain)
                .is_some_and(|f| f.kind == super::functions::Kind::Math);
        if (math || same(plain, "RRI") || same(plain, "PDURATION")) && !own.has(plain) {
            out.push_str(&formula[done..at]);
            done = at + FUNCTION.len();
        }
    });
    if done > 0 {
        out.push_str(&formula[done..]);
        *formula = out.into();
    }
}

/// A formula as Excel files have it. One that is like that already stays the same.
pub(crate) fn to_file<'a>(formula: &'a str, own: &OwnFunctions) -> Cow<'a, str> {
    if let Some(formula) = errors_to_file(formula) {
        return to_file(&formula, own).into_owned().into();
    }
    let quoted = crate::edit::quote_sheet_names(formula);
    if let Some(formula) = results_to_file(&quoted) {
        return prefixed(&formula, own).into_owned().into();
    }
    match quoted {
        Cow::Borrowed(same) => prefixed(same, own),
        Cow::Owned(new) => prefixed(&new, own).into_owned().into(),
    }
}

/// The errors that only Jadawel has as one that Excel knows, or nothing if there is none in
/// the formula. Excel may refuse a file with another one.
fn errors_to_file(formula: &str) -> Option<String> {
    use crate::model::CellError;
    let ours = [CellError::Unknown, CellError::Limit, CellError::Circular].map(|e| e.as_str());
    if !formula.contains('#') {
        return None;
    }
    let mut out = String::new();
    let (mut i, mut done) = (0, 0);
    while let Some((piece, len)) = piece(&formula[i..]) {
        let starts = |code: &&&str| {
            let word = formula[i..].get(..code.len());
            word.is_some_and(|word| word.eq_ignore_ascii_case(code))
        };
        match ours.iter().find(starts) {
            Some(code) if piece == Piece::Other('#') => {
                out.push_str(&formula[done..i]);
                out.push_str(CellError::Value.as_str());
                i += code.len();
                done = i;
            }
            // Constants in braces can be errors as well.
            _ if formula[i..].starts_with('{') => i += 1,
            _ => i += len,
        }
    }
    (done > 0).then(|| {
        out.push_str(&formula[done..]);
        out
    })
}

/// `A1#` as `_xlfn.ANCHORARRAY(A1)`, or nothing if there is none in the formula.
fn results_to_file(formula: &str) -> Option<String> {
    if !formula.contains('#') {
        return None;
    }
    let mut out = String::new();
    let (mut i, mut done) = (0, 0);
    // Where the name of the sheet before a cell starts.
    let mut sheet: Option<usize> = None;
    while let Some((piece, len)) = piece(&formula[i..]) {
        let rest = &formula[i + len..];
        let gone = piece == Piece::Other('#') && formula[i..].starts_with("#REF!#");
        let end = if gone { i + "#REF!".len() } else { i + len };
        let is_cell =
            matches!(piece, Piece::Name(name) if crate::model::parse_cell_ref(name).is_some());
        if gone || is_cell && rest.starts_with('#') {
            out.push_str(&formula[done..sheet.unwrap_or(i)]);
            out.push_str("_xlfn.ANCHORARRAY(");
            out.push_str(&formula[sheet.unwrap_or(i)..end]);
            out.push(')');
            done = end + 1;
            i = done;
            sheet = None;
            continue;
        }
        sheet = match piece {
            Piece::Name(_) | Piece::Closed(_) if rest.starts_with('!') => sheet.or(Some(i)),
            // The number of another workbook, as in `[1]Sheet1!A1`.
            Piece::Closed(text) if text.starts_with('[') => Some(i),
            Piece::Other('!') => sheet,
            _ => None,
        };
        i += len;
    }
    (done > 0).then(|| {
        out.push_str(&formula[done..]);
        out
    })
}

/// The cell in `(Sheet1!A1)` at the start of `rest`, and how long all that is.
fn only_cell(rest: &str) -> Option<(&str, usize)> {
    let mut i = 1;
    let mut last = None;
    while let Some((piece, len)) = piece(rest.get(i..)?) {
        match piece {
            Piece::Other(')') => {
                let cell = rest.get(1..i)?;
                let found = matches!(last, Some(Piece::Name(name)) if crate::model::parse_cell_ref(name).is_some());
                return (found || cell == "#REF!").then_some((cell, i + 1));
            }
            Piece::Name(_) | Piece::Closed(_) | Piece::Other('!' | '#') => last = Some(piece),
            Piece::Other(_) => return None,
        }
        i += len;
    }
    None
}

/// A formula with the prefixes that newer functions have in files.
fn prefixed<'a>(formula: &'a str, own: &OwnFunctions) -> Cow<'a, str> {
    if !formula.contains('(') {
        return formula.into();
    }
    let given = given_names(formula, own);
    let mut out = String::new();
    // What is in `out`. Nothing is copied until something changes.
    let mut done = 0;
    // Whether each call around this part takes a function as an argument.
    let mut open = Vec::new();
    let mut is_higher = false;
    let mut before = None;
    let mut i = 0;
    while let Some((piece, len)) = piece(&formula[i..]) {
        let after = formula[i + len..].trim_start().chars().next();
        let is_given = |name: &str| given.iter().any(|given| given.is(name, i));
        let mut change: Option<(&str, &str)> = None;
        let text = &formula[i..i + len];
        if !text.trim().is_empty() {
            let was_higher = std::mem::take(&mut is_higher);
            match piece {
                Piece::Name(name) => {
                    let called = after == Some('(');
                    let plain = plain_function(name);
                    let is_whole =
                        matches!(before, Some('(' | ',')) && matches!(after, Some(',' | ')'));
                    if before == Some('!') || matches!(after, Some('!' | '[')) {
                        // A name of a sheet, the sheet itself or a table.
                    } else if is_given(name) && !(called && is_function(name)) {
                        change = Some((PARAMETER, name));
                    } else if called && plain == name && own.has(name) {
                        // The function of the macros.
                    } else if called {
                        is_higher = HIGHER.iter().any(|f| same(plain, f));
                        if plain == name && is_prefixed(name) {
                            let two = same(name, "FILTER") || same(name, "SORT");
                            change = Some((if two { "_xlfn._xlws." } else { FUNCTION }, name));
                        }
                    } else if is_whole
                        && open.last() == Some(&true)
                        && PLAIN.iter().any(|f| same(name, f))
                    {
                        change = Some((HANDED_OVER, name));
                    }
                }
                Piece::Closed(text) => {
                    let inner = text.strip_prefix('[').and_then(|t| t.strip_suffix(']'));
                    change = inner
                        .filter(|name| !name.is_empty() && name.chars().all(in_name))
                        .filter(|name| {
                            given
                                .iter()
                                .any(|given| given.at == i && given.name == *name)
                        })
                        .map(|name| (OPTIONAL, name));
                }
                Piece::Other('(') => open.push(was_higher),
                Piece::Other(')') => {
                    open.pop();
                }
                Piece::Other(_) => {}
            }
            before = text.chars().next_back();
        }
        if let Some((prefix, name)) = change {
            out.push_str(&formula[done..i]);
            out.push_str(prefix);
            out.push_str(name);
            done = i + len;
        }
        i += len;
    }
    finish(formula, out, done)
}

/// A formula as people read and type it.
pub fn to_shown(formula: &str) -> Cow<'_, str> {
    shown(formula, &OwnFunctions::default())
}

/// The same for a workbook with functions of its own. Those of Excel with such a name keep
/// their prefix, because without it they would be the other ones.
pub(crate) fn shown<'a>(formula: &'a str, own: &OwnFunctions) -> Cow<'a, str> {
    if !formula.contains("_xl") && !formula.contains("_XL") {
        return formula.into();
    }
    let mut out = String::new();
    let (mut i, mut done) = (0, 0);
    while let Some((piece, len)) = piece(&formula[i..]) {
        if let Piece::Name(name) = piece {
            let called = starts_call(&formula[i + len..]);
            let plain = plain_function(name);
            let is_result = plain != name && same(plain, "ANCHORARRAY");
            if is_result && formula[i + len..].starts_with('(') {
                if let Some((cell, all)) = only_cell(&formula[i + len..]) {
                    out.push_str(&formula[done..i]);
                    out.push_str(cell);
                    out.push('#');
                    i += len + all;
                    done = i;
                    continue;
                }
            }
            let (open, shown, close) = if called && plain != name && own.has(plain) {
                ("", name, "")
            } else if called && plain != name && is_prefixed(plain) {
                ("", plain, "")
            } else if let Some(name) =
                without(name, PARAMETER).filter(|name| !called || !is_function(name))
            {
                ("", name, "")
            } else if let Some(name) = without(name, HANDED_OVER) {
                ("", name, "")
            } else if let Some(name) = without(name, OPTIONAL) {
                ("[", name, "]")
            } else {
                ("", name, "")
            };
            // Shown only as what is saved in the same way again.
            if shown.len() != name.len() {
                out.push_str(&formula[done..i]);
                out.push_str(open);
                out.push_str(shown);
                out.push_str(close);
                done = i + len;
            }
        }
        i += len;
    }
    finish(formula, out, done)
}

fn finish(formula: &str, mut out: String, done: usize) -> Cow<'_, str> {
    if done == 0 {
        return formula.into();
    }
    out.push_str(&formula[done..]);
    out.into()
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

const HIGHER: &[&str] = &[
    "BYCOL",
    "BYROW",
    "GROUPBY",
    "MAKEARRAY",
    "MAP",
    "PIVOTBY",
    "REDUCE",
    "SCAN",
];

/// Functions that make sense by their name alone.
const PLAIN: &[&str] = &[
    "ARRAYTOTEXT",
    "AVERAGE",
    "CONCAT",
    "COUNT",
    "COUNTA",
    "MAX",
    "MEDIAN",
    "MIN",
    "MODE.SNGL",
    "PERCENTOF",
    "PRODUCT",
    "STDEV.P",
    "STDEV.S",
    "SUM",
    "VAR.P",
    "VAR.S",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn to_file(formula: &str) -> Cow<'_, str> {
        super::to_file(formula, &OwnFunctions::default())
    }

    #[test]
    fn math_and_financial_import_only_changes_unambiguous_calls() {
        let file = r#"_xlfn.PDURATION(_xlfn.RRI(2,100,_xlfn.CEILING.MATH(120.5)),100,121)+_xlfn.IFNA(1,2)&"_xlfn.RRI(""#;
        let mut formula: Arc<str> = file.into();
        import_math_and_financial_calls(&mut formula, &OwnFunctions::default());
        assert_eq!(
            &*formula,
            r#"PDURATION(RRI(2,100,CEILING.MATH(120.5)),100,121)+_xlfn.IFNA(1,2)&"_xlfn.RRI(""#
        );
        assert_eq!(to_file(&formula), file);

        let own = OwnFunctions::in_formulas(["RRI(1)"].into_iter());
        let mut formula: Arc<str> = "_xlfn.RRI(2,100,121)+Sheet1!_xlfn.PDURATION(1)".into();
        let before = formula.clone();
        import_math_and_financial_calls(&mut formula, &own);
        assert_eq!(formula, before);
    }

    #[test]
    fn parameters_are_told_from_columns() {
        // `[p]` is one, and `[c]` is a column.
        for formula in [
            "LAMBDA(x,[p],x+p)(1,[c])",
            "_xlfn.lambda ( [p] ; [p] , [c]+SUM([c],[c]) )",
            "SUM([c],[c])+LAMBDA([c])()+LET(x,[c],x)",
            "LAMBDA([p],SUM([c],1)+LAMBDA([p],[c])(2))",
            "LAMBDA(SUM([c],2),x,[c]+1)&\"LAMBDA([c],1)\"",
            "'LAMBDA('!A1+([c])+T[c]",
            "LAMBDA(([p]), ( ( [p] ) ) ,([c]))(([c]),[c])",
            "LAMBDA(x,LAMBDA(([p]),([c]))([c]),[c])",
            "LAMBDA(([c])+1,SUM(([c]),1),([c],1),-([c]),T [c],[c])",
        ] {
            let given = given_names(formula, &OwnFunctions::default());
            for (at, _) in formula.match_indices('[') {
                let is_parameter = given.iter().any(|name| name.is_given_at(at));
                assert_eq!(is_parameter, formula[at..].starts_with("[p]"), "{formula}");
            }
        }
    }

    /// Each `T` that is the table is marked, and no other one. With brackets it always is.
    #[test]
    fn names_are_known_where_they_are_calculated() {
        for marked in [
            "<T>+LET(a,<T>,T,<T>,T+a)+<T>",
            "LET(T,1,b,T,T+b)&\"T,\"&<T>",
            "_xlfn.LET ( _xlpm.T , <T> , SUM(T,{1,2;3,4}) )",
            "LAMBDA(a,<T>+a)(<T>)+LAMBDA(T,a,T+a)(<T>,2)",
            "LAMBDA([T],T)(<T>)+LAMBDA(a,_xlop.T,T)(<T>)",
            "LET(f,LAMBDA(T,T*2),f(<T>)+<T>)",
            "LET(a,LET(T,<T>,T),b,<T>,LET(T,a,T+b))",
            "LET(t,1;T+1)+let(a,1,<T>)+lambda(t,T)(1)",
            // Only a value, and not a name of its own.
            "LET(a,<T>,<T>)+SUM(<T>,1)+LET(<T>+1,2,<T>)+LAMBDA(<T>)()",
            "LET(T,<T>,'T,'!A1+T",
            // In parentheses it is a name just the same.
            "LET((T),<T>,(T))+(<T>)",
            "LET( ( (T) ) ,1,a,<T> [x],T+<T>[x])",
            "LAMBDA(((T)),a,T)(<T>,1)+LAMBDA(a,([T]),T)(<T>)",
            "LET((<T>)+1,2,<T>)+LET(a,(<T>),(<T>))+LET(((T)),1)",
            "LET((<T>,1),2,<T>)+LAMBDA(a,(<T>))(1)+LET(SUM(<T>),1,<T>)",
            "f((<T>),1)+(LET)((<T>),1,<T>)",
        ] {
            let formula = marked.replace(['<', '>'], "");
            let given = given_names(&formula, &OwnFunctions::default());
            let mut i = 0;
            let mut out = String::new();
            while let Some((piece, len)) = piece(&formula[i..]) {
                let text = &formula[i..i + len];
                let is_word = matches!(piece, Piece::Name(name) if same(name, "T"));
                let has_brackets = formula[i + len..].trim_start().starts_with('[');
                if is_word && (has_brackets || !given.iter().any(|name| name.is(text, i))) {
                    out.push_str(&format!("<{text}>"));
                } else {
                    out.push_str(text);
                }
                i += len;
            }
            assert_eq!(out, marked);
        }
    }

    #[test]
    fn functions_of_the_macros_are_told_from_those_of_excel() {
        let formulas = [
            "SUM(1)+TextJoin(A1)",
            "_xlfn.CONCAT(A1)+\"IFS(1)\"+T!XOR(1)+Days",
            "IF(1,unique(A1:A3))",
        ];
        let own = OwnFunctions::in_formulas(formulas.into_iter());
        assert!(own.has("textjoin") && own.has("UNIQUE"));
        assert!(!["CONCAT", "IFS", "XOR", "DAYS", "SUM"]
            .iter()
            .any(|n| own.has(n)));

        let text = "TEXTJOIN(XLOOKUP(1),_xlfn.TEXTJOIN(2),\"TEXTJOIN(\")+Unique(B1)";
        let file = "TEXTJOIN(_xlfn.XLOOKUP(1),_xlfn.TEXTJOIN(2),\"TEXTJOIN(\")+Unique(B1)";
        assert_eq!(super::to_file(text, &own), file);
        assert_eq!(super::to_file(file, &own), file);
        assert_eq!(shown(file, &own), text);
        assert_eq!(
            own.marked(text),
            "_xludf.TEXTJOIN(XLOOKUP(1),_xlfn.TEXTJOIN(2),\"TEXTJOIN(\")+_xludf.Unique(B1)"
        );
        assert_eq!(OwnFunctions::default().marked(text), text);

        // With a space it is called just the same.
        let own = OwnFunctions::in_formulas(["TextJoin (A1)"].into_iter());
        let text = "TEXTJOIN (1)+XOR (1)+_xlfn.TEXTJOIN (2)";
        let file = "TEXTJOIN (1)+_xlfn.XOR (1)+_xlfn.TEXTJOIN (2)";
        assert_eq!(super::to_file(text, &own), file);
        assert_eq!(shown(file, &own), text);
        assert_eq!(
            own.marked(text),
            "_xludf.TEXTJOIN (1)+XOR (1)+_xlfn.TEXTJOIN (2)"
        );
    }

    #[test]
    fn statistics_keep_distinct_legacy_and_modern_names() {
        for name in [
            "BETA.DIST",
            "BINOM.DIST.RANGE",
            "CHISQ.TEST",
            "CONFIDENCE.T",
            "FORECAST.ETS",
            "FORECAST.ETS.CONFINT",
            "FORECAST.ETS.SEASONALITY",
            "FORECAST.ETS.STAT",
            "F.INV.RT",
            "GAMMA",
            "NORM.S.DIST",
            "T.TEST",
            "WEIBULL.DIST",
            "Z.TEST",
            "COVARIANCE.P",
            "COVARIANCE.S",
            "FORECAST.LINEAR",
            "MODE.MULT",
            "MODE.SNGL",
            "PERCENTILE.EXC",
            "PERCENTILE.INC",
            "PERCENTRANK.EXC",
            "PERCENTRANK.INC",
            "QUARTILE.EXC",
            "QUARTILE.INC",
            "RANK.AVG",
            "RANK.EQ",
            "STDEV.P",
            "STDEV.S",
            "VAR.P",
            "VAR.S",
        ] {
            let plain = format!("{name}(A1:A4)");
            let file = format!("_xlfn.{plain}");
            assert_eq!(to_file(&plain), file);
            assert_eq!(to_file(&file), file);
            assert_eq!(to_shown(&file), plain);
        }
        for name in [
            "BETADIST",
            "CHITEST",
            "GROWTH",
            "LINEST",
            "LOGEST",
            "NORMDIST",
            "NORMSDIST",
            "TTEST",
            "COVAR",
            "FORECAST",
            "FREQUENCY",
            "LARGE",
            "MEDIAN",
            "MODE",
            "PERCENTILE",
            "PERCENTRANK",
            "QUARTILE",
            "RANK",
            "SMALL",
            "STDEV",
            "STDEVP",
            "TREND",
            "VAR",
            "VARP",
        ] {
            let plain = format!("{name}(A1:A4)");
            assert_eq!(to_file(&plain), plain);
        }
    }

    #[test]
    fn imported_math_preserves_macro_calls_and_literals() {
        let own = OwnFunctions::in_formulas(["BASE(5,2)"].into_iter());
        let mut formula: Arc<str> =
            r#"BASE(5,2)&_xlfn.BASE(5,2)&"_xlfn.SEC(1)"&_xlfn.SEC(1)"#.into();
        let file = formula.clone();
        import_math_and_financial_calls(&mut formula, &own);
        assert_eq!(
            &*formula,
            r#"BASE(5,2)&_xlfn.BASE(5,2)&"_xlfn.SEC(1)"&SEC(1)"#
        );
        assert_eq!(super::to_file(&formula, &own), &*file);
    }

    #[test]
    fn math_names_survive_both_directions() {
        for name in [
            "ACOT",
            "ACOTH",
            "AGGREGATE",
            "ARABIC",
            "BASE",
            "CEILING.MATH",
            "CEILING.PRECISE",
            "COMBINA",
            "COT",
            "COTH",
            "CSC",
            "CSCH",
            "DECIMAL",
            "FLOOR.MATH",
            "FLOOR.PRECISE",
            "MUNIT",
            "RANDARRAY",
            "SEC",
            "SECH",
        ] {
            let plain = format!("{name}(1)");
            let file = format!("_xlfn.{plain}");
            assert_eq!(to_file(&plain), file);
            assert_eq!(to_shown(&file), plain);
        }
    }

    #[test]
    fn only_what_excel_prefixes_is_prefixed_and_shown_plain_again() {
        assert!(PREFIXED.windows(2).all(|pair| pair[0] < pair[1]));
        for (shown, file) in [
            ("SEQUENCE(3)", "_xlfn.SEQUENCE(3)"),
            ("sum(xlookup(1,A:A,B:B))", "sum(_xlfn.xlookup(1,A:A,B:B))"),
            ("FILTER(A1:A3,B1:B3)", "_xlfn._xlws.FILTER(A1:A3,B1:B3)"),
            ("SORT(UNIQUE(A1:A3))", "_xlfn._xlws.SORT(_xlfn.UNIQUE(A1:A3))"),
            (
                "LET(x,1,y,x+1,x+y)",
                "_xlfn.LET(_xlpm.x,1,_xlpm.y,_xlpm.x+1,_xlpm.x+_xlpm.y)",
            ),
            (
                "LAMBDA(a,[b],a+b)(1,2)",
                "_xlfn.LAMBDA(_xlpm.a,_xlop.b,_xlpm.a+_xlpm.b)(1,2)",
            ),
            (
                "LET( مبلغ , A1 , مبلغ * 2 )+مبلغ",
                "_xlfn.LET( _xlpm.مبلغ , A1 , _xlpm.مبلغ * 2 )+مبلغ",
            ),
            (
                "LET(x,SEQUENCE(2),SUM(x,LAMBDA(x,x*2)(x)))",
                "_xlfn.LET(_xlpm.x,_xlfn.SEQUENCE(2),SUM(_xlpm.x,_xlfn.LAMBDA(_xlpm.x,_xlpm.x*2)(_xlpm.x)))",
            ),
            // A value does not know its own name. With brackets it is always a table.
            (
                "LET(T,SUM(T[]),x,T+SUM(T[a]),LET(x,x+1,x))",
                "_xlfn.LET(_xlpm.T,SUM(T[]),_xlpm.x,_xlpm.T+SUM(T[a]),_xlfn.LET(_xlpm.x,_xlpm.x+1,_xlpm.x))",
            ),
            (
                "LET(T,T+1,T)+LET(a,1,T,a,T)",
                "_xlfn.LET(_xlpm.T,T+1,_xlpm.T)+_xlfn.LET(_xlpm.a,1,_xlpm.T,_xlpm.a,_xlpm.T)",
            ),
            (
                "LET((x),1,y,((x)),x+y)",
                "_xlfn.LET((_xlpm.x),1,_xlpm.y,((_xlpm.x)),_xlpm.x+_xlpm.y)",
            ),
            (
                "LAMBDA((a),([b]),a+b)(1)",
                "_xlfn.LAMBDA((_xlpm.a),(_xlop.b),_xlpm.a+_xlpm.b)(1)",
            ),
            // The last argument is the result, and not a parameter.
            (
                "SUM(LAMBDA(x,[x])(42))+SUM(LAMBDA(x,([x]))(42))",
                "SUM(_xlfn.LAMBDA(_xlpm.x,[x])(42))+SUM(_xlfn.LAMBDA(_xlpm.x,([x]))(42))",
            ),
            (
                "LAMBDA([a],LAMBDA( ( ([b]) ) ,[b])(a))(1)",
                "_xlfn.LAMBDA(_xlop.a,_xlfn.LAMBDA( ( (_xlop.b) ) ,[b])(_xlpm.a))(1)",
            ),
            (
                "LET (T,1,SUM(T [a])+T)",
                "_xlfn.LET (_xlpm.T,1,SUM(T [a])+_xlpm.T)",
            ),
            // A function of Excel is called by its name, whatever else has that name.
            (
                "LET((SUM),42,SUM(Sales)+SUM)",
                "_xlfn.LET((_xlpm.SUM),42,SUM(Sales)+_xlpm.SUM)",
            ),
            (
                "LAMBDA(xor,XOR (xor,0)+xor)(1)",
                "_xlfn.LAMBDA(_xlpm.xor,_xlfn.XOR (_xlpm.xor,0)+_xlpm.xor)(1)",
            ),
            (
                "LET(f,LAMBDA(x,x*2),f(3)+f (4))",
                "_xlfn.LET(_xlpm.f,_xlfn.LAMBDA(_xlpm.x,_xlpm.x*2),_xlpm.f(3)+_xlpm.f (4))",
            ),
            // That goes for each name that such a function has.
            (
                "LET(HIJRI_YEAR,3,HIJRI_YEAR(1)+hijri_year (1)+HIJRI_YEAR)",
                "_xlfn.LET(_xlpm.HIJRI_YEAR,3,HIJRI_YEAR(1)+hijri_year (1)+_xlpm.HIJRI_YEAR)",
            ),
            (
                "LAMBDA(INFO,INFO(\"release\")&INFO)(1)",
                "_xlfn.LAMBDA(_xlpm.INFO,INFO(\"release\")&_xlpm.INFO)(1)",
            ),
            // The value of a name does not know it, and can mean one of the workbook.
            (
                "LET(Twice,LAMBDA(x,Twice(x)+1),Twice(3))",
                "_xlfn.LET(_xlpm.Twice,_xlfn.LAMBDA(_xlpm.x,Twice(_xlpm.x)+1),_xlpm.Twice(3))",
            ),
            // A file can call a value with such a name, and that is another thing.
            (
                "LET(SUM,LAMBDA(x,x),_xlpm.SUM(3)+SUM(4))",
                "_xlfn.LET(_xlpm.SUM,_xlfn.LAMBDA(_xlpm.x,_xlpm.x),_xlpm.SUM(3)+SUM(4))",
            ),
            ("BYROW (A1:B2,SUM)", "_xlfn.BYROW (A1:B2,_xleta.SUM)"),
            ("BYROW(A1:B2,SUM)", "_xlfn.BYROW(A1:B2,_xleta.SUM)"),
            (
                "GROUPBY(A1:A2,B1:B2,SUM,,0)",
                "_xlfn.GROUPBY(A1:A2,B1:B2,_xleta.SUM,,0)",
            ),
            ("SUM(A1#)", "SUM(_xlfn.ANCHORARRAY(A1))"),
            (
                "SORT('My \"sheet\"'!$B$2#)&A1#&\"A1#\"",
                "_xlfn._xlws.SORT(_xlfn.ANCHORARRAY('My \"sheet\"'!$B$2))&_xlfn.ANCHORARRAY(A1)&\"A1#\"",
            ),
            ("Data!C3#", "_xlfn.ANCHORARRAY(Data!C3)"),
            ("SORT('Q1'!C3#)", "_xlfn._xlws.SORT(_xlfn.ANCHORARRAY('Q1'!C3))"),
            ("SUM(#REF!#)", "SUM(_xlfn.ANCHORARRAY(#REF!))"),
            ("IFNA(Days[IFS],{1,2;\"}\",3})", "_xlfn.IFNA(Days[IFS],{1,2;\"}\",3})"),
        ] {
            assert_eq!(to_file(shown), file);
            assert_eq!(to_file(file), file);
            assert_eq!(to_shown(file), shown);
        }
        for same in [
            "SUM(A1:A3)+NETWORKDAYS.INTL(1,2)+ISO.CEILING(1)",
            "\"XLOOKUP(\"&'SEQUENCE(1)'!A1&IF(1,\"a \"\"IFS(\"\"\")",
            "Sheet1!XLOOKUP(1)+XLOOKUP+Table1[XLOOKUP(]",
            "SUM(x,1)",
        ] {
            assert_eq!(to_file(same), same);
            assert_eq!(to_shown(same), same);
        }
        // Unknown to this list, so it would not be saved with its prefix again.
        assert_eq!(to_shown("_xlfn.NEXTYEAR(1)"), "_xlfn.NEXTYEAR(1)");
        assert_eq!(to_file("LET(x"), "_xlfn.LET(x");
        assert_eq!(
            to_file("IFERROR(A1,#UNKNOWN!)&\"#LIMIT!\"&#limit!&{1,#CIRC!,\"#CIRC!\"}&T[#LIMIT!]"),
            "IFERROR(A1,#VALUE!)&\"#LIMIT!\"&#VALUE!&{1,#VALUE!,\"#CIRC!\"}&T[#LIMIT!]"
        );
        assert_eq!(to_file("'open"), "'open");
    }
}
