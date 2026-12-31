//! Liquid Glass 2026 modals powered by `liquid-glass-win`:
//! - Appearance Studio (`liquid_glass_win::ui::draw_appearance_studio`) with `"Family"` slot label
//! - Compact Options sheet (`begin_modal` / `end_modal`)
//! - Software Updates sheet (`begin_modal` / `end_modal`)

use super::{
    Overlay, Paint, Startup, UiAction, UiState, draw_btn, draw_slider, draw_toggle,
};
use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::native::InputState;
use crate::theme::{self, Theme};
use crate::tracker::DashboardSnapshot;
use crate::updater::{self, UpdateStatus};
use liquid_glass_win::i18n::{Lang, UiStrings};
use liquid_glass_win::ui::{
    AppearanceConfig, begin_modal, draw_appearance_studio, end_modal,
};
use std::time::Duration;

struct QuotaStrings;

impl UiStrings for QuotaStrings {
    fn tr(&self, key: &'static str) -> &'static str {
        Lang::En.tr(key)
    }

    fn secondary_slot_label(&self) -> &'static str {
        "Family"
    }
}

pub fn draw(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    snap: &DashboardSnapshot,
    lw: f32,
    lh: f32,
    inp: InputState,
) -> UiAction {
    match ui.overlay {
        Overlay::None => UiAction::None,
        Overlay::Appearance => {
            let cfg = AppearanceConfig {
                show_ui_scale: true,
                default_theme: Theme::default(),
                default_ui_scale: 100,
            };
            let outcome = draw_appearance_studio(
                &mut ui.appearance,
                &mut ui.kit,
                cv,
                p,
                &mut ui.settings.theme,
                &mut ui.settings.ui_scale,
                cfg,
                &QuotaStrings,
                lw,
                lh,
                ui.ime_preedit.as_deref(),
                inp,
            );
            if outcome.closed {
                ui.overlay = Overlay::None;
                ui.modal_rect = None;
            } else {
                ui.modal_rect = ui.appearance.modal.rect;
            }
            UiAction::None
        }
        Overlay::Options => {
            let Some(frame) = begin_modal(
                &mut ui.options_modal,
                &mut ui.kit,
                cv,
                p,
                2,
                "Options",
                496.0,
                488.0,
                lw,
                lh,
                false,
                inp,
            ) else {
                ui.overlay = Overlay::None;
                ui.modal_rect = None;
                return UiAction::None;
            };
            ui.modal_rect = ui.options_modal.rect;
            let act = draw_options(cv, p, ui, snap, frame.rect, frame.input);
            end_modal(cv);
            act
        }
        Overlay::Updates => {
            let Some(frame) = begin_modal(
                &mut ui.updates_modal,
                &mut ui.kit,
                cv,
                p,
                3,
                "Software updates",
                496.0,
                348.0,
                lw,
                lh,
                false,
                inp,
            ) else {
                ui.overlay = Overlay::None;
                ui.modal_rect = None;
                return UiAction::None;
            };
            ui.modal_rect = ui.updates_modal.rect;
            let act = draw_updates(cv, p, ui, snap, frame.rect, frame.input);
            end_modal(cv);
            act
        }
    }
}

fn draw_options(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    snap: &DashboardSnapshot,
    modal: Rect,
    inp: InputState,
) -> UiAction {
    let mut act = UiAction::None;
    let pad = 22.0;
    let x = modal.x + pad;
    let w = modal.w - pad * 2.0;
    let mut y = modal.y + 68.0;

    let startup_lbl = match ui.startup {
        Startup::Checking => "Start with Windows (checking…)",
        Startup::Unavailable => "Start with Windows (unavailable)",
        Startup::Enabled(_) => "Start with Windows",
    };
    let startup_on = matches!(ui.startup, Startup::Enabled(true));
    if draw_toggle(ui, cv, p, Rect::new(x, y, w, 28.0), startup_lbl, startup_on, inp) {
        act = UiAction::ToggleStartup;
    }
    y += 34.0;
    if draw_toggle(
        ui,
        cv,
        p,
        Rect::new(x, y, w, 28.0),
        "Run in background (tray)",
        ui.settings.close_to_tray,
        inp,
    ) {
        ui.settings.close_to_tray = !ui.settings.close_to_tray;
    }
    y += 34.0;
    if draw_toggle(
        ui,
        cv,
        p,
        Rect::new(x, y, w, 28.0),
        "Start minimized to tray",
        ui.settings.start_minimized,
        inp,
    ) {
        ui.settings.start_minimized = !ui.settings.start_minimized;
    }
    y += 40.0;

    let mut poll_s = f32::from(ui.settings.poll_secs);
    let poll_txt = format!("{}s", ui.settings.poll_secs);
    if draw_slider(
        ui,
        cv,
        p,
        "opt_poll",
        Rect::new(x, y, w, 38.0),
        "Poll interval",
        &poll_txt,
        &mut poll_s,
        5.0,
        60.0,
        inp,
    ) {
        ui.settings.poll_secs = poll_s.round().clamp(5.0, 60.0) as u16;
    }
    y += 50.0;

    let mut grace_s = f32::from(ui.settings.grace_secs);
    let grace_txt = format!("{}s", ui.settings.grace_secs);
    if draw_slider(
        ui,
        cv,
        p,
        "opt_grace",
        Rect::new(x, y, w, 38.0),
        "Attribution grace window",
        &grace_txt,
        &mut grace_s,
        5.0,
        120.0,
        inp,
    ) {
        ui.settings.grace_secs = grace_s.round().clamp(5.0, 120.0) as u16;
    }
    y += 54.0;

    let hw = (w - 10.0) * 0.5;
    if draw_btn(ui, cv, p, Rect::new(x, y, hw, 32.0), "Refresh now", false, false, inp) {
        act = UiAction::RefreshNow;
        ui.close_overlay();
    }
    if draw_btn(
        ui,
        cv,
        p,
        Rect::new(x + hw + 10.0, y, hw, 32.0),
        "Copy summary",
        false,
        false,
        inp,
    ) {
        act = UiAction::CopySummary;
        ui.close_overlay();
    }
    y += 42.0;

    if draw_btn(
        ui,
        cv,
        p,
        Rect::new(x, y, hw, 32.0),
        "Open data folder",
        false,
        false,
        inp,
    ) {
        act = UiAction::OpenFolder;
    }
    let upd_lbl = if let Some(o) = snap.update.available() {
        format!("Update v{} available", o.version)
    } else {
        "Check for updates…".to_owned()
    };
    if draw_btn(
        ui,
        cv,
        p,
        Rect::new(x + hw + 10.0, y, hw, 32.0),
        &upd_lbl,
        snap.update.available().is_some(),
        false,
        inp,
    ) {
        ui.options_modal.reset();
        ui.overlay = Overlay::Updates;
        if !snap.update.busy() && snap.update.available().is_none() {
            act = UiAction::CheckUpdate;
        }
    }

    // Bottom danger strip
    let foot_y = modal.y + modal.h - 52.0;
    cv.fill_ink(Rect::new(x, foot_y - 12.0, w, 1.0), p.line, 180);

    let confirming = ui.confirm_reset_until.is_some_and(|t| inp.now < t);
    if draw_btn(
        ui,
        cv,
        p,
        Rect::new(x, foot_y, 148.0, 32.0),
        if confirming {
            "Confirm reset"
        } else {
            "Reset local stats"
        },
        false,
        confirming,
        inp,
    ) {
        if confirming {
            ui.confirm_reset_until = None;
            act = UiAction::ResetStats;
            ui.close_overlay();
        } else {
            ui.confirm_reset_until = Some(inp.now + Duration::from_secs(4));
            ui.set_notice(
                "Click Confirm reset again within 4s to clear local stats.",
                inp.now,
            );
        }
    }

    if draw_btn(
        ui,
        cv,
        p,
        Rect::new(x + w - 134.0, foot_y, 134.0, 32.0),
        "Quit Quota Watch",
        false,
        true,
        inp,
    ) {
        act = UiAction::Quit;
    }

    act
}

fn draw_updates(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    snap: &DashboardSnapshot,
    modal: Rect,
    inp: InputState,
) -> UiAction {
    let mut act = UiAction::None;
    let pad = 22.0;
    let x = modal.x + pad;
    let w = modal.w - pad * 2.0;

    let sub = format!(
        "Quota Watch v{} · GitHub Releases (N1ades/quota-watch)",
        updater::VERSION
    );
    cv.text(Font::Regular, 12.0, x, modal.y + 62.0, p.muted, &sub);

    let status_r = Rect::new(x, modal.y + 88.0, w, 122.0);
    cv.rounded(status_r, 12.0, p.raised, 255);
    if p.solid {
        cv.ring_alpha(status_r, 12.0, 1.0, p.line, 180);
    } else {
        cv.push_glass(
            status_r,
            12.0,
            GlassCorner::Squircle,
            GlassKind::Card,
            1,
            p.raised,
            0.48,
            0.0,
            0.0,
            0.0,
            0.9,
        );
    }

    let (headline, detail, col) = match &snap.update {
        UpdateStatus::Idle => (
            "Ready to check for updates".to_owned(),
            "Click Check now to query the latest stable GitHub Release.".to_owned(),
            p.fg,
        ),
        UpdateStatus::Checking => (
            "Checking GitHub Releases…".to_owned(),
            "Verifying repository origin and release metadata.".to_owned(),
            p.accent,
        ),
        UpdateStatus::UpToDate => (
            format!("You're up to date (v{})", updater::VERSION),
            "No newer stable Windows x64 release is published yet.".to_owned(),
            p.ok,
        ),
        UpdateStatus::Available(o) => (
            format!("Quota Watch v{} is available", o.version),
            format!(
                "{:.2} MB · SHA-256 {}…",
                o.size as f64 / (1024.0 * 1024.0),
                &o.sha256[..16.min(o.sha256.len())]
            ),
            p.accent,
        ),
        UpdateStatus::Installing { version, detail } => (
            format!("Installing v{version}…"),
            detail.clone(),
            p.accent,
        ),
        UpdateStatus::Restarting { version } => (
            format!("Restarting into v{version}…"),
            "Atomic replacement verified; relaunching Quota Watch.".to_owned(),
            p.ok,
        ),
        UpdateStatus::Error { message, .. } => (
            "Update check or install failed".to_owned(),
            message.clone(),
            p.err,
        ),
    };

    cv.text_clip(
        Font::Semibold,
        14.5,
        Rect::new(status_r.x + 16.0, status_r.y + 14.0, status_r.w - 32.0, 26.0),
        theme::legible(col, &[p.raised]),
        &headline,
        false,
    );
    cv.text_clip(
        Font::Regular,
        12.5,
        Rect::new(status_r.x + 16.0, status_r.y + 44.0, status_r.w - 32.0, 26.0),
        p.muted,
        &detail,
        false,
    );
    cv.text_clip(
        Font::Regular,
        11.5,
        Rect::new(status_r.x + 16.0, status_r.y + 84.0, status_r.w - 32.0, 22.0),
        p.muted,
        "Verified via GitHub SHA-256 digest, PE x64 header, private ACLs & auto-rollback.",
        false,
    );

    let foot_y = modal.y + modal.h - 52.0;
    if !snap.update.busy()
        && draw_btn(
            ui,
            cv,
            p,
            Rect::new(x, foot_y, 108.0, 32.0),
            "Check now",
            false,
            false,
            inp,
        )
    {
        act = UiAction::CheckUpdate;
    }

    if let Some(offer) = snap.update.available()
        && !snap.update.busy()
        && draw_btn(
            ui,
            cv,
            p,
            Rect::new(x + 118.0, foot_y, 146.0, 32.0),
            "Install & restart",
            true,
            false,
            inp,
        )
    {
        act = UiAction::InstallUpdate(offer.version.clone());
    } else if draw_btn(
        ui,
        cv,
        p,
        Rect::new(x + 118.0, foot_y, 138.0, 32.0),
        "Copy Releases URL",
        false,
        false,
        inp,
    ) {
        act = UiAction::CopyReleasesUrl;
    }

    if draw_btn(
        ui,
        cv,
        p,
        Rect::new(x + w - 88.0, foot_y, 88.0, 32.0),
        "Close",
        false,
        false,
        inp,
    ) {
        ui.close_overlay();
    }

    act
}
