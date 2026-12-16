#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod center_stage;
#[cfg(target_os = "windows")]
mod folder_picker;
mod sidebar;
mod syntax;
mod terminal_dock;
mod theme;
mod workbench;

use std::path::PathBuf;

use gpui_kit::*;
use ove_core::{TelemetryTracker, canonicalize_workspace_path};

use crate::theme::{OveAssets, apply_ove_theme, register_ove_fonts};
use crate::workbench::{LaunchConfig, OveWorkbench};

fn install_panic_log_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = dirs::data_local_dir().map(|d| d.join("ove")) {
            let _ = std::fs::create_dir_all(&dir);
            let log_path = dir.join("last-panic.log");
            let bt = std::backtrace::Backtrace::force_capture();
            let report = format!("{info}\n\nBacktrace:\n{bt}\n");
            let _ = std::fs::write(log_path, report);
        }
        default_hook(info);
    }));
}

fn parse_launch_config() -> LaunchConfig {
    let mut args = std::env::args().skip(1);
    let mut workspace_root: Option<PathBuf> = None;
    let mut open_url: Option<String> = None;
    let mut dump_telemetry_path: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--open-url" => {
                open_url = args.next();
            }
            "--dump-telemetry" => {
                dump_telemetry_path = args.next().map(PathBuf::from);
            }
            other if !other.starts_with("--") && workspace_root.is_none() => {
                workspace_root = Some(PathBuf::from(other));
            }
            _ => {}
        }
    }

    let workspace_root = workspace_root
        .map(|p| canonicalize_workspace_path(&p))
        .unwrap_or_else(|| {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            canonicalize_workspace_path(&cwd)
        });

    LaunchConfig {
        workspace_root,
        open_url,
        dump_telemetry_path,
    }
}

fn main() {
    install_panic_log_hook();
    let telemetry = TelemetryTracker::start_now();
    let config = parse_launch_config();

    gpui_kit::application()
        .with_assets(OveAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.bind_keys(terminal_dock::terminal_key_bindings());
            register_ove_fonts(cx);
            syntax::init();
            apply_ove_theme(cx);

            let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("ove".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_min_size: Some(size(px(960.), px(600.))),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| OveWorkbench::new(config, telemetry, window, cx))
            })
            .expect("failed to open ove window");

            cx.activate(true);
        });
}
