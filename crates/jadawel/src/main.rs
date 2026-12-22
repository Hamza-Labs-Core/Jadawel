// A GUI program on Windows: starting it from the Start menu opens no console
// window. `console` keeps the command line and the errors working.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::path::PathBuf;

use maktab_kit::console;

use slint::ComponentHandle;
use tracing::{error, info};

use jadawel_core::edit::EditSession;
use jadawel_core::layout::Viewport;
use jadawel_core::logging::init_file_logging;
use jadawel_core::write::{
    save_xlsx_atomic, write_bytes_atomic, write_delimited, CsvExportOptions,
};
use jadawel_core::{parse_file, SecurityLimits};
use jadawel_render::{RenderTheme, Renderer};
use jadawel_slint::{bind_editor, demo_workbook, JadawelController, JadawelEditor, JadawelWindow};

/// The name of the app, for the title of a message box.
const APP: &str = "Jadawel · جداول";

fn run_cli_new(args: &[String]) -> Result<(), String> {
    let mut rtl = false;
    let mut force = false;
    let mut out: Option<PathBuf> = None;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("usage: jadawel new [--rtl|--ltr] [--force] <output.xlsx>");
                return Ok(());
            }
            "--rtl" => rtl = true,
            "--ltr" => rtl = false,
            "--force" => force = true,
            s if s.starts_with('-') => {
                return Err("usage: jadawel new [--rtl|--ltr] [--force] <output.xlsx>".to_string());
            }
            _ if out.is_none() => out = Some(PathBuf::from(arg)),
            _ => return Err("usage: jadawel new [--rtl|--ltr] [--force] <output.xlsx>".to_string()),
        }
    }
    let out =
        out.ok_or_else(|| "usage: jadawel new [--rtl|--ltr] [--force] <output.xlsx>".to_string())?;
    let session = EditSession::new_blank(rtl);
    save_xlsx_atomic(session.workbook(), &out, None, force).map_err(|e| e.to_string())
}

fn run_cli_export(args: &[String]) -> Result<(), String> {
    let mut format = "csv".to_string();
    let mut sheet_idx: Option<usize> = None;
    let mut force = false;
    let mut allow_partial = false;
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "usage: jadawel export [--format=xlsx|csv|tsv] [--sheet N] [--force] [--allow-partial] <input> -o <out>"
                );
                return Ok(());
            }
            "--format" => {
                i += 1;
                let v = args
                    .get(i)
                    .filter(|s| !s.starts_with('-'))
                    .cloned()
                    .ok_or_else(|| "missing value for --format (xlsx|csv|tsv)".to_string())?;
                format = v;
            }
            s if s.strip_prefix("--format=").is_some() => {
                if let Some(v) = s.strip_prefix("--format=") {
                    format = v.to_string();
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
            s if s.starts_with('-') => {
                return Err(
                    "usage: jadawel export [--format=xlsx|csv|tsv] [--sheet N] [--force] [--allow-partial] <input> -o <out>"
                        .to_string(),
                );
            }
            other if input.is_none() => input = Some(PathBuf::from(other)),
            _ => {
                return Err(
                    "usage: jadawel export [--format=xlsx|csv|tsv] [--sheet N] [--force] [--allow-partial] <input> -o <out>"
                        .to_string(),
                )
            }
        }
        i += 1;
    }
    let input = input.ok_or_else(|| {
        "usage: jadawel export [--format=xlsx|csv|tsv] [--sheet N] [--force] [--allow-partial] <input> -o <out>"
            .to_string()
    })?;
    let output = output.ok_or_else(|| "missing required -o <out> path".to_string())?;
    let wb = parse_file(&input, &SecurityLimits::default()).map_err(|e| e.to_string())?;
    match format.to_ascii_lowercase().as_str() {
        "xlsx" => {
            if sheet_idx.is_some() {
                return Err(
                    "--sheet is only valid for csv/tsv export (xlsx exports all sheets)"
                        .to_string(),
                );
            }
            if allow_partial {
                return Err("--allow-partial is only supported for csv/tsv export (xlsx refuses truncated workbooks)".to_string());
            }
            save_xlsx_atomic(&wb, &output, Some(&input), force).map_err(|e| e.to_string())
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
                    ..Default::default()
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
                    ..Default::default()
                },
            )
            .map_err(|e| e.to_string())?;
            write_bytes_atomic(&bytes, &output, Some(&input), force).map_err(|e| e.to_string())
        }
        _ => Err("unsupported --format value (expected xlsx, csv, or tsv)".to_string()),
    }
}

fn run_editor(args: &[String], resume: Option<(PathBuf, String)>) -> Result<(), String> {
    let mut path = None;
    let mut rtl = true;
    let mut dark = false;
    const USAGE: &str = "usage: jadawel edit [FILE] [--rtl|--ltr] [--dark]";
    for arg in args {
        match arg.as_str() {
            "--dark" => dark = true,
            "--ltr" => rtl = false,
            "--rtl" => rtl = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            name if !name.starts_with('-') && path.is_none() => path = Some(PathBuf::from(name)),
            _ => return Err(USAGE.into()),
        }
    }
    if let Some((file, _)) = &resume {
        path = Some(file.clone())
    }
    let session = match &path {
        Some(file) => EditSession::from_workbook(
            parse_file(file, &SecurityLimits::default()).map_err(|e| e.to_string())?,
        ),
        None => EditSession::new_blank(rtl),
    };
    let win = JadawelEditor::new().map_err(|e| e.to_string())?;
    win.set_ui_rtl(rtl);
    win.set_dark_theme(dark);
    if let Some((_, view)) = resume {
        win.set_restart_view(view.into())
    }
    bind_editor(&win, session, path).map_err(|e| e.to_string())?;
    win.invoke_focus_grid();
    // The window outlives the terminal the app was started from.
    console::detach();
    win.run().map_err(|e| e.to_string())
}

fn main() {
    console::attach();
    let log_dir = std::env::temp_dir().join("jadawel-logs");
    let _log_guard = init_file_logging(&log_dir, "jadawel.log").ok();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let edit = matches!(args.first().map(String::as_str), Some("edit" | "--edit"));
    let explicit = args
        .iter()
        .skip(usize::from(edit))
        .any(|a| !a.starts_with('-'));
    let mut resume = jadawel_slint::update::default_update_config()
        .ok()
        .and_then(|cfg| maktab_kit::update::reopen::startup(&cfg, explicit));
    let mut failed = false;
    if resume
        .as_ref()
        .is_some_and(|(_, v)| v.starts_with("editor "))
    {
        if run_editor(&[], resume.take()).is_ok() {
            return;
        }
        failed = true;
    }
    if let Some(cmd) = args.first().map(String::as_str) {
        if edit && !failed && resume.is_none() {
            if let Err(e) = run_editor(&args[1..], None) {
                error!(error = %e, "failed to open the editor");
                console::fail(APP, &e);
                std::process::exit(1);
            }
            return;
        }
        if cmd == "new" {
            if let Err(e) = run_cli_new(&args[1..]) {
                eprintln!("{e}");
                std::process::exit(1);
            }
            return;
        }
        if cmd == "export" {
            if let Err(e) = run_cli_export(&args[1..]) {
                eprintln!("{e}");
                std::process::exit(1);
            }
            return;
        }
    }
    let mut input_path: Option<PathBuf> = None;
    let mut render_out: Option<PathBuf> = None;
    let mut sheet_idx: usize = 0;
    let mut dark = false;

    let mut i = if edit { args.len() } else { 0 };
    while i < args.len() {
        match args[i].as_str() {
            "--render-png" => {
                if let Some(p) = args.get(i + 1) {
                    render_out = Some(PathBuf::from(p));
                    i += 2;
                    continue;
                }
            }
            "--sheet" => {
                if let Some(s) = args.get(i + 1).and_then(|v| v.parse::<usize>().ok()) {
                    sheet_idx = s;
                    i += 2;
                    continue;
                }
            }
            "--dark" => {
                dark = true;
                i += 1;
                continue;
            }
            "--help" | "-h" => {
                eprintln!(
                    "Jadawel (جداول) — Arabic-native spreadsheet viewer & editor\n\n\
                     USAGE:\n  jadawel [FILE.xlsx|FILE.ods|FILE.csv|FILE.tsv] [--render-png OUT.png] [--sheet N] [--dark]\n\
                       jadawel edit [FILE] [--rtl|--ltr] [--dark]\n\
                       jadawel new [--rtl|--ltr] [--force] <OUT.xlsx>\n\
                       jadawel export [--format=xlsx|csv|tsv] [--sheet N] [--force] [--allow-partial] <IN> -o <OUT>\n\n\
                     Running with no file opens the built-in bilingual Arabic RTL / English demo workbook."
                );
                return;
            }
            other => {
                input_path = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }

    if let Some((path, _)) = &resume {
        input_path = Some(path.clone())
    }
    let workbook = match &input_path {
        Some(path) => {
            match parse_file(path, &SecurityLimits::default()) {
                Ok(wb) => wb,
                Err(_) if resume.is_some() => {
                    failed = true;
                    input_path = None;
                    demo_workbook()
                }
                Err(e) => {
                    error!(error = %e, "failed to open spreadsheet");
                    let message = format!("Error opening {}: {e}", path.display());
                    if render_out.is_some() {
                        // A command of the terminal: no window, no message box.
                        eprintln!("{message}");
                    } else {
                        console::fail(APP, &message);
                    }
                    std::process::exit(1);
                }
            }
        }
        None => {
            info!("no input file provided; opening built-in bilingual demo workbook");
            demo_workbook()
        }
    };

    // Headless PNG export mode (for quick thumbnail / screenshot generation).
    if let Some(out_path) = render_out {
        let renderer = Renderer::new();
        let vp = Viewport {
            width: 1024.0,
            height: 600.0,
            ..Default::default()
        };
        let theme = if dark {
            RenderTheme::dark()
        } else {
            RenderTheme::light()
        };
        match renderer.render_sheet_png(&workbook, sheet_idx, &vp, &theme, 1.5) {
            Ok(png) => {
                if let Err(e) = std::fs::write(&out_path, png) {
                    eprintln!("Failed to write {}: {e}", out_path.display());
                    std::process::exit(1);
                }
                info!(out = %out_path.display(), "rendered PNG successfully");
            }
            Err(e) => {
                eprintln!("Render error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    let controller = JadawelController::new(workbook);
    if dark {
        if let Ok(mut st) = controller.state().lock() {
            st.dark_theme = true;
        }
    }
    let window = match JadawelWindow::new() {
        Ok(window) => window,
        Err(e) => {
            error!(error = %e, "failed to initialize Slint window");
            console::fail(APP, &format!("Failed to open the window: {e}"));
            std::process::exit(1);
        }
    };
    if let Some(path) = &input_path {
        window.set_workbook_path(path.to_string_lossy().as_ref().into());
    }
    if let Ok(mut state) = controller.state().lock() {
        if failed {
            state.copy_notice = Some("Could not reopen the workbook after the update.".into())
        } else if let Some((_, view)) = resume {
            state.resume_view(&view)
        }
    }
    controller.bind_window(&window);
    // The window outlives the terminal the app was started from.
    console::detach();
    if let Err(e) = window.run() {
        error!(error = %e, "window event loop exited with error");
        console::fail(APP, &format!("The window closed with an error: {e}"));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
