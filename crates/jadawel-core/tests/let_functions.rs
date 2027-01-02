// SPDX-License-Identifier: MPL-2.0
//! Functions that `LET` gives a name, such as `LET(f,LAMBDA(x,x*2),f(3))`.
use jadawel_core::formula::{parse_formula, shown_formula, DependencyGraph};
use jadawel_core::model::{Cell, CellError, CellValue, MergedRange};
use jadawel_core::{recalculate_workbook, EditSession, EvalLimits, Workbook};

mod cells;
use cells::*;

/// 3, 9 and 5 in B2:B4, and names of the workbook that formulas here use as well.
fn book() -> EditSession {
    let mut wb = session(&[("B2", "3"), ("B3", "9"), ("B4", "5")])
        .workbook()
        .clone();
    for (name, text) in [("Tax", "10"), ("Twice", "LAMBDA(x,x*2)")] {
        wb.defined_names.insert(name.into(), text.into());
    }
    EditSession::from_workbook(wb)
}

/// What a formula in E1 shows in E1:E3.
fn results(input: &str) -> String {
    let mut s = book();
    put(&mut s, "E1", input);
    let cells = column(&s, "E", 1..=3).join("|");
    cells.trim_end_matches('|').to_owned()
}

fn check(cases: &[(&str, &str)]) {
    for (input, wanted) in cases {
        assert_eq!(results(input), *wanted, "{input}");
    }
}

#[test]
fn a_function_with_a_name_can_be_called() {
    check(&[
        ("=LET(f,LAMBDA(x,x*2),f(3))", "6"),
        ("=LET((F),LAMBDA(x,x*2),f (3)+1)", "7"),
        ("=LET(ضعف,LAMBDA(عدد,عدد*2),ضعف(4))", "8"),
        ("=LET(f,LAMBDA(x,x*2),f(B2:B4))", "6|18|10"),
        ("=LET(f,LAMBDA(v,SUM(v)),f(B2:B4))", "17"),
        ("=LET(f,LAMBDA(7),f())", "7"),
        // Parameters that may be left out.
        (
            "=LET(f,LAMBDA(x,[y],IF(ISOMITTED(y),x,x+y)),f(5)&\"-\"&f(5,2))",
            "5-7",
        ),
        ("=LET(f,LAMBDA(x,x),f(1,2))", "#VALUE!"),
        ("=LET(f,LAMBDA(x,x),f())", "#VALUE!"),
        ("=LET(f,LAMBDA(x,1/x),f(0))", "#DIV/0!"),
        ("=LET(f,LAMBDA(x,1/x),IFERROR(f(0),\"none\"))", "none"),
        // Without a call it is no value.
        ("=LET(f,LAMBDA(x,x),f)", "#CALC!"),
    ]);
}

#[test]
fn names_mean_what_they_did_where_the_function_is_written() {
    check(&[
        ("=LET(n,10,f,LAMBDA(x,x+n),f(1)+f(2))", "23"),
        ("=LET(n,10,f,LAMBDA(x,x+n),LET(n,1,f(n)))", "11"),
        ("=LET(x,5,f,LAMBDA(x,x*2),f(x+1)+x)", "17"),
        (
            "=LET(f,LAMBDA(x,x+1),LET(f,LAMBDA(x,x*10),f(2))+f(2))",
            "23",
        ),
        // The name is not known in its own value, but the one around it is.
        ("=LET(f,LAMBDA(x,x+1),LET(f,LAMBDA(x,f(x)*10),f(2)))", "30"),
        ("=LET(f,LAMBDA(n,f(n-1)),f(5))", "#NAME?"),
        // Names of the workbook, and values that have the same name later.
        ("=LET(f,LAMBDA(x,x+Tax),f(1))", "11"),
        ("=LET(f,LAMBDA(x,x+Tax),LET(Tax,100,f(1)))", "11"),
        ("=LET(f,LAMBDA(x,x+Tax),Tax,100,f(1)+Tax)", "111"),
        ("=LET(f,LAMBDA(x,x+Tax),LAMBDA(g,Tax,g(Tax))(f,1))", "11"),
        ("=LET(Twice,LAMBDA(x,x*3),Twice(5))+Twice(5)", "25"),
        (
            "=LET(f,LAMBDA(x,Twice(x)),LET(Twice,LAMBDA(x,x*3),f(1)))",
            "2",
        ),
    ]);
}

#[test]
fn functions_can_be_handed_over() {
    check(&[
        ("=LET(f,LAMBDA(x,x+1),g,LAMBDA(x,f(x)*2),g(3))", "8"),
        ("=LET(f,LAMBDA(x,x*2),g,f,g(4))", "8"),
        ("=LET(f,LAMBDA(x,x*2),MAP(B2:B4,f))", "6|18|10"),
        (
            "=LET(f,LAMBDA(x,x*2),MAP(B2:B4,LAMBDA(v,f(v)+1)))",
            "7|19|11",
        ),
        ("=LET(f,LAMBDA(a,b,a-b),REDUCE(0,B2:B4,f))", "-17"),
        ("=LAMBDA(f,f(3))(LAMBDA(x,x*2))", "6"),
        (
            "=LET(again,LAMBDA(g,x,g(g(x))),again(LAMBDA(x,x+3),1))",
            "7",
        ),
        (
            "=LET(fac,LAMBDA(me,n,IF(n<2,1,n*me(me,n-1))),fac(fac,5))",
            "120",
        ),
    ]);
}

#[test]
fn what_is_no_such_function_gets_no_wrong_result() {
    check(&[
        // A function of Excel goes first, as before.
        ("=LET(SUM,LAMBDA(x,x*2),SUM(3))", "3"),
        ("=LET(SUM,42,SUM(B2:B4)+SUM)", "59"),
        ("=LET(f,5,f(1))", "#UNKNOWN!"),
        // Excel can call the result of another function. That is not done here.
        ("=LET(f,LAMBDA(a,LAMBDA(b,a+b)),g,f(1),g(2))", "#UNKNOWN!"),
        // Only what is used counts.
        ("=LET(f,5,IF(TRUE,1,f(1)))", "1"),
    ]);
}

/// A call means the same function whether or not a value has one of its names.
#[test]
fn every_name_of_a_function_goes_before_a_value() {
    check(&[
        ("=LET(HIJRI_YEAR,LAMBDA(x,0),HIJRI_YEAR(46071))", "1447"),
        ("=LET(hijri_year,LAMBDA(x,0),Hijri_Year(46071))", "1447"),
        ("=LAMBDA(HIJRI_YEAR,HIJRI_YEAR(46071))(LAMBDA(x,0))", "1447"),
        ("=LET(HIJRI_YEAR,3,HIJRI_YEAR(46071)+HIJRI_YEAR)", "1450"),
    ]);
    for (name, listed, args) in [
        ("HIJRI_YEAR", "HIJRI.YEAR", "46071"),
        ("HIJRI_MONTH", "HIJRI.MONTH", "46071"),
        ("HIJRI_DAY", "HIJRI.DAY", "46071"),
        ("HIJRI_MONTH_NAME", "HIJRI.MONTH.NAME", "46071"),
        ("HIJRI_TEXT", "HIJRI.TEXT", "46071"),
        ("HIJRI_DAYS_IN_MONTH", "HIJRI.DAYS.IN.MONTH", "1447,9"),
        ("HIJRI_DATE", "HIJRI.DATE", "1447,9,1"),
        ("GREGORIAN.FROM.HIJRI", "HIJRI.DATE", "1447,9,1"),
        ("HIJRI.TO.GREGORIAN", "HIJRI.DATE", "1447,9,1"),
        ("HIJRI_TODAY", "HIJRI.TODAY", ""),
        ("SINGLE", "SINGLE", "B2"),
        ("INFO", "INFO", "\"release\""),
    ] {
        let wanted = results(&format!("={listed}({args})"));
        assert!(!["", "0", "#NAME?"].contains(&wanted.as_str()), "{listed}");
        assert_eq!(results(&format!("={name}({args})")), wanted, "{name}");
        for given in ["LAMBDA([a],[b],[c],0)", "7"] {
            let input = format!("=LET({name},{given},{name}({args}))");
            assert_eq!(results(&input), wanted, "{input}");
        }
    }
    // The name in the workbook is no built-in one, and its own value does not know the new one.
    check(&[("=LET(Twice,LAMBDA(x,Twice(x)+1),Twice(3))", "7")]);
}

/// A long text that was worked out is in every copy of the functions that use it.
#[test]
fn functions_can_keep_long_texts() {
    let long = "text,REPT(\"ab\",16000)";
    for (rest, wanted) in [
        ("f,LAMBDA(x,LEN(text)+x),f(1)+f(2)", "64003"),
        (
            "f,LAMBDA(x,LEN(text)+x),g,LAMBDA(x,f(f(x))),h,LAMBDA(x,g(x)+g(x)),h(1)",
            "128002",
        ),
        ("f,LAMBDA(x,x&LEFT(text,3)),MAP(B2:B4,f)", "3aba|9aba|5aba"),
    ] {
        assert_eq!(results(&format!("=LET({long},{rest})")), wanted, "{rest}");
    }
    // Each function has the one before it twice, and the first one has the text twice.
    let mut formula = format!("=LET({long},qa,LAMBDA(x,LEN(text)+LEN(text)+x)");
    let mut last = 'a';
    for name in 'b'..='z' {
        formula.push_str(&format!(",q{name},LAMBDA(x,q{last}(q{last}(x)))"));
        last = name;
    }
    formula.push_str(",qz(1))");
    let start = std::time::Instant::now();
    assert_eq!(results(&formula), "#LIMIT!");
    assert!(start.elapsed().as_secs() < 10);
}

#[test]
fn calls_and_copies_have_limits() {
    let start = std::time::Instant::now();
    check(&[("=LET(f,LAMBDA(me,me(me)),f(f))", "#NUM!")]);
    for body in ["LAMBDA(x,{}({}(x)))", "LAMBDA(x,{}(x)+1)"] {
        // Each function has the one before it, once or twice.
        let mut formula = "=LET(qa,LAMBDA(x,x+1)".to_owned();
        let names: Vec<String> = ('a'..='z')
            .flat_map(|a| ["q", "zq"].map(|b| format!("{b}{a}")))
            .collect();
        let names: Vec<&String> = names.iter().filter(|name| name.as_str() != "qa").collect();
        let mut last = "qa";
        for name in &names {
            formula.push_str(&format!(",{name},{}", body.replace("{}", last)));
            last = name;
        }
        formula.push_str(&format!(",{last}(1))"));
        assert_eq!(results(&formula), "#LIMIT!");
    }
    assert!(start.elapsed().as_secs() < 10);
}

#[test]
fn calls_are_the_same_in_a_reopened_file() {
    let formulas = [
        ("E1", "LET(f,LAMBDA(x,x*2),f(A1))", ["6", "8"]),
        ("E2", "LET(f,LAMBDA(x,[y],x+A1),f(1,2))", ["4", "5"]),
        (
            "E3",
            "LET(f,LAMBDA(x,x+Tax),LET(Tax,A1,f(Tax)))",
            ["13", "14"],
        ),
    ];
    let mut s = book();
    put(&mut s, "A1", "3");
    for (cell, input, _) in formulas {
        put(&mut s, cell, &format!("={input}"));
    }
    let check = |s: &EditSession, at: usize| {
        for (cell, input, wanted) in formulas {
            assert_eq!(shown_formula(&formula(s, cell)), input);
            assert_eq!(shown(s, cell), wanted[at], "{input}");
        }
    };
    check(&s, 0);
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    let file = "_xlfn.LET(_xlpm.f,_xlfn.LAMBDA(_xlpm.x,_xlpm.x*2),_xlpm.f(A1))";
    assert_eq!(formula(&again, "E1"), file);
    for s in [&mut s, &mut again] {
        check(s, 0);
        s.recalculate_in_place_with_date(None).unwrap();
        check(s, 0);
        put(s, "A1", "4");
        check(s, 1);
        assert!(s.undo());
        check(s, 0);
        assert!(s.redo());
        check(s, 1);
        check(&EditSession::from_workbook(reopened(s.workbook())), 1);
    }
}

/// 11, 22 and 33 in A1:C1, the text B1 in D1, and names for the text A1 and for cells.
fn places() -> EditSession {
    let mut wb = session(&[("A1", "11"), ("B1", "22"), ("C1", "33"), ("D1", "B1")])
        .workbook()
        .clone();
    for (name, text) in [
        ("addr", "\"A1\""),
        ("f", "$E$1"),
        ("Loop", "$E$1"),
        ("Rate", "$E$3"),
    ] {
        wb.defined_names.insert(name.into(), text.into());
    }
    EditSession::from_workbook(wb)
}

/// A formula, and its result for the numbers in A1:C1 and in the cell that D1 says.
type Placed = (&'static str, fn([i32; 4]) -> i32);

/// `addr` is a name of the workbook too, and has nothing to do with the parameter.
const PLACED: [Placed; 15] = [
    ("INDIRECT(addr)", |[a, ..]| a),
    ("LET(addr,D1,INDIRECT(addr))", |[.., d]| d),
    ("LAMBDA(addr,INDIRECT(addr))(D1)", |[.., d]| d),
    ("LET(f,LAMBDA(addr,INDIRECT(addr)),f(D1))", |[.., d]| d),
    (
        "LET(f,LAMBDA(addr,INDIRECT(addr)),f(\"B1\"))",
        |[_, b, ..]| b,
    ),
    (
        "LET(f,LAMBDA(addr,INDIRECT(addr)),f(\"A1\")+f(\"B1\")*2+f(\"C1\")*3)",
        |[a, b, c, _]| a + b * 2 + c * 3,
    ),
    // Here the one of the workbook is meant.
    ("LET(f,LAMBDA(x,INDIRECT(addr)+x),f(1)+f(2))", |[a, ..]| {
        a * 2 + 3
    }),
    (
        "LET(addr,\"C1\",f,LAMBDA(addr,INDIRECT(addr)),f(\"B1\")+INDIRECT(addr))",
        |[_, b, c, _]| b + c,
    ),
    (
        "LET(addr,\"C1\",f,LAMBDA(x,INDIRECT(addr)+x),f(1))",
        |[_, _, c, _]| c + 1,
    ),
    (
        "LET(f,LAMBDA(x,LET(addr,x&\"1\",INDIRECT(addr))),f(\"B\"))",
        |[_, b, ..]| b,
    ),
    (
        "LET(f,LAMBDA(addr,INDIRECT(addr)),g,f,g(D1))+INDIRECT(addr)",
        |[a, _, _, d]| a + d,
    ),
    (
        "LAMBDA(g,g(\"B1\"))(LAMBDA(addr,INDIRECT(addr)))",
        |[_, b, ..]| b,
    ),
    (
        "LET(f,LAMBDA(addr,addr&\"1\"),INDIRECT(f(\"B\")))",
        |[_, b, ..]| b,
    ),
    (
        "LET(f,LAMBDA(from,by,OFFSET(from,0,by)),f(A1,1)+f(A1,2))",
        |[_, b, c, _]| b + c,
    ),
    // The branches that are not used may say anything.
    (
        "LET(f,LAMBDA(me,n,IF(n<2,INDIRECT(\"A\"&n),me(me,n-1))),f(f,3))",
        |[a, ..]| a,
    ),
];

#[test]
fn a_parameter_says_where_to_look() {
    let mut s = places();
    for (row, (input, _)) in (3..).zip(PLACED) {
        put(&mut s, &format!("H{row}"), &format!("={input}"));
    }
    let check = |s: &mut EditSession, [a, b, c]: [i32; 3], d: i32| {
        for is_explicit in [false, true] {
            if is_explicit {
                // Not one more step to undo.
                s.recalculate_in_place_with_date(None).unwrap();
            }
            for (row, (input, wanted)) in (3..).zip(PLACED) {
                let wanted = wanted([a, b, c, d]).to_string();
                assert_eq!(shown(s, &format!("H{row}")), wanted, "{input}");
            }
            let report = s.recalc_report();
            assert_eq!((report.unsupported_cells, report.circular_cells), (0, 0));
        }
    };
    check(&mut s, [11, 22, 33], 22);
    let again = EditSession::from_workbook(reopened(s.workbook()));
    for mut s in [s, again] {
        check(&mut s, [11, 22, 33], 22);
        put(&mut s, "B1", "25");
        check(&mut s, [11, 25, 33], 25);
        put(&mut s, "A1", "12");
        check(&mut s, [12, 25, 33], 25);
        // A cell that is worked out, and another one to look at.
        put(&mut s, "B1", "=A1*2");
        check(&mut s, [12, 24, 33], 24);
        put(&mut s, "A1", "13");
        check(&mut s, [13, 26, 33], 26);
        put(&mut s, "D1", "C1");
        check(&mut s, [13, 26, 33], 33);
        assert!(s.undo());
        check(&mut s, [13, 26, 33], 26);
    }
}

/// What a parameter says for each of several values is not worked out, and not guessed.
#[test]
fn a_place_for_each_value_gets_no_wrong_result() {
    let mut s = places();
    for input in [
        "=MAP(D1,LAMBDA(addr,INDIRECT(addr)))",
        "=LET(f,LAMBDA(addr,INDIRECT(addr)),MAP(D1,f))",
        "=REDUCE(0,D1,LAMBDA(sum,addr,sum+INDIRECT(addr)))",
    ] {
        put(&mut s, "H1", input);
        assert_eq!(shown(&s, "H1"), "#UNKNOWN!", "{input}");
    }
    // Two calls in each one have an end.
    let start = std::time::Instant::now();
    put(
        &mut s,
        "H1",
        "=LET(f,LAMBDA(me,n,at,IF(n<2,INDIRECT(at),me(me,n-1,at)+me(me,n-1,at))),f(f,30,\"A1\"))",
    );
    assert!(shown(&s, "H1").starts_with('#'));
    assert!(start.elapsed().as_secs() < 20);
}

/// `f` and `Loop` are names for E1, where the formulas are.
#[test]
fn only_a_formula_that_needs_itself_is_a_circle() {
    let mut s = places();
    put(&mut s, "E2", "=E1+1");
    for (input, wanted) in [
        ("=LET(f,LAMBDA(x,x*2),f(3))", "6"),
        ("=LET(f,5,f+1)", "6"),
        ("=LET(f,2,g,f+1,f*g)", "6"),
        ("=LAMBDA(Loop,Loop*2)(3)", "6"),
        ("=LET(g,LAMBDA(Loop,[f],Loop*2),g(3))", "6"),
        ("=LET(f,A1:C1,INDEX(f,1))-5", "6"),
        // These mean the cell itself.
        ("=LET(g,LAMBDA(x,x+Loop),g(1))", "#CIRC!"),
        ("=LET(f,f+1,f)", "#CIRC!"),
        ("=LET(f,LAMBDA(f,f*2),f(Loop))", "#CIRC!"),
        ("=LET(g,LAMBDA(a,INDIRECT(a)),g(\"E1\"))", "#CIRC!"),
        ("=LET(g,LAMBDA(a,INDIRECT(a)),g(\"E2\"))", "#CIRC!"),
    ] {
        put(&mut s, "E1", input);
        for is_explicit in [false, true] {
            if is_explicit {
                s.recalculate_with_date(None).unwrap();
            }
            assert_eq!(shown(&s, "E1"), wanted, "{input}");
            let is_circle = wanted == "#CIRC!";
            assert_eq!(s.recalc_report().circular_cells > 0, is_circle, "{input}");
            let next = if is_circle { "#CIRC!" } else { "7" };
            assert_eq!(shown(&s, "E2"), next, "{input}");
        }
    }
}

/// A name for a cell in the function still comes before the formula.
#[test]
fn a_function_waits_for_the_cells_of_its_names() {
    let mut s = places();
    put(&mut s, "E1", "=LET(f,LAMBDA(x,x+Rate),f(1)+f(2))");
    put(&mut s, "E3", "=A1*2");
    let again = EditSession::from_workbook(reopened(s.workbook()));
    for mut s in [s, again] {
        for (input, wanted) in [("11", "47"), ("5", "23"), ("20", "83")] {
            put(&mut s, "A1", input);
            assert_eq!(shown(&s, "E1"), wanted);
            s.recalculate_with_date(None).unwrap();
            assert_eq!(shown(&s, "E1"), wanted);
        }
    }
}

#[test]
fn a_function_that_is_not_needed_does_not_count() {
    for name in ["IFERROR", "IFNA"] {
        for (rest, wanted) in [
            ("(7,f(3))", "7"),
            ("(7,f(\"x\"))", "7"),
            ("(NA(),f(3))", "6"),
            ("(NA(),f(B2:B4))", "6|18|10"),
            ("(7,LAMBDA(x,x*2)(3))", "7"),
            ("(7,Twice(3))", "7"),
            ("(7,LET(g,LAMBDA(x,x+1),g(f(3))))", "7"),
            ("(7,LAMBDA(g,g(3))(f))", "7"),
            // One value from several.
            ("(7,LAMBDA(v,SUM(v*2))(B2:B4))", "7"),
            // Whether a block repeats the value is not known.
            ("(7,f(B2:B4))", "#UNKNOWN!"),
            ("(7,LAMBDA(n,SEQUENCE(n))(3))", "#UNKNOWN!"),
            ("(7,Twice(B2:B4))", "#UNKNOWN!"),
            // For each value of a block.
            ("(IF(B2:B4=9,NA(),B2:B4),f(3))", "3|6|5"),
        ] {
            let input = format!("=LET(f,LAMBDA(x,x*2),{name}{rest})");
            let found = results(&input);
            if wanted == "#UNKNOWN!" {
                assert!(found.starts_with(wanted), "{input}: {found}");
            } else {
                assert_eq!(found, wanted, "{input}");
            }
        }
        let mut s = book();
        put(&mut s, "A1", "5");
        let input = format!("=LET(f,LAMBDA(x,x*2),{name}(A1,f(3)))");
        put(&mut s, "E1", &input);
        let again = EditSession::from_workbook(reopened(s.workbook()));
        for mut s in [s, again] {
            for (value, wanted) in [("5", "5"), ("=NA()", "6"), ("8", "8")] {
                put(&mut s, "A1", value);
                assert_eq!(shown(&s, "E1"), wanted, "{input}");
                s.recalculate_with_date(None).unwrap();
                assert_eq!(shown(&s, "E1"), wanted, "{input}");
                assert_eq!(s.recalc_report().unsupported_cells, 0, "{input}");
            }
        }
    }
}

/// The results in E1:F3. They are the same after everything is worked out again, and in a file that
/// was opened again, before and after that. C2:C4 has ten times the numbers in B2:B4.
fn filled(input: &str) -> Vec<String> {
    filled_from(1, input)
}

/// The same for a formula in this row, and the two rows below it.
fn filled_from(first: usize, input: &str) -> Vec<String> {
    filled_with(&[], first, input)
}

/// The same with these in other cells.
fn filled_with(more: &[(&str, &str)], first: usize, input: &str) -> Vec<String> {
    let mut s = book();
    let tens = [("C2", "30"), ("C3", "90"), ("C4", "50")];
    for (cell, number) in tens.iter().chain(more) {
        put(&mut s, cell, number);
    }
    put(&mut s, &format!("E{first}"), input);
    let cells = |s: &EditSession| -> Vec<String> {
        let rows =
            (first..first + 3).map(|row| ["E", "F"].map(|col| shown(s, &format!("{col}{row}"))));
        rows.map(|row| row.join(" ").trim_end().to_owned())
            .collect()
    };
    let found = cells(&s);
    // A file has another error for a result that is not known, and a list that says so.
    let again = EditSession::from_workbook(reopened(s.workbook()));
    assert_eq!(cells(&again), found, "{input} opened again");
    for mut s in [s, again] {
        s.recalculate_in_place_with_date(None).unwrap();
        assert_eq!(cells(&s), found, "{input}");
    }
    found
}

/// A formula with the fallback after the `@` and something for the `#`, what it gives, and whether
/// that is certain to be one value.
type Fallback = (&'static str, &'static str, [&'static str; 3], bool);

/// The fallbacks when they are used, and when they are not. It names all that are wrong.
fn check_fallbacks(cases: &[Fallback]) {
    let mut wrong = Vec::new();
    for name in ["IFERROR", "IFNA"] {
        for (index, &(formula, told, wanted, is_one)) in cases.iter().enumerate() {
            let case = index + 1;
            let with = |value: &str| {
                let (before, fallback) = formula.split_once('@').unwrap();
                // The fallback ends before the brackets of what is around it.
                let open = before.matches('(').count() - before.matches(')').count();
                let end = fallback.len() - open;
                let (fallback, after) = fallback.split_at(end);
                let input = format!("={before}{name}({value},{fallback}){after}");
                input.replace('#', told)
            };
            let used = with("NA()");
            let found = filled(&used);
            if found != wanted {
                wrong.push(format!(
                    "case {case}, used: {used}: {found:?} and not {wanted:?}"
                ));
            }
            let unused = with("7");
            let found = filled(&unused);
            let wanted = if is_one { "7" } else { "#UNKNOWN!" };
            if found != [wanted, "", ""] {
                wrong.push(format!(
                    "case {case}, unused: {unused}: {found:?} and not {wanted}"
                ));
            }
        }
    }
    let count = wrong.len();
    assert!(wrong.is_empty(), "{count} are wrong:\n{}", wrong.join("\n"));
    for name in ["IFERROR", "IFNA"] {
        // Nobody calls a function here, and one of these cells is what is wanted.
        assert_eq!(results(&format!("={name}(7,INDEX(B2:B4,B2))")), "7");
        let with = |x: &str| results(&format!("={name}(7,LET(x,{x},INDEX(B2:B4,x)))"));
        assert_eq!([with("2"), with("B2")], ["7", "7"]);
        assert!(with("0").starts_with("#UNKNOWN!"));
    }
}

/// The size of a fallback is known from what its functions were told, and from the names that
/// they knew where they were written. Without it, the one value has no certain result.
#[test]
fn a_fallback_that_is_not_used_has_the_size_that_it_would_have() {
    let pick = "LET(f,LAMBDA(x,INDEX(B2:B4,x)),@f(#))";
    let first = "LET(f,LAMBDA(p,INDEX(p,1)),@f(#))";
    let all = ["3", "9", "5"];
    let sums = ["6", "12", "8"];
    // The formula, what the function is told, what it gives, and whether that is one value.
    let cases = [
        (pick, "0", all, false),
        (pick, "1-1", all, false),
        (pick, "FALSE", all, false),
        (pick, "2", ["9", "", ""], true),
        (pick, "3-1", ["9", "", ""], true),
        (pick, "MATCH(9,B2:B4,0)", ["9", "", ""], true),
        (pick, "1/0", ["#DIV/0!", "", ""], true),
        // It could be a zero.
        (pick, "B2", ["5", "", ""], false),
        (pick, "B2-3", all, false),
        (first, "B2:C4", ["3 30", "", ""], false),
        (first, "B2:B4", ["3", "", ""], true),
        (
            "LET(x,#,f,LAMBDA(y,INDEX(B2:B4,x+y)),@LET(x,5,f(0)))",
            "0",
            all,
            false,
        ),
        (
            "LET(x,#,f,LAMBDA(y,INDEX(B2:B4,x+y)),@LET(x,0,f(0)))",
            "2",
            ["9", "", ""],
            true,
        ),
        // Both have an `x`, and the function knows the first one.
        (
            "@LET(x,#,f,LAMBDA(y,x+y),LET(x,B2:B4,f(3)))",
            "1",
            ["4", "", ""],
            true,
        ),
        (
            "@LET(x,#,f,LAMBDA(y,x+y),LET(x,1,f(3)))",
            "B2:B4",
            sums,
            false,
        ),
        // It is handed to another one that has an `x`, too.
        (
            "@LET(x,#,f,LAMBDA(y,x+y),g,LAMBDA(h,x,h(x)),g(f,3))",
            "B2:B4",
            sums,
            false,
        ),
        (
            "@LET(x,#,f,LAMBDA(y,x+y),g,LAMBDA(h,x,SUM(x)+h(3)),g(f,B2:B4))",
            "1",
            ["21", "", ""],
            true,
        ),
    ];
    check_fallbacks(&cases);
}

/// What is worked out with something that a function was told can be a zero as well, for which
/// `INDEX` gives all rows.
#[test]
fn a_zero_on_the_way_to_a_fallback_is_seen() {
    let all = ["3", "9", "5"];
    let second = ["9", "", ""];
    let abs = "LET(f,LAMBDA(x,INDEX(B2:B4,ABS(x))),@f(#))";
    let alias = "LET(f,LAMBDA(x,LET(y,x,z,ABS(y),INDEX(B2:B4,z))),@f(#))";
    let wrapped = "LET(f,LAMBDA(x,INDEX(B2:B4,x)),g,LAMBDA(x,f(ABS(x))),@g(#))";
    let handed = "LET(f,LAMBDA(x,INDEX(B2:B4,x)),g,LAMBDA(h,v,h(ABS(v))),@g(f,#))";
    let direct = "@LAMBDA(x,INDEX(B2:B4,ABS(x)))(#)";
    let inner = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,f(#)))";
    let mut cases = Vec::new();
    for formula in [abs, alias, wrapped, handed, direct, inner] {
        cases.push((formula, "0", all, false));
        cases.push((formula, "2", second, true));
        // A cell can have a zero.
        cases.push((formula, "B2-1", second, false));
    }
    for formula in [abs, alias, wrapped, handed, direct] {
        cases.push((formula, "-2", second, true));
    }
    cases.extend([
        // `LEN` is not looked at, so this could be a zero, and here it is one.
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,LEN(x)-1)),@f(#))",
            "1",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,IF(x>1,x,0))),@f(#))",
            "1",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,IF(x>1,x,1))),@f(#))",
            "2",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,IF(x,x,2))),@f(#))",
            "0",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,CHOOSE(x,2,0))),@f(#))",
            "1",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,CHOOSE(x,2,0))),@f(#))",
            "2",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,MAX(1,x))),@f(#))",
            "B2-1",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,IFERROR(x,0))),@f(#))",
            "1/0",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,IFERROR(x,2))),@f(#))",
            "1/0",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,ROUND(x,0))),@f(#))",
            "0.4",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,ROUND(x,0))),@f(#))",
            "1.6",
            second,
            true,
        ),
    ]);
    check_fallbacks(&cases);
    for name in ["IFERROR", "IFNA"] {
        for (value, is_one) in [("0", false), ("-2", true), ("B2", true)] {
            let input = format!("={name}(7,LET(x,{value},y,ABS(x),INDEX(B2:B4,y)))");
            let wanted = if is_one { "7" } else { "#UNKNOWN!" };
            assert!(results(&input).starts_with(wanted), "{input}");
        }
    }
}

/// A block keeps its rows and columns on its way through names and functions.
#[test]
fn a_block_on_the_way_to_a_fallback_keeps_its_size() {
    let (table, list) = ("B2:C4", "B2:B4");
    let row = ["3 30", "", ""];
    let one = ["3", "", ""];
    let named = "@LET(f,LAMBDA(x,x),t,f(#),INDEX(t,1))";
    let twice = "@LET(f,LAMBDA(x,x),t,f(#),u,t,INDEX(u,1))";
    let outside = "LET(f,LAMBDA(x,x),@LET(t,f(#),INDEX(t,1)))";
    let wrapped = "@LET(f,LAMBDA(x,x),g,LAMBDA(x,LET(y,f(x),y)),t,g(#),INDEX(t,1))";
    let handed = "@LET(f,LAMBDA(x,x),g,LAMBDA(h,v,INDEX(h(v),1)),g(f,#))";
    let sorted = "@LET(f,LAMBDA(x,x),t,SORT(f(#)),INDEX(t,1))";
    let worked_out = "@LET(f,LAMBDA(x,x*1),t,f(#),INDEX(t,1))";
    let mut cases = Vec::new();
    for formula in [named, twice, outside, wrapped, handed, sorted, worked_out] {
        cases.push((formula, table, row, false));
        cases.push((formula, list, one, true));
    }
    let cell = "@LET(f,LAMBDA(x,x),t,f(#),INDEX(t,2,1))";
    let column = "@LET(f,LAMBDA(x,x),t,f(#),INDEX(t,0,2))";
    let turned = "@LET(f,LAMBDA(x,TRANSPOSE(x)),t,f(#),INDEX(t,2))";
    cases.extend([
        (cell, table, ["9", "", ""], true),
        (column, table, ["30", "90", "50"], false),
        (turned, list, ["9", "", ""], true),
        (turned, table, ["30 90", "", ""], false),
        (
            "@LET(f,LAMBDA(x,x),t,f(#),MAP(INDEX(t,1),LAMBDA(v,v+1)))",
            table,
            ["4 31", "", ""],
            false,
        ),
        (
            "@LET(f,LAMBDA(x,x),t,f(#),MAP(INDEX(t,1),LAMBDA(v,v+1)))",
            list,
            ["4", "", ""],
            true,
        ),
    ]);
    check_fallbacks(&cases);
}

/// A parameter can choose between numbers that are no zeros, and then one is worked out from them.
#[test]
fn a_choice_on_the_way_to_a_fallback_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let chosen = "LET(f,LAMBDA(x,INDEX(B2:B4,IF(x>0,1,2)-1)),@f(#))";
    let either = "LET(f,LAMBDA(x,INDEX(B2:B4,IF(x>0,1,2))),@f(#))";
    let listed = "LET(f,LAMBDA(x,INDEX(B2:B4,INDEX({0;2},x))),@f(#))";
    let counted = "LET(f,LAMBDA(x,INDEX(B2:B4,INDEX({1;2},x))),@f(#))";
    let which = "LET(f,LAMBDA(x,INDEX(B2:B4,CHOOSE(x,1,2)-1)),@f(#))";
    let tests = "LET(f,LAMBDA(x,INDEX(B2:B4,IFS(x>0,1,TRUE,2)-1)),@f(#))";
    let switch = "LET(f,LAMBDA(x,INDEX(B2:B4,SWITCH(x,3,1,2)-1)),@f(#))";
    let compared = "LET(f,LAMBDA(x,INDEX(B2:B4,x>0)),@f(#))";
    let caught = "LET(f,LAMBDA(x,INDEX(B2:B4,IFERROR(1+0*x,0))),@f(#))";
    let cases = [
        (chosen, "2", all, false),
        (chosen, "B2", all, false),
        (chosen, "-1", first, true),
        (either, "2", first, true),
        (either, "B2", first, true),
        (either, "-B2", second, true),
        (listed, "1", all, false),
        // Which one of them it is, is not looked at.
        (listed, "2", second, false),
        (counted, "1", first, true),
        // `x` could be a zero, and then all of the block is asked for.
        (counted, "2", second, true),
        (counted, "B2-1", second, false),
        (which, "1", all, false),
        (which, "B2-2", all, false),
        (which, "2", first, true),
        (tests, "2", all, false),
        (tests, "B2", all, false),
        (tests, "-1", first, true),
        (switch, "3", all, false),
        (switch, "B2", all, false),
        (switch, "4", first, true),
        (compared, "1", first, true),
        (compared, "-1", all, false),
        (compared, "-B2", all, false),
        (caught, "2", first, true),
        (caught, "B2/0", all, false),
        // Nothing here depends on what the function is told.
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,LEN(\"\"))),@f(#))",
            "1",
            all,
            false,
        ),
        ("LET(f,LAMBDA(x,INDEX(B2:B4,LN(1))),@f(#))", "1", all, false),
    ];
    check_fallbacks(&cases);
}

/// A part that could have several cells can also have one, and not every argument of a function
/// goes into one result.
#[test]
fn a_fallback_with_a_value_for_each_argument_is_a_block() {
    let ones = ["1", "1", "1"];
    let one = ["1", "", ""];
    let row = ["3 30", "", ""];
    let line = "LET(f,LAMBDA(n,XLOOKUP(3,TAKE(B2:B4,n),B2:C2)),@f(#))";
    let found = "LET(f,LAMBDA(v,XLOOKUP(v,B2:B4,C2:C4)),@f(#))";
    let sorted = "LET(f,LAMBDA(v,XLOOKUP(v,SORT(B2:B4),SORT(C2:C4))),@f(#))";
    let rate = "LET(f,LAMBDA(r,MIRR({-100,200},r,0)),@f(#))";
    let cases = [
        ("@XLOOKUP(3,TAKE(B2:B4,1),B2:C2)", "", row, false),
        ("@XLOOKUP(3,B2:B4,B2:C4)", "", row, false),
        ("@XLOOKUP(3,B2:B4,C2:C4)", "", ["30", "", ""], true),
        (line, "1", row, false),
        (found, "9", ["90", "", ""], true),
        (found, "B2:B4", ["30", "90", "50"], false),
        (sorted, "9", ["90", "", ""], true),
        ("@MIRR({-100,200},#,0)", "B2:B4", ones, false),
        ("@MIRR({-100,200},0,#)", "B2:B4", ones, false),
        ("@MIRR({-100,200},#,0)", "B2", one, true),
        (rate, "B2:B4", ones, false),
        (rate, "B2", one, true),
    ];
    check_fallbacks(&cases);
}

/// A comparison of two numbers is known, and the zero in it is not the result.
#[test]
fn a_known_comparison_in_a_fallback_is_no_zero() {
    let all = ["3", "9", "5"];
    let first = ["3", "", ""];
    let plain = "@LET(t,B2:B4,INDEX(t,#))";
    let called = "LET(f,LAMBDA(t,INDEX(t,#)),@f(B2:B4))";
    let mut cases = Vec::new();
    // A zero that is worked out gives a block without a function as well.
    for formula in [plain, called] {
        for test in ["1>0", "0<=0", "0<>1", "TRUE>5", "IF(0<1,1,0)", "COS(0)"] {
            cases.push((formula, test, first, true));
        }
        for test in ["1<0", "0=1", "5>TRUE", "IF(0>1,1,0)", "(1>0)-1"] {
            cases.push((formula, test, all, false));
        }
    }
    check_fallbacks(&cases);
}

/// A sum counts TRUE and a text with a number where they are written, but not in a block, and all
/// that a function is told is one.
#[test]
fn a_sum_on_the_way_to_a_fallback_leaves_out_what_is_no_number() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let compared = "LET(f,LAMBDA(x,INDEX(B2:B4,SUM(x>0))),@f(#))";
    let sum = "LET(f,LAMBDA(x,INDEX(B2:B4,SUM(x))),@f(#))";
    let cases = [
        (compared, "2", all, false),
        (compared, "-2", all, false),
        (sum, "TRUE", all, false),
        (sum, "\"2\"", all, false),
        (sum, "2", second, true),
        (sum, "1/0", ["#DIV/0!", "", ""], true),
        // These are numbers.
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,SUM(--(x>0)))),@f(#))",
            "2",
            first,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,SUM((x>0)*2))),@f(#))",
            "2",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,SUM(ABS(x>0)))),@f(#))",
            "2",
            first,
            true,
        ),
        // This is written in the sum.
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,SUM(1>0,x))),@f(#))",
            "1",
            second,
            true,
        ),
        ("@LET(x,#,INDEX(B2:B4,SUM(x>1)))", "2", first, true),
        ("@LET(x,#,INDEX(B2:B4,SUM(x)))", "\"2\"", second, true),
        // A name has the one value of a block, which is not looked at.
        (
            "LET(f,LAMBDA(x,LET(y,x>0,INDEX(B2:B4,SUM(y)))),@f(#))",
            "2",
            first,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,MAX(x>0))),@f(#))",
            "2",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,MAX(1,x>0))),@f(#))",
            "2",
            first,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,MIN(x>0,2)-2)),@f(#))",
            "2",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,PRODUCT(x>0,2)-2)),@f(#))",
            "0",
            all,
            false,
        ),
    ];
    check_fallbacks(&cases);
}

/// A text with a number is no test: `IFS` goes on, and `IF` has an error.
#[test]
fn a_test_on_the_way_to_a_fallback_is_no_number() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let tests = "LET(f,LAMBDA(x,INDEX(B2:B4,IFS(x,1,TRUE,0))),@f(#))";
    let others = "LET(f,LAMBDA(x,INDEX(B2:B4,IFS(x,0,TRUE,2))),@f(#))";
    let test = "LET(f,LAMBDA(x,INDEX(B2:B4,IF(x,1,2))),@f(#))";
    let caught = "LET(f,LAMBDA(x,INDEX(B2:B4,IFERROR(IF(x,1,2),0))),@f(#))";
    let cases = [
        (tests, "\"1\"", all, false),
        (tests, "1", first, true),
        (tests, "TRUE", first, true),
        (tests, "0", all, false),
        (tests, "FALSE", all, false),
        // Not looked at.
        (tests, "\"TRUE\"", first, false),
        (others, "\"1\"", second, true),
        (others, "1", all, false),
        (others, "FALSE", second, true),
        (test, "\"1\"", ["#VALUE!", "", ""], true),
        (test, "1", first, true),
        (test, "FALSE", second, true),
        (caught, "\"1\"", all, false),
        (caught, "1", first, true),
        // As a number, a text with one is one.
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,x)),@f(#))",
            "\"2\"",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,x-2)),@f(#))",
            "\"2\"",
            all,
            false,
        ),
        // A word that only looks like a number is none.
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,IF(x=1,1,0))),@f(#))",
            "\"inf\"",
            all,
            false,
        ),
        // One argument is missing or has nothing to go with.
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,IFERROR(IFS(x,1,2),0))),@f(#))",
            "1",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,INDEX(B2:B4,IFERROR(SWITCH(x,2),0))),@f(#))",
            "1",
            all,
            false,
        ),
    ];
    check_fallbacks(&cases);
}

/// A call with too many or too few values is an error, whatever the function would give.
#[test]
fn a_wrong_call_on_the_way_to_a_fallback_is_an_error() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let one = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(f(#),0)))";
    let two = "LET(f,LAMBDA(x,y,1),@INDEX(B2:B4,IFERROR(f(#),0)))";
    let optional = "LET(f,LAMBDA(x,[y],1),@INDEX(B2:B4,IFERROR(f(#),0)))";
    let handed = "LET(f,LAMBDA(x,1),g,LAMBDA(h,IFERROR(h(#),0)),@INDEX(B2:B4,g(f)))";
    let direct = "@INDEX(B2:B4,IFERROR(LAMBDA(x,1)(#),0))";
    let cases = [
        (one, "1,2", all, false),
        (one, "1", first, true),
        (two, "1", all, false),
        (two, "1,2", first, true),
        (two, "1,2,3", all, false),
        (optional, "1", first, true),
        (optional, "1,2", first, true),
        (optional, "1,2,3", all, false),
        (handed, "1,2", all, false),
        (handed, "1", first, true),
        (direct, "1,2", all, false),
        (direct, "1", first, true),
        ("@INDEX(B2:B4,IFERROR(Twice(#),0))", "1,2", all, false),
        ("@INDEX(B2:B4,IFERROR(Twice(#),0))", "1", second, true),
        // The other one is there instead.
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(f(#),2)))",
            "1,2",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,f(#)))",
            "1,2",
            ["#VALUE!", "", ""],
            true,
        ),
        // Nobody asks for the wrong call.
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IF(#,1,f(1,2))))",
            "TRUE",
            first,
            true,
        ),
    ];
    check_fallbacks(&cases);
}

/// `IFERROR` puts something in the place of every error and `IFNA` only for #N/A. What they give
/// is then used as any other number, also as a zero, and an error that stays is one value.
#[test]
fn an_error_that_is_caught_on_the_way_to_a_fallback_is_a_number() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let value = ["#VALUE!", "", ""];
    let divided = ["#DIV/0!", "", ""];
    let bare = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(f,1)-f(#)))";
    let less = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(f(#),1)-1))";
    let one_less = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(f(#),2)-1))";
    let missing = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFNA(f(#),0)))";
    let missing_less = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFNA(f(#),1)-1))";
    let given = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,IFNA(f(#),0)))";
    let given_less = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,IFNA(f(#),1)-1))";
    let handed = "LET(f,LAMBDA(x,1),g,LAMBDA(h,IFERROR(h(#),1)-1),@INDEX(B2:B4,g(f)))";
    let handed_missing = "LET(f,LAMBDA(x,1),g,LAMBDA(h,IFNA(h(#),0)),@INDEX(B2:B4,g(f)))";
    let direct = "@INDEX(B2:B4,IFNA(LAMBDA(x,1)(#),0))";
    let listed = "@INDEX(B2:B4,IFNA(Twice(#),0))";
    let tests = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFNA(IFS(f(#)=2,1),0)))";
    let test = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFNA(IF(f(#),1,2),0)))";
    let which = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFNA(CHOOSE(f(#),1,2),0)))";
    let switch = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(SWITCH(f(#),1,2,1),1)-1))";
    let cases = [
        (less, "1,2", all, false),
        (less, "1", all, false),
        (one_less, "1,2", first, true),
        (one_less, "1", all, false),
        // The wrong call is #VALUE!, which stays.
        (missing, "1,2", value, true),
        (missing, "1", first, true),
        (missing_less, "1,2", value, true),
        (missing_less, "1", all, false),
        (given, "NA()", all, false),
        (given, "1/0", divided, true),
        (given, "SQRT(-1)", ["#NUM!", "", ""], true),
        (given, "2", second, true),
        (given, "SUM(NA())", all, false),
        (given_less, "NA()", all, false),
        (given_less, "1/0", divided, true),
        // The first error counts.
        (given, "NA()+1/0", all, false),
        (given, "1/0+NA()", divided, true),
        (given, "1/0+B2", divided, true),
        // The cell could have #N/A, and then that is the error.
        (given, "B2+1/0", divided, false),
        (given, "B2/0", divided, false),
        (given_less, "B2/0", divided, false),
        (handed, "1,2", all, false),
        (handed_missing, "1,2", value, true),
        (handed_missing, "1", first, true),
        (direct, "1,2", value, true),
        (direct, "1", first, true),
        (listed, "1,2", value, true),
        (listed, "NA()", all, false),
        (listed, "1", second, true),
        // Without a case that is true, it is #N/A.
        (tests, "1", all, false),
        (tests, "1,2", value, true),
        (test, "1", first, true),
        (test, "1,2", value, true),
        (which, "1", first, true),
        (which, "1,2", value, true),
        (switch, "1", first, true),
        (switch, "1,2", all, false),
        // An error goes through other functions.
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(INDEX(B2:B4,f(#)),1)-1))",
            "1,2",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFNA(INDEX(B2:B4,f(#)),0)))",
            "1,2",
            value,
            true,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(MATCH(f(#),B2:B4,0),1)-1))",
            "1,2",
            all,
            false,
        ),
        // These are errors that nothing was told about.
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(INDEX(B2:B4,f(#)+3),1)-1))",
            "1",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(MOD(3,f(#)-1),1)-1))",
            "1",
            all,
            false,
        ),
        // A function that nobody calls is an error, too, beside a call and without any.
        (bare, "1", all, false),
        (bare, "1,2", value, true),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(f,2)-f(#)))",
            "1",
            first,
            true,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(f,1)-#))",
            "1",
            all,
            false,
        ),
        ("@LET(t,B2:B4,INDEX(t,IFERROR(NA(),1)-#))", "1", all, false),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,ISERROR(f)-#))",
            "1",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,ISERROR(f)*#))",
            "1",
            first,
            true,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFERROR(f,2)-#))",
            "1",
            first,
            true,
        ),
    ];
    check_fallbacks(&cases);
    for name in ["IFERROR", "IFNA"] {
        // A function that nobody calls is #CALC!, and not #N/A.
        let with = |value: &str| {
            results(&format!(
                "=LET(f,LAMBDA(x,1),{name}({value},INDEX(B2:B4,IFNA(f,0))))"
            ))
        };
        assert_eq!([with("NA()"), with("7")], ["#CALC!", "7"], "{name}");
    }
}

/// `ISERROR` and the like make TRUE or FALSE of an error, and those are 1 and 0 for `INDEX`.
#[test]
fn a_question_about_an_error_on_the_way_to_a_fallback_has_an_answer() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let divided = ["#DIV/0!", "", ""];
    let wrong = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,ISERROR(f(#))))";
    let handed = "LET(f,LAMBDA(x,1),g,LAMBDA(h,ISERROR(h(#))),@INDEX(B2:B4,g(f)))";
    let error = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ISERROR(f(#))))";
    let missing = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ISNA(f(#))))";
    let other = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ISERR(f(#))))";
    let number = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ISNUMBER(f(#))))";
    let text = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ISTEXT(f(#))))";
    let no_text = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ISNONTEXT(f(#))))";
    let truth = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ISLOGICAL(f(#))))";
    let kind = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ERROR.TYPE(f(#))))";
    let kind_less = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,ERROR.TYPE(f(#))-2))";
    let plain = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,N(f(#))))";
    let not = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,NOT(f(#))))";
    let cases = [
        (wrong, "1,2", first, true),
        (wrong, "1", all, false),
        (handed, "1,2", first, true),
        (handed, "1", all, false),
        (error, "NA()", first, true),
        (error, "1/0", first, true),
        (error, "B2/0", first, true),
        // The cell could have an error.
        (error, "B2", all, false),
        (missing, "NA()", first, true),
        (missing, "1/0", all, false),
        (missing, "2", all, false),
        // The cell could have #N/A, or it is the other error.
        (missing, "B2/0", all, false),
        (other, "B2/0", first, false),
        (other, "1/0", first, true),
        (other, "NA()", all, false),
        (number, "2", first, true),
        (number, "TRUE", all, false),
        (number, "\"2\"", all, false),
        (number, "1/0", all, false),
        (text, "\"2\"", first, true),
        (text, "1/0", all, false),
        (no_text, "1/0", first, true),
        (no_text, "\"2\"", all, false),
        (truth, "TRUE", first, true),
        (truth, "2", all, false),
        (kind, "1/0", second, true),
        (kind_less, "1/0", all, false),
        (plain, "1/0", divided, true),
        (plain, "2", second, true),
        (not, "1/0", divided, true),
    ];
    check_fallbacks(&cases);
}

/// What `NOT`, `N` and others make of such an answer can be a zero, also if the answer is none.
#[test]
fn what_is_made_of_an_answer_about_an_error_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let not = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,NOT(ISERROR(f(#)))))";
    let not_missing = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,NOT(ISNA(f(#)))))";
    let handed = "LET(f,LAMBDA(x,1),g,LAMBDA(h,NOT(ISERROR(h(#)))),@INDEX(B2:B4,g(f)))";
    let missing = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,N(ISNA(f(#)))))";
    let error = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,N(ISERROR(f(#)))))";
    let given = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,N(ISNA(f(#)))))";
    let text = "LET(f,LAMBDA(x,x),@INDEX(B2:B4,N(f(#))))";
    let both = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,AND(ISERROR(f(1,2)),#)))";
    let caught = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,NOT(IFERROR(f(1,2),#))))";
    let both_caught = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,AND(IFERROR(f(1,2),1),#)))";
    let compared = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,ISERROR(f(1,2))=#))";
    let chosen = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IF(ISERROR(f(#)),1,2)))";
    // Nobody calls these.
    let bare_not = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,NOT(ISERROR(f))))";
    let bare_missing = "LET(f,LAMBDA(x,1),@INDEX(B2:B4,N(ISNA(f))))";
    let cases = [
        (not, "1,2", all, false),
        (not, "1", first, true),
        (not_missing, "1,2", first, true),
        (handed, "1,2", all, false),
        (handed, "1", first, true),
        (missing, "1,2", all, false),
        (missing, "1", all, false),
        (error, "1,2", first, true),
        (error, "1", all, false),
        (given, "NA()", first, true),
        (given, "1/0", all, false),
        // The cell could have #N/A.
        (given, "B2/0", all, false),
        (text, "TRUE", first, true),
        (text, "\"2\"", all, false),
        // These are not looked at.
        (both, "FALSE", all, false),
        (both, "TRUE", first, false),
        (both_caught, "FALSE", all, false),
        (compared, "\"x\"", all, false),
        (compared, "TRUE", first, true),
        (caught, "1", all, false),
        (caught, "0", first, true),
        (chosen, "1,2", first, true),
        (chosen, "1", second, true),
        (bare_not, "", all, false),
        (bare_missing, "", all, false),
    ];
    check_fallbacks(&cases);
}

/// What an answer about an error chooses, and what a function makes of a number, is known. What is
/// made of that in turn can be a zero.
#[test]
fn what_an_answer_chooses_or_a_function_converts_can_become_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let wrong = "1,2";
    let cases = [
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IF(NOT(ISERROR(f(#))),0,1)=\"x\"))",
            wrong,
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IF(NOT(ISERROR(f(#))),0,1)))",
            wrong,
            first,
            true,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,CHOOSE(ISERROR(f(#))+1,0,1)=\"x\"))",
            wrong,
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,CHOOSE(ISERROR(f(#))+1,0,1)))",
            wrong,
            first,
            true,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFS(ISERROR(f(#)),1)=\"x\"))",
            wrong,
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IFS(ISERROR(f(#)),1)))",
            wrong,
            first,
            true,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,SWITCH(ISERROR(f(#)),TRUE,1)=\"x\"))",
            wrong,
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,INDEX({1;0},ISERROR(f(#)))=\"x\"))",
            wrong,
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,INDEX({0;1},ISERROR(f(#)))))",
            wrong,
            all,
            false,
        ),
        // The cell that is chosen stays one that is not known.
        (
            "LET(f,LAMBDA(x,1),@INDEX(B2:B4,IF(ISERROR(f(#)),B2,0)+0=\"x\"))",
            wrong,
            all,
            false,
        ),
        // The function converts a number that it has itself.
        (
            "LET(f,LAMBDA(x,N(#)),@INDEX(B2:B4,ISEVEN(f(1))))",
            "1",
            all,
            false,
        ),
        // `ISEVEN` is not looked at.
        (
            "LET(f,LAMBDA(x,N(#)),@INDEX(B2:B4,ISEVEN(f(1))))",
            "2",
            first,
            false,
        ),
        (
            "LET(f,LAMBDA(x,N(#)),@INDEX(B2:B4,f(1)=\"x\"))",
            "1",
            all,
            false,
        ),
        (
            "LET(f,LAMBDA(x,IF(NOT(#),1,2)),@INDEX(B2:B4,ISEVEN(f(1))))",
            "FALSE",
            all,
            false,
        ),
        ("LET(f,LAMBDA(x,N(#)),@INDEX(B2:B4,f(1)))", "1", first, true),
        (
            "LET(f,LAMBDA(x,N(#)),@INDEX(B2:B4,f(1)))",
            "2",
            second,
            true,
        ),
        (
            "LET(f,LAMBDA(x,N(#)),@INDEX(B2:B4,f(1)+1))",
            "1",
            second,
            true,
        ),
    ];
    check_fallbacks(&cases);
}

/// Checks the formulas with `LET(f,LAMBDA(x,1),` before them. `f(1,2)` is an error.
fn check_fallbacks_with_one(cases: &[Fallback]) {
    let formulas: Vec<String> = cases
        .iter()
        .map(|(formula, ..)| format!("LET(f,LAMBDA(x,1),{formula})"))
        .collect();
    let cases: Vec<Fallback> = cases
        .iter()
        .zip(formulas)
        .map(|(&(_, told, wanted, is_one), formula)| {
            let formula: &'static str = Box::leak(formula.into_boxed_str());
            (formula, told, wanted, is_one)
        })
        .collect();
    check_fallbacks(&cases);
}

/// A sum of such a number and something that is not looked at can be a zero. One with a cell is as
/// ordinary as the cell.
#[test]
fn a_sum_with_a_converted_number_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second, third) = (["3", "", ""], ["9", "", ""], ["5", "", ""]);
    let with = [
        ("f(1)-LEN(\"x\")", all, false),
        ("LEN(\"x\")-f(1)", all, false),
        ("f(1)+LEN(\"x\")", second, false),
        ("f(1)-LEN(\"x\")+B2-3", all, false),
        ("f(1)+B2-1", third, true),
        ("f(1)+B2*2-5", second, true),
        ("f(1)+0", first, true),
        ("f(2)+1", second, true),
    ];
    let formulas = with.map(|(place, wanted, is_one)| {
        let formula = format!("LET(f,LAMBDA(x,N(1)),@INDEX(B2:B4,{place}))");
        (formula, wanted, is_one)
    });
    for (formula, wanted, is_one) in formulas {
        let formula: &'static str = Box::leak(formula.into_boxed_str());
        check_fallbacks(&[(formula, "", wanted, is_one)]);
    }
}

/// What an answer about an error chooses is not looked at, and can be a zero.
#[test]
fn a_known_choice_of_something_unknown_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second, third) = (["3", "", ""], ["9", "", ""], ["5", "", ""]);
    let (wrong, right) = ("1,2", "1");
    let chosen = "@INDEX(B2:B4,IF(ISERROR(f(#)),LEN(\"\"),1))";
    let other = "@INDEX(B2:B4,IF(NOT(ISERROR(f(#))),1,LEN(\"\")))";
    let which = "@INDEX(B2:B4,CHOOSE(ISERROR(f(#))+1,1,LEN(\"\")))";
    let tests = "@INDEX(B2:B4,IFS(ISERROR(f(#)),LEN(\"\"),TRUE,1))";
    let switch = "@INDEX(B2:B4,SWITCH(ISERROR(f(#)),TRUE,LEN(\"\"),1))";
    let caught = "@INDEX(B2:B4,IFERROR(f(#),LEN(\"\")))";
    check_fallbacks_with_one(&[
        (chosen, wrong, all, false),
        (chosen, right, first, true),
        (other, wrong, all, false),
        (which, wrong, all, false),
        (which, right, first, true),
        (tests, wrong, all, false),
        (tests, right, first, true),
        (switch, wrong, all, false),
        (switch, right, first, true),
        (caught, wrong, all, false),
        (caught, right, first, true),
        // A cell is what somebody wants, and a position is never a zero.
        ("@INDEX(B2:B4,IF(ISERROR(f(#)),B2,0))", wrong, third, true),
        (
            "@INDEX(B2:B4,CHOOSE(ISERROR(f(#))+1,0,B2))",
            wrong,
            third,
            true,
        ),
        (
            "@INDEX(B2:B4,IF(ISERROR(f(#)),MATCH(9,B2:B4,0),0))",
            wrong,
            second,
            true,
        ),
    ]);
}

/// `INDEX` in a list that an answer chooses gives one of its numbers.
#[test]
fn a_number_of_a_chosen_list_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second, third) = (["3", "", ""], ["9", "", ""], ["5", "", ""]);
    let (wrong, right) = ("1,2", "1");
    let chosen = "@INDEX(B2:B4,INDEX(IF(ISERROR(f(#)),{0;1},{1;2}),1))";
    let which = "@INDEX(B2:B4,INDEX(CHOOSE(ISERROR(f(#))+1,{1;2},{0;1}),1))";
    let tests = "@INDEX(B2:B4,INDEX(IFS(ISERROR(f(#)),{0;1}),1))";
    let switch = "@INDEX(B2:B4,INDEX(SWITCH(ISERROR(f(#)),TRUE,{0;1}),1))";
    let caught = "@INDEX(B2:B4,INDEX(IFERROR(f(#),{0;1}),1))";
    let named = "@LET(t,IF(ISERROR(f(#)),{0;1},{1;2}),INDEX(B2:B4,INDEX(t,1)))";
    let twice = "@INDEX(B2:B4,INDEX(INDEX(IF(ISERROR(f(#)),{0,1;2,3},{1,2;3,4}),1,0),1))";
    check_fallbacks_with_one(&[
        (chosen, wrong, all, false),
        (chosen, right, first, true),
        (which, wrong, all, false),
        (which, right, first, true),
        (tests, wrong, all, false),
        (switch, wrong, all, false),
        (caught, wrong, all, false),
        (named, wrong, all, false),
        (named, right, first, true),
        (twice, wrong, all, false),
        (twice, right, first, true),
        // None of these is a zero.
        (
            "@INDEX(B2:B4,INDEX(IF(ISERROR(f(#)),{2;1},{0;1}),1))",
            wrong,
            second,
            true,
        ),
        // The list is in cells.
        (
            "@INDEX(B2:B4,INDEX(IF(ISERROR(f(#)),B2:B4,{0;1}),1))",
            wrong,
            third,
            true,
        ),
    ]);
}

/// A cell or something that is not looked at can choose between numbers of the formula. Those are
/// no cells that somebody wants, and with another number a zero can come of them.
#[test]
fn a_number_that_something_unknown_chooses_can_become_a_zero() {
    let all = ["3", "9", "5"];
    let (second, third) = (["9", "", ""], ["5", "", ""]);
    let with = "LET(f,LAMBDA(x,N(1)),@INDEX(B2:B4,f(1)#))";
    check_fallbacks(&[
        (with, "-IF(LEN(\"x\"),1,2)", all, false),
        (with, "-CHOOSE(LEN(\"x\"),1,2)", all, false),
        (with, "-IFS(LEN(\"x\")=1,1,TRUE,2)", all, false),
        (with, "-SWITCH(LEN(\"x\"),1,1,2)", all, false),
        (with, "-IFERROR(LEN(\"x\"),2)", all, false),
        (with, "-IF(B2>1,1,2)", all, false),
        (with, "-IF(LEN(\"x\"),1,B2)", all, false),
        // All that can be chosen here is in cells, or more than nothing.
        (with, "+IF(LEN(\"x\"),B2,B3)-1", third, true),
        (with, "+IF(LEN(\"x\"),1,2)", second, true),
    ]);
}

/// A number that is never a zero stays that if nothing is added to it or it is multiplied by one.
#[test]
fn a_number_that_is_no_zero_stays_that_on_its_way() {
    let all = ["3", "9", "5"];
    let (first, second, third) = (["3", "", ""], ["9", "", ""], ["5", "", ""]);
    let value = ["#VALUE!", "", ""];
    // The function gets too much, and then this is 2.
    let with = "LET(f,LAMBDA(x,1),@LET(m,IFERROR(f(1,2),MATCH(9,B2:B4,0)),INDEX(B2:B4,#)))";
    let listed = "LET(f,LAMBDA(x,1),@LET(m,INDEX(IFERROR(f(1,2),{2;3}),1),INDEX(B2:B4,#)))";
    let mut cases = Vec::new();
    for formula in [with, listed] {
        for place in [
            "m+0",
            "0+m",
            "m-0",
            "m*1",
            "1*m",
            "m/1",
            "m^1",
            "+m",
            "--m",
            "ABS(m)",
            "ABS(-m)",
            "INT(m)",
            "TRUNC(m)",
            "ROUND(m,0)",
            "ROUND(m+0,2)*1",
            "-(0-m)",
        ] {
            cases.push((formula, place, second, true));
        }
        cases.extend([
            (formula, "m+1", third, true),
            (formula, "m*1.5", third, true),
            (formula, "0-m", value, true),
            // These can be a zero for another number, and some are one here.
            (formula, "m-1", first, false),
            (formula, "m*0.5", first, false),
            (formula, "m/2", first, false),
            (formula, "m-2", all, false),
            (formula, "-m+2", all, false),
            (formula, "m%", all, false),
            (formula, "m*0", all, false),
            (formula, "ROUND(m,-1)", all, false),
        ]);
    }
    check_fallbacks(&cases);
    check_fallbacks_with_one(&[
        (
            "@INDEX(B2:B4,IF(ISERROR(f(#)),MATCH(9,B2:B4,0),0)+0)",
            "1,2",
            second,
            true,
        ),
        (
            "@INDEX(B2:B4,IFERROR(f(#),MATCH(9,B2:B4,0))+0)",
            "1,2",
            second,
            true,
        ),
    ]);
}

/// A cell that is there because of an error is as ordinary as any other, also after a step that
/// does not change it.
#[test]
fn a_cell_in_the_place_of_an_error_stays_one_on_its_way() {
    let third = ["5", "", ""];
    let with = "LET(f,LAMBDA(x,1),@LET(i,IFERROR(f(1,2),B2),INDEX(B2:B4,#)))";
    let cases = [
        "i",
        "i*1",
        "1*i",
        "i/1",
        "i^1",
        "i+0",
        "-(-i)",
        "ABS(i)",
        "INT(i)",
        "ROUND(i,0)",
    ]
    .map(|place| (with, place, third, true));
    check_fallbacks(&cases);
    // A number of the formula in it is another matter.
    check_fallbacks(&[
        (with, "i*0", ["3", "9", "5"], false),
        (with, "(i=\"x\")*1", ["3", "9", "5"], false),
    ]);
}

/// Checks the formulas with what is in the place of an error, a cell each time, for `i`. What is
/// said about an error stays with that cell, whichever way it is found.
fn check_places_with_a_cell(places: &[(&str, [&'static str; 3], bool)]) {
    // Each of them calls the function. Without a call, a zero that comes from a cell gives no block.
    let cells = [
        "IFERROR(f(1,2),B2)",
        "IFNA(IF(ISERROR(f(1,2)),NA(),1),B2)",
        "IF(ISERROR(f(1,2)),B2,0)",
        "INDEX(IFERROR(f(1,2),B2:B4),1)",
    ];
    let mut cases: Vec<Fallback> = Vec::new();
    for cell in cells {
        for &(place, wanted, is_one) in places {
            let formula = format!("LET(f,LAMBDA(x,1),@LET(i,{cell},INDEX(B2:B4,{place})))");
            let formula: &'static str = Box::leak(formula.into_boxed_str());
            cases.push((formula, "", wanted, is_one));
        }
    }
    check_fallbacks(&cases);
}

/// `INDEX` leaves out what comes after the point. A part of a cell can be a zero for it, whatever
/// is made of that part afterwards.
#[test]
fn a_part_of_a_cell_in_the_place_of_an_error_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let zeros = [
        // Nothing is divided.
        "0/i",
        "0/i+0",
        "ABS(0/i)",
        "i*0",
        // A cell is made smaller.
        "i*0.1",
        "0.1*i",
        "i/10",
        "i%",
        "i/B3",
        "1/i",
        "i^-1",
        "0.5^i",
        "2^(-i)",
        // That stays so.
        "i*0.1+0",
        "-(i*0.1)",
        "i*0.1*1",
        "ABS(i*0.1)",
        "ABS(i)*0.1",
        "TRUNC(i/10)",
        "INT(i%)",
        "ROUND(i*0.1,0)",
        "ROUND(i,-1)",
        "ROUNDDOWN(i,0-1)",
        // The number in the place of the error is not in the same part.
        "IFERROR(f(1,2),1)-1+B2*0.1",
        "IFERROR(f(1,2),1)-1+0/B2",
    ];
    check_places_with_a_cell(&zeros.map(|place| (place, all, false)));
    // It is no zero with this cell, but it could be.
    check_places_with_a_cell(&[
        ("i/2", ["3", "", ""], false),
        ("i*0.5", ["3", "", ""], false),
        ("6/i", ["9", "", ""], false),
        ("i*0.1*10", ["5", "", ""], false),
    ]);
}

/// What is said about a cell in the place of an error is no cell, also after a step that leaves the
/// cell as it is.
#[test]
fn a_test_of_a_cell_in_the_place_of_an_error_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let same = ["i", "ABS(i)", "ROUND(i,0)", "SIGN(i)", "(-i)", "(i*1)"];
    let tests = [
        "#=\"x\"",
        "#=0",
        "NOT(#)",
        "#&\"\"=\"x\"",
        "IF(#=\"x\",1,0)",
    ];
    let places: Vec<String> = same
        .iter()
        .flat_map(|cell| tests.map(|test| test.replace('#', cell)))
        .collect();
    let places: Vec<_> = places
        .iter()
        .map(|place| (place.as_str(), all, false))
        .collect();
    check_places_with_a_cell(&places);
    let made = [
        "LEN(i)-1",
        "LEN(ABS(i))-1",
        "LEN(i*1)-1",
        "ISEVEN(ABS(i))",
        "MOD(ABS(i),3)",
    ];
    check_places_with_a_cell(&made.map(|place| (place, all, false)));
    check_places_with_a_cell(&[("ABS(i)=3", ["3", "", ""], false)]);
}

/// The same cell after steps that make it no smaller is still the one that somebody wants.
#[test]
fn a_cell_in_the_place_of_an_error_that_is_not_made_smaller_is_one_place() {
    let third = ["5", "", ""];
    let same = [
        "i",
        "i*1",
        "i/1",
        "i^1",
        "ABS(i)+0",
        "ABS(-i)*1",
        "ROUND(ABS(i),0)/1",
        "INT(i)^1",
    ];
    check_places_with_a_cell(&same.map(|place| (place, third, true)));
    check_places_with_a_cell(&[
        ("SIGN(i)", ["3", "", ""], true),
        ("i*2-4", ["9", "", ""], true),
        // A position is never a zero.
        ("IFERROR(f(1,2),MATCH(9,B2:B4,0))+0", ["9", "", ""], true),
    ]);
    // Nothing is in the place of an error here, and a part of a cell is as ordinary as it was.
    let plain = ["B2/2", "B2*0.5", "ABS(B2*0.5)"];
    for place in plain {
        let formula = format!("LET(f,LAMBDA(x,1),@INDEX(B2:B4,{place}))");
        let formula: &'static str = Box::leak(formula.into_boxed_str());
        check_fallbacks(&[(formula, "", ["3", "", ""], true)]);
    }
}

/// A part of a cell can be a zero, but not what is one or more whatever that part is.
#[test]
fn a_place_that_is_one_or_more_with_every_cell_is_one_place() {
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let places = [
        "1+ABS(i/10)",
        "ABS(i/10)+1",
        "1+ABS(i)*0.1",
        "1-(-ABS(i%))",
        "-(-1-ABS(i/10))",
        "1+ABS(0/i)",
        "1+0/i",
        "1+1/ABS(i)",
        "1+ROUND(ABS(i),-1)",
        "(i/10)^2+1",
        "1^i",
        "1^(i/10)",
        "POWER(1,i)",
        "2^ABS(i/10)",
        "MAX(ABS(i/10),1)",
        "IF(B3>0,1+ABS(i/10),2)",
    ];
    check_places_with_a_cell(&places.map(|place| (place, first, true)));
    check_places_with_a_cell(&[
        ("(1+ABS(i/10))*2", second, true),
        // This is one or less than nothing.
        ("(-1)^i", ["#VALUE!", "", ""], true),
    ]);
    // The same without a function, and for what a function is told.
    check_fallbacks(&[
        (
            "@LET(i,IFNA(NA(),B2),INDEX(B2:B4,1+ABS(i/10)))",
            "",
            first,
            true,
        ),
        ("@LET(i,IFNA(NA(),B2),INDEX(B2:B4,1^i))", "", first, true),
    ]);
    for told in ["B2", "0", "B2-3"] {
        for place in ["1+ABS(x/10)", "1^x"] {
            let formula = format!("LET(f,LAMBDA(x,INDEX(B2:B4,{place})),@f(#))");
            let formula: &'static str = Box::leak(formula.into_boxed_str());
            check_fallbacks(&[(formula, told, first, true)]);
        }
    }
}

/// Beside each of those there is one that can be a zero, and here most of them are.
#[test]
fn a_place_that_is_only_nearly_one_or_more_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let zeros = [
        "ABS(i/10)",
        "1-ABS(i/10)",
        "0.5+ABS(i/10)",
        "1+ABS(i/10)-1",
        "1+ABS(i/10)-2",
        "0*(1+ABS(i/10))",
        "1/(1+ABS(i))",
        "ROUND(1+ABS(i/10),-1)",
        "MIN(ABS(i/10),1)",
        "(i/10)^2",
        "(1^i)-1",
        "(1^i)*0.1",
        "0^i",
        "0.5^ABS(i)",
        "2^(-ABS(i))",
        "POWER(0.5,i)",
        "IF(B3>0,ABS(i/10),2)",
    ];
    check_places_with_a_cell(&zeros.map(|place| (place, all, false)));
    // With another cell these are one.
    check_places_with_a_cell(&[
        ("1+i/10", ["3", "", ""], false),
        ("(i/10)^3+1", ["3", "", ""], false),
        ("2^(i/10)", ["3", "", ""], false),
    ]);
    let told = "LET(f,LAMBDA(x,INDEX(B2:B4,ABS(x/10))),@f(#))";
    check_fallbacks(&[(told, "B2", all, false), (told, "0", all, false)]);
}

/// Checks these places in a fallback, where `i` is a cell in the place of an error, with and without
/// a function around it. Without a call, nothing says before that a formula whose zero comes from a
/// cell is a block. So one that gives all rows is handed to a function here, which works it out as
/// one. When it is not used, it is checked without that as well.
fn check_places(places: &[(&str, [&'static str; 3], bool)]) {
    let with = [
        "@LET(i,IFNA(NA(),B2),INDEX(B2:B4,#))",
        "@LET(i,IFNA(NA(),B2),f,LAMBDA(v,INDEX(v,#)),f(B2:B4))",
    ];
    let mut cases: Vec<Fallback> = Vec::new();
    for formula in with {
        for &(place, wanted, is_one) in places {
            let formula = formula.replace('#', place);
            if !formula.contains("LAMBDA") && !wanted[1].is_empty() {
                assert!(!is_one, "{formula}");
                for name in ["IFERROR", "IFNA"] {
                    let input = format!("={name}(7,{})", &formula[1..]);
                    assert_eq!(filled(&input), ["#UNKNOWN!", "", ""], "{input}");
                }
                let formula: &'static str =
                    Box::leak(format!("LAMBDA(x,x)({formula})").into_boxed_str());
                cases.push((formula, "", wanted, is_one));
                continue;
            }
            let formula: &'static str = Box::leak(formula.into_boxed_str());
            cases.push((formula, "", wanted, is_one));
        }
    }
    check_fallbacks(&cases);
}

/// What is TRUE or FALSE is one or nothing where something is added to it.
#[test]
fn a_place_with_a_test_in_it_is_one_place_if_it_is_always_one_or_more() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    check_places(&[
        ("1+(i=9)", first, true),
        ("1+(i=3)", second, true),
        ("1+(i<>9)", second, true),
        ("(i>2)+1", second, true),
        ("2-(i<=9)", first, true),
        ("1+(i&\"\"=\"3\")", second, true),
        ("1+(i=9)*(i>2)", first, true),
        ("1+NOT(i)", first, true),
        ("1+AND(i>1,i<9)", second, true),
        ("1+OR(i=1,i=9)", first, true),
        ("1+ISNUMBER(i)", second, true),
        ("1+ISEVEN(i)", first, true),
        ("IF(i=9,1+(i=9),2-(i=9))", second, true),
        // These can be a zero, and some are one here.
        ("i=9", all, false),
        ("(i=9)*1", all, false),
        ("1-(i=3)", all, false),
        ("2-(i=3)-(i>2)", all, false),
        ("(i=9)+(i=3)", first, false),
        ("2*(i=3)-1", first, false),
        ("(1+(i=9))/2", all, false),
        ("NOT(i)", all, false),
        ("AND(i>1,i<9)+0", first, false),
    ]);
}

/// What is rounded is never less than its least number, rounded in the same way.
#[test]
fn a_rounded_place_is_one_place_if_its_least_number_is() {
    let all = ["3", "9", "5"];
    let (first, outside) = (["3", "", ""], ["#REF!", "", ""]);
    check_places(&[
        ("ROUND(0.5+ABS(i/10),0)", first, true),
        ("-ROUND(-0.5-ABS(i/10),0)", first, true),
        ("ROUND(0.95+ABS(i/100),1)", first, true),
        ("ROUNDUP(0.01+ABS(i/10),0)", first, true),
        ("ROUNDDOWN(1.29+ABS(i/10),1)", first, true),
        ("TRUNC(1.2+ABS(i/10))", first, true),
        ("INT(1.5+ABS(i/10))", first, true),
        ("ROUND(5+ABS(i/10),-1)", outside, true),
        ("ROUNDUP(1+ABS(i/10),-1)", outside, true),
        ("1+MOD(i,3)", first, true),
        // These can be a zero, and some are one here.
        ("ROUND(0.4+ABS(i/10),0)", first, false),
        ("ROUND(0.5-ABS(i/10),0)", all, false),
        ("ROUND(0.94+ABS(i/100),1)", first, false),
        ("ROUNDUP(ABS(i/10),0)", first, false),
        ("ROUNDDOWN(0.9+ABS(i/10),0)", first, false),
        ("TRUNC(0.9+ABS(i/10))", first, false),
        ("INT(0.9+ABS(i/10))", first, false),
        ("ROUND(4+ABS(i/10),-1)", all, false),
        ("MOD(i,3)", all, false),
    ]);
}

/// A name has one value, so what takes it away from itself is nothing, whatever the value is. A
/// function knows the one that was there when it got its own name.
#[test]
fn a_name_that_is_taken_away_from_itself_is_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    check_places(&[
        ("i-i", all, false),
        ("-(i-i)", all, false),
        ("-i+i", all, false),
        ("(i-i)*2", all, false),
        ("(i-i)*i", all, false),
        ("(i-i)^2", all, false),
        ("ABS(i-i)", all, false),
        ("i*2-i-i", all, false),
        ("i/2-i/2", all, false),
        ("i%-i/100", all, false),
        ("i+1-1-i", all, false),
        ("i-(i-0.5)", all, false),
        ("i<>i", all, false),
        ("LET(j,i,i-j)", all, false),
        ("LET(j,i+1,j-i-1)", all, false),
        // Something is left here.
        ("i-i+1", first, true),
        ("1-(i-i)", first, true),
        ("2+(i-i)*5", second, true),
        ("i/i", first, true),
        ("(i=i)+0", first, true),
        // One that is too large for its last digit has nothing left of the 1.
        ("i-(i-1)", first, false),
        ("i*2-i", ["5", "", ""], true),
        // Another value with the same name, or the same value with another one.
        ("LET(i,5,i-3)", second, true),
        ("LET(j,i,i,4,i-j)", first, true),
        ("LET(j,i,i,B3,i-j-5)", first, true),
        ("LET(j,B3,j-i-5)", first, true),
    ]);
    check_fallbacks(&[
        // The name has another value where the function is called, and not in the function.
        (
            "@LET(i,IFNA(NA(),B2),f,LAMBDA(v,INDEX(v,i-i)),LET(i,2,f(B2:B4)))",
            "",
            all,
            false,
        ),
        (
            "@LET(i,IFNA(NA(),B2),f,LAMBDA(v,i,INDEX(v,i-i+1)),f(B2:B4,B3))",
            "",
            first,
            true,
        ),
        (
            "@LET(i,IFNA(NA(),B2),f,LAMBDA(v,i,INDEX(v,i-i)),f(B2:B4,B3))",
            "",
            all,
            false,
        ),
    ]);
}

/// A value and the number that is made of it are not always equal, and what is left after numbers
/// were rounded is not what it would be without that. Nothing is certain then.
#[test]
fn a_place_with_something_converted_or_rounded_in_it_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let places = [
        // TRUE is not equal to one.
        ("(i=i+0)+0", "B2=3", all, false),
        ("(i=0+i)+0", "B2=3", all, false),
        ("(i=i*1)+0", "B2=3", all, false),
        ("(i=i/1)+0", "B2=3", all, false),
        ("(i=-(-i))+0", "B2=3", all, false),
        ("(i+0>=i)+0", "B2=3", all, false),
        ("(i=i+0)+0", "B2", first, false),
        ("(i=i+0)+1", "B2=3", first, true),
        ("(i=i)+0", "B2=3", first, true),
        ("(i>=i)+0", "B2=3", first, true),
        ("(i+0=i*1)+0", "B2=3", first, true),
        ("(-i=-i)+0", "B2=3", first, true),
        ("i-(i+0)+1", "B2=3", first, true),
        ("i/(i+0)", "B2=3", first, true),
        // A small part of a large multiple is a part of the value.
        ("3-(1000000000*i-999999999*i)", "B2", all, false),
        ("1000000000*i-999999999*i-i", "B2", all, false),
        ("1-(i-i)", "B2", first, true),
        ("1+(-i+i)", "B2", first, true),
        // The next whole number after this one has no room, so -1 is left.
        ("1.5+(i+1-1-i)", "B2/3*2^53", all, false),
        // Less than nothing is left.
        ("1+MOD((i+14)/10,0.1)", "B2", all, false),
        ("2+MOD(i,3)", "B2/3*(3*2^52+2)", all, false),
        ("2+MOD(i,3)", "B2", second, false),
        ("MOD(i,0.5)", "B2", all, false),
        ("1+MOD(i,3)", "B2", first, true),
        ("MOD(i,3)+1", "B2", first, true),
        ("2+MOD(i=9,3)", "B2", second, true),
    ];
    let cases = places.map(|(place, told, wanted, is_one)| {
        let formula = format!("@LAMBDA(i,INDEX(B2:B4,{place}))(#)");
        let formula: &'static str = Box::leak(formula.into_boxed_str());
        (formula, told, wanted, is_one)
    });
    check_fallbacks(&cases);
    check_places(&[
        ("1000000000*i-999999999*i", ["5", "", ""], true),
        ("1000000000*i-999999999*i-i", all, false),
        ("MOD(i,0.5)", all, false),
        ("MOD(i,3)+1", first, true),
    ]);
}

/// Checks these places for `i` with the 3 of B2 as what a function is told.
fn check_told(places: &[(&str, [&'static str; 3], bool)]) {
    let cases: Vec<Fallback> = places
        .iter()
        .map(|&(place, wanted, is_one)| {
            let formula = format!("@LAMBDA(i,INDEX(B2:B4,{place}))(#)");
            let formula: &'static str = Box::leak(formula.into_boxed_str());
            (formula, "B2", wanted, is_one)
        })
        .collect();
    check_fallbacks(&cases);
}

/// From 15 digits on, rounding leaves a whole number alone and takes digits away from one with
/// something after the point. So a larger number can have a smaller result.
#[test]
fn a_rounded_place_with_more_digits_than_are_kept_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let outside = ["#REF!", "", ""];
    check_told(&[
        ("ROUND(1E15+1+ABS(i/4),0)-1E15", all, false),
        ("ROUND(1E15+1+ABS(i/4),2)-1E15", all, false),
        ("ROUNDUP(1E15+1+ABS(i/4),0)-1E15", all, false),
        ("ROUNDDOWN(1E15+1+ABS(i/4),0)-1E15", all, false),
        ("TRUNC(1E15+1+ABS(i/4))-1E15", all, false),
        ("1E15+ROUND(-1E15-1-ABS(i/4),0)", all, false),
        ("ROUND(1E15+ABS(i/4),0)-1E15", all, false),
        // One more, ten more, or one digit less.
        ("ROUND(1E15+1+ABS(i/4),0)-1E15+1", first, true),
        ("1E15+1-ROUND(-1E15-1-ABS(i/4),0)-2E15", first, true),
        ("ROUND(1E15+11+ABS(i/4),0)-1E15", outside, true),
        (
            "ROUND(999999999999998+ABS(i/4),0)-999999999999997",
            second,
            true,
        ),
        (
            "ROUND(99999999999998+ABS(i/4),0)-99999999999997",
            second,
            true,
        ),
        // This one takes no digits away before.
        ("INT(1E15+1+ABS(i/4))-1E15", first, true),
        // Nothing else has changed for a place.
        ("ROUND(0.5+ABS(i/4),0)", first, true),
        ("ROUND(1+ABS(i/4),2)", first, true),
    ]);
    check_places(&[
        ("ROUND(1E15+1+ABS(i/4),0)-1E15", all, false),
        ("ROUND(1E15+1+ABS(i/4),0)-1E15+1", first, true),
    ]);
}

/// How a formula is written says that something is left of a value, but where a large multiple was
/// rounded nobody knows how much. What is taken away from that can leave nothing.
#[test]
fn a_part_of_a_value_that_rounding_can_hide_is_not_taken_for_certain() {
    let all = ["3", "9", "5"];
    let (first, third) = (["3", "", ""], ["5", "", ""]);
    check_places(&[
        ("2E15*i-(2E15-1)*i-i", all, false),
        ("-i+2E15*i-(2E15-1)*i", all, false),
        ("LET(j,2E15*i,k,(2E15-1)*i,j-k-i)", all, false),
        ("(2E15*i-(2E15-1)*i-i)*3", all, false),
        // Something is left here, but not for certain.
        ("2E15*i-(2E15-1)*i", third, false),
        // Less than one is left.
        ("1-(i*0.1*3-i*0.3)", all, false),
        // All of these numbers have room for each digit.
        ("1E9*i-999999999*i", third, true),
        ("1E9*i-999999999*i-i", all, false),
        // Without the value, what was rounded for a large one can be all that is left.
        ("1E9*i-999999999*i-i+1", first, false),
        ("i*2^20-i*(2^20-1)", third, true),
        // A part of a place can be too small for one.
        ("i/4*4-i+1", first, false),
    ]);
}

/// Checks the formulas as fallbacks that are used and not used, with this in D1.
fn check_with_cell(cell: &str, cases: &[(String, [&str; 3], bool)]) {
    check_with_cells(&[("D1", cell)], cases);
}

/// The same with these in their cells.
fn check_with_cells(cells: &[(&str, &str)], cases: &[(String, [&str; 3], bool)]) {
    let mut wrong = Vec::new();
    for name in ["IFERROR", "IFNA"] {
        for (fallback, wanted, is_one) in cases {
            let with = |value: &str| {
                let input = format!("={name}({value},{fallback})");
                (filled_with(cells, 1, &input), input)
            };
            let (found, used) = with("NA()");
            if found != *wanted {
                wrong.push(format!("{used}: {found:?} and not {wanted:?}"));
            }
            let (found, unused) = with("7");
            let wanted = if *is_one { "7" } else { "#UNKNOWN!" };
            if found != [wanted, "", ""] {
                wrong.push(format!("{unused}: {found:?} and not {wanted}"));
            }
        }
    }
    assert!(wrong.is_empty(), "With {cells:?}:\n{}", wrong.join("\n"));
}

/// The ways in which a place in a function can get the number in D1. What a parameter gets can be
/// anything, and what the others get is a cell.
const WAYS: [&str; 7] = [
    "LET(i,IFNA(NA(),D1),f,LAMBDA(v,INDEX(v,#)),f(B2:B4))",
    "LET(i,IFERROR(NA(),D1),f,LAMBDA(v,INDEX(v,#)),f(B2:B4))",
    "LET(i,D1,f,LAMBDA(v,INDEX(v,#)),f(B2:B4))",
    "LET(a,D1,i,a+0,f,LAMBDA(v,INDEX(v,#)),f(B2:B4))",
    "LET(f,LAMBDA(v,LET(i,D1,INDEX(v,#))),f(B2:B4))",
    "LET(f,LAMBDA(v,INDEX(v,#)),f(B2:B4))",
    "LET(f,LAMBDA(v,i,INDEX(v,#)),f(B2:B4,D1))",
];

/// Each place in each of the ways, where the last two say whether it is certain to be one for a
/// cell, and for a parameter.
fn in_all_ways<'a>(
    places: &[(&str, [&'a str; 3], bool, bool)],
) -> Vec<(String, [&'a str; 3], bool)> {
    let mut cases = Vec::new();
    for way in WAYS {
        for &(place, wanted, of_cell, of_told) in places {
            // Without a name for it, the cell itself is in the place.
            let has_name = way.contains("i,");
            let place = if has_name {
                place.to_owned()
            } else {
                place.replace('i', "D1")
            };
            let is_told = way.contains("v,i,");
            let is_one = if is_told { of_told } else { of_cell };
            cases.push((way.replace('#', &place), wanted, is_one));
        }
    }
    cases
}

/// A sheet has only so many rows, but a cell can have any number. What is added to a large one can
/// be lost, and then nothing is left where the formula looks as if there was something.
#[test]
fn a_place_made_of_a_cell_with_a_large_number_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let places = [
        ("i+1-i", all, false, false),
        ("1+i-i", all, false, false),
        ("-i+(i+1)", all, false, false),
        ("(i+1-i)*2", all, false, false),
        // This one has room, and with another cell it would have none.
        ("i+2-i", second, false, false),
        ("i-(i-1)", first, false, false),
        // Nothing is rounded here, whatever the number is.
        ("i-i", all, false, false),
        ("i-i+1", first, true, true),
        ("1+(i-i)", first, true, true),
        ("2-(i-i)*5", second, true, true),
        ("i/i", first, true, true),
    ];
    for cell in ["=2^53", "9007199254740992"] {
        check_with_cell(cell, &in_all_ways(&places));
    }
    // With a place in the cell there is a 1, but the formula is no more certain than before.
    let places = [
        ("i+1-i", first, false, false),
        ("i-i+1", first, true, true),
        ("i*2-i", second, true, false),
        ("i+1-1", second, true, false),
    ];
    check_with_cell("2", &in_all_ways(&places));
    // The number is worked out of a cell that is a place.
    check_with_cell(
        "3",
        &in_all_ways(&[("(i-1)*2^52+1-(i-1)*2^52", all, false, false)]),
    );
    let large = "LET(i,IFNA(NA(),(B2-1)*2^52),f,LAMBDA(v,INDEX(v,#)),f(B2:B4))";
    let of = |place: &str, wanted, is_one| (large.replace('#', place), wanted, is_one);
    check_with_cell(
        "",
        &[
            of("i+1-i", all, false),
            of("i-i", all, false),
            of("i-i+1", first, true),
        ],
    );
}

/// Where a large number is added and taken away again, the whole value can be lost.
#[test]
fn a_place_that_rounding_can_take_away_is_not_taken_for_certain() {
    let all = ["3", "9", "5"];
    let (first, third) = (["3", "", ""], ["5", "", ""]);
    check_with_cell(
        "3",
        &in_all_ways(&[
            ("i+1E17-1E17", all, false, false),
            ("1E17+i-1E17", all, false, false),
            ("-1E17+i+1E17", all, false, false),
            ("-(i+1E17-1E17)", all, false, false),
            // These have room for every place.
            ("i+1E15-1E15", third, true, false),
            ("i+2^51-2^51", third, true, false),
            ("i+1E17*0", third, true, false),
            ("i+(1E17-1E17)", third, true, false),
        ]),
    );
    let lost = "LET(i,IFNA(NA(),B2),f,LAMBDA(v,INDEX(v,i+1E17-1E17)),f(B2:B4))";
    check_with_cell("", &[(lost.to_owned(), all, false)]);
    // A little less than one is no place, and these are as large as they look for the others.
    let named = "LET(i,D1,f,LAMBDA(v,INDEX(v,#)),f(B2:B4))";
    let of = |place: &str, wanted, is_one| (named.replace('#', place), wanted, is_one);
    check_with_cell(
        "1",
        &[
            of("1/49*i*49", all, false),
            of("i*3/3", first, true),
            of("(i-1)/7+1", first, true),
            of("i*1.5", first, true),
        ],
    );
}

/// What is left without the value is what was added to it. That is a zero only if nothing was.
#[test]
fn a_value_that_is_divided_by_itself_is_one_and_no_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let places = [
        ("i/i*1-1", all, false, false),
        ("1*(i/i)-1", all, false, false),
        ("i/i/1-1", all, false, false),
        ("1-i/i*1", all, false, false),
        ("-(i/i)+1", all, false, false),
        ("(i/i*1-1)*5", all, false, false),
        ("i/i*1-i/i", all, false, false),
        ("i/i*2-2", all, false, false),
        ("(i-i)*1", all, false, false),
        ("0-(i-i)*1", all, false, false),
        // None of these is a zero, whatever the value is.
        ("i/i*1", first, true, true),
        ("i/i*1+1", second, true, true),
        ("i/i*1+i/i", second, true, true),
        ("i/i*3-1", second, true, true),
        ("2-(i-i)*1", second, true, true),
        ("1+(i/i*1-1)", first, true, true),
    ];
    check_with_cell("2", &in_all_ways(&places));
}

/// `i*i` is no multiple of `i`, and neither is what is made of two cells. Rounding can take such a
/// value away all the same.
#[test]
fn a_value_that_is_no_multiple_of_a_cell_can_be_taken_away() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    check_with_cell(
        "2",
        &in_all_ways(&[
            ("i*i+1E17-1E17", all, false, false),
            ("1E17+i*i-1E17", all, false, false),
            ("-(i*i+1E17-1E17)", all, false, false),
            ("(i*i+1E17-1E17)*3", all, false, false),
            ("i^2+1E17-1E17", all, false, false),
            ("8/i+1E17-1E17", all, false, false),
            ("i+B2+1E17-1E17", all, false, false),
            ("i*B2+1E17-1E17", all, false, false),
            ("LET(j,i*i,j+1E17-1E17)", all, false, false),
            ("LET(j,i*i+1E17,j-1E17)", all, false, false),
        ]),
    );
    // The same value twice, where the last digit of it has no room.
    check_with_cell(
        "=2^27",
        &in_all_ways(&[
            ("i*i-(i*i-1)", all, false, false),
            ("i*i+1-i*i", all, false, false),
            ("LET(j,i*i,j+1-j)", all, false, false),
            ("LET(j,i*i,j-(i*i-1))", all, false, false),
            ("LET(j,i*i,j-j+1)", first, true, true),
        ]),
    );
    // A place that is made of cells in the usual ways is one place.
    check_with_cell(
        "1",
        &in_all_ways(&[
            ("i*i", first, true, false),
            ("i^2", first, true, false),
            ("i*i+1", second, true, false),
            ("i*i*2", second, true, false),
            ("i*i+i", second, true, false),
            ("i*i-i+1", first, true, false),
            ("i*i+1E15-1E15", first, true, false),
            ("i+B2-2", second, true, false),
            ("i*B2-1", second, true, false),
            ("LET(j,i*i,j+1)", second, true, false),
        ]),
    );
    // What a function makes of it is one as well, also where nobody calls a function.
    check_places(&[
        ("ABS(i)+1E17-1E17", all, false),
        ("INT(i)+1E17-1E17", all, false),
        ("IF(i>1,i,1)+1E17-1E17", all, false),
        ("i*i+1E18-1E18", all, false),
        ("i+B3+1E18-1E18", all, false),
        // It was lost before the function or the product got it.
        ("ABS(i+1E17)-1E17", all, false),
        ("(i+1E17)*(B3-8)-1E17", all, false),
        ("IF(i>1,i+1E17,1)-1E17", all, false),
        ("SUM(i,1E17)-1E17", all, false),
        ("i+B3-i-8", first, false),
        ("SUM(B2:B4)+1-SUM(B2:B3)-5", first, false),
        ("i*i-(i*i-1)", first, false),
        ("i*i-i*i+1", first, true),
        ("i*i-8", first, true),
        ("i*B3-26", first, true),
        ("i+B3-11", first, true),
    ]);
    // These take one thing away from another where nothing was lost before.
    let names = "i,B2,a,MAX(B2:B4),b,MIN(B2:B4)";
    let places = [
        "a-b-5",
        "(i-1)*B3-17",
        "(i-1)*B2+B2-8",
        "COUNT(B2:B4)+1-COUNT(B2:B3)-1",
        "i+MATCH(9,B2:B4,0)-MATCH(5,B2:B4,0)-1",
    ];
    let cases = places.map(|place| {
        let formula = format!("LET({names},INDEX(B2:B4,{place}))");
        (formula, first, true)
    });
    check_with_cell("2", &cases);
}

/// A name has one value however it was worked out, and so have the same steps with it. Another name
/// for the same formula, or the same name in another place, can have another one.
#[test]
fn a_name_for_something_rounded_is_still_one_value() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let same = [
        ("LET(j,i+1,2+(j-j))", second, true),
        ("LET(j,i+1,2-(j-j)*5)", second, true),
        ("LET(j,i+1,j/j)", first, true),
        ("LET(j,i+1,(j=j)+0)", first, true),
        ("LET(j,i+1,(j<>j)+1)", first, true),
        ("LET(j,i*0.1,1+(j-j))", first, true),
        ("LET(j,i/3,k,j,2-(j-k))", second, true),
        ("LET(j,i+1,f,LAMBDA(x,j-x),2+f(j))", second, true),
        ("LET(j,i+1,LET(k,j,i,7,2+(k-j)))", second, true),
        ("1+(i*0.1-i*0.1)", first, true),
        ("(i+1)/(i+1)", first, true),
        // Nothing is left.
        ("LET(j,i+1,j-j)", all, false),
        ("LET(j,i*0.1,j-j)", all, false),
        ("LET(j,i+1,k,j,(j-k)*5)", all, false),
        ("LET(j,i+1,j<>j)", all, false),
        ("i*0.1-i*0.1", all, false),
    ];
    check_told(&same);
    check_places(&same);
    check_told(&[
        // Each of these is worked out for itself.
        ("LET(j,i+1,k,i+1,2+(j-k))", second, false),
        ("LET(j,i+1,2+(j-(i+1)))", second, false),
        // The inner one has another value.
        ("LET(j,i+1,LET(j,i+2,j)-j+1)", second, false),
        ("LET(j,i+1,k,j,LET(j,i-1,k-j))", second, false),
        ("LET(j,i+1,k,j,LET(j,i+1,k-j))", all, false),
        // TRUE and the number of it are no equals, and nobody knows that here.
        ("LET(j,i+1,(j=i)+0)", all, false),
    ]);
}

/// The places for a name `j` that is made of the cell D1, both given outside of the function. Nothing
/// is certain in the second way, as `i` is there in the place of an error.
fn captured<'a>(j: &str, place: &str, wanted: [&'a str; 3], is_one: bool) -> Vec<Case<'a>> {
    let with = |cell: &str| format!("LET(i,{cell},j,{j},f,LAMBDA(v,INDEX(v,{place})),f(B2:B4))");
    let mut cases = vec![(with("D1"), wanted, is_one)];
    if !is_one {
        cases.push((with("IFNA(NA(),D1)"), wanted, false));
    }
    cases
}

/// A fallback, what it gives when it is used, and whether that is certain to be one value.
type Case<'a> = (String, [&'a str; 3], bool);

/// `SUM` rounds as `+` does, so what it adds to a large number can be lost.
#[test]
fn a_sum_with_a_large_number_can_be_that_number() {
    let all = ["3", "9", "5"];
    let (first, second, third) = (["3", "", ""], ["9", "", ""], ["5", "", ""]);
    let sums = [
        "SUM(i,1)",
        "SUM(1,i)",
        "SUM(SUM(i,1),0)",
        "SUM(0,SUM(1,i))",
        "SUM(i,1)*1",
        "SUM(i,1)^1",
        "POWER(SUM(i,1),1)",
        "SUM(i+1)",
    ];
    let (below, past) = (["#VALUE!", "", ""], ["#REF!", "", ""]);
    // What each of them gives if the sum is 1 and only the other number is large.
    let lost = [
        ("j-i", below),
        ("i-j", past),
        ("-i+j", below),
        ("(j-i)*2", below),
        ("j*1-i/1", below),
        ("SUM(j,-i)", below),
        ("SUM(-i,j)", below),
    ];
    let mut cases = Vec::new();
    for sum in sums {
        for (place, _) in lost {
            cases.extend(captured(sum, place, all, false));
        }
    }
    cases.extend(captured("SUM(i,1)-i", "j", all, false));
    cases.extend(captured("SUM(i,1)-SUM(1,i)", "j", all, false));
    cases.extend(captured("SUM(i,1,-i)", "j", all, false));
    // Without the point it would be a text, as every whole number with more than 15 digits is.
    for cell in ["=2^53", "9007199254740992.0"] {
        check_with_cell(cell, &cases);
        check_with_cell(cell, &in_all_ways(&[("SUM(i,1)-i", all, false, false)]));
    }
    // `SUM` leaves out a text in a cell, and `-` takes it for its number. So the sum is 1 and
    // nothing is lost, but the formula is no more certain than before.
    let mut cases = Vec::new();
    for sum in sums {
        // Here `+` makes a number of it first, and the 1 is lost in that.
        let is_number = sum == "SUM(i+1)";
        for (place, of_one) in lost {
            let wanted = if is_number { all } else { of_one };
            cases.extend(captured(sum, place, wanted, false));
        }
        if !is_number {
            cases.extend(captured(sum, "j", first, true));
            cases.extend(captured(sum, "j-j+1", first, true));
        }
    }
    cases.extend(captured("SUM(i,1)-i", "j", below, false));
    cases.extend(captured("SUM(i,1,-i)", "j", below, false));
    // The text is in neither of these, so this is 1-1.
    cases.extend(captured("SUM(i,1)-SUM(1,i)", "j", all, false));
    let mut ways = in_all_ways(&[("SUM(i,1)-i", below, false, false)]);
    for (formula, wanted, _) in &mut ways {
        // In this way `i` is a number, which `+` made of the text.
        if formula.contains("i,a+0,") {
            *wanted = all;
        }
    }
    cases.extend(ways);
    check_with_cell("9007199254740992", &cases);
    // With a place in the cell there is a 1, and the formula is no more certain than before.
    let mut cases = Vec::new();
    for sum in sums {
        cases.extend(captured(sum, "j-i", first, false));
        cases.extend(captured(sum, "j-i+1", second, false));
        // These take nothing away that is in the sum.
        cases.extend(captured(sum, "j", third, true));
        cases.extend(captured(sum, "j-1", second, true));
        cases.extend(captured(sum, "j-j+1", first, true));
        cases.extend(captured(sum, "j-B2+1", first, true));
    }
    cases.extend(captured("SUM(i,1)+i", "j-3", second, true));
    cases.extend(captured("SUM(B2:B4)", "j-16", first, true));
    check_with_cell("2", &cases);
}

/// The power `i^0` is a one for every value, so a sum of such numbers is certain, whichever of them
/// have the same value in them and in which order they are there.
#[test]
fn a_sum_of_numbers_that_are_the_same_for_every_value_is_certain() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let sums = [
        // Nothing is left.
        ("SUM(#,-1)", all, false),
        ("SUM(-1,#)", all, false),
        ("SUM(#,#,-2)", all, false),
        ("SUM(#,-2,#)", all, false),
        ("SUM(#,-(#))", all, false),
        ("SUM(#-1)", all, false),
        ("SUM(#)-1", all, false),
        ("SUM(SUM(#,1),-2)", all, false),
        ("SUM(#,-0.5)", all, false),
        // One is left, or two.
        ("SUM(#,#,-1)", first, true),
        ("SUM(#,-1,#)", first, true),
        ("SUM(-1,#,#)", first, true),
        ("SUM(#+#,-1)", first, true),
        ("SUM(#)", first, true),
        ("SUM(#,-1,1)", first, true),
        ("SUM(#,#)", second, true),
        ("SUM(#,-1)+1", first, true),
        // The one is lost in the first of these. In the other one nothing large is left by then.
        ("SUM(#*2^53,#,-(2^53))", all, false),
        ("SUM(#*2^53,-(2^53),#)", first, true),
    ];
    let mut cases = Vec::new();
    let mut ways = Vec::new();
    for one in ["i^0", "POWER(i,0)"] {
        for (sum, wanted, is_one) in sums {
            let sum = sum.replace('#', one);
            cases.extend(captured(&sum, "j", wanted, is_one));
            ways.extend(in_all_ways(&[(&sum, wanted, is_one, is_one)]));
        }
    }
    check_with_cell("2", &ways);
    // Which value it is makes no difference.
    for cell in ["2", "0.5", "-3", "=2^53"] {
        check_with_cell(cell, &cases);
    }
}

/// What a function makes of such numbers is one as well. Where that is not looked at, it can still
/// be all of another one.
#[test]
fn a_number_that_is_the_same_for_every_value_can_be_taken_away_in_a_function() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let mut places = Vec::new();
    for same in [
        "PRODUCT(#)",
        "PRODUCT(#,#)",
        "MAX(#)",
        "MIN(#,2)",
        "ABS(#)",
        "ROUND(#,0)",
        "SQRT(#)",
        // Nobody looks at what these make of it.
        "MEDIAN(#)",
        "IF(i<>7,#,1)",
    ] {
        places.extend([
            (format!("SUM(#,-{same})"), all, false),
            (format!("SUM(-{same},#)"), all, false),
            (format!("SUM({same},-(#))"), all, false),
            (format!("SUM(-(#),{same})"), all, false),
            (format!("SUM(#,-{same},#,-1)"), all, false),
            // Nothing is taken away here.
            (same.to_owned(), first, true),
            (format!("SUM(#,{same})"), second, true),
            (format!("SUM({same},#)"), second, true),
        ]);
    }
    places.extend([
        ("SUM(1,-PRODUCT(#))".into(), all, false),
        ("#-PRODUCT(#)".into(), all, false),
        ("PRODUCT(#)-1".into(), all, false),
        ("MAX(#)-1".into(), all, false),
        // Something is left, and it is the same for every value.
        ("SUM(#,-PRODUCT(#),1)".into(), first, true),
        ("SUM(1,#,-PRODUCT(#))".into(), first, true),
        ("SUM(#,-PRODUCT(#),#,1)".into(), second, true),
    ]);
    let mut cases = Vec::new();
    for one in ["i^0", "POWER(i,0)"] {
        for (place, wanted, is_one) in &places {
            cases.extend(captured(&place.replace('#', one), "j", *wanted, *is_one));
        }
    }
    for cell in ["2", "0.5", "-3", "=2^53"] {
        check_with_cell(cell, &cases);
    }
    // The function can be told the value, or read it itself.
    let ways = [
        ("SUM(i^0,-PRODUCT(i^0))", all, false, false),
        ("SUM(-PRODUCT(i^0),i^0)", all, false, false),
        ("SUM(i^0,-MEDIAN(i^0))", all, false, false),
        ("SUM(i^0,PRODUCT(i^0))", second, true, true),
        ("PRODUCT(i^0)", first, true, true),
    ];
    check_with_cell("2", &in_all_ways(&ways));
}

/// An average is worked out as it will be, and it is a zero for `INDEX` if less than one is left.
#[test]
fn an_average_that_is_known_says_whether_it_is_a_zero() {
    let all = ["3", "9", "5"];
    let open = ["#UNKNOWN!", "", ""];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let places = [
        ("AVERAGE(1,-1)", all, false),
        ("AVERAGE(-1,1)", all, false),
        ("AVERAGE(1,0)", all, false),
        ("AVERAGE(1,-3,2)", all, false),
        ("AVERAGE(0)", all, false),
        ("AVERAGE(1,1)-1", all, false),
        ("AVERAGE(#,-1)", all, false),
        ("AVERAGE(-1,#)", all, false),
        ("AVERAGE(#,-(#))", all, false),
        ("AVERAGE(#,-PRODUCT(#))", all, false),
        ("AVERAGE(-PRODUCT(#),#)", all, false),
        ("AVERAGE(#,-AVERAGE(#))", all, false),
        ("AVERAGE(#,-MEDIAN(#))", all, false),
        ("AVERAGE(#,-3,2)", all, false),
        ("AVERAGE(-3,#,2)", all, false),
        ("AVERAGE(#,0)", all, false),
        ("AVERAGE(#)-1", all, false),
        ("SUM(#,-AVERAGE(#))", all, false),
        // TRUE and a text with a number count where they are written.
        ("AVERAGE(TRUE,-1)", all, false),
        ("AVERAGE(\"1\",-1)", all, false),
        // The one is lost in the first two of these, and nothing large is left in the others.
        ("AVERAGE(2^53,1,-(2^53))", all, false),
        ("AVERAGE(#*2^53,#,-(2^53))", all, false),
        ("AVERAGE(2^53,-(2^53),3)", first, true),
        ("AVERAGE(#*2^53,-(2^53),3)", first, true),
        // Something is left.
        ("AVERAGE(1)", first, true),
        ("AVERAGE(1,1)", first, true),
        ("AVERAGE(1,2)", first, true),
        ("AVERAGE(1,3)", second, true),
        ("AVERAGE(-1,5)", second, true),
        ("AVERAGE(1,-1)+1", first, true),
        ("AVERAGE(TRUE,1)", first, true),
        ("AVERAGE(\"3\",1)", second, true),
        ("AVERAGE(#)", first, true),
        ("AVERAGE(#,#)", first, true),
        ("AVERAGE(#,3)", second, true),
        ("AVERAGE(3,#)", second, true),
        ("AVERAGE(#,PRODUCT(#))", first, true),
        // Whether one that is left out counts is not known, also if this is used.
        ("AVERAGE(1,)", open, false),
        ("AVERAGE(3,)", open, false),
        ("AVERAGE(,3)", open, false),
        ("AVERAGE(#,)", open, false),
        ("AVERAGE(1,-1,)", open, false),
        // For a sum it makes no difference.
        ("SUM(1,)", first, true),
        ("SUM(1,-1,)", all, false),
        // An error stays one.
        ("AVERAGE(1/0,1)", ["#DIV/0!", "", ""], true),
        ("AVERAGE(1,-1,1/0)", ["#DIV/0!", "", ""], true),
        ("AVERAGE(NA(),1)", ["#N/A", "", ""], true),
    ];
    let mut cases = Vec::new();
    for one in ["i^0", "POWER(i,0)"] {
        for (place, wanted, is_one) in places {
            cases.extend(captured(&place.replace('#', one), "j", wanted, is_one));
        }
    }
    for cell in ["2", "0.5", "-3", "=2^53"] {
        check_with_cell(cell, &cases);
    }
    let ways = [
        ("AVERAGE(i^0,-1)", all, false, false),
        ("AVERAGE(-1,i^0)", all, false, false),
        ("AVERAGE(i^0,-PRODUCT(i^0))", all, false, false),
        ("AVERAGE(i^0)", first, true, true),
        ("AVERAGE(i^0,3)", second, true, true),
    ];
    check_with_cell("2", &in_all_ways(&ways));
    // The one in the cell is lost as well.
    check_with_cell("1", &captured("AVERAGE(2^53,i,-(2^53))", "j", all, false));
}

/// Although something can be taken away or lost in these, they are never less than one.
#[test]
fn a_sum_that_is_never_less_than_one_is_no_zero() {
    let first = ["3", "", ""];
    let mut cases = Vec::new();
    for place in [
        "SUM(MAX(i,2),-(i^0))",
        "SUM(-(i^0),MAX(i,2))",
        "AVERAGE(2^53,ABS(i),-(2^53),4)",
        "AVERAGE(ABS(i),2^53,-(2^53),4)",
    ] {
        cases.extend(captured(place, "j", first, true));
    }
    for cell in ["2", "0.5"] {
        check_with_cell(cell, &cases);
    }
    // These can be less for another number in the cell.
    let mut cases = Vec::new();
    for place in [
        "SUM(MAX(i,1),-(i^0))",
        "SUM(-(i^0),MAX(i,1))",
        "AVERAGE(2^53,ABS(i),-(2^53),3)",
        "AVERAGE(ABS(i),2^53,-(2^53),3)",
    ] {
        cases.extend(captured(place, "j", first, false));
    }
    check_with_cell("2", &cases);
}

/// The same places for a name that `INDEX` gives a value. With a zero in D1 it has two of them,
/// and what adds up gets both.
fn captured_twice<'a>(j: &str, wanted: [&'a str; 3], is_one: bool) -> Case<'a> {
    let fallback = format!("LET(i,INDEX(C2:C3,D1),j,{j},f,LAMBDA(v,INDEX(v,j)),f(B2:B4))");
    (fallback, wanted, is_one)
}

/// A sum is only certain if each part of it is one value. Here two ones are taken away from a 2, and
/// in an average both are lost and still count: 4/5 is no place.
#[test]
fn a_sum_with_several_values_for_one_name_can_be_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let twice = |places: &[(&str, [&'static str; 3], bool)]| -> Vec<_> {
        let cases = places.iter();
        cases
            .map(|&(place, wanted, is_one)| captured_twice(place, wanted, is_one))
            .collect()
    };
    let ones = [("D1", "0"), ("C2", "1"), ("C3", "1")];
    check_with_cells(
        &ones,
        &twice(&[
            ("SUM(MAX(i,2),-(i^0))", all, false),
            ("SUM(-(i^0),MAX(i,2))", all, false),
            ("AVERAGE(2^53,ABS(i),-(2^53),4)", all, false),
            // In this order they are added to each other before, and a 2 is not lost.
            ("AVERAGE(ABS(i),2^53,-(2^53),4)", first, false),
            // Each of these is a number that is known, and there are two of it.
            ("SUM(2,-(i^0))", all, false),
            ("SUM(2,-(i/i))", all, false),
            ("SUM(2,-IF(i/i,1,2))", all, false),
            ("SUM(2,-SORT(i^0))", all, false),
            ("PRODUCT(2,i^0/2)", all, false),
            // Two of them only make these larger, or are one again.
            ("SUM(MAX(i,1),i^0)", ["5", "", ""], true),
            ("SUM(2,i-i)", second, true),
            ("SUM(MAX(i,2),-MAX(i^0))", first, true),
            ("SUM(MAX(i,2),-SUM(1,i-i))", first, true),
            ("PRODUCT(2,i^0)", second, true),
            ("MAX(i^0,2)", second, true),
            // These are as ordinary as the values are.
            ("SUM(INDEX({1;1;1},D1))", ["5", "", ""], true),
            ("SUM(i,-1)", first, true),
        ]),
    );
    // The same formulas are no more certain while D1 has another number.
    let one = [("D1", "1"), ("C2", "1"), ("C3", "1")];
    check_with_cells(
        &one,
        &twice(&[
            ("SUM(MAX(i,2),-(i^0))", first, false),
            ("SUM(2,-(i^0))", first, false),
            ("AVERAGE(2^53,ABS(i),-(2^53),4)", first, false),
        ]),
    );
    // A place that is never a zero gives one value, whatever D1 is.
    let mut cases = Vec::new();
    for from in [
        "INDEX(C2:C3,1)",
        "INDEX(C2:C3,MAX(D1,1))",
        "INDEX(C2,D1)",
        // One cell is taken out of the values that a zero gives.
        "INDEX(INDEX(C2:C3,D1),1,1)",
        "INDEX(INDEX(C2:C3,D1),MAX(D1,1),1)",
        "LET(k,INDEX(C2:C3,D1),INDEX(k,1,1))",
    ] {
        for place in [
            "SUM(MAX(i,2),-(i^0))",
            "AVERAGE(2^53,ABS(i),-(2^53),4)",
            "SUM(2,-(i^0))",
        ] {
            let fallback = format!("LET(i,{from},j,{place},f,LAMBDA(v,INDEX(v,j)),f(B2:B4))");
            cases.push((fallback, first, true));
        }
    }
    check_with_cells(&ones, &cases);
    check_with_cells(&one, &cases);
    // Here the zero decides again which of them there are.
    let fallback =
        |from: &str| format!("LET(i,{from},j,SUM(2,-(i^0)),f,LAMBDA(v,INDEX(v,j)),f(B2:B4))");
    let again = fallback("INDEX(INDEX(C2:C3,D1),D1,1)");
    check_with_cells(&ones, &[(again.clone(), all, false)]);
    check_with_cells(&one, &[(again, first, false)]);
}

/// However many zeros there are, their average is one, and so is a sum of FALSE. That is certain,
/// so all rows are there for every number in D1.
#[test]
fn several_zeros_for_one_name_are_a_zero_together() {
    let all = ["3", "9", "5"];
    let first = ["3", "", ""];
    let zeros = [
        "AVERAGE(IFERROR(i/0,0))",
        "AVERAGE(IFERROR(i/0,IFS(TRUE,0)))",
        "AVERAGE(IFERROR(i/0,0),0)",
        "AVERAGE(0,IFERROR(i/0,0),IFERROR(i/0,0))",
        "SUM(IFERROR(i/0,0))",
        "SUM(ISERROR(IFERROR(i/0,1)))",
        "PRODUCT(ISERROR(IFERROR(i/0,1)))",
        "MAX(ISERROR(IFERROR(i/0,1)))",
    ];
    for (row, of_average) in [("0", all), ("1", first)] {
        let ones = [("D1", row), ("C2", "1"), ("C3", "1")];
        let cases = zeros.map(|place| captured_twice(place, all, false));
        check_with_cells(&ones, &cases);
        for place in zeros {
            let formula = format!("=LET(i,INDEX(C2:C3,D1),INDEX(B2:B4,{place}))");
            assert_eq!(
                filled_with(&ones, 1, &formula),
                all,
                "{formula}: D1 is {row}"
            );
        }
        // Beside another number it makes a difference how many there are: 2/2 and 2/3.
        let other = captured_twice("AVERAGE(IFERROR(i/0,0),2)", of_average, false);
        check_with_cells(&ones, &[other]);
    }
}

/// One TRUE that was worked out is a one for what adds up. With a zero in D1 there is a block of
/// them, which is left out, and then the place is a zero.
#[test]
fn what_adds_up_leaves_out_true_if_one_name_has_several_values() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let places = [
        "SUM(ISERROR(i/0))",
        "PRODUCT(ISERROR(i/0))",
        "MAX(ISERROR(i/0))",
        "LET(t,ISERROR(i/0),SUM(t))",
        "LET(t,ISERROR(i/0),PRODUCT(t))",
    ];
    for (row, wanted, of_sum) in [("0", all, second), ("1", first, first)] {
        let ones = [("D1", row), ("C2", "1"), ("C3", "1")];
        check_with_cells(
            &ones,
            &places.map(|place| captured_twice(place, wanted, false)),
        );
        // As numbers they count in a block too.
        let numbers = [
            captured_twice("SUM(ISERROR(i/0)*1)", of_sum, true),
            captured_twice("PRODUCT(ISERROR(i/0)*1)", first, true),
        ];
        check_with_cells(&ones, &numbers);
    }
    // One cell has one value, which counts whatever is in D1.
    for row in ["0", "1"] {
        let cases = [
            "LET(i,INDEX(C2,D1),j,SUM(ISERROR(i/0)),f,LAMBDA(v,INDEX(v,j)),f(B2:B4))",
            "LET(i,INDEX(C2:C3,1),j,PRODUCT(ISERROR(i/0)),f,LAMBDA(v,INDEX(v,j)),f(B2:B4))",
        ];
        let cases = cases.map(|fallback| (fallback.to_owned(), first, true));
        check_with_cells(&[("D1", row), ("C2", "1"), ("C3", "1")], &cases);
    }
}

/// A text or TRUE in a cell is no number for an average, and without any it is an error.
#[test]
fn an_average_leaves_out_a_text_in_a_cell_with_a_name() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let none = ["#DIV/0!", "", ""];
    let with = |place: &str| format!("LET(i,D1,j,{place},f,LAMBDA(v,INDEX(v,j)),f(B2:B4))");
    // What each of them gives for a text, whether that is certain to be one, and what it gives for
    // a 3, which is certain.
    let places = [
        ("AVERAGE(i,1)-1", all, false, first),
        ("AVERAGE(1,i)-1", all, false, first),
        ("AVERAGE(i,1,-1)", all, false, first),
        ("AVERAGE(i,1)", first, true, second),
        ("AVERAGE(i)", none, true, ["5", "", ""]),
    ];
    let of_text: Vec<_> = places
        .iter()
        .map(|&(place, wanted, is_one, _)| (with(place), wanted, is_one))
        .collect();
    let of_number: Vec<_> = places
        .iter()
        .map(|&(place, _, _, wanted)| (with(place), wanted, true))
        .collect();
    for cell in ["abc", "=\"2\"", "TRUE"] {
        check_with_cell(cell, &of_text);
        check_with_cell(cell, &[(with("IFERROR(AVERAGE(i),0)"), all, false)]);
    }
    check_with_cell("3", &of_number);
}

/// Beside a number that is the same for every value, the others are no more certain than before.
#[test]
fn a_sum_with_such_a_number_and_another_one_is_as_certain_as_the_other_one() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    // Something is taken away from itself here, and the one can be lost before that.
    let lost = ["SUM(i,#,-i)", "SUM(#,i,-i)", "SUM(-i,#,i)", "SUM(i,#)-i"];
    for one in ["1", "i^0", "POWER(i,0)"] {
        let mut large = Vec::new();
        let mut small = Vec::new();
        for sum in lost {
            let sum = sum.replace('#', one);
            // There is room for one less than 2^53, so nothing is lost where `-i` is first.
            let wanted = if sum.starts_with("SUM(-i") {
                first
            } else {
                all
            };
            large.extend(captured(&sum, "j", wanted, false));
            large.extend(in_all_ways(&[(&sum, wanted, false, false)]));
            small.extend(captured(&sum, "j", first, false));
            small.extend(in_all_ways(&[(&sum, first, false, false)]));
        }
        for (sum, wanted, is_one) in [
            // Each of these has something in it that is a one, which no line says.
            ("SUM(i*i/i/i,#-2)", all, false),
            ("SUM(#,-1,i*i/i/i,-1)", all, false),
            ("SUM((i=i)*1,-1)", all, false),
            ("SUM((i=i)*1,#,-2)", all, false),
            // And these are as ordinary as the cell.
            ("SUM(i,-1)", first, true),
            ("SUM(i,-(#))", first, true),
            ("SUM(#,-1,i)", second, true),
            ("SUM(i,#,-1)", second, true),
            ("SUM(#,i)-2", first, true),
        ] {
            small.extend(captured(&sum.replace('#', one), "j", wanted, is_one));
        }
        check_with_cell("=2^53", &large);
        check_with_cell("2", &small);
    }
}

/// What adds up leaves out a text or TRUE in a cell, also if the cell has a name. Then only the rest
/// is there, and that can be a zero where the formula is an ordinary one for a number.
#[test]
fn a_sum_leaves_out_a_text_in_a_cell_with_a_name() {
    let all = ["3", "9", "5"];
    let (first, second, third) = (["3", "", ""], ["9", "", ""], ["5", "", ""]);
    let with = |from: &str, place: &str| {
        format!("LET(i,{from},j,{place},f,LAMBDA(v,INDEX(v,j)),f(B2:B4))")
    };
    // What each of them gives for a text, whether that is certain to be one, and what it gives for
    // a 2, which is as certain as before.
    let places = [
        ("SUM(i,1)-1", all, false, second),
        ("SUM(1,i)-1", all, false, second),
        ("SUM(SUM(i,1),-1)", all, false, second),
        ("SUM(i,1,-1)", all, false, second),
        ("SUM(i)", all, false, second),
        ("PRODUCT(i,1)-1", all, false, first),
        ("MAX(i,1)-1", all, false, first),
        ("SUM(i,1)", first, true, third),
        ("SUM(i,2)-1", first, true, third),
        ("SUM(i,1)-1+1", first, true, third),
    ];
    let mut texts = Vec::new();
    let mut numbers = Vec::new();
    for (place, of_text, is_one, of_number) in places {
        // The cells below D1 are empty.
        for from in ["D1", "D1:D3"] {
            texts.push((with(from, place), of_text, is_one));
            numbers.push((with(from, place), of_number, true));
        }
    }
    for cell in ["abc", "9007199254740992", "=\"2\"", "TRUE"] {
        check_with_cell(cell, &texts);
    }
    for cell in ["2", "=1+1"] {
        check_with_cell(cell, &numbers);
    }
    // A number among the texts counts, and then something is left.
    let among = [(with("C1:D2", "SUM(i,1)-30"), first, true)];
    check_with_cell("abc", &among);
}

/// `INDEX` and others give the cell itself, so a text in it is left out as well. `IFS` and `SWITCH`
/// give its value, and then TRUE is a one, as if it was written there.
#[test]
fn a_text_from_a_function_is_left_out_if_it_is_still_the_cell() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let with = |from: &str, place: &str| {
        format!("LET(i,{from},j,{place},f,LAMBDA(v,INDEX(v,j)),f(B2:B4))")
    };
    let cells = [
        "INDEX(D1:D2,1)",
        "INDEX(C1:D1,2)",
        "INDEX(C1:D2,1,2)",
        "INDEX(D1,1)",
        "IF(TRUE,D1)",
        "CHOOSE(2,B2,D1)",
        "IFERROR(D1,5)",
        "IFNA(D1,5)",
        "INDEX(IF(TRUE,D1:D2),1)",
        "LET(k,D1:D3,INDEX(k,1))",
    ];
    let values = [
        "IFS(TRUE,D1)",
        "IFS(FALSE,B2,TRUE,D1)",
        "SWITCH(1,1,D1)",
        "SWITCH(1,2,B2,D1)",
    ];
    // What each of them gives without the cell, whether that is certain to be one, and what it gives
    // for a 2 and for a one.
    let places = [
        ("SUM(i,1)-1", all, false, second, first),
        ("AVERAGE(i,2)-2", all, false, all, all),
        ("MAX(i,1)-1", all, false, first, all),
        ("SUM(i,1)", first, true, ["5", "", ""], second),
        ("MAX(i,1)", first, true, second, first),
        ("MIN(i,1)", first, true, first, first),
        ("MIN(i,3)-2", first, true, all, ["#VALUE!", "", ""]),
    ];
    let mut texts = Vec::new();
    let mut numbers = Vec::new();
    let mut ones = Vec::new();
    for (place, of_text, is_one, of_number, of_one) in places {
        for from in cells {
            texts.push((with(from, place), of_text, is_one));
        }
        // Where a number gives a zero, that is as ordinary as `i-2`, and not looked at here.
        for from in cells.iter().chain(&values) {
            if of_number != all {
                numbers.push((with(from, place), of_number, true));
            }
        }
        for from in values {
            if of_one != all {
                ones.push((with(from, place), of_one, true));
            }
        }
    }
    for cell in ["abc", "TRUE", "=\"2\""] {
        check_with_cell(cell, &texts);
    }
    check_with_cell("TRUE", &ones);
    check_with_cell("2", &numbers);
    // For these a zero is only there without the cell.
    let least = |from: &str| with(from, "1-MIN(i,1)");
    let of_text: Vec<_> = cells.iter().map(|from| (least(from), all, false)).collect();
    let of_number: Vec<_> = cells
        .iter()
        .map(|from| (least(from), second, true))
        .collect();
    check_with_cell("abc", &of_text);
    check_with_cell("-1", &of_number);
    // It is the cell that `INDEX` gives that counts, and not another one beside it. C2 is a 30.
    let beside = [
        (with("INDEX(C2:D2,1)", "SUM(i,1)-30"), first, true),
        (with("INDEX(C1:D2,2,1)", "SUM(i,1)-30"), first, true),
        (with("INDEX(C1:D2,1,2)", "SUM(i,1)-1"), all, false),
        // Which one it is depends on a cell, and none of them has a number.
        (with("INDEX(D1:D3,B2-2)", "SUM(i,1)-1"), all, false),
    ];
    check_with_cell("abc", &beside);
    // What a function is told is a block, where TRUE is left out, and a name in it has the value.
    let told = [
        (
            "LAMBDA(v,INDEX(B2:B4,SUM(v,1)-1))(IFS(TRUE,D1))",
            all,
            false,
        ),
        ("LAMBDA(v,INDEX(B2:B4,SUM(v,1)-1))(D1)", all, false),
    ];
    let told = told.map(|(formula, wanted, is_one)| (formula.to_owned(), wanted, is_one));
    check_with_cell("TRUE", &told);
}

/// What is in the cell now decides, each time that it changes.
#[test]
fn a_text_that_is_put_in_a_cell_with_a_name_changes_what_is_certain() {
    for name in ["IFERROR", "IFNA"] {
        let fallback = "LET(i,D1,j,SUM(i,1)-1,f,LAMBDA(v,INDEX(v,j)),f(B2:B4))";
        let formula = format!("={name}(7,{fallback})");
        let mut s = book();
        put(&mut s, "D1", "2");
        put(&mut s, "E1", &formula);
        for (value, wanted) in [
            ("2", "7"),
            ("abc", "#UNKNOWN!"),
            ("3", "7"),
            ("TRUE", "#UNKNOWN!"),
            ("2", "7"),
        ] {
            put(&mut s, "D1", value);
            assert_eq!(cells::shown(&s, "E1"), wanted, "{formula}: D1 is {value}");
            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            again.recalculate_in_place_with_date(None).unwrap();
            assert_eq!(cells::shown(&again, "E1"), wanted, "{formula} opened again");
        }
    }
}

const LIMIT: &str = "#LIMIT!";

/// Names of the workbook that say nothing, and a function that reads Z1.
fn with_many_names() -> EditSession {
    let mut wb = book().workbook().clone();
    for (name, text) in [
        ("ReadZ", "LAMBDA(x,$Z$1)"),
        ("Outer", "LAMBDA(x,ReadZ(x))"),
        (
            "Several",
            "LAMBDA(first,second,LET(third,first,third+second))",
        ),
    ] {
        wb.defined_names.insert(name.into(), text.into());
    }
    for index in 1..=256 {
        wb.defined_names.insert(format!("Pad_{index}"), "0".into());
    }
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "Y1", "5");
    put(&mut s, "Z1", "=Y1+1");
    put(&mut s, "B9", "=Y1*2");
    s
}

fn pads(count: usize) -> String {
    (1..=count).map(|index| format!("+Pad_{index}")).collect()
}

/// A name counts once, however it is written and used. What a function calls its parameters is no
/// name of the workbook, and neither is what makes it a function.
#[test]
fn only_names_of_the_workbook_count_as_names_to_follow() {
    for (formula, room, wanted) in [
        ("ReadZ(1)", 255, "6"),
        ("readz(1)+READZ(2)*0+pad_1+PAD_2", 255, "6"),
        // Used as a value, it is the same one.
        ("ReadZ(1)+IF(TRUE,0,ReadZ)", 254, "6"),
        ("Several(1,2)", 255, "3"),
        ("LAMBDA(one,two,one+two)(1,2)+ReadZ(1)", 255, "9"),
        ("LET(f,LAMBDA(q,q*0),f(1))+ReadZ(1)", 255, "6"),
        // Two of them.
        ("Outer(1)", 254, "6"),
        ("ReadZ(1)+Several(1,2)", 254, "9"),
    ] {
        for (count, wanted) in [(room, wanted), (room + 1, LIMIT)] {
            for formula in [
                format!("={formula}{}", pads(count)),
                format!("=0{}+{formula}", pads(count)),
            ] {
                let mut s = with_many_names();
                put(&mut s, "A1", &formula);
                assert_eq!(shown(&s, "A1"), wanted, "{formula}");
                let is_known = wanted != LIMIT;
                assert_eq!(s.recalc_report().incomplete(), !is_known, "{formula}");
                // Nobody has marked the names of this one.
                let parsed = [((0, 0, 0), parse_formula(&formula[1..], 64).unwrap())].into();
                let graph = DependencyGraph::try_build(s.workbook(), &parsed);
                assert_eq!(graph.is_some(), is_known, "{formula}");
            }
        }
    }
}

/// What is found of a formula with too many names depends on where they are. That is no reason to
/// call it a circle, nor to take the result of a file away.
#[test]
fn a_formula_with_too_many_names_is_no_circle_and_keeps_the_result_of_a_file() {
    let readers = [
        ("A1", "Z1+1"),
        ("A3", "IFERROR(Z1,1)"),
        ("A4", "INDIRECT(\"Z1\")+1"),
        ("A5", "SUM(Y1:Z1)"),
        ("A6", "A1*0"),
    ];
    // Without the values that a file has for them, unless there is one here.
    let open = |cells: &[(&str, &str, Option<f64>)]| {
        let mut wb = with_many_names().workbook().clone();
        for (name, formula, number) in cells {
            let place = at(name);
            let cell = Cell {
                value: number.map_or(CellValue::Empty, CellValue::Number),
                formula: Some(formula.trim_start_matches('=').into()),
                ..Cell::default()
            };
            wb.sheets[0].set_cell(place.start_row, place.start_col, cell);
        }
        EditSession::from_workbook(wb)
    };
    for cached in [None, Some(42.)] {
        let kept = cached.map_or(LIMIT, |_| "42");
        for formula in [
            format!("=ReadZ(1){}", pads(256)),
            format!("=0{}+ReadZ(1)", pads(256)),
        ] {
            let mut cells = vec![("Z1", formula.as_str(), cached), ("C1", "Z1+0", cached)];
            cells.extend(readers.map(|(at, reads)| (at, reads, None)));
            let mut s = open(&cells);
            for input in ["5", "7", "5"] {
                put(&mut s, "Y1", input);
                s.recalculate_in_place_with_date(None).unwrap();
                assert_eq!(shown(&s, "Z1"), kept, "{formula}");
                assert_eq!(shown(&s, "C1"), kept, "{formula}");
                for (at, reads) in readers {
                    assert_eq!(shown(&s, at), LIMIT, "{reads} of {formula}, {cached:?}");
                }
                let report = s.recalc_report();
                assert_eq!(report.circular_cells, 0, "{formula}");
                assert!(report.incomplete() && !report.timed_out, "{formula}");
            }

            // The older way to enter a formula for several cells.
            let s = open(&[("D1", formula.as_str(), cached), ("E1", "D2+1", None)]);
            let mut wb = s.workbook().clone();
            wb.sheets[0].get_cell_mut(0, 3).unwrap().array_range = Some(at("D1:D2"));
            if let Some(number) = cached {
                let cell = Cell {
                    value: CellValue::Number(number),
                    ..Cell::default()
                };
                wb.sheets[0].set_cell(1, 3, cell);
            }
            let mut s = EditSession::from_workbook(wb);
            for _ in 0..2 {
                s.recalculate_in_place_with_date(None).unwrap();
                assert_eq!(shown(&s, "D1"), kept, "{formula}");
                if cached.is_some() {
                    assert_eq!(shown(&s, "D2"), kept, "{formula}");
                }
                assert_eq!(shown(&s, "E1"), LIMIT, "{formula}, {cached:?}");
            }
        }
        // With one name less all that it reads is known, and it is a circle.
        for formula in [
            format!("=ReadZ(1){}", pads(255)),
            format!("=0{}+ReadZ(1)", pads(255)),
        ] {
            let mut s = open(&[("Z1", formula.as_str(), cached), ("A1", "Z1+1", None)]);
            for _ in 0..2 {
                s.recalculate_in_place_with_date(None).unwrap();
                assert_eq!([shown(&s, "Z1"), shown(&s, "A1")], ["#CIRC!"; 2]);
                assert_eq!(s.recalc_report().circular_cells, 1, "{formula}");
            }
        }
    }
}

/// Only so many names of one formula are followed. One with more of them could read anything, also
/// its own cell, so it has no result. The others are worked out.
#[test]
fn a_formula_with_too_many_names_to_follow_has_no_result() {
    let start = with_many_names;
    // The function is found last, and is the first one too many.
    let (most, too_many) = (pads(255), pads(256));
    let last = format!("=ReadZ(1){too_many}");
    let first = format!("=0{too_many}+ReadZ(1)");

    // A formula further up that reads Z1 this way.
    for (formula, wanted) in [
        (format!("=ReadZ(1){most}"), ["6", "7"]),
        // The same ones again are no more of them.
        (format!("=ReadZ(1){most}{most}+ReadZ(2)*0"), ["6", "7"]),
        (last.clone(), [LIMIT, LIMIT]),
        (first, [LIMIT, LIMIT]),
        (format!("=IFERROR(ReadZ(1),1){too_many}"), [LIMIT, LIMIT]),
        (
            format!("=SUM(ReadZ(1),INDIRECT(\"B2\")){too_many}"),
            [LIMIT, LIMIT],
        ),
    ] {
        let mut s = start();
        put(&mut s, "A1", &formula);
        put(&mut s, "A2", "=A1+1");
        assert_eq!(column(&s, "A", 1..=2), wanted, "{formula}");
        assert_eq!(
            s.recalc_report().incomplete(),
            wanted[0] == LIMIT,
            "{formula}"
        );
        for (input, number) in [("7", 8), ("9", 10), ("5", 6)] {
            put(&mut s, "Y1", input);
            let (own, next) = (number.to_string(), (number + 1).to_string());
            let wanted = match wanted[0] {
                LIMIT => [LIMIT, LIMIT],
                _ => [own.as_str(), next.as_str()],
            };
            assert_eq!(column(&s, "A", 1..=2), wanted, "{formula}: Y1 is {input}");
            // That is no reason to leave out those that have nothing to do with it.
            assert_eq!(shown(&s, "Z1"), own, "{formula}: Y1 is {input}");
            let twice = ((number - 1) * 2).to_string();
            assert_eq!(shown(&s, "B9"), twice, "{formula}: Y1 is {input}");
            assert!(!s.recalc_report().timed_out, "{formula}");
        }
        // With fewer names it has one.
        put(&mut s, "A1", "=ReadZ(1)+Pad_1");
        assert_eq!(column(&s, "A", 1..=2), ["6", "7"], "{formula}");
        assert!(!s.recalc_report().incomplete(), "{formula}");
    }

    // In Z1 itself the last one would be a circle that nobody has seen.
    for (formula, wanted) in [
        (format!("=ReadZ(1){most}"), "#CIRC!"),
        (last.clone(), LIMIT),
    ] {
        let mut s = start();
        put(&mut s, "Z1", &formula);
        put(&mut s, "A1", "=Z1+1");
        for _ in 0..2 {
            assert_eq!([shown(&s, "Z1"), shown(&s, "A1")], [wanted; 2], "{formula}");
            s.recalculate_in_place_with_date(None).unwrap();
        }
    }

    // Who asks for the graph is told as well.
    let s = start();
    for (formula, is_all) in [(format!("=ReadZ(1){most}"), true), (last, false)] {
        let parsed = [((0, 0, 0), parse_formula(&formula[1..], 64).unwrap())].into();
        let graph = DependencyGraph::try_build(s.workbook(), &parsed);
        let found = graph.map(|graph| graph.deps[&(0, 0, 0)].clone());
        assert_eq!(found, is_all.then(|| vec![(0, 0, 25)]), "{formula}");
    }
}

/// A workbook with two sheets that are the same but for their names, and with these names.
fn with_two_sheets(names: &[(&str, &str)]) -> Workbook {
    let mut wb = session(&[("Y1", "5"), ("Z1", "6")]).workbook().clone();
    let mut other = wb.sheets[0].clone();
    other.name = "Other".into();
    wb.sheets[0].name = "First".into();
    wb.sheets.push(other);
    for (name, text) in names {
        wb.defined_names.insert((*name).into(), (*text).into());
    }
    wb
}

fn set_formula(wb: &mut Workbook, sheet: usize, cell: &str, formula: &str) {
    let place = at(cell);
    let cell = Cell {
        formula: Some(formula.into()),
        ..Cell::default()
    };
    wb.sheets[sheet].set_cell(place.start_row, place.start_col, cell);
}

/// What the cells of a formula in A1 of a sheet are, or `None` if nobody can tell.
fn cells_read(wb: &Workbook, sheet: usize, formula: &str) -> Option<Vec<(usize, u32, u32)>> {
    let parsed = [((sheet, 0, 0), parse_formula(formula, 64).unwrap())].into();
    let graph = DependencyGraph::try_build(wb, &parsed)?;
    Some(graph.deps[&(sheet, 0, 0)].clone())
}

fn result(wb: &Workbook, sheet: usize, cell: &str) -> CellValue {
    let place = at(cell);
    let cell = wb.sheets[sheet].get_cell(place.start_row, place.start_col);
    cell.map_or(CellValue::Empty, |cell| cell.value.clone())
}

/// A file can have two names that only differ in their case, also with the sheet before them. Each
/// of them is followed, whichever comes first.
#[test]
fn names_that_only_differ_in_their_case_are_two_names() {
    let names = [
        ("Foo", "ReadZ(1)"),
        ("foo", "0"),
        ("ReadZ", "LAMBDA(x,$Z$1)"),
    ];
    for formula in [
        "First!Foo+First!foo",
        "First!foo+First!Foo",
        "Foo+foo",
        "foo+Foo",
        "First!foo+Foo",
        "foo+First!Foo",
        "first!Foo+FIRST!foo",
    ] {
        let mut wb = with_two_sheets(&names);
        let read = cells_read(&wb, 0, formula);
        assert_eq!(read, Some(vec![(0, 0, 25)]), "{formula}");
        set_formula(&mut wb, 0, "A1", formula);
        let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
        assert!(!report.incomplete(), "{formula}");
        assert_eq!(result(&wb, 0, "A1"), CellValue::Number(6.), "{formula}");

        set_formula(&mut wb, 0, "Z1", formula);
        let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
        let circle = CellValue::Error(CellError::Circular);
        assert_eq!(result(&wb, 0, "Z1"), circle, "{formula}");
        assert!(report.circular_coords.contains(&(0, 0, 25)), "{formula}");
    }
}

/// What a file puts before a function that is not of Excel is there once. After it comes the name,
/// which can start the same way.
#[test]
fn a_function_can_have_a_name_that_starts_like_one_of_a_file() {
    let names = [("_XLUDF.READZ", "LAMBDA(x,$Z$1)")];
    for formula in ["_xludf._xludf.ReadZ(1)", "0+_xludf._xludf.ReadZ(1)"] {
        let mut wb = with_two_sheets(&names);
        let read = cells_read(&wb, 0, formula);
        assert_eq!(read, Some(vec![(0, 0, 25)]), "{formula}");
        set_formula(&mut wb, 0, "A1", formula);
        recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
        assert_eq!(result(&wb, 0, "A1"), CellValue::Number(6.), "{formula}");
        set_formula(&mut wb, 0, "Z1", formula);
        recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
        let circle = CellValue::Error(CellError::Circular);
        assert_eq!(result(&wb, 0, "Z1"), circle, "{formula}");
    }
    // The other one is not there.
    let wb = with_two_sheets(&names);
    assert_eq!(cells_read(&wb, 0, "_xludf.ReadZ(1)"), Some(Vec::new()));
    // With a plain name once is enough, and twice is too much.
    let wb = with_two_sheets(&[("ReadZ", "LAMBDA(x,$Z$1)")]);
    for (formula, wanted) in [
        ("ReadZ(1)", vec![(0, 0, 25)]),
        ("_xludf.ReadZ(1)", vec![(0, 0, 25)]),
        ("_xludf._xludf.ReadZ(1)", Vec::new()),
        ("MAP(1,_xludf.ReadZ)", vec![(0, 0, 25)]),
    ] {
        assert_eq!(cells_read(&wb, 0, formula), Some(wanted), "{formula}");
    }
}

/// A function that another one calls for each value is worked out for the sheet of the formula, also
/// if its name is one of the whole workbook. Other names have the cells of their own sheet.
#[test]
fn a_function_that_is_handed_over_reads_the_sheet_of_the_formula() {
    let names = [
        ("ReadZ", "LAMBDA(x,$Z$1)"),
        ("ReadTwo", "LAMBDA(x,y,$Z$1)"),
        ("Outer", "LAMBDA(x,ReadZ(x))"),
        ("Place", "First!$Y$1"),
        ("Mapped", "MAP(1,ReadZ)"),
    ];
    let wb = with_two_sheets(&names);
    let own = vec![(1, 0, 25)];
    let with_place = vec![(0, 0, 24), (1, 0, 25)];
    for (formula, wanted) in [
        ("MAP(1,ReadZ)", own.clone()),
        ("MAP(1,_xleta.ReadZ)", own.clone()),
        ("MAP(1,First!ReadZ)", own.clone()),
        ("MAP(1,Outer)", own.clone()),
        ("REDUCE(0,1,ReadTwo)", own.clone()),
        ("SCAN(0,1,ReadTwo)", own.clone()),
        ("BYROW(1,ReadZ)", own.clone()),
        ("BYCOL(1,ReadZ)", own.clone()),
        ("MAKEARRAY(1,1,ReadTwo)", own.clone()),
        ("GROUPBY(1,1,ReadZ)", own.clone()),
        ("PIVOTBY(1,1,1,ReadZ)", own),
        ("MAP(Place,ReadZ)", with_place.clone()),
        ("ReadZ(1)+Place", with_place),
        // In a name for the whole workbook, that is the first sheet.
        ("Mapped", vec![(0, 0, 25)]),
        // Without a call nothing is read.
        ("IF(TRUE,0,ReadZ)", Vec::new()),
        ("IF(TRUE,0,Outer)", Vec::new()),
        ("LAMBDA(ReadZ,MAP(1,ReadZ))(1)", Vec::new()),
        ("LET(ReadZ,1,ReadZ+1)", Vec::new()),
    ] {
        assert_eq!(cells_read(&wb, 1, formula), Some(wanted), "{formula}");
    }
    for formula in [
        "MAP(1,ReadZ)",
        "0+MAP(1,ReadZ)",
        "REDUCE(0,1,ReadTwo)",
        "BYROW(1,ReadZ)",
    ] {
        // It comes after the cell of its own sheet, and the one of the first sheet can read it.
        let mut wb = wb.clone();
        set_formula(&mut wb, 1, "A1", formula);
        set_formula(&mut wb, 1, "Z1", "Y1+2");
        set_formula(&mut wb, 0, "Z1", "Other!A1+1");
        let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
        assert_eq!(report.circular_cells, 0, "{formula}");
        assert_eq!(result(&wb, 1, "A1"), CellValue::Number(7.), "{formula}");
        assert_eq!(result(&wb, 0, "Z1"), CellValue::Number(8.), "{formula}");
        // In the cell that it reads, it is a circle.
        set_formula(&mut wb, 1, "Z1", formula);
        let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
        let circle = CellValue::Error(CellError::Circular);
        assert_eq!(result(&wb, 1, "Z1"), circle, "{formula}");
        assert!(report.circular_coords.contains(&(1, 0, 25)), "{formula}");
    }
}

/// D1 has too many names to follow, and its results of the file stay in all of their cells. What
/// reads any of them has no result, also if it is a cell that is not there.
#[test]
fn what_reads_a_kept_result_of_several_cells_has_none() {
    let of_formula = |last: u32, is_dynamic: bool, formula: &str| {
        let mut wb = with_many_names().workbook().clone();
        let area = MergedRange::clamped(0, 3, last, 3);
        let first = Cell {
            value: CellValue::Number(42.),
            formula: Some(formula.into()),
            array_range: Some(area),
            spill: is_dynamic.then(Default::default),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 3, first);
        let second = Cell {
            value: CellValue::Number(43.),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(1, 3, second);
        set_formula(&mut wb, 0, "G1", "D2+1");
        set_formula(&mut wb, 0, "G2", "SUM(D1:D2)");
        set_formula(&mut wb, 0, "G3", "G1+1");
        set_formula(&mut wb, 0, "G4", "INDIRECT(\"D2\")+1");
        // This one has nothing to do with it.
        set_formula(&mut wb, 0, "G9", "Y1+1");
        wb
    };
    let recalculate = |wb: &mut Workbook| {
        let report = recalculate_workbook(wb, &EvalLimits::default()).unwrap();
        assert!(!report.timed_out);
        report
    };
    let limit = CellValue::Error(CellError::Limit);
    let (most, too_many) = (pads(255), pads(256));
    for (last, is_dynamic) in [(1, true), (1, false), (4_999, false)] {
        for formula in [
            format!("ReadZ(1)+{{0;1}}{too_many}"),
            format!("0{too_many}+ReadZ(1)+{{0;1}}"),
        ] {
            let what = format!("{last}, {is_dynamic}: {formula}");
            let mut wb = of_formula(last, is_dynamic, &formula);
            if last > 1 {
                // Most of its cells are not in the file.
                set_formula(&mut wb, 0, "G5", "D4000+1");
                set_formula(&mut wb, 0, "G6", "SUBTOTAL(9,D3:D9)");
                set_formula(&mut wb, 0, "G7", "SUMIF(N1:N9,\"<>x\",D1:D9)");
                // Another one that is too large reads the first one.
                set_formula(&mut wb, 0, "H1", "G1*1");
                let area = MergedRange::clamped(0, 7, last, 7);
                wb.sheets[0].get_cell_mut(0, 7).unwrap().array_range = Some(area);
                set_formula(&mut wb, 0, "G8", "H3000+1");
            }
            for _ in 0..2 {
                let report = recalculate(&mut wb);
                assert!(report.incomplete() && report.circular_cells == 0, "{what}");
                assert_eq!(result(&wb, 0, "D1"), CellValue::Number(42.), "{what}");
                assert_eq!(result(&wb, 0, "D2"), CellValue::Number(43.), "{what}");
                for row in 1..=if last > 1 { 8 } else { 4 } {
                    let cell = format!("G{row}");
                    assert_eq!(result(&wb, 0, &cell), limit, "{what}: {cell}");
                }
                assert_eq!(result(&wb, 0, "G9"), CellValue::Number(6.), "{what}");
            }
        }
        if last > 1 {
            continue;
        }
        // With one name less there are new results, and everybody has them.
        for formula in [
            format!("ReadZ(1)+{{0;1}}{most}"),
            format!("0{most}+ReadZ(1)+{{0;1}}"),
        ] {
            let mut wb = of_formula(last, is_dynamic, &formula);
            for _ in 0..2 {
                assert!(!recalculate(&mut wb).incomplete(), "{formula}");
                for (cell, number) in [
                    ("D1", 6.),
                    ("D2", 7.),
                    ("G1", 8.),
                    ("G2", 13.),
                    ("G3", 9.),
                    ("G4", 8.),
                    ("G9", 6.),
                ] {
                    let found = result(&wb, 0, cell);
                    assert_eq!(found, CellValue::Number(number), "{formula}: {cell}");
                }
            }
        }
    }
    // One that is too large and has a new first result leaves the others to the file, as before.
    let mut wb = of_formula(4_999, false, &format!("ReadZ(1)+{{0;1}}{most}"));
    assert!(recalculate(&mut wb).incomplete());
    assert_eq!(result(&wb, 0, "D1"), CellValue::Number(6.));
    assert_eq!(result(&wb, 0, "G1"), CellValue::Number(44.));
}

/// What a function with a name in the workbook reads is worked out before the formula that calls it,
/// also if that one is further up, and however the function is reached.
#[test]
fn what_a_function_of_the_workbook_reads_comes_first() {
    let names = [
        ("ReadZ", "LAMBDA(x,$Z$1)"),
        ("Outer", "LAMBDA(x,ReadZ(x))"),
        ("Wrapped", "ReadZ(1)"),
        // These two call each other, which has no end but for a test.
        ("Ping", "LAMBDA(n,IF(n<1,$Z$1,Pong(n-1)))"),
        ("Pong", "LAMBDA(n,IF(n<1,$Z$1,Ping(n-1)))"),
    ];
    let reads = ["ReadZ(1)", "Outer(1)", "Wrapped"];
    let start = |formulas: &[String]| {
        let mut wb = book().workbook().clone();
        for (name, text) in names {
            wb.defined_names.insert(name.into(), text.into());
        }
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "A1", "FALSE");
        put(&mut s, "Z1", "=IF(A1,\"abc\",2)");
        for (index, formula) in formulas.iter().enumerate() {
            put(&mut s, &format!("E{}", 4 * index + 1), formula);
        }
        s
    };
    let check = |formulas: &[String], of_number: &str, of_text: &str| {
        let mut s = start(formulas);
        for (input, wanted) in [
            ("FALSE", of_number),
            ("TRUE", of_text),
            ("FALSE", of_number),
            ("TRUE", of_text),
        ] {
            put(&mut s, "A1", input);
            let again = EditSession::from_workbook(reopened(s.workbook()));
            let same = EditSession::from_workbook(s.workbook().clone());
            for mut s in [same, again] {
                for _ in 0..2 {
                    for (index, formula) in formulas.iter().enumerate() {
                        let found = shown(&s, &format!("E{}", 4 * index + 1));
                        assert_eq!(found, wanted, "{formula}: A1 is {input}");
                    }
                    assert_eq!(s.recalc_report().circular_cells, 0, "{formulas:?}");
                    s.recalculate_in_place_with_date(None).unwrap();
                }
            }
        }
    };
    let all = |with: &dyn Fn(&str) -> String| reads.map(with).to_vec();
    let mut shown_ones = all(&|read| format!("={read}&\"!\""));
    shown_ones.push("=Ping(3)&\"!\"".into());
    check(&shown_ones, "2!", "abc!");
    for name in ["IFERROR", "IFNA"] {
        let with = |value: &str, read: &str| {
            let fallback = format!("LET(i,{read},j,SUM(i,1)-1,f,LAMBDA(v,INDEX(v,j)),f(B2:B4))");
            format!("={name}({value},{fallback})")
        };
        check(&all(&|read| with("7", read)), "7", "#UNKNOWN!");
        check(&all(&|read| with("NA()", read)), "9", "3");
    }
    // One that reads its own cell this way is in a circle, as it would be without the function.
    let mut s = start(&[]);
    put(&mut s, "Z1", "=ReadZ(1)+1");
    assert_eq!(s.recalc_report().circular_cells, 1);
    put(&mut s, "Z1", "5");
    assert_eq!(s.recalc_report().circular_cells, 0);
}

/// The first power of a value is the value.
#[test]
fn a_first_power_that_is_taken_away_from_its_value_is_a_zero() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let places = [
        ("i^1-i", all, false, false),
        ("i-i^1", all, false, false),
        ("POWER(i,1)-i", all, false, false),
        ("i^(3-2)-i", all, false, false),
        ("i^(i/i)-i", all, false, false),
        ("(i^1)^1-i", all, false, false),
        ("i*i^0-i", all, false, false),
        ("i^0-1", all, false, false),
        // Something is left here, whatever the value is.
        ("i^1-i+1", first, true, true),
        ("POWER(i,1)-i+1", first, true, true),
        ("i^1/i", first, true, true),
        ("i^0", first, true, true),
        // These are as ordinary as the cell.
        ("i^1", second, true, false),
        ("i^2-3", first, true, false),
    ];
    check_with_cell("2", &in_all_ways(&places));
    let mut cases = Vec::new();
    for power in ["i^1", "POWER(i,1)", "i^1*1", "+i^1", "i*i^0"] {
        cases.extend(captured(power, "j-i", all, false));
        cases.extend(captured(power, "j-i+1", first, true));
        cases.extend(captured(power, "j-1", first, true));
    }
    check_with_cell("2", &cases);
}

/// Many steps and functions can give back what they got, or the same number for every value.
#[test]
fn what_can_be_the_same_value_again_can_be_taken_away() {
    let all = ["3", "9", "5"];
    let (first, second) = (["3", "", ""], ["9", "", ""]);
    let mut cases = Vec::new();
    for same in [
        "SUM(i)",
        "SUM(i,0)",
        "SUM(0,i)",
        "ABS(i)",
        "INT(i)",
        "ROUND(i,0)",
        "MAX(i,1)",
        "MIN(i,9)",
        "PRODUCT(i)",
        "PRODUCT(1,i)",
        "AVERAGE(i)",
        "MOD(i,9)",
        "SQRT(i*i)",
        "(i*i)^0.5",
        "i*i/i",
        "i*B2/B2",
        "i*SIGN(i)",
        "i*(i>0)",
        "i&\"\"",
        "IF(i>1,i,1)",
        "INDEX(D1:D3,1)",
    ] {
        cases.extend(captured(same, "j-i", all, false));
        cases.extend(captured(same, "j*1-i", all, false));
        cases.extend(captured(same, "j-i+1", first, false));
    }
    for nothing in [
        "-SUM(-i)-i",
        "SUM(-i)+i",
        "SUM(i,-i)",
        "SUM(-i,B2,i)-B2",
        "AVERAGE(i,-i)",
        "MOD(i,i)",
        "i*i/i/i-1",
        "i*B2/(i*B2)-1",
        "1-i*B2/(i*B2)",
        "-(i*B2/(i*B2))+1",
        "i*(1/i)-1",
        "PRODUCT(i,1/i)-1",
        "SUM(i*B2/(i*B2),-1)",
        "MAX(B2:B4)-MAX(B2:B4)",
    ] {
        cases.extend(captured(nothing, "j", all, false));
    }
    // Here nothing is taken away that can be in both, or it is as ordinary as `i-1`.
    for (ordinary, wanted) in [
        ("ABS(i)", second),
        ("ABS(i)-1", first),
        ("ABS(i)+i-3", first),
        ("SUM(i,B2)-4", first),
        ("PRODUCT(i,B2)-5", first),
        ("ROUND(i*1.5,0)-2", first),
        ("i*i-i", second),
        ("i*B2-i-3", first),
        ("i*i/i", second),
        ("MAX(B2:B4)-MIN(B2:B4)-5", first),
        ("i+MATCH(9,B2:B4,0)-3", first),
    ] {
        cases.extend(captured(ordinary, "j", wanted, true));
    }
    check_with_cell("2", &cases);
}

/// A part that is perhaps not used makes no block of a whole column beside it, which stands for
/// the cell in the row of the formula.
#[test]
fn a_zero_in_a_part_that_is_perhaps_used_leaves_a_whole_column_alone() {
    let rows = "INDEX(B2:B4,1-1)";
    let shown = |input: &str| filled_from(2, &format!("={input}"));
    let one = |value: &str| vec![value.to_owned(), String::new(), String::new()];
    let all = ["3", "9", "5"];
    for (used, unused) in [
        (
            format!("IF(LEN(\"\"),7,{rows})"),
            format!("IF(LEN(\"x\"),7,{rows})"),
        ),
        (
            format!("IF(LEN(\"x\"),{rows},7)"),
            format!("IF(LEN(\"\"),{rows},7)"),
        ),
        (
            format!("CHOOSE(LEN(\"xx\"),7,{rows})"),
            format!("CHOOSE(LEN(\"x\"),7,{rows})"),
        ),
    ] {
        // The row of the formula is that of the 3.
        assert_eq!(shown(&format!("B:B+{unused}")), one("10"), "{unused}");
        assert_eq!(shown(&format!("-B:B+{unused}")), one("4"), "{unused}");
        // All rows do not go into the one value, and nothing else is wrong.
        assert_eq!(shown(&format!("B:B+{used}")), one("#UNKNOWN!"), "{used}");
        // Without the column, there is room for them.
        assert_eq!(shown(&unused), one("7"), "{unused}");
        assert_eq!(shown(&used), all, "{used}");
        for name in ["IFERROR", "IFNA"] {
            let with = |value: &str| shown(&format!("B:B+{name}({value},{unused})"));
            assert_eq!([with("NA()"), with("7")], [one("10"), one("10")], "{name}");
        }
    }
    // A zero that is certainly used is the same as one that is written there. The result would be
    // a whole column, which has no place here.
    let whole = |input: &str| {
        let mut s = book();
        put(&mut s, "E2", &format!("=B:B+{input}"));
        cells::shown(&s, "E2")
    };
    let written = whole("INDEX(B2:B4,0)");
    assert_ne!(written, "10");
    assert_eq!(whole(rows), written);
    assert_eq!(whole(&format!("IF(LEN(\"x\"),{rows},{rows})")), written);
    for name in ["IFERROR", "IFNA"] {
        assert_eq!(whole(&format!("{name}(NA(),{rows})")), written, "{name}");
        assert_eq!(shown(&format!("B:B+{name}(7,{rows})")), one("10"), "{name}");
    }
}

/// A zero that is worked out gives all rows, and a formula that shows one value keeps it.
#[test]
fn a_zero_that_is_worked_out_gives_all_rows() {
    check(&[
        ("=INDEX(B2:B4,1-1)", "3|9|5"),
        ("=INDEX(B2:B4,2-1)", "3"),
        ("=INDEX(B2:B4,1-1)*2", "6|18|10"),
        ("=LET(t,B2:B4,i,1-1,INDEX(t,i))", "3|9|5"),
        ("=LET(f,LAMBDA(x,1),INDEX(B2:B4,IFERROR(f,1)-1))", "3|9|5"),
        ("=LET(f,LAMBDA(x,1),SUM(INDEX(B2:B4,IFERROR(f,1)-1)))", "17"),
        ("=IF(B2>0,1,INDEX(B2:B4,1-1))", "1"),
        ("=IF(B2>9,1,INDEX(B2:B4,1-1))", "3|9|5"),
        // These show what they did before.
        ("=IFERROR(B2,INDEX(B2:B4,1-1))", "3"),
        ("=IFERROR(7,INDEX(B2:B4,1-1))", "7"),
        ("=INDEX(B2:B4,B2-1)", "9"),
    ]);
}

/// Each function calls the one before it twice.
#[test]
fn a_look_at_a_fallback_has_an_end() {
    let mut formula = "=IFERROR(7,LET(qa,LAMBDA(x,x+1)".to_owned();
    let mut last = 'a';
    for name in 'b'..='z' {
        formula.push_str(&format!(",q{name},LAMBDA(x,q{last}(q{last}(x)))"));
        last = name;
    }
    formula.push_str(",qz(1)))");
    let start = std::time::Instant::now();
    assert!(results(&formula).starts_with("#UNKNOWN!"));
    assert!(start.elapsed().as_secs() < 10);
}

/// The names of functions that a value has as well, in a file and after an edit.
#[test]
fn calls_of_functions_that_share_a_name_survive_a_file() {
    let formulas = [
        (
            "LET(Twice,LAMBDA(x,Twice(x)+1),Twice(3))",
            ["7".to_owned(), "7".to_owned()],
        ),
        (
            "LET(Twice,LAMBDA(x,Twice(x)+1),Twice(A1))",
            ["7".to_owned(), "9".to_owned()],
        ),
        (
            "LET(SUM,A1,SUM(B2:B4)+SUM)",
            ["20".to_owned(), "21".to_owned()],
        ),
        (
            "LET(SUM,LAMBDA(x,x*2),SUM(A1,4)+SUM (A1))",
            ["10".to_owned(), "12".to_owned()],
        ),
        (
            "LET(HIJRI_YEAR,A1,HIJRI_YEAR(46071)+HIJRI_YEAR)",
            ["1450".to_owned(), "1451".to_owned()],
        ),
        (
            "LET(HIJRI_YEAR,LAMBDA(x,0),hijri_year(46071)+A1)",
            ["1450".to_owned(), "1451".to_owned()],
        ),
        // What the function says about a computer is not known, so it is only there.
        (
            "LET(INFO,A1,IF(TRUE,INFO,INFO(\"release\")))",
            ["3".to_owned(), "4".to_owned()],
        ),
        (
            "LAMBDA(INFO,IF(TRUE,INFO,INFO(\"release\")))(A1)",
            ["3".to_owned(), "4".to_owned()],
        ),
    ];
    let cell = |index: usize| format!("E{}", index + 1);
    let mut s = book();
    put(&mut s, "A1", "3");
    for (index, (input, _)) in formulas.iter().enumerate() {
        put(&mut s, &cell(index), &format!("={input}"));
    }
    let check = |s: &EditSession, at: usize| {
        for (index, (input, wanted)) in formulas.iter().enumerate() {
            assert_eq!(shown_formula(&formula(s, &cell(index))), *input);
            assert_eq!(shown(s, &cell(index)), wanted[at], "{input}");
        }
    };
    check(&s, 0);
    let again = EditSession::from_workbook(reopened(s.workbook()));
    let calls = ["SUM", "HIJRI_YEAR", "INFO"];
    for index in 0..formulas.len() {
        let file = formula(&again, &cell(index))
            .to_uppercase()
            .replace(' ', "");
        for name in calls {
            assert!(!file.contains(&format!("_XLPM.{name}(")), "{file}");
        }
    }
    assert_eq!(
        formula(&again, "E1"),
        "_xlfn.LET(_xlpm.Twice,_xlfn.LAMBDA(_xlpm.x,Twice(_xlpm.x)+1),_xlpm.Twice(3))"
    );
    assert_eq!(
        formula(&again, "E3"),
        "_xlfn.LET(_xlpm.SUM,A1,SUM(B2:B4)+_xlpm.SUM)"
    );
    assert_eq!(
        formula(&again, "E7"),
        "_xlfn.LET(_xlpm.INFO,A1,IF(TRUE,_xlpm.INFO,INFO(\"release\")))"
    );
    assert_eq!(
        formula(&again, "E8"),
        "_xlfn.LAMBDA(_xlpm.INFO,IF(TRUE,_xlpm.INFO,INFO(\"release\")))(A1)"
    );
    for mut s in [s, again] {
        check(&s, 0);
        s.recalculate_in_place_with_date(None).unwrap();
        check(&s, 0);
        put(&mut s, "A1", "4");
        check(&s, 1);
        s.recalculate_in_place_with_date(None).unwrap();
        check(&s, 1);
        assert!(s.undo());
        check(&s, 0);
        assert!(s.redo());
        check(&s, 1);
        let mut saved = EditSession::from_workbook(reopened(s.workbook()));
        saved.recalculate_in_place_with_date(None).unwrap();
        check(&saved, 1);
    }
}

/// What `INFO` says about a computer is not known, and a value with its name is no answer.
#[test]
fn an_unknown_call_beside_a_value_with_its_name_stays_unknown() {
    let formulas = [
        (
            "E1",
            "=LET(INFO,A1,INFO(\"release\")&INFO)",
            "_xlfn.LET(_xlpm.INFO,A1,INFO(\"release\")&_xlpm.INFO)",
        ),
        (
            "E2",
            "=LAMBDA(INFO,INFO(\"release\")&INFO)(A1)",
            "_xlfn.LAMBDA(_xlpm.INFO,INFO(\"release\")&_xlpm.INFO)(A1)",
        ),
    ];
    let mut s = book();
    put(&mut s, "A1", "3");
    for (cell, input, _) in formulas {
        put(&mut s, cell, input);
    }
    put(&mut s, "F1", "=E1&\"\"");
    let check = |s: &EditSession| {
        for cell in ["E1", "E2", "F1"] {
            assert_eq!(shown(s, cell), "#UNKNOWN!", "{cell}");
        }
    };
    check(&s);
    let again = EditSession::from_workbook(reopened(s.workbook()));
    for (cell, _, file) in formulas {
        assert_eq!(formula(&again, cell), file);
    }
    for mut s in [s, again] {
        check(&s);
        s.recalculate_in_place_with_date(None).unwrap();
        check(&s);
        put(&mut s, "A1", "4");
        check(&s);
        assert!(s.undo());
        check(&s);
    }
}
