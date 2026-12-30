// A GUI program on Windows: starting it from the Start menu opens no console
// window. `console` keeps the command line and the errors working.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod logs;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

use maktab_kit::console;

use slint::ComponentHandle;
use tracing::{error, info};

use jadawel_core::edit::EditSession;
use jadawel_core::layout::Viewport;
use jadawel_core::logging::{init_file_logging, WorkerGuard};
use jadawel_core::write::{
    save_xlsx_atomic, write_bytes_atomic, write_delimited, write_markdown, CsvExportOptions,
    MarkdownExportOptions,
};
use jadawel_core::{parse_file, write_fods, write_ods, write_ots, SecurityLimits};
use jadawel_render::{RenderTheme, Renderer};
use jadawel_slint::demo_workbook;
use jadawel_slint::reopen::{start_window, Opening};
use jadawel_slint::shared;
use jadawel_slint::update::default_update_config;

/// The name of the app, for the title of a message box.
const APP: &str = "Jadawel · جداول";

const NEW_USAGE: &str =
    "usage: jadawel new [--format=xlsx|ods|ots|fods|csv|tsv|md] [--rtl|--ltr] [--force] <output>";
const EXPORT_USAGE: &str =
    "usage: jadawel export [--format=xlsx|ods|ots|fods|csv|tsv|md|pdf] [--sheet N] [--force] [--allow-partial] <input> -o <out>";

fn run_cli_new(args: &[String]) -> Result<(), String> {
    let mut rtl = false;
    let mut force = false;
    let mut format: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{NEW_USAGE}");
                return Ok(());
            }
            "--rtl" => rtl = true,
            "--ltr" => rtl = false,
            "--force" => force = true,
            "--format" => {
                i += 1;
                let v = args
                    .get(i)
                    .filter(|s| !s.starts_with('-'))
                    .cloned()
                    .ok_or_else(|| {
                        "missing value for --format (xlsx|ods|ots|fods|csv|tsv|md)".to_string()
                    })?;
                format = Some(v);
            }
            s if s.strip_prefix("--format=").is_some() => {
                if let Some(v) = s.strip_prefix("--format=") {
                    format = Some(v.to_string());
                }
            }
            s if s.starts_with('-') => return Err(NEW_USAGE.to_string()),
            other if out.is_none() => out = Some(PathBuf::from(other)),
            _ => return Err(NEW_USAGE.to_string()),
        }
        i += 1;
    }
    let out = out.ok_or_else(|| NEW_USAGE.to_string())?;
    let inferred = out
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let fmt = format
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| match inferred.as_deref() {
            Some(ext @ ("ods" | "ots" | "fods" | "csv" | "tsv" | "md" | "markdown")) => {
                ext.to_string()
            }
            _ => "xlsx".to_string(),
        });
    let session = EditSession::new_blank(rtl);
    let wb = session.workbook();
    let result = match fmt.as_str() {
        "xlsx" => save_xlsx_atomic(wb, &out, None, force).map_err(|e| e.to_string()),
        "ods" => {
            let bytes = write_ods(wb).map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &out, None, force).map_err(|e| e.to_string())
        }
        "ots" => {
            let bytes = write_ots(wb).map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &out, None, force).map_err(|e| e.to_string())
        }
        "fods" => {
            let bytes = write_fods(wb).map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &out, None, force).map_err(|e| e.to_string())
        }
        "csv" => {
            let bytes = write_delimited(
                wb,
                0,
                CsvExportOptions {
                    delimiter: b',',
                    utf8_bom: true,
                    neutralize_formula_injection: true,
                    ..Default::default()
                },
            )
            .map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &out, None, force).map_err(|e| e.to_string())
        }
        "tsv" => {
            let bytes = write_delimited(
                wb,
                0,
                CsvExportOptions {
                    delimiter: b'\t',
                    utf8_bom: true,
                    neutralize_formula_injection: true,
                    ..Default::default()
                },
            )
            .map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &out, None, force).map_err(|e| e.to_string())
        }
        "md" | "markdown" => {
            let bytes = write_markdown(wb, 0, MarkdownExportOptions::default())
                .map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &out, None, force).map_err(|e| e.to_string())
        }
        _ => Err(
            "unsupported --format value (expected xlsx, ods, ots, fods, csv, tsv, or md)"
                .to_string(),
        ),
    };
    info!(format = %fmt, rtl, ok = result.is_ok(), "created new spreadsheet via CLI");
    result
}

fn run_cli_export(args: &[String]) -> Result<(), String> {
    let mut format: Option<String> = None;
    let mut sheet_idx: Option<usize> = None;
    let mut force = false;
    let mut allow_partial = false;
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{EXPORT_USAGE}");
                return Ok(());
            }
            "--format" => {
                i += 1;
                let v = args
                    .get(i)
                    .filter(|s| !s.starts_with('-'))
                    .cloned()
                    .ok_or_else(|| {
                        "missing value for --format (xlsx|ods|ots|fods|csv|tsv|md|pdf)".to_string()
                    })?;
                format = Some(v);
            }
            s if s.strip_prefix("--format=").is_some() => {
                if let Some(v) = s.strip_prefix("--format=") {
                    format = Some(v.to_string());
                }
            }
            "--sheet" => {
                i += 1;
                let idx = args
                    .get(i)
                    .and_then(|v| v.parse::<usize>().ok())
                    .ok_or_else(|| "invalid --sheet index".to_string())?;
                sheet_idx = Some(idx);
            }
            "--force" => force = true,
            "--allow-partial" => allow_partial = true,
            "-o" | "--output" => {
                i += 1;
                let v = args
                    .get(i)
                    .filter(|s| !s.starts_with('-'))
                    .ok_or_else(|| "missing value for -o/--output".to_string())?;
                output = Some(PathBuf::from(v));
            }
            s if s.starts_with('-') => return Err(EXPORT_USAGE.to_string()),
            other if input.is_none() => input = Some(PathBuf::from(other)),
            _ => return Err(EXPORT_USAGE.to_string()),
        }
        i += 1;
    }
    let input = input.ok_or_else(|| EXPORT_USAGE.to_string())?;
    let output = output.ok_or_else(|| "missing required -o <out> path".to_string())?;
    let inferred = output
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let fmt = format
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| match inferred.as_deref() {
            Some(
                ext @ ("xlsx" | "ods" | "ots" | "fods" | "csv" | "tsv" | "md" | "markdown" | "pdf"),
            ) => ext.to_string(),
            _ => "csv".to_string(),
        });
    let wb = parse_file(&input, &SecurityLimits::desktop()).map_err(|e| e.to_string())?;
    let sheets = wb.sheets.len();
    let result = match fmt.as_str() {
        "xlsx" | "ods" | "ots" | "fods" => {
            if sheet_idx.is_some() {
                return Err(format!(
                    "--sheet is only valid for csv/tsv/md/pdf export ({fmt} exports all sheets)"
                ));
            }
            if allow_partial {
                return Err(format!(
                    "--allow-partial is only supported for csv/tsv/md/pdf export ({fmt} refuses truncated workbooks)"
                ));
            }
            match fmt.as_str() {
                "xlsx" => {
                    save_xlsx_atomic(&wb, &output, Some(&input), force).map_err(|e| e.to_string())
                }
                "ods" => {
                    let bytes = write_ods(&wb).map_err(|e| e.to_string())?;
                    write_bytes_atomic(&bytes, &output, Some(&input), force)
                        .map_err(|e| e.to_string())
                }
                "ots" => {
                    let bytes = write_ots(&wb).map_err(|e| e.to_string())?;
                    write_bytes_atomic(&bytes, &output, Some(&input), force)
                        .map_err(|e| e.to_string())
                }
                "fods" => {
                    let bytes = write_fods(&wb).map_err(|e| e.to_string())?;
                    write_bytes_atomic(&bytes, &output, Some(&input), force)
                        .map_err(|e| e.to_string())
                }
                _ => unreachable!(),
            }
        }
        "pdf" => {
            let title = input.file_stem().unwrap_or_default().to_string_lossy();
            if sheet_idx.is_some_and(|i| i >= wb.sheets.len()) {
                return Err("invalid --sheet index".to_string());
            }
            // Without a sheet, every sheet of the workbook.
            let (job, notes) =
                jadawel_slint::print::export_from(wb, sheet_idx, &title, Some(&input))
                    .map_err(|e| e.to_string())?;
            for note in notes.words(false) {
                eprintln!("warning: {note}");
            }
            if job.partial && !allow_partial {
                return Err("part of the workbook cannot be drawn; use --allow-partial".to_string());
            }
            write_bytes_atomic(&job.pdf, &output, Some(&input), force).map_err(|e| e.to_string())
        }
        "csv" => {
            let bytes = write_delimited(
                &wb,
                sheet_idx.unwrap_or(0),
                CsvExportOptions {
                    delimiter: b',',
                    utf8_bom: true,
                    neutralize_formula_injection: true,
                    allow_partial,
                    ..CsvExportOptions::for_workbook(&wb)
                },
            )
            .map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &output, Some(&input), force).map_err(|e| e.to_string())
        }
        "tsv" => {
            let bytes = write_delimited(
                &wb,
                sheet_idx.unwrap_or(0),
                CsvExportOptions {
                    delimiter: b'\t',
                    utf8_bom: true,
                    neutralize_formula_injection: true,
                    allow_partial,
                    ..CsvExportOptions::for_workbook(&wb)
                },
            )
            .map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &output, Some(&input), force).map_err(|e| e.to_string())
        }
        "md" | "markdown" => {
            let bytes = write_markdown(
                &wb,
                sheet_idx.unwrap_or(0),
                MarkdownExportOptions {
                    allow_partial,
                    ..MarkdownExportOptions::for_workbook(&wb)
                },
            )
            .map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &output, Some(&input), force).map_err(|e| e.to_string())
        }
        _ => Err(
            "unsupported --format value (expected xlsx, ods, ots, fods, csv, tsv, md, or pdf)"
                .to_string(),
        ),
    };
    info!(format = %fmt, sheets, ok = result.is_ok(), "exported spreadsheet via CLI");
    result
}

const EDIT_USAGE: &str =
    "usage: jadawel edit [FILE] [--rtl|--ltr] [--dark] [--csv-comma] [--sheet N]";
const HELP: &str = "Jadawel (جداول) — Arabic-native spreadsheet editor

USAGE:
  jadawel [FILE.xlsx|FILE.ods|FILE.fods|FILE.ots|FILE.csv|FILE.tsv|FILE.md] [--rtl|--ltr] [--dark] [--csv-comma] [--sheet N]
  jadawel [FILE] --render-png OUT.png [--sheet N] [--dark]
  jadawel new [--format=xlsx|ods|ots|fods|csv|tsv|md] [--rtl|--ltr] [--force] <OUT>
  jadawel export [--format=xlsx|ods|ots|fods|csv|tsv|md|pdf] [--sheet N] [--force] [--allow-partial] <IN> -o <OUT>

--allow-partial writes a CSV, TSV, Markdown or PDF file also when part of the
workbook is missing in it: a workbook that is too large to load, or shapes that a
PDF cannot show.

Without a file, Jadawel opens a blank workbook. `jadawel edit [FILE]` does the same.
Language and theme are in Settings, for all Maktab apps that use the shared Settings. --rtl (Arabic), --ltr (English)
and --dark count for this start only.";

/// What the app was started with: the shortcut passes nothing, and a file
/// opened from the desktop comes as its path.
#[derive(Default)]
struct Start {
    opening: Opening,
    render_out: Option<PathBuf>,
}

impl Start {
    /// `None` when help was asked for. Only the terminal types `edit`, so only
    /// there a wrong argument is an error of usage; anything else is a file.
    fn parse(args: &[String]) -> Result<Option<Self>, String> {
        let strict = matches!(args.first().map(String::as_str), Some("edit" | "--edit"));
        let mut start = Self::default();
        let mut args = args.iter().skip(usize::from(strict));
        while let Some(arg) = args.next() {
            let mut value = args.clone();
            match arg.as_str() {
                "--dark" => start.opening.dark = true,
                "--import-text" => start.opening.import_text = true,
                "--csv-comma" => start.opening.csv_comma = true,
                "--rtl" => start.opening.rtl = Some(true),
                "--ltr" => start.opening.rtl = Some(false),
                "--help" | "-h" => return Ok(None),
                "--template" if strict => {
                    let index = args
                        .next()
                        .and_then(|v| v.parse::<usize>().ok())
                        .ok_or(EDIT_USAGE)?;
                    start.opening.template = Some(
                        *jadawel_core::templates::Template::ALL
                            .get(index)
                            .ok_or(EDIT_USAGE)?,
                    );
                }
                "--sheet" => {
                    if let Some(index) = value.next().and_then(|v| v.parse().ok()) {
                        start.opening.sheet = Some(index);
                        args = value;
                    } else if strict {
                        return Err(EDIT_USAGE.into());
                    }
                }
                "--render-png" if !strict => {
                    if let Some(out) = value.next() {
                        start.render_out = Some(out.into());
                        args = value;
                    }
                }
                name if strict && (name.starts_with('-') || start.opening.file.is_some()) => {
                    return Err(EDIT_USAGE.into())
                }
                name => start.opening.file = Some(name.into()),
            }
        }
        if start.opening.file.is_some() && start.opening.template.is_some() {
            return Err(EDIT_USAGE.into());
        }
        Ok(Some(start))
    }

    /// Headless PNG export (for quick thumbnail / screenshot generation).
    fn render(&self, out: &Path) -> Result<(), String> {
        let workbook = self.opening.load()?.unwrap_or_else(demo_workbook);
        let vp = Viewport {
            width: 1024.0,
            height: 600.0,
            ..Default::default()
        };
        let theme = if self.opening.dark {
            RenderTheme::dark()
        } else {
            RenderTheme::light()
        };
        let png = Renderer::new()
            .render_sheet_png(&workbook, self.opening.sheet.unwrap_or(0), &vp, &theme, 1.5)
            .map_err(|e| format!("Render error: {e}"))?;
        std::fs::write(out, png).map_err(|e| format!("Failed to write {}: {e}", out.display()))?;
        info!("rendered PNG successfully");
        Ok(())
    }
}

/// Writes what is left of the log to its file when it is dropped.
static LOG: Mutex<Option<WorkerGuard>> = Mutex::new(None);

/// Closes the log at the end of `main`.
struct Log;

impl Drop for Log {
    fn drop(&mut self) {
        drop(LOG.lock().unwrap_or_else(|e| e.into_inner()).take());
    }
}

/// Ends the app with an error, once the reason is in the log.
fn fail() -> ! {
    drop(Log);
    std::process::exit(1);
}

/// Ends the app with an error of a terminal command: no window, no message box.
fn fail_command(message: &str) -> ! {
    eprintln!("{message}");
    fail();
}

/// Ends the app with an error of its window.
fn fail_window(message: &str) -> ! {
    error!("could not open the window");
    console::fail(APP, message);
    fail();
}

fn main() -> ExitCode {
    // Attaching the Windows console can replace the inherited Hub pipes.
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(mode) = jadawel_core::hub::Mode::from_args(&args) {
        if !jadawel_core::hub::parent::authenticated() {
            return ExitCode::FAILURE;
        }
        let Some(folder) = jadawel_slint::data::data_folder() else {
            return ExitCode::FAILURE;
        };
        return jadawel_core::hub::run(
            mode,
            &folder,
            std::io::stdin().lock(),
            std::io::stdout().lock(),
        );
    }
    start_app();
    ExitCode::SUCCESS
}

fn start_app() {
    console::attach();
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) =
        logs::folder().and_then(|folder| init_file_logging(&folder, logs::FILE).ok());
    logs::remove_old();
    let _log = Log;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match args.first().map(String::as_str) {
        Some("new") => Some(run_cli_new(&args[1..])),
        Some("export") => Some(run_cli_export(&args[1..])),
        _ => None,
    };
    if let Some(result) = command {
        if let Err(e) = result {
            fail_command(&e);
        }
        return;
    }
    let start = match Start::parse(&args) {
        Ok(Some(start)) => start,
        Ok(None) => {
            println!("{HELP}");
            return;
        }
        Err(e) => fail_window(&e),
    };
    if let Some(out) = &start.render_out {
        if let Err(e) = start.render(out) {
            fail_command(&e);
        }
        return;
    }
    jadawel_slint::region::use_computer_region();
    jadawel_slint::format_pref::use_default_store();
    let copies = jadawel_slint::data::data_folder().map(|folder| folder.join("recovery"));
    jadawel_slint::keep_unsaved_work_in(copies);
    shared::start(&start.opening);
    let window = start_window(&start.opening, args.is_empty(), default_update_config, None)
        .unwrap_or_else(|e| fail_window(&e));
    shared::install(&window);
    jadawel_slint::recent::remember(&window);
    window.set_app_menu(cfg!(target_os = "macos"));
    jadawel_slint::leaving::hear_the_end(&window);
    // The window outlives the terminal the app was started from.
    console::detach();
    let run = window.run();
    jadawel_slint::keep_last_copy(&window);
    if let Err(e) = run {
        fail_window(&format!("The window closed with an error: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_kit::settings;
    use maktab_kit::shared::{Choices, Language, Theme};

    #[test]
    fn cli_new_and_export_roundtrip() {
        let dir = std::env::temp_dir().join(format!("jadawel-cli-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let xlsx = dir.join("arabic.xlsx");
        let csv = dir.join("arabic.csv");
        let _ = std::fs::remove_file(&xlsx);
        let _ = std::fs::remove_file(&csv);
        // Unknown flag rejected cleanly.
        assert!(run_cli_new(&["--bad-flag".into(), xlsx.to_string_lossy().into_owned()]).is_err());
        run_cli_new(&["--rtl".into(), xlsx.to_string_lossy().into_owned()]).unwrap();
        // Refuses overwrite without --force.
        assert!(run_cli_new(&[xlsx.to_string_lossy().into_owned()]).is_err());
        // Refuses to clobber input workbook even with --force.
        assert!(run_cli_export(&[
            "--format=csv".into(),
            "--force".into(),
            xlsx.to_string_lossy().into_owned(),
            "-o".into(),
            xlsx.to_string_lossy().into_owned(),
        ])
        .is_err());
        run_cli_export(&[
            "--format=csv".into(),
            xlsx.to_string_lossy().into_owned(),
            "-o".into(),
            csv.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let csv_bytes = std::fs::read(&csv).unwrap();
        assert!(csv_bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let _ = std::fs::remove_file(&xlsx);
        let _ = std::fs::remove_file(&csv);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn cli_exports_more_cells_than_an_attachment_may_have() {
        let dir = std::env::temp_dir().join(format!("jadawel-large-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("large.csv"), dir.join("large.tsv"));
        std::fs::write(&from, "7\n".repeat(500_001)).unwrap();
        run_cli_export(&[
            "--format=tsv".into(),
            from.to_string_lossy().into_owned(),
            "-o".into(),
            to.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let written = std::fs::read_to_string(&to).unwrap();
        assert_eq!(written.lines().count(), 500_001);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cli_new_and_export_open_document_and_markdown_formats() {
        let dir = std::env::temp_dir().join(format!("jadawel-openfmt-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        for (ext, expected_fmt) in [
            ("ods", SourceFormat::Ods),
            ("ots", SourceFormat::Ots),
            ("fods", SourceFormat::Fods),
            ("xlsx", SourceFormat::Xlsx),
        ] {
            let out = dir.join(format!("new.{ext}"));
            run_cli_new(&["--rtl".into(), out.to_string_lossy().into_owned()]).unwrap();
            let wb = parse_file(&out, &SecurityLimits::desktop()).unwrap();
            assert_eq!(wb.source_format, expected_fmt, "new.{ext}");
            assert!(wb.sheets[0].right_to_left, "new.{ext}");
        }

        // Export populated workbook to ods, ots, fods, csv, tsv, and md.
        let src = dir.join("source.xlsx");
        let mut s = EditSession::new_blank(true);
        s.set_cell_input(0, 0, 0, "المنتج").unwrap();
        s.set_cell_input(0, 0, 1, "الكمية").unwrap();
        s.set_cell_input(0, 1, 0, "تمر").unwrap();
        s.set_cell_input(0, 1, 1, "15").unwrap();
        save_xlsx_atomic(s.workbook(), &src, None, true).unwrap();

        for (fmt, ext, expected_fmt) in [
            ("ods", "ods", SourceFormat::Ods),
            ("ots", "ots", SourceFormat::Ots),
            ("fods", "fods", SourceFormat::Fods),
            ("csv", "csv", SourceFormat::Csv),
            ("tsv", "tsv", SourceFormat::Tsv),
            ("md", "md", SourceFormat::Markdown),
        ] {
            let out = dir.join(format!("exported.{ext}"));
            run_cli_export(&[
                format!("--format={fmt}"),
                src.to_string_lossy().into_owned(),
                "-o".into(),
                out.to_string_lossy().into_owned(),
            ])
            .unwrap();
            let wb = parse_file(&out, &SecurityLimits::desktop()).unwrap();
            assert_eq!(wb.source_format, expected_fmt, "export {fmt}");
            assert_eq!(
                wb.sheets[0].get_cell(1, 0).unwrap().value.to_plain_string(),
                "تمر",
                "export {fmt}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    use jadawel_core::{Cell, CellValue, Sheet, SourceFormat, Workbook};
    use jadawel_slint::{EditAction, JadawelEditor, UpdatePhase};
    use slint::platform::WindowEvent;
    use slint::{ComponentHandle, LogicalSize, Model};

    /// One testing platform per test thread, however many windows it opens.
    fn init_platform() {
        thread_local!(static INIT: () = i_slint_backend_testing::init_no_event_loop());
        INIT.with(|()| ());
    }

    /// Starts the app with these arguments, up to the point where `main` runs
    /// the event loop.
    fn start(args: &[&str]) -> Result<JadawelEditor, String> {
        init_platform();
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let opening = Start::parse(&args)?.expect("not a call for help").opening;
        // On a computer in Arabic, with the choices in memory only.
        settings::start_in(
            None,
            Choices {
                language: Some(Language::Arabic),
                theme: Some(Theme::Light),
                ..Choices::default()
            },
        );
        shared::start(&opening);
        let win = opening.window()?;
        shared::install(&win);
        win.window().set_size(LogicalSize::new(1360., 840.));
        win.show().unwrap();
        Ok(win)
    }

    /// Asking the window to close closes it, with no question about changes.
    fn closes_without_a_question(win: &JadawelEditor) {
        assert!(!win.get_dirty() && !win.get_pending_edit());
        win.window().dispatch_event(WindowEvent::CloseRequested);
        assert_eq!(win.get_dialog(), "");
        assert!(!win.window().is_visible());
    }

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("jadawel-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn file(&self, name: &str, bytes: &[u8]) -> String {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        }
        /// Every file with its bytes and the time it was written.
        fn state(&self) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
            let mut all: Vec<_> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap())
                .map(|e| {
                    let time = e.metadata().unwrap().modified().unwrap();
                    (e.path(), std::fs::read(e.path()).unwrap(), time)
                })
                .collect();
            all.sort();
            all
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn xlsx(folder: &Folder, name: &str, sheets: Vec<Sheet>) -> String {
        let mut book = Workbook::new(name, SourceFormat::Xlsx);
        book.sheets = sheets;
        let path = folder.0.join(name);
        save_xlsx_atomic(&book, &path, None, true).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn sheet(name: &str, rtl: bool, value: &str) -> Sheet {
        let mut sheet = Sheet::new(name);
        sheet.right_to_left = rtl;
        let value = CellValue::Text(value.into());
        sheet.set_cell(
            0,
            0,
            Cell {
                value,
                ..Default::default()
            },
        );
        sheet
    }

    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, content) in files {
            out.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            out.write_all(content.as_bytes()).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    /// An ODS file with one filled cell that has this attribute.
    fn ods(attribute: &str) -> Vec<u8> {
        let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="S"><table:table-row><table:table-cell office:value-type="string" ATTRIBUTE><text:p>first</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#;
        zip(&[
            ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
            ("content.xml", &content.replace("ATTRIBUTE", attribute)),
        ])
    }

    /// The shortcut passes no argument.
    #[test]
    fn a_plain_start_opens_the_editor_on_a_blank_workbook() {
        for args in [&[][..], &["edit"], &["--edit"]] {
            let win = start(args).unwrap();
            assert_eq!(
                (win.get_draft().as_str(), win.get_workbook_path().as_str()),
                ("", "")
            );
            assert_eq!(win.get_sheets().row_count(), 1);
            assert!(!win.get_read_only() && !win.get_on_disk() && !win.get_dark_theme());
            assert!(win.get_ui_rtl() && win.get_grid_has_focus());
            assert_eq!(win.get_update_phase(), UpdatePhase::Idle);
            closes_without_a_question(&win);
        }
        let win = start(&["--dark", "--ltr"]).unwrap();
        assert!(win.get_dark_theme() && !win.get_ui_rtl());
        // It is an editor: a value can be entered.
        win.set_draft("12".into());
        assert!(win.invoke_action(EditAction::Commit, 0) && win.get_dirty());
        win.window().dispatch_event(WindowEvent::CloseRequested);
        assert_eq!(win.get_dialog(), "discard");
    }

    /// A double-click, Open with, and a file dropped on the icon pass its path.
    #[test]
    fn a_new_workbook_follows_the_window_and_brings_nothing_back() {
        let win = start(&[]).unwrap();
        for (rtl, dark) in [(false, false), (true, true)] {
            // The commands of the window change the choice for all Maktab apps.
            if win.get_ui_rtl() != rtl {
                win.invoke_switch_language();
            }
            if win.get_dark_theme() != dark {
                win.invoke_switch_theme();
            }
            let new = start(&[jadawel_slint::reopen::NEW_WORKBOOK]).unwrap();
            assert_eq!((new.get_ui_rtl(), new.get_dark_theme()), (rtl, dark));
            assert_eq!(new.get_sheet_rtl(), rtl);
            assert!(new.get_workbook_path().is_empty() && !new.get_dirty());
        }
    }

    #[test]
    fn template_starts_on_its_own_without_a_file_or_undo_history() {
        for (switch, label, rtl) in [("--rtl", "فاتورة", true), ("--ltr", "Invoice", false)] {
            let win = start(&["edit", "--template", "1", switch]).unwrap();
            assert_eq!(win.get_sheet_rtl(), rtl);
            assert_eq!(win.get_draft(), label);
            assert!(!win.get_can_undo() && !win.get_on_disk());
            assert!(win.get_workbook_path().is_empty());
            closes_without_a_question(&win);
        }
    }

    #[test]
    fn an_opened_file_opens_in_the_editor_and_stays_as_it_was() {
        let folder = Folder::new("open");
        let files = [
            xlsx(&folder, "book one.xlsx", vec![sheet("S", false, "first")]),
            folder.file("book.ods", &ods("")),
            folder.file("تقرير.csv", b"first,2\n3,4\n"),
            folder.file("book.tsv", b"first\t2\n3\t4\n"),
        ];
        let before = folder.state();
        for file in &files {
            for args in [&[file.as_str()][..], &["edit", file], &["--edit", file]] {
                let win = start(args).unwrap_or_else(|e| panic!("{file}: {e}"));
                assert_eq!(win.get_draft(), "first", "{file}");
                assert_eq!(win.get_workbook_path(), file.as_str());
                assert!(win.get_on_disk() && !win.get_read_only(), "{file}");
                assert!(win.get_ui_rtl(), "{file} does not change the language");
                // Looking around changes nothing either.
                assert!(win.invoke_navigate(1, 1, false));
                closes_without_a_question(&win);
            }
        }
        assert!(folder.state() == before, "opening a file wrote something");
        assert!(start(&[&folder.0.join("none.xlsx").to_string_lossy()])
            .is_err_and(|e| e.starts_with("Error opening")));
    }

    #[test]
    fn the_window_follows_the_settings_and_the_flags() {
        let folder = Folder::new("flags");
        let file = xlsx(
            &folder,
            "b.xlsx",
            vec![sheet("أول", true, "واحد"), sheet("Two", false, "two")],
        );
        let win = start(&[&file]).unwrap();
        assert!(win.get_ui_rtl() && !win.get_dark_theme());
        let win = start(&[&file, "--sheet", "1", "--ltr", "--dark"]).unwrap();
        assert_eq!(
            (win.get_active_sheet(), win.get_draft().as_str()),
            (1, "two")
        );
        assert!(!win.get_ui_rtl() && win.get_dark_theme() && !win.get_dirty());
        // A sheet that is not there leaves the first one.
        assert_eq!(
            start(&[&file, "--sheet", "9"]).unwrap().get_active_sheet(),
            0
        );
    }

    /// What the editor cannot change still opens, read only, and says why.
    #[test]
    fn files_the_editor_cannot_change_open_read_only() {
        let folder = Folder::new("readonly");
        let hidden = folder.file(
            "hidden.xlsx",
            &zip(&[
                ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="A" state="veryHidden" r:id="rId1"/></sheets></workbook>"#),
                ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#),
                ("xl/worksheets/sheet1.xml", r#"<worksheet><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#),
            ]),
        );
        // More columns than the loader takes.
        let wide = ods("table:number-columns-repeated=\"20000\"");
        let large = folder.file("wide.ods", &wide);
        for (file, all_hidden) in [(hidden, true), (large, false)] {
            let win = start(&[&file]).unwrap_or_else(|e| panic!("{file}: {e}"));
            assert!(win.get_read_only(), "{file}");
            assert_eq!(win.get_all_sheets_hidden(), all_hidden);
            win.set_draft("9".into());
            assert!(!win.invoke_action(EditAction::Commit, 0));
            win.set_draft(win.get_original());
            assert!(!win.invoke_action(EditAction::Save, 0));
            closes_without_a_question(&win);
        }
    }

    /// `JADAWEL_CORPUS=<folder>`: how many of its files open, and how many of
    /// them read only.
    #[test]
    #[ignore = "set JADAWEL_CORPUS"]
    fn corpus() {
        let Some(folder) = std::env::var_os("JADAWEL_CORPUS") else {
            return;
        };
        let (mut opened, mut read_only, mut refused) = (0, 0, 0);
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.to_string_lossy().into_owned();
            match parse_file(&path, &SecurityLimits::desktop()) {
                Ok(_) => {
                    let win = start(&[&name]).unwrap_or_else(|e| panic!("{name}: {e}"));
                    opened += 1;
                    if win.get_read_only() {
                        read_only += 1;
                        println!("read only: {name}");
                    }
                    closes_without_a_question(&win);
                }
                Err(e) => {
                    refused += 1;
                    println!("not a readable file: {name}: {e}");
                }
            }
        }
        println!("opened {opened}, read only {read_only}, refused by the parser {refused}");
    }

    /// `JADAWEL_START_SHOTS=<folder>`: pictures of a plain start and of an
    /// opened file at twice the size, drawn without a window.
    #[test]
    #[ignore = "writes PNG files; set JADAWEL_START_SHOTS"]
    fn start_pictures() {
        let Some(folder) = std::env::var_os("JADAWEL_START_SHOTS").map(PathBuf::from) else {
            return;
        };
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions {
                mock_time: true,
                threading: false,
                renderer_name: Some("software".into()),
            },
        )))
        .unwrap();
        for (lang, flag, theme) in [
            ("ar", "--rtl", "dark"),
            ("ar", "--rtl", "light"),
            ("en", "--ltr", "dark"),
            ("en", "--ltr", "light"),
        ] {
            let file = folder.join(format!("{lang}.xlsx"));
            let file = file.to_string_lossy().into_owned();
            for (name, args) in [("start", &[flag][..]), ("file", &[&file, flag])] {
                let mut args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                if theme == "dark" {
                    args.push("--dark".into());
                }
                let win = Start::parse(&args)
                    .unwrap()
                    .unwrap()
                    .opening
                    .window()
                    .unwrap();
                let scale_factor = 2.;
                win.window()
                    .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
                win.window()
                    .set_size(LogicalSize::new(1360., 840.).to_physical(scale_factor));
                win.show().unwrap();
                let save = |win: &JadawelEditor, view: &str| {
                    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(5));
                    let shot = win.window().take_snapshot().unwrap();
                    let size = tiny_skia::IntSize::from_wh(shot.width(), shot.height()).unwrap();
                    let picture =
                        tiny_skia::Pixmap::from_vec(shot.as_bytes().to_vec(), size).unwrap();
                    picture
                        .save_png(folder.join(format!("{name}-{lang}-{theme}-2x{view}.png")))
                        .unwrap();
                };
                save(&win, "");
                if name == "file" {
                    win.invoke_open_find();
                    win.set_find_query("0".into());
                    win.invoke_find_changed("0".into());
                    save(&win, "-find");
                    win.invoke_close_find();
                    win.invoke_open_about();
                    save(&win, "-about");
                }
            }
        }
    }
}
