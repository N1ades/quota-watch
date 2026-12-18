//! Liquid Glass desktop window controller (`--window-child`).
//! Connects the Win32 DirectComposition/D3D11 host (`native::Surface`),
//! 3-plane software rasterizer (`canvas::Canvas`), UI shell (`ui::UiState`),
//! and background collector IPC (`ui_pipe::WindowClient`).

use crate::billing::BillingStore;
use crate::canvas::Canvas;
use crate::config::{Settings, data_dir};
use crate::native::{LOGICAL_H, LOGICAL_W, Surface};
use crate::startup;
use crate::sync::SyncConfig;
use crate::time_util;
use crate::tracker::DashboardSnapshot;
use crate::ui::{Startup, UiAction, UiState};
use crate::ui_pipe::WindowClient;
use crate::updater;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Default)]
struct StartupTask {
    pending: Option<(Child, Option<bool>)>,
    refresh_again: bool,
}

impl StartupTask {
    fn request(&mut self, ui: &mut UiState, desired: Option<bool>, now: Instant) {
        if self.pending.is_some() {
            self.refresh_again |= desired.is_none();
            return;
        }
        let arg = match desired {
            None => "--status",
            Some(true) => "--register",
            Some(false) => "--unregister",
        };
        let child = std::env::current_exe().and_then(|exe| {
            Command::new(exe)
                .arg(arg)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
        });
        match child {
            Ok(child) => {
                self.pending = Some((child, desired));
                ui.startup = Startup::Checking;
            }
            Err(_) => {
                ui.startup = Startup::Unavailable;
                if desired.is_some() {
                    ui.set_notice("Could not change Windows startup.", now);
                }
            }
        }
    }

    fn poll(&mut self, ui: &mut UiState, now: Instant) -> bool {
        let Some((child, desired)) = &mut self.pending else {
            return false;
        };
        let code = match child.try_wait() {
            Ok(None) => return false,
            Ok(Some(exit)) => exit.code(),
            Err(_) => None,
        };
        let desired = *desired;
        self.pending = None;
        ui.startup = match (desired, code) {
            (desired, Some(0)) => Startup::Enabled(desired.unwrap_or(true)),
            (None, Some(2)) => Startup::Enabled(false),
            _ => {
                if desired.is_some() {
                    ui.set_notice("Could not change Windows startup.", now);
                    self.refresh_again = true;
                }
                Startup::Unavailable
            }
        };
        if std::mem::take(&mut self.refresh_again) {
            self.request(ui, None, now);
        }
        true
    }
}

impl Drop for StartupTask {
    fn drop(&mut self) {
        if let Some((child, desired)) = &mut self.pending {
            if desired.is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

fn open_url(url: &str) {
    let _ = Command::new("cmd")
        .args(["/C", "start", "", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

pub fn run(
    settings: Settings,
    sync_cfg: SyncConfig,
    bridge: &mut WindowClient<impl Read, impl Write>,
) -> io::Result<()> {
    let offset_secs = startup::local_utc_offset_secs();
    let now_utc = time_util::now_utc();
    let mut surface = Surface::new(settings.ui_scale).map_err(io::Error::other)?;
    surface.apply_frame_chrome(settings.theme);

    let mut canvas = Canvas::new().map_err(io::Error::other)?;
    let mut ui = UiState::new(
        settings,
        sync_cfg,
        BillingStore::load(),
        now_utc,
        offset_secs,
    );

    let mut startup_task = StartupTask::default();
    startup_task.request(&mut ui, None, Instant::now());

    let (mut last_gen, mut snapshot, startup_changed) = bridge
        .snapshot_if_changed(0)?
        .unwrap_or_else(|| (0, DashboardSnapshot::disconnected("Waiting for Antigravity"), false));
    if startup_changed {
        startup_task.request(&mut ui, None, Instant::now());
    }

    let mut applied_settings = settings;
    let mut settings_save_due: Option<Instant> = None;
    let mut next_snapshot = Instant::now() + Duration::from_secs(1);
    let mut last_clock_min = now_utc / 60;
    let mut last_clock_sec = now_utc;
    let mut last_mouse = (-999.0f32, -999.0f32);
    let mut was_inside_window = false;
    let mut last_hover_sig = 0u64;
    let mut was_focused = surface.focused();

    loop {
        let now = Instant::now();
        let now_utc = time_util::now_utc();
        let Some((mut inp, keys, chars)) = surface.poll(ui.active_edit.is_some()) else {
            break;
        };
        // Read window size & DPI scale AFTER `poll()` so cross-monitor `WM_DPICHANGED` drops
        // render immediately at the destination monitor's exact DPI with zero 1-frame zoom jump!
        let (wpx, hpx) = surface.size();
        let scale = (wpx as f32 / LOGICAL_W).clamp(0.5, 4.0);

        let focused = surface.focused();
        if focused != was_focused {
            was_focused = focused;
            surface.dirty = true;
            if focused {
                startup_task.request(&mut ui, None, now);
                next_snapshot = now;
            }
        }

        // Filter mouse motion strictly to the window bounds:
        // - Outside window: 0 redraws (single leave frame when exiting)
        // - Inside same hover zone (no ink/control change): ~1.5 us GPU-only pointer specular update
        // - Entering/leaving a control, card, row, or tracking inside the chart loupe: full draw
        let inside_window =
            inp.mx >= 0.0 && inp.mx <= LOGICAL_W && inp.my >= 0.0 && inp.my <= LOGICAL_H;
        let mouse_moved =
            (inp.mx - last_mouse.0).abs() > 0.4 || (inp.my - last_mouse.1).abs() > 0.4;
        let mut pointer_only_move = false;
        if focused && mouse_moved && (inside_window || was_inside_window || inp.down) {
            last_mouse = (inp.mx, inp.my);
            if inp.down || inside_window != was_inside_window {
                surface.dirty = true;
            } else {
                let sig =
                    canvas.hover_signature(inp.mx, inp.my, crate::ui::RAIL_W, crate::ui::HEADER_H);
                if sig != last_hover_sig {
                    surface.dirty = true;
                } else if !surface.dirty && !ui.wants_animation() {
                    pointer_only_move = true;
                }
            }
        }

        // Ctrl+Wheel adjusts UI scale smoothly.
        if inp.wheel != 0.0 && inp.ctrl && ui.active_edit.is_none() {
            if ui.step_scale(if inp.wheel > 0.0 { 1 } else { -1 }, now) {
                surface.dirty = true;
            }
            inp.wheel = 0.0;
        }

        let mut action = UiAction::None;
        for ch in chars {
            ui.on_char(ch, now);
            surface.dirty = true;
        }
        for key in keys {
            let clip = if key == crate::native::Key::Paste {
                arboard::Clipboard::new()
                    .ok()
                    .and_then(|mut c| c.get_text().ok())
            } else {
                None
            };
            let ka = ui.on_key(key, clip.as_deref(), now);
            if ka != UiAction::None {
                action = ka;
            }
            surface.dirty = true;
        }

        if startup_task.poll(&mut ui, now) {
            surface.dirty = true;
        }
        if ui.tick(now) {
            surface.dirty = true;
        }

        if now >= next_snapshot {
            if let Some((rev, fresh, changed)) = bridge.snapshot_if_changed(last_gen)? {
                last_gen = rev;
                if changed {
                    startup_task.request(&mut ui, None, now);
                }
                snapshot = fresh;
                surface.dirty = true;
            }
            next_snapshot = now + Duration::from_secs(1);
        }

        // Only redraw on minute boundaries (count-downs show minutes), except 10s when viewing
        // fresh (<60s) Team sync ages.
        let cur_min = now_utc / 60;
        let team_fresh_tick = ui.page == crate::ui::Page::Team
            && snapshot.sync.enabled
            && snapshot.sync.last_sync_ts > 0
            && (now_utc - snapshot.sync.last_sync_ts) < 60
            && (now_utc - last_clock_sec) >= 10;
        if cur_min != last_clock_min || team_fresh_tick {
            last_clock_min = cur_min;
            last_clock_sec = now_utc;
            surface.dirty = true;
        }

        if ui.wants_animation() {
            surface.dirty = true;
        }

        let want_live_refract = ui.settings.theme.live_desktop_refraction
            && !ui.settings.theme.reduce_transparency
            && !surface.constraints.solid
            && !surface.constraints.high_contrast
            && ui.settings.theme.background_opacity < 100;
        let mut backdrop_changed = false;
        if surface.minimized() {
            surface.poll_desktop_dirty(false);
        } else if !surface.dirty && surface.poll_desktop_dirty(want_live_refract) {
            backdrop_changed = true;
        }

        if surface.dirty && !surface.minimized() {
            canvas.accessibility = surface.constraints;
            canvas.window_active = focused;
            canvas.live_desktop = surface.live_desktop_ready(want_live_refract);
            let [bg, _, _, _] = ui.settings.theme.palette();
            canvas.set_viewport(wpx as u32, hpx as u32, scale);
            let draw_act = ui.draw(&mut canvas, &snapshot, inp, surface.layered, now_utc);
            surface.set_drag_region(
                scale,
                ui.settings.ui_scale,
                crate::ui::HEADER_H,
                &ui.header_controls,
                ui.modal_rect,
            );
            if draw_act != UiAction::None && action == UiAction::None {
                action = draw_act;
            }
            surface
                .present(&canvas, bg, want_live_refract)
                .map_err(io::Error::other)?;
            surface.set_cursor(ui.last_hover_ibeam, ui.last_hover_hand);
            last_hover_sig =
                canvas.hover_signature(inp.mx, inp.my, crate::ui::RAIL_W, crate::ui::HEADER_H);
            was_inside_window = inside_window;
            surface.dirty = false;
        } else if backdrop_changed && !surface.minimized() {
            // Pure GPU-only backdrop re-refraction (0% CPU, 0 bytes PCIe UI texture uploads!)
            if !surface.present_backdrop_only() {
                surface.dirty = true;
            }
        } else if pointer_only_move
            && !surface.minimized()
            && want_live_refract
            && !ui.settings.theme.reduce_motion
            && !surface.constraints.still
        {
            // Pure GPU-only pointer specular light update (~1.5 us CPU, 0 bytes uploaded!)
            let over_chrome = ui.overlay == crate::ui::Overlay::None
                && (inp.mx < crate::ui::RAIL_W || inp.my < crate::ui::HEADER_H);
            let glow = if over_chrome { 0.62 } else { 0.0 };
            let _ = surface.present_pointer_only(inp.mx, inp.my, glow);
        }

        // Dispatch UI actions
        match action {
            UiAction::None => {}
            UiAction::DragWindow => {
                surface.begin_drag();
            }
            UiAction::Minimize => {
                surface.minimize();
            }
            UiAction::Hide => {
                ui.commit_edit();
                let _ = ui.settings.save();
                if ui.billing_dirty {
                    let _ = ui.billing.save();
                    ui.billing_dirty = false;
                }
                break;
            }
            UiAction::Quit => {
                ui.commit_edit();
                let _ = ui.settings.save();
                if ui.billing_dirty {
                    let _ = ui.billing.save();
                }
                let _ = bridge.quit_app();
                break;
            }
            UiAction::ToggleStartup => {
                let desired = match ui.startup {
                    Startup::Enabled(en) => Some(!en),
                    Startup::Unavailable => None,
                    Startup::Checking => None,
                };
                if desired.is_some() || ui.startup == Startup::Unavailable {
                    startup_task.request(&mut ui, desired, now);
                    surface.dirty = true;
                }
            }
            UiAction::RefreshNow => {
                bridge.refresh_now()?;
                next_snapshot = now + Duration::from_millis(250);
                ui.set_notice("Refreshing Antigravity quota…", now);
                surface.dirty = true;
            }
            UiAction::ResetStats => {
                bridge.reset_stats()?;
                next_snapshot = now + Duration::from_millis(250);
                ui.set_notice("Reset local session stats.", now);
                surface.dirty = true;
            }
            UiAction::CopySummary => {
                let summary = snapshot.format_summary(now_utc, offset_secs);
                match arboard::Clipboard::new().and_then(|mut c| c.set_text(summary)) {
                    Ok(()) => ui.set_notice("Copied quota summary to clipboard.", now),
                    Err(e) => ui.set_notice(format!("Clipboard error: {e}"), now),
                }
                surface.dirty = true;
            }
            UiAction::CopyBill => {
                let summary = crate::billing::compute_month_summary(
                    &ui.billing,
                    &snapshot,
                    ui.bill_year,
                    ui.bill_month,
                    now_utc,
                    offset_secs,
                );
                let text = summary.format_receipt(&ui.billing, ui.bill_scope, offset_secs);
                match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
                    Ok(()) => ui.set_notice("Copied monthly split receipt.", now),
                    Err(e) => ui.set_notice(format!("Clipboard error: {e}"), now),
                }
                surface.dirty = true;
            }
            UiAction::OpenFolder => {
                if let Ok(dir) = data_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = Command::new("explorer.exe").arg(&dir).spawn();
                    ui.set_notice(format!("Opened {}", dir.display()), now);
                } else {
                    ui.set_notice("Could not locate data folder.", now);
                }
                surface.dirty = true;
            }
            UiAction::OpenGitHub => {
                open_url(updater::REPO_WEB);
                ui.set_notice("Opened GitHub repository.", now);
                surface.dirty = true;
            }
            UiAction::ApplySync => {
                bridge.apply_sync(&ui.sync_cfg)?;
                next_snapshot = now + Duration::from_millis(300);
                ui.set_notice(
                    if ui.sync_cfg.enabled {
                        "Saved team sync config — syncing…"
                    } else {
                        "Team sync paused."
                    },
                    now,
                );
                surface.dirty = true;
            }
            UiAction::LeaveSync => {
                bridge.leave_sync()?;
                next_snapshot = now + Duration::from_millis(350);
                ui.set_notice("Left encrypted sync group.", now);
                surface.dirty = true;
            }
            UiAction::CheckUpdate => {
                bridge.check_update()?;
                next_snapshot = now + Duration::from_millis(300);
                surface.dirty = true;
            }
            UiAction::InstallUpdate(ver) => {
                bridge.install_update(&ver)?;
                next_snapshot = now + Duration::from_millis(300);
                ui.set_notice(format!("Downloading & verifying v{ver}…"), now);
                surface.dirty = true;
            }
            UiAction::CopyReleasesUrl => {
                match arboard::Clipboard::new()
                    .and_then(|mut c| c.set_text(updater::RELEASES_WEB.to_owned()))
                {
                    Ok(()) => ui.set_notice("Copied Releases URL to clipboard.", now),
                    Err(e) => ui.set_notice(format!("Clipboard error: {e}"), now),
                }
                surface.dirty = true;
            }
            UiAction::CopyGroupCode => {
                if ui.sync_cfg.group_code.trim().is_empty() {
                    ui.set_notice("Create a Group code first.", now);
                } else {
                    match arboard::Clipboard::new()
                        .and_then(|mut c| c.set_text(ui.sync_cfg.group_code.clone()))
                    {
                        Ok(()) => ui.set_notice("Copied Group code to clipboard.", now),
                        Err(e) => ui.set_notice(format!("Clipboard error: {e}"), now),
                    }
                }
                surface.dirty = true;
            }
            UiAction::CopyScreenshot => {
                match surface.copy_screenshot_to_clipboard() {
                    Ok(()) => ui.set_notice("Copied refracted Liquid Glass screenshot to clipboard.", now),
                    Err(e) => ui.set_notice(format!("Screenshot failed: {e}"), now),
                }
                surface.dirty = true;
            }
        }

        // Persist billing changes immediately
        if ui.billing_dirty {
            let _ = ui.billing.save();
            ui.billing_dirty = false;
            surface.dirty = true;
        }

        // Apply & debounce-persist settings changes
        if applied_settings != ui.settings {
            let theme_changed = applied_settings.theme != ui.settings.theme;
            let scale_changed = applied_settings.ui_scale != ui.settings.ui_scale;
            let view_changed = applied_settings.range != ui.settings.range
                || applied_settings.group != ui.settings.group;

            if theme_changed {
                surface.apply_frame_chrome(ui.settings.theme);
            }
            if scale_changed {
                surface.resize_for_scale(ui.settings.ui_scale);
            }
            bridge.apply(ui.settings)?;
            applied_settings = ui.settings;
            settings_save_due = Some(now + Duration::from_millis(250));
            surface.dirty = true;
            if view_changed {
                next_snapshot = now + Duration::from_millis(60);
            }
        }

        if settings_save_due.is_some_and(|t| now >= t) {
            let _ = ui.settings.save();
            settings_save_due = None;
        }

        // Sleep efficiently at ~0.1% idle CPU while keeping spring animations silky (~120–144 FPS)
        let wait = if surface.dirty || ui.wants_animation() || surface.is_dragging() {
            Duration::from_millis(6)
        } else if surface.minimized() {
            Duration::from_millis(250)
        } else if want_live_refract {
            Duration::from_millis(if focused { 33 } else { 66 })
        } else if focused && ui.active_edit.is_some() && !ui.settings.theme.reduce_motion {
            Duration::from_millis(90)
        } else if !focused {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(90)
        };
        surface.wait(wait);
    }

    if settings_save_due.is_some() {
        let _ = ui.settings.save();
    }
    if ui.billing_dirty {
        let _ = ui.billing.save();
    }
    Ok(())
}
