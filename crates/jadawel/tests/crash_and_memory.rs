// SPDX-License-Identifier: MPL-2.0
//! End-to-end crash detection and OS memory-range gate for both debug and release builds.
//!
//! Verifies that:
//! 1. The real `jadawel` binary starts, creates, exports, and headless-renders bilingual
//!    multi-thousand-row workbooks across all open and Office formats with exit code 0 and
//!    zero panics, aborts, or signals.
//! 2. The headless `jadawel-slint` editor opens, edits, recalculates formulas, runs Power
//!    Query transforms, and saves across repeated cycles while staying strictly within OS
//!    resident/peak memory bounds and bounded cycle-to-cycle growth.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::write::{write_delimited, CsvExportOptions};
use jadawel_core::{
    parse_file, write_fods, write_markdown, write_ods, write_ots, write_xlsx,
    MarkdownExportOptions, SecurityLimits,
};
use jadawel_slint::{open_editor_file, EditAction, JadawelEditor};
use maktab_kit::settings;
use maktab_kit::shared::{Choices, Language, Theme};
use slint::{ComponentHandle, LogicalSize};

const EXE: &str = env!("CARGO_BIN_EXE_jadawel");
const MIB: u64 = 1024 * 1024;
const WORKBOOK_ROWS: u32 = 2_000;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("jadawel-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_jadawel<I, S>(args: I, env_root: &Path) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let temp = env_root.join("tmp");
    let data = env_root.join("data");
    let _ = fs::create_dir_all(&temp);
    let _ = fs::create_dir_all(&data);
    let mut cmd = Command::new(EXE);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in ["TMPDIR", "TEMP", "TMP"] {
        cmd.env(var, &temp);
    }
    for var in [
        "LOCALAPPDATA",
        "APPDATA",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "HOME",
    ] {
        cmd.env(var, &data);
    }
    let mut child = cmd.spawn().expect("failed to spawn jadawel binary");
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            panic!("jadawel binary timed out (hung or opened blocking dialog)");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn assert_clean_exit(output: &Output, context: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{context}: non-zero exit status {:?}; stderr={stderr}",
        output.status
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "{context}: expected exit code 0 (possible signal/abort), got {:?}; stderr={stderr}",
        output.status
    );
    assert!(
        !stderr.contains("panicked at") && !stderr.contains("overflow"),
        "{context}: unexpected panic/overflow in stderr: {stderr}"
    );
}

/// Builds a bilingual English & Arabic multi-thousand-row workbook with formulas.
fn build_bilingual_workbook(rows: u32, rtl: bool) -> Workbook {
    let mut wb = Workbook::new("ledger.xlsx", SourceFormat::Xlsx);
    let mut sheet = Sheet::new(if rtl { "المبيعات" } else { "Sales" });
    sheet.right_to_left = rtl;

    let headers = ["Item", "البند", "Qty", "Price", "Total", "Flag"];
    for (c, header) in headers.iter().enumerate() {
        sheet.set_cell(
            0,
            c as u32,
            Cell {
                value: CellValue::text(*header),
                ..Default::default()
            },
        );
    }

    for r in 1..=rows {
        let qty = ((r % 25) + 1) as f64;
        let price = ((r % 40) + 5) as f64;
        let excel_row = r + 1;
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::text(format!("SKU-{r:04}")),
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            1,
            Cell {
                value: CellValue::text(format!("صنف-{r}")),
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            2,
            Cell {
                value: CellValue::Number(qty),
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            3,
            Cell {
                value: CellValue::Number(price),
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            4,
            Cell {
                value: CellValue::Number(qty * price),
                formula: Some(Arc::from(format!("C{excel_row}*D{excel_row}"))),
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            5,
            Cell {
                value: CellValue::text(if qty > 10.0 { "HIGH" } else { "STD" }),
                formula: Some(Arc::from(format!(r#"IF(C{excel_row}>10,"HIGH","STD")"#))),
                ..Default::default()
            },
        );
    }

    let summary_row = rows + 1;
    let last_data_excel_row = rows + 1;
    sheet.set_cell(
        summary_row,
        0,
        Cell {
            value: CellValue::text("TOTAL"),
            ..Default::default()
        },
    );
    sheet.set_cell(
        summary_row,
        4,
        Cell {
            value: CellValue::Empty,
            formula: Some(Arc::from(format!("SUM(E2:E{last_data_excel_row})"))),
            ..Default::default()
        },
    );
    wb.sheets.push(sheet);
    recalculate_workbook(&mut wb, &EvalLimits::default()).expect("initial workbook recalc");
    wb
}

#[cfg(target_os = "linux")]
fn read_proc_status_kib(key: &str) -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(kib.saturating_mul(1024));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn sample_rss_bytes() -> (u64, u64) {
    let current = read_proc_status_kib("VmRSS:").expect("read VmRSS from /proc/self/status");
    let peak = read_proc_status_kib("VmHWM:").unwrap_or(current);
    (current, peak.max(current))
}

#[cfg(target_os = "macos")]
fn sample_rss_bytes() -> (u64, u64) {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("run ps for macOS RSS");
    assert!(out.status.success(), "ps failed: {out:?}");
    let kib = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .expect("parse macOS ps rss KiB");
    let bytes = kib.saturating_mul(1024);
    (bytes, bytes)
}

#[cfg(windows)]
fn sample_rss_bytes() -> (u64, u64) {
    let out = Command::new("tasklist")
        .args([
            "/FI",
            &format!("PID eq {}", std::process::id()),
            "/FO",
            "CSV",
            "/NH",
        ])
        .output()
        .expect("run tasklist for Windows working set");
    assert!(out.status.success(), "tasklist failed: {out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .find(|l| !l.trim().is_empty())
        .expect("non-empty tasklist output");
    let mem_field = line
        .rsplit("\",\"")
        .next()
        .expect("memory column in tasklist CSV");
    let digits: String = mem_field.chars().filter(char::is_ascii_digit).collect();
    let kib = digits
        .parse::<u64>()
        .unwrap_or_else(|e| panic!("parse tasklist memory {mem_field:?}: {e}"));
    let bytes = kib.saturating_mul(1024);
    (bytes, bytes)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn sample_rss_bytes() -> (u64, u64) {
    (MIB, MIB)
}

fn init_headless_platform() {
    thread_local!(static INIT: () = i_slint_backend_testing::init_no_event_loop());
    INIT.with(|()| ());
}

#[test]
fn real_binary_cli_formats_and_render_without_crash() {
    let dir = TempDir::new("crash-cli");
    let env_root = dir.path().join("env");

    // 1. `jadawel new` across all open and Office formats in both RTL (Arabic) and LTR (English).
    for (ext, expected_fmt, flag) in [
        ("xlsx", SourceFormat::Xlsx, "--rtl"),
        ("ods", SourceFormat::Ods, "--rtl"),
        ("ots", SourceFormat::Ots, "--ltr"),
        ("fods", SourceFormat::Fods, "--rtl"),
        ("csv", SourceFormat::Csv, "--ltr"),
        ("tsv", SourceFormat::Tsv, "--ltr"),
        ("md", SourceFormat::Markdown, "--rtl"),
    ] {
        let out_path = dir.path().join(format!("blank.{ext}"));
        let output = run_jadawel(
            [
                OsStr::new("new"),
                OsStr::new(flag),
                OsStr::new("--force"),
                out_path.as_os_str(),
            ],
            &env_root,
        );
        assert_clean_exit(&output, &format!("jadawel new {ext}"));
        assert!(out_path.exists(), "missing blank.{ext}");
        if ext != "md" {
            let wb = parse_file(&out_path, &SecurityLimits::default())
                .unwrap_or_else(|e| panic!("reopen blank.{ext}: {e}"));
            assert_eq!(wb.source_format, expected_fmt, "blank.{ext}");
        }
    }

    // 2. Real binary `jadawel export` + `--render-png` on a 2,000-row bilingual workbook.
    let source = dir.path().join("source.xlsx");
    let wb = build_bilingual_workbook(WORKBOOK_ROWS, true);
    let expected_total = wb.sheets[0]
        .get_cell(WORKBOOK_ROWS + 1, 4)
        .expect("summary total cell")
        .value
        .clone();
    fs::write(&source, write_xlsx(&wb).unwrap()).unwrap();

    for (fmt, ext, expected_fmt) in [
        ("xlsx", "xlsx", SourceFormat::Xlsx),
        ("ods", "ods", SourceFormat::Ods),
        ("ots", "ots", SourceFormat::Ots),
        ("fods", "fods", SourceFormat::Fods),
        ("csv", "csv", SourceFormat::Csv),
        ("tsv", "tsv", SourceFormat::Tsv),
        ("md", "md", SourceFormat::Markdown),
    ] {
        let out_path = dir.path().join(format!("exported.{ext}"));
        let output = run_jadawel(
            [
                OsStr::new("export"),
                OsStr::new(&format!("--format={fmt}")),
                OsStr::new("--force"),
                source.as_os_str(),
                OsStr::new("-o"),
                out_path.as_os_str(),
            ],
            &env_root,
        );
        assert_clean_exit(&output, &format!("jadawel export --format={fmt}"));
        let reopened = parse_file(&out_path, &SecurityLimits::default())
            .unwrap_or_else(|e| panic!("reopen exported.{ext}: {e}"));
        assert_eq!(reopened.source_format, expected_fmt, "exported.{ext}");
        assert_eq!(
            reopened.sheets[0]
                .get_cell(1, 1)
                .unwrap()
                .value
                .to_plain_string(),
            "صنف-1",
            "exported.{ext}"
        );
        assert_eq!(
            reopened.sheets[0]
                .get_cell(WORKBOOK_ROWS + 1, 4)
                .unwrap()
                .value,
            expected_total,
            "summary total mismatch in exported.{ext}"
        );
    }

    // 3. Real headless PNG render via `--render-png` must exit 0 and emit a valid PNG header.
    let png_out = dir.path().join("preview.png");
    let render_out = run_jadawel(
        [
            source.as_os_str(),
            OsStr::new("--render-png"),
            png_out.as_os_str(),
        ],
        &env_root,
    );
    assert_clean_exit(&render_out, "jadawel --render-png");
    let png_bytes = fs::read(&png_out).expect("read rendered PNG");
    assert!(
        png_bytes.len() > 100 && png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "invalid PNG output ({} bytes)",
        png_bytes.len()
    );
}

#[test]
fn headless_editor_open_formula_power_query_save_and_memory_range() {
    init_headless_platform();
    settings::start_in(
        None,
        Choices {
            language: Some(Language::English),
            theme: Some(Theme::Light),
            ..Choices::default()
        },
    );
    jadawel_slint::format_pref::use_store_in(None);

    let dir = TempDir::new("crash-mem");
    let wb_en = build_bilingual_workbook(WORKBOOK_ROWS, false);
    let wb_ar = build_bilingual_workbook(WORKBOOK_ROWS, true);

    // Prepare multi-thousand-row inputs across open & Office formats.
    let seed_files = [
        ("ledger.xlsx", write_xlsx(&wb_en).unwrap()),
        ("ledger.ods", write_ods(&wb_ar).unwrap()),
        ("ledger.fods", write_fods(&wb_en).unwrap()),
        ("ledger.ots", write_ots(&wb_ar).unwrap()),
        (
            "ledger.csv",
            write_delimited(&wb_en, 0, CsvExportOptions::default()).unwrap(),
        ),
        (
            "ledger.tsv",
            write_delimited(
                &wb_ar,
                0,
                CsvExportOptions {
                    delimiter: b'\t',
                    ..Default::default()
                },
            )
            .unwrap(),
        ),
        (
            "ledger.md",
            write_markdown(&wb_en, 0, MarkdownExportOptions::default()).unwrap(),
        ),
    ];
    let mut paths = Vec::with_capacity(seed_files.len());
    for (name, bytes) in seed_files {
        let p = dir.path().join(name);
        fs::write(&p, bytes).unwrap();
        paths.push(p);
    }

    // Power Query source file (500 rows) for live FilterRows transform in the editor.
    let pq_wb = build_bilingual_workbook(500, false);
    let pq_source = dir.path().join("pq-source.fods");
    fs::write(&pq_source, write_fods(&pq_wb).unwrap()).unwrap();
    let pq_cmd = format!(
        r#"{}||[{{"FilterRows":{{"column":"Qty","op":"Greater","value":"20"}}}}]"#,
        pq_source.display()
    );

    let (baseline_rss, mut peak_rss) = sample_rss_bytes();
    let mut first_cycle_rss = 0u64;
    let mut final_rss = baseline_rss;

    // Exercise repeated open -> edit -> recalculate -> native save -> Power Query -> Save As -> drop.
    for (cycle, path) in paths.iter().enumerate() {
        let rtl = !cycle.is_multiple_of(2);
        let ui = JadawelEditor::new().unwrap();
        ui.set_ui_rtl(rtl);
        open_editor_file(&ui, path.clone())
            .unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
        ui.window().set_size(LogicalSize::new(1360., 840.));
        ui.show().unwrap();
        ui.invoke_focus_grid();

        // Live edit + commit + formula recalculation + native in-place save.
        ui.set_draft(if rtl { "تحديث" } else { "Updated" }.into());
        assert!(
            ui.invoke_action(EditAction::Commit, 0),
            "commit on {}: {}",
            path.display(),
            ui.get_message()
        );
        ui.invoke_quick_save(false);
        assert!(
            ui.get_message().is_empty(),
            "native save on {}: {}",
            path.display(),
            ui.get_message()
        );
        assert!(
            !ui.get_dirty(),
            "dirty after native save on {}",
            path.display()
        );

        // Power Query transform ingestion inside the live editor.
        assert!(
            ui.invoke_run_query(true, pq_cmd.as_str().into()),
            "Power Query on {}: {}",
            path.display(),
            ui.get_message()
        );

        // Save As to alternating open & Office targets.
        let save_ext = match cycle % 3 {
            0 => "ods",
            1 => "fods",
            _ => "xlsx",
        };
        let copy = dir.path().join(format!("cycle-{cycle}.{save_ext}"));
        ui.set_parameter(copy.to_string_lossy().as_ref().into());
        assert!(
            ui.invoke_action(EditAction::Save, 0),
            "save as {}: {}",
            copy.display(),
            ui.get_message()
        );
        assert!(copy.exists(), "missing saved file {}", copy.display());

        ui.hide().unwrap();
        drop(ui);

        let (cur, p) = sample_rss_bytes();
        peak_rss = peak_rss.max(p).max(cur);
        if cycle == 0 {
            first_cycle_rss = cur;
        }
        final_rss = cur;
    }

    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let os = std::env::consts::OS;
    let max_peak_mib: u64 = if cfg!(debug_assertions) { 350 } else { 250 };
    let max_cycle_growth_mib: u64 = if cfg!(debug_assertions) { 96 } else { 64 };

    let baseline_mib = baseline_rss as f64 / MIB as f64;
    let peak_mib = peak_rss as f64 / MIB as f64;
    let final_mib = final_rss as f64 / MIB as f64;
    let delta_bytes = final_rss.saturating_sub(first_cycle_rss);
    let delta_signed_mib = (final_rss as f64 - first_cycle_rss as f64) / MIB as f64;

    println!(
        "JADAWEL_MEMORY_REPORT | profile={profile} | os={os} | baseline={baseline_mib:.1} MiB | peak={peak_mib:.1} MiB | final={final_mib:.1} MiB | cycle_delta={delta_signed_mib:+.1} MiB | limit={max_peak_mib} MiB"
    );

    let in_range = peak_rss >= MIB
        && peak_rss <= max_peak_mib * MIB
        && delta_bytes <= max_cycle_growth_mib * MIB;
    let status = if in_range { "PASS" } else { "FAIL" };

    if let Ok(summary_path) = std::env::var("JADAWEL_MEMORY_SUMMARY_FILE") {
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&summary_path)
        {
            let _ = writeln!(
                file,
                "| {profile} | {os} | {baseline_mib:.1} MiB | {peak_mib:.1} MiB | {final_mib:.1} MiB | {delta_signed_mib:+.1} MiB | <= {max_peak_mib} MiB | {status} |"
            );
        }
    }

    assert!(
        peak_rss >= MIB,
        "peak RSS {peak_rss} bytes is unexpectedly below 1 MiB (measurement failure)"
    );
    assert!(
        peak_rss <= max_peak_mib * MIB,
        "peak RSS {peak_mib:.1} MiB exceeded {profile} budget <= {max_peak_mib} MiB on {os}"
    );
    assert!(
        delta_bytes <= max_cycle_growth_mib * MIB,
        "RSS grew by {delta_signed_mib:+.1} MiB across repeated workbook cycles (limit <= {max_cycle_growth_mib} MiB)"
    );
}
