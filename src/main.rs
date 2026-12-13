#![windows_subsystem = "windows"]

mod antigravity;
mod billing;
mod canvas;
mod config;
mod ids;
mod json;
mod layout;
mod local_logs;
mod popup;
mod runtime;
mod scene;
mod startup;
mod theme;
mod time_util;
mod tracker;
mod tray;
mod ui_pipe;
mod widgets;
mod window;

fn main() {
    let arg = std::env::args_os().nth(1);
    let command = arg.as_deref().and_then(|v| v.to_str());
    let result = match command {
        Some("--register") => startup::register(),
        Some("--unregister") => startup::unregister(),
        Some("--status") => match startup::status() {
            Ok(true) => Ok(()),
            Ok(false) => std::process::exit(2),
            Err(error) => Err(error),
        },
        Some("--background") => tray::run(true),
        Some("--window-child") => ui_pipe::run_window_child(),
        Some("--menu-child") => popup::run_child().map(|action| std::process::exit(action as i32)),
        Some("--probe") => run_probe(),
        None => tray::run(false),
        _ => Err(
            "Available commands: --background, --register, --unregister, --status, --probe".into(),
        ),
    };
    if let Err(message) = result {
        if matches!(
            command,
            None | Some("--background" | "--window-child" | "--menu-child")
        ) {
            tray::error(&message);
        } else {
            eprintln!("{message}");
        }
        std::process::exit(1);
    }
}

/// One-shot diagnostic check used for CLI verification without launching a GUI window.
fn run_probe() -> Result<(), String> {
    let hub = antigravity::discover_hub()?;
    let poll = antigravity::fetch_quota(&hub)?;
    let mut logs = local_logs::LocalLogTracker::new();
    let scan = logs.poll(poll.fetched_at);
    let mut tracker = tracker::QuotaTracker::load_from(None);
    tracker.ingest_poll(&poll, &logs, scan.wal_active_recently, config::Settings::default());
    let snap = tracker.snapshot();
    let offset = startup::local_utc_offset_secs();
    let summary = snap.format_summary(poll.fetched_at, offset);
    let out = config::data_dir()
        .map(|d| d.join("last-probe.txt"))
        .ok();
    if let Some(path) = out {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, &summary);
    }
    Ok(())
}
