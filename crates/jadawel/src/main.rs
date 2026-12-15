use std::path::PathBuf;

use slint::ComponentHandle;
use tracing::{error, info};

use jadawel_core::layout::Viewport;
use jadawel_core::logging::init_file_logging;
use jadawel_core::{parse_file, SecurityLimits};
use jadawel_render::{RenderTheme, Renderer};
use jadawel_slint::{demo_workbook, JadawelController, JadawelWindow};

fn main() {
    let log_dir = std::env::temp_dir().join("jadawel-logs");
    let _log_guard = init_file_logging(&log_dir, "jadawel.log").ok();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input_path: Option<PathBuf> = None;
    let mut render_out: Option<PathBuf> = None;
    let mut sheet_idx: usize = 0;
    let mut dark = false;

    let mut i = 0usize;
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
                    "Jadawel (جداول) — Arabic-native spreadsheet viewer\n\n\
                     USAGE:\n  jadawel [FILE.xlsx|FILE.ods|FILE.csv|FILE.tsv] [--render-png OUT.png] [--sheet N] [--dark]\n\n\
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

    let workbook = match input_path {
        Some(path) => {
            info!(path = %path.display(), "opening spreadsheet file");
            match parse_file(&path, &SecurityLimits::default()) {
                Ok(wb) => wb,
                Err(e) => {
                    error!(error = %e, "failed to open spreadsheet");
                    eprintln!("Error opening {}: {e}", path.display());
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
    let window = JadawelWindow::new().expect("failed to initialize Slint window");
    controller.bind_window(&window);
    if let Err(e) = window.run() {
        error!(error = %e, "window event loop exited with error");
        std::process::exit(1);
    }
}
