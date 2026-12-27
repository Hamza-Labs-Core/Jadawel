// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    edit::series::{Mode, Series, Unit},
    model::MergedRange,
    parse_bytes, write_xlsx, CellValue, EditSession, SecurityLimits,
};

fn spec(mode: Mode) -> Series<'static> {
    Series {
        rows: false,
        mode,
        step: 1.,
        stop: None,
        friday_weekend: false,
        lists: "",
        seeds: None,
    }
}
fn sheet(seeds: &[&str]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (i, seed) in seeds.iter().enumerate() {
        s.set_cell_input(0, i as u32, 0, seed).unwrap();
    }
    s
}
fn down(s: &mut EditSession, end: u32, options: &Series<'_>) {
    s.fill_series(0, MergedRange::clamped(0, 0, end, 0), options)
        .unwrap();
}
fn shown(s: &EditSession, r: u32) -> String {
    s.workbook().sheets[0].formatted_cell_text(r, 0, s.workbook())
}

#[test]
fn named_cycles_and_digits_survive_xlsx_as_values() {
    for (start, end, expected) in [
        ("January", 11, "December"),
        ("يناير", 11, "ديسمبر"),
        ("محرم", 11, "ذو الحجة"),
        ("Dec", 1, "Jan"),
        ("السبت", 2, "الإثنين"),
        ("Fri", 2, "Sun"),
        ("مرحلة ٠٩", 1, "مرحلة ١٠"),
        ("٥", 2, "٧"),
        ("Gold", 1, "Silver"),
    ] {
        let mut s = sheet(&[start]);
        down(
            &mut s,
            end,
            &Series {
                lists: "A,B;Gold,Silver",
                ..spec(Mode::Auto)
            },
        );
        assert_eq!(shown(&s, end), expected);
        let bytes = write_xlsx(s.workbook()).unwrap();
        let wb = parse_bytes(&bytes, Some("series.xlsx"), &SecurityLimits::default()).unwrap();
        assert_eq!(wb.sheets[0].formatted_cell_text(end, 0, &wb), expected);
        assert!(wb.sheets[0].get_cell(end, 0).unwrap().formula.is_none());
        assert!(s.undo());
        assert!(s.workbook().sheets[0].get_cell(1, 0).is_none());
        assert!(s.redo());
        assert_eq!(shown(&s, end), expected);
    }
}
#[test]
fn date_steps_use_the_original_anchor_and_both_weekends() {
    let mut months = sheet(&["2024-01-31", "2024-02-29"]);
    down(&mut months, 2, &spec(Mode::Auto));
    assert_eq!(shown(&months, 2), "2024-03-31");
    for (start, unit, friday, end, expected) in [
        ("2024-01-31", Unit::Month, false, 1, "2024-02-29"),
        ("2024-01-31", Unit::Month, false, 2, "2024-03-31"),
        ("2023-02-28", Unit::Month, false, 1, "2023-03-31"),
        ("2024-02-29", Unit::Year, false, 1, "2025-02-28"),
        ("2024-02-29", Unit::Day, false, 1, "2024-03-01"),
        ("2024-02-29", Unit::WorkingDay, true, 1, "2024-03-03"),
        ("2024-02-29", Unit::WorkingDay, false, 2, "2024-03-04"),
    ] {
        let mut s = sheet(&[start]);
        down(
            &mut s,
            end,
            &Series {
                friday_weekend: friday,
                ..spec(Mode::Date(unit))
            },
        );
        assert_eq!(shown(&s, end), expected);
    }
}
#[test]
fn stop_leaves_the_tail_alone_and_growth_works_across() {
    let mut s = sheet(&["10", "0", "0", "91"]);
    down(
        &mut s,
        3,
        &Series {
            step: -2.,
            stop: Some(6.),
            ..spec(Mode::Linear)
        },
    );
    assert_eq!(shown(&s, 2), "6");
    assert_eq!(shown(&s, 3), "91");
    s.fill_series(
        0,
        MergedRange::clamped(0, 0, 0, 3),
        &Series {
            rows: true,
            step: 2.,
            ..spec(Mode::Growth)
        },
    )
    .unwrap();
    assert_eq!(
        s.workbook().sheets[0].get_cell(0, 3).unwrap().value,
        CellValue::Number(80.)
    );
}
#[test]
fn regression_uses_every_seed_and_rejects_invalid_logs_atomically() {
    for (mode, seeds, expected) in [
        (Mode::Trend, ["1", "5", "5"], 23. / 3.),
        (Mode::Exponential, ["1", "8", "16"], 2f64.powf(19. / 3.)),
        (Mode::Auto, ["1", "3", "5"], 7.),
    ] {
        let mut s = sheet(&seeds);
        down(&mut s, 3, &spec(mode));
        let CellValue::Number(x) = s.workbook().sheets[0].get_cell(3, 0).unwrap().value else {
            panic!()
        };
        assert!((x - expected).abs() < 1e-9);
    }
    let mut s = sheet(&["1", "0"]);
    let rev = s.revision();
    assert!(s
        .fill_series(
            0,
            MergedRange::clamped(0, 0, 2, 0),
            &spec(Mode::Exponential)
        )
        .is_err());
    assert_eq!(s.revision(), rev);
}

#[test]
fn validation_trial_restores_series_cells_and_history() {
    let mut s = sheet(&["January"]);
    let area = MergedRange::clamped(0, 0, 11, 0);
    let before = s.revision();
    s.try_entries(0, |trial| {
        trial.fill_series(0, area, &spec(Mode::Auto))?;
        Ok(vec![area])
    })
    .unwrap();
    assert_eq!(s.revision(), before);
    assert_eq!(shown(&s, 0), "January");
    assert!(s.workbook().sheets[0].get_cell(11, 0).is_none());
    assert!(s.undo());
    assert!(s.workbook().sheets[0].get_cell(0, 0).is_none());
}
