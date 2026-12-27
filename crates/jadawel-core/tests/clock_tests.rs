use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jadawel_core::clock::{CalcClock, CivilDate, ClockError};
use jadawel_core::formula::{
    evaluate_formula_str_with_clock, recalculate_workbook_with_clock,
    recalculate_workbook_with_date_and_clock, EvalLimits,
};
use jadawel_core::model::{Cell, CellError, CellValue, MergedRange, Sheet, SourceFormat, Workbook};
use jadawel_core::{EditSession, FillDirection, JadawelError};

struct ScriptedClock {
    readings: Vec<Result<f64, ClockError>>,
    idx: AtomicUsize,
    date: Mutex<Result<CivilDate, ClockError>>,
}

impl ScriptedClock {
    fn new(readings: Vec<Result<f64, ClockError>>, date: Result<CivilDate, ClockError>) -> Self {
        Self {
            readings,
            idx: AtomicUsize::new(0),
            date: Mutex::new(date),
        }
    }

    fn set_date(&self, date: Result<CivilDate, ClockError>) {
        *self.date.lock().unwrap() = date;
    }
}

impl CalcClock for ScriptedClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        let i = self.idx.fetch_add(1, Ordering::SeqCst);
        self.readings
            .get(i)
            .copied()
            .unwrap_or_else(|| *self.readings.last().unwrap_or(&Ok(0.0)))
    }

    fn local_date(&self) -> Result<CivilDate, ClockError> {
        *self.date.lock().unwrap()
    }
}

struct SteppingClock {
    step_ms: f64,
    ticks: AtomicUsize,
    date: CivilDate,
}

impl SteppingClock {
    fn new(step_ms: f64, date: CivilDate) -> Self {
        Self {
            step_ms,
            ticks: AtomicUsize::new(0),
            date,
        }
    }
}

impl CalcClock for SteppingClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        let n = self.ticks.fetch_add(1, Ordering::SeqCst) as f64;
        Ok(100.0 + n * self.step_ms)
    }

    fn local_date(&self) -> Result<CivilDate, ClockError> {
        Ok(self.date)
    }
}

struct SeededClock(Option<u64>);

impl CalcClock for SeededClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        Ok(1.0)
    }

    fn local_date(&self) -> Result<CivilDate, ClockError> {
        CivilDate::new(2026, 12, 25)
    }

    fn random_seed(&self) -> Option<u64> {
        self.0
    }
}

#[test]
fn an_edit_that_is_repeated_with_its_seed_has_the_same_random_numbers() {
    let numbers = |seed: Option<u64>| {
        let mut session = EditSession::new_blank(false);
        session.set_clock(Arc::new(SeededClock(seed)));
        let date = CivilDate::new(2026, 12, 25).unwrap();
        session
            .set_cell_input_on(0, 0, 0, "=RANDARRAY(3,2)", date)
            .unwrap();
        session
            .set_cell_input_on(0, 0, 3, "=SUM(A1#)", date)
            .unwrap();
        session
            .set_cell_input_on(0, 0, 4, "=RAND()+RAND()", date)
            .unwrap();
        session
            .set_cell_input_on(0, 0, 5, "=RANDBETWEEN(1,1000000)", date)
            .unwrap();
        let sheet = &session.workbook().sheets[0];
        let at = [(0, 0), (1, 0), (2, 1), (0, 3), (0, 4), (0, 5)];
        at.map(|(row, col)| match sheet.get_cell(row, col).unwrap().value {
            CellValue::Number(number) => number.to_bits(),
            ref other => panic!("{other:?}"),
        })
    };
    assert_eq!(numbers(Some(7)), numbers(Some(7)));
    assert_ne!(numbers(Some(7)), numbers(Some(8)));
    assert_ne!(numbers(None), numbers(None));
}

fn workbook_with_formulas(count: u32, date_1904: bool) -> Workbook {
    let mut wb = Workbook::new("ClockTest", SourceFormat::Xlsx);
    wb.date_1904 = date_1904;
    let mut sheet = Sheet::new("Sheet1");
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(10.0),
            ..Default::default()
        },
    );
    for r in 1..=count {
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Number(999.0),
                formula: Some(format!("A{r}+1").into()),
                ..Default::default()
            },
        );
    }
    wb.sheets.push(sheet);
    wb
}

#[test]
fn civil_date_validation_accepts_leap_day_and_rejects_invalid_dates() {
    assert!(CivilDate::new(2024, 2, 29).is_ok());
    assert_eq!(CivilDate::new(2023, 2, 29), Err(ClockError::InvalidDate));
    assert_eq!(CivilDate::new(2026, 0, 1), Err(ClockError::InvalidDate));
    assert_eq!(CivilDate::new(2026, 13, 1), Err(ClockError::InvalidDate));
    assert_eq!(CivilDate::new(2026, 4, 31), Err(ClockError::InvalidDate));
    assert_eq!(CivilDate::new(2026, 4, 0), Err(ClockError::InvalidDate));
}

#[test]
fn fake_clock_expires_during_graph_construction_and_preserves_cache() {
    let mut wb = workbook_with_formulas(32, false);
    // Start at 0ms, next check jumps past 50ms deadline while building graph.
    let clock = ScriptedClock::new(
        vec![Ok(0.0), Ok(10.0), Ok(60.0)],
        CivilDate::new(2026, 6, 15),
    );
    let limits = EvalLimits {
        max_duration: Duration::from_millis(50),
        ..EvalLimits::default()
    };

    let report = recalculate_workbook_with_clock(&mut wb, &limits, &clock).unwrap();
    assert!(report.timed_out);
    assert!(report.incomplete());
    assert_eq!(report.evaluated_cells, 0);
    // Cached values must remain untouched when graph construction times out.
    assert_eq!(
        wb.sheets[0].get_cell(1, 0).unwrap().value,
        CellValue::Number(999.0)
    );
}

#[test]
fn fake_clock_expires_during_evaluation_and_preserves_unreached_cache() {
    let mut wb = workbook_with_formulas(20, false);
    // 1ms per tick; preflight + graph take a few ticks, evaluation crosses 25ms mid-pass.
    let clock = SteppingClock::new(2.0, CivilDate::new(2026, 6, 15).unwrap());
    let limits = EvalLimits {
        max_duration: Duration::from_millis(55),
        ..EvalLimits::default()
    };

    let report = recalculate_workbook_with_clock(&mut wb, &limits, &clock).unwrap();
    assert!(report.timed_out);
    assert!(report.incomplete());
    assert!(report.evaluated_cells > 0);
    assert!(report.evaluated_cells < 20);
    // Last cell was not reached and must keep its cached value 999.0.
    assert_eq!(
        wb.sheets[0].get_cell(20, 0).unwrap().value,
        CellValue::Number(999.0)
    );
}

#[test]
fn step_and_depth_exhaustion_preserve_cached_values() {
    let mut wb = workbook_with_formulas(10, false);
    let clock = SteppingClock::new(0.0, CivilDate::new(2026, 6, 15).unwrap());
    let limits = EvalLimits {
        max_steps: 5,
        ..EvalLimits::default()
    };
    let report = recalculate_workbook_with_clock(&mut wb, &limits, &clock).unwrap();
    assert!(report.timed_out);
    assert!(report.incomplete());

    // Depth exhaustion in single formula evaluation.
    let deep = "(".repeat(20) + "1" + &")".repeat(20);
    let depth_limits = EvalLimits {
        max_depth: 4,
        ..EvalLimits::default()
    };
    let val =
        evaluate_formula_str_with_clock(&wb, 0, 0, 1, &deep, &depth_limits, None, &clock).unwrap();
    assert_eq!(val, CellValue::Error(CellError::Value));
}

#[test]
fn nonfinite_negative_and_regressing_monotonic_readings_are_rejected() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
        let mut wb = workbook_with_formulas(3, false);
        let clock = ScriptedClock::new(vec![Ok(bad)], CivilDate::new(2026, 6, 15));
        let err =
            recalculate_workbook_with_clock(&mut wb, &EvalLimits::default(), &clock).unwrap_err();
        assert!(matches!(
            err,
            JadawelError::InvalidClock(ClockError::InvalidMonotonic)
        ));
        assert_eq!(
            wb.sheets[0].get_cell(1, 0).unwrap().value,
            CellValue::Number(999.0)
        );
    }

    // Regression mid-pass: 100.0 -> 95.0 must fail cleanly without corrupting cache.
    let mut wb = workbook_with_formulas(5, false);
    let clock = ScriptedClock::new(
        vec![Ok(100.0), Ok(101.0), Ok(95.0)],
        CivilDate::new(2026, 6, 15),
    );
    let err = recalculate_workbook_with_clock(&mut wb, &EvalLimits::default(), &clock).unwrap_err();
    assert!(matches!(
        err,
        JadawelError::InvalidClock(ClockError::MonotonicRegressed)
    ));
    assert_eq!(
        wb.sheets[0].get_cell(1, 0).unwrap().value,
        CellValue::Number(999.0)
    );
}

#[test]
fn today_and_hijri_today_respect_midnight_leap_day_and_1900_1904_epochs() {
    for date_1904 in [false, true] {
        let mut wb = Workbook::new("Calendar", SourceFormat::Xlsx);
        wb.date_1904 = date_1904;
        let mut sheet = Sheet::new("Cal");
        sheet.set_cell(
            0,
            0,
            Cell {
                formula: Some("TODAY()".into()),
                ..Default::default()
            },
        );
        sheet.set_cell(
            1,
            0,
            Cell {
                formula: Some("HIJRI.TODAY()".into()),
                ..Default::default()
            },
        );
        wb.sheets.push(sheet);

        let leap = CivilDate::new(2024, 2, 29).unwrap();
        let next_day = CivilDate::new(2024, 3, 1).unwrap();
        let clock = ScriptedClock::new(vec![Ok(0.0), Ok(1.0), Ok(2.0), Ok(3.0)], Ok(leap));

        recalculate_workbook_with_date_and_clock(
            &mut wb,
            &EvalLimits::default(),
            Some(leap),
            &clock,
        )
        .unwrap();
        let leap_today = wb.sheets[0].get_cell(0, 0).unwrap().value.as_f64().unwrap();
        let leap_hijri = wb.sheets[0].get_cell(1, 0).unwrap().value.as_f64().unwrap();
        assert_eq!(leap_today, leap_hijri);
        let expected_leap = if date_1904 { 43889.0 } else { 45351.0 };
        assert_eq!(leap_today, expected_leap);

        // Midnight rollover to 2024-03-01 advances serial by +1.
        recalculate_workbook_with_date_and_clock(
            &mut wb,
            &EvalLimits::default(),
            Some(next_day),
            &clock,
        )
        .unwrap();
        let next_today = wb.sheets[0].get_cell(0, 0).unwrap().value.as_f64().unwrap();
        assert_eq!(next_today, expected_leap + 1.0);
    }
}

#[test]
fn backwards_wall_clock_jump_does_not_affect_monotonic_deadline_or_journaled_date() {
    let day2 = CivilDate::new(2026, 6, 15).unwrap();
    let day1 = CivilDate::new(2026, 6, 14).unwrap();
    let clock = Arc::new(ScriptedClock::new(
        vec![Ok(10.0), Ok(11.0), Ok(12.0), Ok(13.0), Ok(14.0), Ok(15.0)],
        Ok(day2),
    ));

    let mut session = EditSession::new_blank(false);
    session.set_clock(clock.clone());
    session
        .set_cell_input_on(0, 0, 0, "=TODAY()", day2)
        .unwrap();
    let v_day2 = session.workbook().sheets[0]
        .get_cell(0, 0)
        .unwrap()
        .value
        .as_f64()
        .unwrap();

    // Wall clock jumps backwards to day1 while monotonic clock continues advancing.
    clock.set_date(Ok(day1));
    session
        .set_cell_input_on(0, 0, 1, "=TODAY()", day1)
        .unwrap();
    let v_day1 = session.workbook().sheets[0]
        .get_cell(0, 1)
        .unwrap()
        .value
        .as_f64()
        .unwrap();
    assert_eq!(v_day2 - v_day1, 1.0);

    // Undo and redo preserve the exact values computed on their original dates.
    assert!(session.undo());
    assert_eq!(
        session.workbook().sheets[0]
            .get_cell(0, 0)
            .unwrap()
            .value
            .as_f64()
            .unwrap(),
        v_day2
    );
    assert!(session.redo());
    assert_eq!(
        session.workbook().sheets[0]
            .get_cell(0, 1)
            .unwrap()
            .value
            .as_f64()
            .unwrap(),
        v_day1
    );
}

#[test]
fn batched_fill_down_and_right_match_excel_with_single_undo_and_atomic_rollback() {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut session = EditSession::new_blank(false);
    // Row 0: A1=10, B1=A1*2 (20), C1=$A$1+A1 (20)
    // Rows 1..=4: A2=20, A3=30, A4=40, A5=50
    session.set_cell_input_on(0, 0, 0, "10", day).unwrap();
    session.set_cell_input_on(0, 1, 0, "20", day).unwrap();
    session.set_cell_input_on(0, 2, 0, "30", day).unwrap();
    session.set_cell_input_on(0, 3, 0, "40", day).unwrap();
    session.set_cell_input_on(0, 4, 0, "50", day).unwrap();
    session.set_cell_input_on(0, 0, 1, "=A1*2", day).unwrap();
    session.set_cell_input_on(0, 0, 2, "=$A$1+A1", day).unwrap();

    // Multi-column Fill Down B1:C5: each column fills from its own top cell!
    session
        .fill_range_on(0, 0, 1, 4, 2, FillDirection::Down, day)
        .unwrap();
    let sheet = &session.workbook().sheets[0];
    // Column B: A2*2=40 .. A5*2=100
    assert_eq!(
        sheet.get_cell(1, 1).unwrap().formula.as_deref(),
        Some("A2*2")
    );
    assert_eq!(sheet.get_cell(1, 1).unwrap().value, CellValue::Number(40.0));
    assert_eq!(
        sheet.get_cell(4, 1).unwrap().formula.as_deref(),
        Some("A5*2")
    );
    assert_eq!(
        sheet.get_cell(4, 1).unwrap().value,
        CellValue::Number(100.0)
    );
    // Column C: $A$1+A2=30 .. $A$1+A5=60 (NOT overwritten by B1!)
    assert_eq!(
        sheet.get_cell(1, 2).unwrap().formula.as_deref(),
        Some("$A$1+A2")
    );
    assert_eq!(sheet.get_cell(1, 2).unwrap().value, CellValue::Number(30.0));
    assert_eq!(
        sheet.get_cell(4, 2).unwrap().formula.as_deref(),
        Some("$A$1+A5")
    );
    assert_eq!(sheet.get_cell(4, 2).unwrap().value, CellValue::Number(60.0));

    // A single undo reverts ALL 8 filled cells at once.
    assert!(session.undo());
    assert!(session.workbook().sheets[0].get_cell(1, 1).is_none());
    assert!(session.workbook().sheets[0].get_cell(4, 2).is_none());
    assert!(session.redo());
    assert_eq!(
        session.workbook().sheets[0].get_cell(4, 2).unwrap().value,
        CellValue::Number(60.0)
    );

    // Single-row Fill Down on row 5 (B6:C6) fills from row 4 above it.
    session.set_cell_input_on(0, 5, 0, "60", day).unwrap();
    session
        .fill_range_on(0, 5, 1, 5, 2, FillDirection::Down, day)
        .unwrap();
    assert_eq!(
        session.workbook().sheets[0].get_cell(5, 1).unwrap().value,
        CellValue::Number(120.0)
    );
    assert_eq!(
        session.workbook().sheets[0].get_cell(5, 2).unwrap().value,
        CellValue::Number(70.0)
    );

    // Row 0 single-row Fill Down is a no-op.
    let rev_before = session.revision();
    session
        .fill_range_on(0, 0, 1, 0, 2, FillDirection::Down, day)
        .unwrap();
    assert_eq!(session.revision(), rev_before);

    // Multi-row Fill Right C1:E2: each row fills from its own left cell.
    session.set_cell_input_on(0, 0, 2, "100", day).unwrap();
    session.set_cell_input_on(0, 1, 2, "200", day).unwrap();
    session
        .fill_range_on(0, 0, 2, 1, 4, FillDirection::Right, day)
        .unwrap();
    assert_eq!(
        session.workbook().sheets[0].get_cell(0, 4).unwrap().value,
        CellValue::Number(100.0)
    );
    assert_eq!(
        session.workbook().sheets[0].get_cell(1, 4).unwrap().value,
        CellValue::Number(200.0)
    );

    // Single-column Fill Right on col 5 fills from col 4.
    session
        .fill_range_on(0, 0, 5, 1, 5, FillDirection::Right, day)
        .unwrap();
    assert_eq!(
        session.workbook().sheets[0].get_cell(0, 5).unwrap().value,
        CellValue::Number(100.0)
    );
    assert_eq!(
        session.workbook().sheets[0].get_cell(1, 5).unwrap().value,
        CellValue::Number(200.0)
    );

    // Atomic rollback on clock failure during batched fill leaves no half-filled cells.
    let bad_clock = Arc::new(ScriptedClock::new(
        vec![Err(ClockError::InvalidMonotonic)],
        Ok(day),
    ));
    session.set_clock(bad_clock);
    let err = session
        .fill_range_on(0, 0, 0, 9, 0, FillDirection::Down, day)
        .unwrap_err();
    assert!(matches!(err, JadawelError::InvalidClock(_)));
    assert!(session.workbook().sheets[0].get_cell(9, 0).is_none());

    // 10,000-cell batched fill completes in a single recalculation and single undo step.
    let mut big = EditSession::new_blank(false);
    big.set_cell_input_on(0, 0, 0, "42", day).unwrap();
    big.fill_range_on(0, 0, 0, 9_999, 0, FillDirection::Down, day)
        .unwrap();
    assert_eq!(
        big.workbook().sheets[0].get_cell(9_999, 0).unwrap().value,
        CellValue::Number(42.0)
    );
    assert!(big.undo());
    assert!(big.workbook().sheets[0].get_cell(9_999, 0).is_none());
}

#[test]
fn clock_error_mid_array_spill_restores_all_spilled_cells_and_extents() {
    let mut wb = Workbook::new("SpillRollback", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("S");
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(10.0),
            ..Default::default()
        },
    );
    // Pre-existing cell inside the spill target range (row 1, col 1) with cached value 777.
    sheet.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Number(777.0),
            ..Default::default()
        },
    );
    // Anchor at (0, 1) spilling across B1:B300 (rows 0..=299) so the monotonic deadline
    // check fires mid-spill after some follower cells have been materialized!
    sheet.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(555.0),
            formula: Some("A1+1".into()),
            array_range: Some(MergedRange::clamped(0, 1, 299, 1)),
            ..Default::default()
        },
    );
    let orig_max_row = sheet.max_row;
    let orig_max_col = sheet.max_col;
    wb.sheets.push(sheet);

    // Allow initial start + graph build + ordinary pass, then regress mid array-spill.
    let clock = ScriptedClock::new(
        vec![
            Ok(10.0),
            Ok(11.0),
            Ok(12.0),
            Ok(13.0),
            Ok(14.0),
            Ok(5.0), // regression mid-spill!
        ],
        CivilDate::new(2026, 6, 15),
    );
    let err = recalculate_workbook_with_clock(&mut wb, &EvalLimits::default(), &clock).unwrap_err();
    assert!(matches!(
        err,
        JadawelError::InvalidClock(ClockError::MonotonicRegressed)
    ));
    // Anchor and pre-existing spill target keep their cached values, newly materialized
    // followers are removed, and sheet extents are restored.
    assert_eq!(
        wb.sheets[0].get_cell(0, 1).unwrap().value,
        CellValue::Number(555.0)
    );
    assert_eq!(
        wb.sheets[0].get_cell(1, 1).unwrap().value,
        CellValue::Number(777.0)
    );
    assert!(wb.sheets[0].get_cell(2, 1).is_none());
    assert!(wb.sheets[0].get_cell(200, 1).is_none());
    assert_eq!(wb.sheets[0].max_row, orig_max_row);
    assert_eq!(wb.sheets[0].max_col, orig_max_col);
}

#[test]
fn large_workbook_over_16_mib_rolls_back_mutation_when_recalc_fails() {
    // Build a workbook whose estimated memory exceeds MAX_HISTORY_BYTES (16 MiB)
    // using a single large string cell so we exercise the no-history path quickly.
    let mut wb = Workbook::new("Large", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Big");
    let big_text: Arc<str> = Arc::from("x".repeat(17 * 1024 * 1024));
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text(big_text),
            ..Default::default()
        },
    );
    sheet.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(123.0),
            ..Default::default()
        },
    );
    wb.sheets.push(sheet);

    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut session = EditSession::from_workbook(wb);
    // Preflight reads monotonic clock twice (`start` + `check_expired` at end);
    // then `recalculate()` reads `start` and fails with NonFiniteMonotonic!
    let clock = Arc::new(ScriptedClock::new(
        vec![Ok(1.0), Ok(2.0), Err(ClockError::InvalidMonotonic)],
        Ok(day),
    ));
    session.set_clock(clock);

    let err = session.set_cell_input_on(0, 1, 0, "999", day).unwrap_err();
    assert!(matches!(err, JadawelError::InvalidClock(_)));
    // Mutation MUST have been rolled back on the >16 MiB path!
    assert_eq!(
        session.workbook().sheets[0].get_cell(1, 0).unwrap().value,
        CellValue::Number(123.0)
    );
    // Also test a newly inserted cell is removed on rollback.
    let clock2 = Arc::new(ScriptedClock::new(
        vec![Ok(1.0), Ok(2.0), Err(ClockError::InvalidMonotonic)],
        Ok(day),
    ));
    session.set_clock(clock2);
    assert!(session.set_cell_input_on(0, 5, 5, "hello", day).is_err());
    assert!(session.workbook().sheets[0].get_cell(5, 5).is_none());
    assert_eq!(session.workbook().sheets[0].max_row, 1);
    assert_eq!(session.workbook().sheets[0].max_col, 0);
}

#[test]
fn leading_apostrophe_stores_literal_text_with_hidden_prefix() {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut session = EditSession::new_blank(false);
    session
        .set_cell_input_on(0, 0, 0, "'=HYPERLINK(\"https://evil.example\")", day)
        .unwrap();
    session.set_cell_input_on(0, 1, 0, "'123", day).unwrap();
    session.set_cell_input_on(0, 2, 0, "''quoted", day).unwrap();

    let sheet = &session.workbook().sheets[0];
    let c0 = sheet.get_cell(0, 0).unwrap();
    assert!(c0.formula.is_none());
    assert_eq!(
        c0.value,
        CellValue::text("=HYPERLINK(\"https://evil.example\")")
    );
    assert_eq!(
        sheet.formatted_cell_text(0, 0, session.workbook()),
        "=HYPERLINK(\"https://evil.example\")"
    );

    let c1 = sheet.get_cell(1, 0).unwrap();
    assert!(c1.formula.is_none());
    assert_eq!(c1.value, CellValue::text("123"));

    let c2 = sheet.get_cell(2, 0).unwrap();
    assert!(c2.formula.is_none());
    assert_eq!(c2.value, CellValue::text("'quoted"));
}

#[test]
fn recalculate_in_place_with_date_preserves_undo_and_redo_stacks() {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut session = EditSession::new_blank(false);
    session.set_cell_input_on(0, 0, 0, "1", day).unwrap();
    session.set_cell_input_on(0, 0, 1, "2", day).unwrap();
    session.set_cell_input_on(0, 0, 2, "3", day).unwrap();

    assert!(session.undo());
    session.recalculate_in_place_with_date(Some(day)).unwrap();
    assert!(session.undo());
    session.recalculate_in_place_with_date(Some(day)).unwrap();

    // Redo must work repeatedly, not just once!
    assert!(session.can_redo());
    assert!(session.redo());
    session.recalculate_in_place_with_date(Some(day)).unwrap();
    assert!(session.can_redo());
    assert!(session.redo());
    session.recalculate_in_place_with_date(Some(day)).unwrap();
    assert!(!session.can_redo());
    assert_eq!(
        session.workbook().sheets[0].get_cell(0, 2).unwrap().value,
        CellValue::Number(3.0)
    );
}

#[test]
fn quote_prefix_round_trips_through_xlsx_and_clears_on_unquoted_edit() {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut session = EditSession::new_blank(false);
    session.set_cell_input_on(0, 0, 0, "'00123", day).unwrap();
    session
        .set_cell_input_on(0, 1, 0, "'=SUM(A1)", day)
        .unwrap();
    session.set_cell_input_on(0, 2, 0, "42", day).unwrap();

    let s0 = session.workbook().sheets[0]
        .get_cell(0, 0)
        .unwrap()
        .style_id;
    assert!(session.workbook().style(s0).quote_prefix);
    let s2 = session.workbook().sheets[0]
        .get_cell(2, 0)
        .unwrap()
        .style_id;
    assert!(!session.workbook().style(s2).quote_prefix);

    let bytes = jadawel_core::write_xlsx(session.workbook()).unwrap();
    let parsed = jadawel_core::parse_bytes(
        &bytes,
        Some("quoted.xlsx"),
        &jadawel_core::SecurityLimits::default(),
    )
    .unwrap();
    let p0 = parsed.sheets[0].get_cell(0, 0).unwrap();
    assert_eq!(p0.value, CellValue::text("00123"));
    assert!(parsed.style(p0.style_id).quote_prefix);
    let p1 = parsed.sheets[0].get_cell(1, 0).unwrap();
    assert!(p1.formula.is_none());
    assert_eq!(p1.value, CellValue::text("=SUM(A1)"));
    assert!(parsed.style(p1.style_id).quote_prefix);
    let p2 = parsed.sheets[0].get_cell(2, 0).unwrap();
    assert!(!parsed.style(p2.style_id).quote_prefix);

    // Re-editing without `'` clears quote_prefix.
    let mut session2 = EditSession::from_workbook(parsed);
    session2.set_cell_input_on(0, 0, 0, "123", day).unwrap();
    let updated = session2.workbook().sheets[0].get_cell(0, 0).unwrap();
    assert_eq!(updated.value, CellValue::Number(123.0));
    assert!(!session2.workbook().style(updated.style_id).quote_prefix);
}

#[test]
fn fill_preserves_sheet_prefix_on_off_edge_ref_and_shifts_whole_axis_ranges() {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut session = EditSession::new_blank(false);
    // 1. Off-edge sheet-qualified ref becomes `Sheet2!#REF!` and `'My Sheet'!#REF!`.
    session
        .set_cell_input_on(0, 0, 0, "=Sheet2!XFD1+'My Sheet'!A1048576", day)
        .unwrap();
    // Fill right 1 col: XFD1 goes off right edge -> Sheet2!#REF!, A1048576 -> B1048576.
    session
        .fill_range_on(0, 0, 0, 0, 1, FillDirection::Right, day)
        .unwrap();
    assert_eq!(
        session.workbook().sheets[0]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("Sheet2!#REF!+'My Sheet'!B1048576")
    );
    // Fill down 1 row: XFD1 -> XFD2, A1048576 goes off bottom edge -> 'My Sheet'!#REF!.
    session
        .fill_range_on(0, 0, 0, 1, 0, FillDirection::Down, day)
        .unwrap();
    assert_eq!(
        session.workbook().sheets[0]
            .get_cell(1, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("Sheet2!XFD2+'My Sheet'!#REF!")
    );

    // 2. Whole-column (`A:A`, `$A:B`, `Sheet2!A:B`) and whole-row (`1:1`, `$1:2`, `Sheet2!1:2`) refs.
    session
        .set_cell_input_on(0, 2, 0, "=SUM(A:A)+SUM($A:B)+SUM(Sheet2!A:B)", day)
        .unwrap();
    session
        .fill_range_on(0, 2, 0, 2, 1, FillDirection::Right, day)
        .unwrap();
    assert_eq!(
        session.workbook().sheets[0]
            .get_cell(2, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(B:B)+SUM($A:C)+SUM(Sheet2!B:C)")
    );
    session
        .set_cell_input_on(0, 3, 0, "=SUM(1:1)+SUM($1:2)+SUM(Sheet2!1:2)", day)
        .unwrap();
    session
        .fill_range_on(0, 3, 0, 5, 0, FillDirection::Down, day)
        .unwrap();
    assert_eq!(
        session.workbook().sheets[0]
            .get_cell(5, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(3:3)+SUM($1:4)+SUM(Sheet2!3:4)")
    );
}

#[test]
fn fill_range_over_partial_merge_refuses_and_congruent_merges_skip_hidden_cells() {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut wb = Workbook::new("Merges", SourceFormat::Xlsx);
    let mut sh = Sheet::new("S");
    sh.merged_cells.push(MergedRange::clamped(1, 0, 3, 0)); // A2:A4
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(10.0),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);

    let mut session = EditSession::from_workbook(wb);
    // Filling A1:A3 overlaps part of merge A2:A4 -> must refuse and write nothing into hidden cells.
    let err = session
        .fill_range_on(0, 0, 0, 2, 0, FillDirection::Down, day)
        .unwrap_err();
    assert!(
        err.to_string().contains("merged cells"),
        "expected Excel merge-size error, got: {err}"
    );
    assert!(session.workbook().sheets[0].get_cell(1, 0).is_none());
    assert!(session.workbook().sheets[0].get_cell(2, 0).is_none());

    // Congruent equal-size merges (A1:B1 filled down into A2:B2) succeed and only write the anchor A2.
    let mut wb2 = Workbook::new("Congruent", SourceFormat::Xlsx);
    let mut sh2 = Sheet::new("S");
    sh2.merged_cells.push(MergedRange::clamped(0, 0, 0, 1)); // A1:B1
    sh2.merged_cells.push(MergedRange::clamped(1, 0, 1, 1)); // A2:B2
    sh2.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(99.0),
            ..Default::default()
        },
    );
    wb2.sheets.push(sh2);
    let mut session2 = EditSession::from_workbook(wb2);
    session2
        .fill_range_on(0, 0, 0, 1, 1, FillDirection::Down, day)
        .unwrap();
    assert_eq!(
        session2.workbook().sheets[0].get_cell(1, 0).unwrap().value,
        CellValue::Number(99.0)
    );
    assert!(
        session2.workbook().sheets[0].get_cell(1, 1).is_none(),
        "hidden follower B2 must remain empty"
    );
}

/// Expected results below were read back from Excel 16 (`Range.FillDown` / `FillRight`).
fn fill_merged(
    merges: &[&str],
    cells: &[(&str, &str)],
    range: &str,
    direction: FillDirection,
) -> (EditSession, Result<(), String>) {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut sh = Sheet::new("S");
    sh.merged_cells = merges.iter().map(|m| a1_range(m)).collect();
    let mut wb = Workbook::new("Merges", SourceFormat::Xlsx);
    wb.sheets.push(sh);
    let mut session = EditSession::from_workbook(wb);
    for (at, input) in cells {
        let at = a1_range(at);
        session
            .set_cell_input_on(0, at.start_row, at.start_col, input, day)
            .unwrap();
    }
    let r = a1_range(range);
    let done = session
        .fill_range_on(
            0,
            r.start_row,
            r.start_col,
            r.end_row,
            r.end_col,
            direction,
            day,
        )
        .map(|_| ())
        .map_err(|e| e.to_string());
    (session, done)
}

fn a1_range(text: &str) -> MergedRange {
    let cell = |t: &str| {
        let b = t.as_bytes();
        (t[1..].parse::<u32>().unwrap() - 1, u32::from(b[0] - b'A'))
    };
    let (a, b) = text.split_once(':').unwrap_or((text, text));
    let ((r1, c1), (r2, c2)) = (cell(a), cell(b));
    MergedRange::clamped(r1, c1, r2, c2)
}

/// Merges, then cells, as sorted text: `[A1:A2] A1==H1 B2=b`.
fn describe(session: &EditSession) -> String {
    let sheet = &session.workbook().sheets[0];
    let name = |r: u32, c: u32| format!("{}{}", char::from(b'A' + c as u8), r + 1);
    let mut out: Vec<String> = sheet
        .merged_cells
        .iter()
        .map(|m| {
            format!(
                "[{}:{}]",
                name(m.start_row, m.start_col),
                name(m.end_row, m.end_col)
            )
        })
        .collect();
    out.sort();
    for (&(r, c), cell) in &sheet.cells {
        match &cell.formula {
            Some(f) => out.push(format!("{}=={f}", name(r, c))),
            None if cell.value.is_empty() => {}
            None => out.push(format!("{}={}", name(r, c), cell.value.to_plain_string())),
        }
    }
    out.join(" ")
}

#[test]
fn fill_over_merged_cells_matches_excel() {
    use FillDirection::{Down, Right};
    let h = ("A1", "=H1");
    let down8 = ("A1", "=A8");
    #[allow(clippy::type_complexity)]
    let cases: &[(&[&str], &[(&str, &str)], &str, FillDirection, &str)] = &[
        // Same-size vertical merges.
        (
            &["A1:A2", "A3:A4"],
            &[h, ("A3", "old")],
            "A1:A4",
            Down,
            "[A1:A2] [A3:A4] A1==H1 A3==H3",
        ),
        // A merged source over plain cells merges each repetition.
        (
            &["A1:B1"],
            &[h, ("A2", "x"), ("B2", "y")],
            "A1:B3",
            Down,
            "[A1:B1] [A2:B2] [A3:B3] A1==H1 A2==H2 A3==H3",
        ),
        (
            &["A1:A2"],
            &[h, ("A3", "x"), ("A4", "y")],
            "A1:A6",
            Down,
            "[A1:A2] [A3:A4] [A5:A6] A1==H1 A3==H3 A5==H5",
        ),
        (
            &["A1:B2"],
            &[h],
            "A1:B4",
            Down,
            "[A1:B2] [A3:B4] A1==H1 A3==H3",
        ),
        // Merged and plain columns repeat as one block.
        (
            &["A1:A2"],
            &[h, ("B1", "=H1"), ("B2", "b")],
            "A1:B4",
            Down,
            "[A1:A2] [A3:A4] A1==H1 B1==H1 B2=b A3==H3 B3==H3 B4=b",
        ),
        (
            &["A1:A2", "B2:B3"],
            &[h, ("B1", "p"), ("B2", "q")],
            "A1:B6",
            Down,
            "[A1:A2] [A4:A5] [B2:B3] [B5:B6] A1==H1 B1=p B2=q A4==H4 B4=p B5=q",
        ),
        // A plain source unmerges what it fills.
        (
            &["A2:A4"],
            &[h],
            "A1:A4",
            Down,
            "A1==H1 A2==H2 A3==H3 A4==H4",
        ),
        (
            &["A2:A3", "A4:A5"],
            &[h],
            "A1:A5",
            Down,
            "A1==H1 A2==H2 A3==H3 A4==H4 A5==H5",
        ),
        // One big merge that the source fits into evenly.
        (
            &["A1:A2", "A3:A6"],
            &[h],
            "A1:A6",
            Down,
            "[A1:A2] [A3:A4] [A5:A6] A1==H1 A3==H3 A5==H5",
        ),
        // One selected row fills from the row above, clipping a wider merge.
        (
            &["A1:B1", "A2:B2"],
            &[h],
            "A2:B2",
            Down,
            "[A1:B1] [A2:B2] A1==H1 A2==H2",
        ),
        (
            &["A2:B2"],
            &[h, ("B1", "b")],
            "A2:B2",
            Down,
            "A1==H1 B1=b A2==H2 B2=b",
        ),
        (
            &["A1:C1"],
            &[h],
            "A2:B2",
            Down,
            "[A1:C1] [A2:B2] A1==H1 A2==H2",
        ),
        (&["A1:B1"], &[h], "A2", Down, "[A1:B1] A1==H1 A2==H2"),
        (&["A1:B1"], &[h], "B2", Down, "[A1:B1] A1==H1 B2==I2"),
        // One merged cell selected: nothing to fill.
        (
            &["A2:A3"],
            &[h, ("A2", "x")],
            "A2:A3",
            Down,
            "[A2:A3] A1==H1 A2=x",
        ),
        (
            &["A1:B1", "C1:D1"],
            &[down8],
            "A1:D1",
            Right,
            "[A1:B1] [C1:D1] A1==A8 C1==C8",
        ),
        (
            &["A1:A2"],
            &[down8],
            "A1:C2",
            Right,
            "[A1:A2] [B1:B2] [C1:C2] A1==A8 B1==B8 C1==C8",
        ),
        (
            &["B1:D1"],
            &[down8],
            "A1:D1",
            Right,
            "A1==A8 B1==B8 C1==C8 D1==D8",
        ),
    ];
    for (merges, cells, range, direction, expected) in cases {
        let (mut session, done) = fill_merged(merges, cells, range, *direction);
        assert_eq!(done, Ok(()), "{merges:?} {range}");
        assert_eq!(describe(&session), *expected, "{merges:?} {range}");
        // Undo restores values and merges together, and redo repeats the fill.
        let (before, _) = fill_merged(merges, cells, "A1:A1", Down);
        if describe(&before) != *expected {
            assert!(session.undo());
            assert_eq!(describe(&session), describe(&before), "undo {merges:?}");
            assert!(session.redo());
            assert_eq!(describe(&session), *expected, "redo {merges:?}");
        }
    }
}

#[test]
fn fill_over_uneven_merged_cells_is_refused_like_excel() {
    use FillDirection::{Down, Right};
    let cases: &[(&[&str], &str, FillDirection)] = &[
        (&["A1:A2", "A3:A5"], "A1:A5", Down),
        (&["A1:A2"], "A1:A5", Down),
        (&["A1:A2", "A3:A4"], "A1:A6", Down),
        (&["A1:A2", "A4:A5"], "A1:A6", Down),
        (&["A2:A3", "A4:A6"], "A1:A6", Down),
        (&["A1:B1", "A2:B2"], "A1:C2", Down),
        (&["A1:B1", "C1:E1", "A2:B2", "C2:E2"], "A1:E2", Down),
        (&["A3:C3"], "A1:B3", Down),
        (&["A1:C1"], "A1:B3", Down),
        (&["A1:A2"], "A3", Down),
        (&["A2:A3"], "A2", Down),
        (&["A2:B3"], "A2:B2", Down),
        (&["A1:B1", "C1:E1"], "A1:E1", Right),
    ];
    for (merges, range, direction) in cases {
        let cells = [("A1", "=H1")];
        let (session, done) = fill_merged(merges, &cells, range, *direction);
        let err = done.expect_err(&format!("{merges:?} {range} must be refused"));
        assert!(
            err.contains("merged cells need to be the same size"),
            "{err}"
        );
        let (before, _) = fill_merged(merges, &cells, "A1:A1", Down);
        assert_eq!(describe(&session), describe(&before), "{merges:?} {range}");
    }
}
