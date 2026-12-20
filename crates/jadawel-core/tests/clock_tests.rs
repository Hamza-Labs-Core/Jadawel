use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jadawel_core::clock::{CalcClock, CivilDate, ClockError};
use jadawel_core::formula::{
    evaluate_formula_str_with_clock, recalculate_workbook_with_clock,
    recalculate_workbook_with_date_and_clock, EvalLimits,
};
use jadawel_core::model::{Cell, CellError, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::{EditSession, JadawelError};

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
