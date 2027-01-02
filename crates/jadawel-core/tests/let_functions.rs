// SPDX-License-Identifier: MPL-2.0
//! Functions that `LET` gives a name, such as `LET(f,LAMBDA(x,x*2),f(3))`.
use jadawel_core::formula::shown_formula;
use jadawel_core::EditSession;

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
    check(&[
        (
            &format!("=LET({long},f,LAMBDA(x,LEN(text)+x),f(1)+f(2))"),
            "64003",
        ),
        (
            &format!(
                "=LET({long},f,LAMBDA(x,LEN(text)+x),g,LAMBDA(x,f(f(x))),h,LAMBDA(x,g(x)+g(x)),h(1))"
            ),
            "128002",
        ),
        (
            &format!("=LET({long},f,LAMBDA(x,x&LEFT(text,3)),MAP(B2:B4,f))"),
            "3aba|9aba|5aba",
        ),
    ]);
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
