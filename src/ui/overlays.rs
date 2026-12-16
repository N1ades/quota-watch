//! Liquid Glass modals: Appearance (Nyades Pulse 2-column material & color studio),
//! Options (startup, polling, quick tools, quit), and Software Updates.

use super::{
    EditField, Overlay, Paint, Startup, UiAction, UiState, draw_btn, draw_input, draw_segment,
    draw_slider, draw_toggle, scale_stop_labels,
};
use crate::canvas::{Canvas, Font, Rect};
use crate::config::UI_SCALE_STOPS;
use crate::native::InputState;
use crate::theme::{self, NAMES, PRESETS, Theme};
use crate::tracker::DashboardSnapshot;
use crate::updater::{self, UpdateStatus};
use std::time::Duration;

pub fn draw(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    snap: &DashboardSnapshot,
    lw: f32,
    lh: f32,
    inp: InputState,
) -> UiAction {
    // Translucent backdrop scrim
    cv.fill_ink(
        Rect::new(0.0, 0.0, lw, lh),
        0x000000,
        if p.dark { 155 } else { 90 },
    );

    let (mw, mh) = match ui.overlay {
        Overlay::Appearance => (780.0, 526.0),
        Overlay::Options => (496.0, 444.0),
        Overlay::Updates => (496.0, 344.0),
        Overlay::None => return UiAction::None,
    };
    let modal = Rect::new((lw - mw) * 0.5, (lh - mh) * 0.5, mw, mh);

    // Click outside modal dismisses cleanly
    if inp.clicked && !modal.contains(inp.mx, inp.my) {
        ui.commit_edit();
        ui.overlay = Overlay::None;
        ui.focus_idx = None;
        return UiAction::None;
    }

    // Crisp elevated modal sheet (painted in ink layer so backdrop blur doesn't wash text)
    let sheet_bg = if p.dark {
        theme::blend(p.panel, p.bg, 0.22)
    } else {
        0xfd_fdff
    };
    cv.rounded_ink(modal, 18.0, sheet_bg, 248);
    cv.ring_alpha(modal, 18.0, 1.2, p.edge, 230);

    match ui.overlay {
        Overlay::Appearance => draw_appearance(cv, p, ui, modal, inp),
        Overlay::Options => draw_options(cv, p, ui, snap, modal, inp),
        Overlay::Updates => draw_updates(cv, p, ui, snap, modal, inp),
        Overlay::None => UiAction::None,
    }
}

fn draw_modal_header(
    cv: &mut Canvas,
    p: Paint,
    modal: Rect,
    title: &str,
    subtitle: &str,
    inp: InputState,
) -> bool {
    cv.text(
        Font::Semibold,
        18.0,
        modal.x + 22.0,
        modal.y + 18.0,
        p.fg,
        title,
    );
    if !subtitle.is_empty() {
        cv.text(
            Font::Regular,
            12.0,
            modal.x + 22.0,
            modal.y + 42.0,
            p.muted,
            subtitle,
        );
    }
    let close_r = Rect::new(modal.x + modal.w - 46.0, modal.y + 16.0, 30.0, 30.0);
    cv.register(close_r);
    let hov = close_r.contains(inp.mx, inp.my);
    if hov {
        cv.rounded_ink(close_r, 9.0, p.fg, if inp.down { 38 } else { 20 });
    }
    let cx = close_r.x + 15.0;
    let cy = close_r.y + 15.0;
    cv.line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, 1.5, p.fg);
    cv.line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, 1.5, p.fg);
    cv.fill_ink(
        Rect::new(modal.x + 22.0, modal.y + 66.0, modal.w - 44.0, 1.0),
        p.line,
        190,
    );
    hov && inp.clicked
}

fn draw_appearance(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    modal: Rect,
    inp: InputState,
) -> UiAction {
    if draw_modal_header(
        cv,
        p,
        modal,
        "Appearance",
        "Liquid Glass translucency, real Windows 11 backdrop blur, and color palette",
        inp,
    ) {
        ui.commit_edit();
        ui.overlay = Overlay::None;
        return UiAction::None;
    }

    let pad = 22.0;
    let gap = 24.0;
    let col_w = (modal.w - pad * 2.0 - gap) * 0.5;
    let lx = modal.x + pad;
    let rx = lx + col_w + gap;
    let top_y = modal.y + 80.0;

    // ── Left Column: Presets + Custom 4-color RGB/Hex Studio ──
    cv.text(Font::Semibold, 12.5, lx, top_y, p.muted, "THEME PRESET");
    let pw = (col_w - 16.0) / 3.0;
    for i in 0..6u8 {
        let row = (i / 3) as f32;
        let col = (i % 3) as f32;
        let r = Rect::new(lx + col * (pw + 8.0), top_y + 22.0 + row * 38.0, pw, 32.0);
        let active = ui.settings.theme.index == i;
        cv.register(r);
        let hov = r.contains(inp.mx, inp.my);
        let fill = if active {
            theme::blend(p.raised, p.accent, 0.24)
        } else if hov {
            theme::blend(p.raised, p.fg, 0.08)
        } else {
            p.raised
        };
        cv.rounded_ink(r, 9.0, fill, 255);
        cv.ring_alpha(
            r,
            9.0,
            if active { 1.6 } else { 1.0 },
            if active { p.accent } else { p.line },
            220,
        );
        // Dual swatch preview (bg + accent)
        let pr = PRESETS[usize::from(i)];
        cv.rounded_ink(Rect::new(r.x + 8.0, r.y + 9.0, 12.0, 14.0), 3.0, pr[0], 255);
        cv.rounded_ink(Rect::new(r.x + 17.0, r.y + 9.0, 9.0, 14.0), 3.0, pr[3], 255);
        cv.text_clip(
            if active { Font::Semibold } else { Font::Regular },
            12.5,
            Rect::new(r.x + 31.0, r.y, r.w - 35.0, r.h),
            p.fg,
            NAMES[usize::from(i)],
            false,
        );
        if hov && inp.clicked {
            ui.appearance_undo = Some(ui.settings.theme);
            ui.settings.theme.index = i;
        }
    }

    let custom_y = top_y + 102.0;
    let is_custom = ui.settings.theme.index == 6;
    if draw_btn(
        cv,
        p,
        Rect::new(lx, custom_y, col_w * 0.48, 30.0),
        "Custom palette",
        is_custom,
        false,
        inp,
    ) {
        ui.appearance_undo = Some(ui.settings.theme);
        ui.settings.theme.index = 6;
    }
    if draw_btn(
        cv,
        p,
        Rect::new(lx + col_w * 0.52, custom_y, col_w * 0.48, 30.0),
        "Copy preset → Custom",
        false,
        false,
        inp,
    ) {
        ui.appearance_undo = Some(ui.settings.theme);
        ui.settings.theme.custom = ui.settings.theme.original();
        ui.settings.theme.index = 6;
    }

    // 4 custom color slots
    let slots_y = custom_y + 44.0;
    cv.text(Font::Semibold, 12.0, lx, slots_y, p.muted, "CUSTOM COLORS");
    let slot_names = ["BG", "Panel", "Text", "Accent"];
    let sw = (col_w - 18.0) / 4.0;
    for (i, &name) in slot_names.iter().enumerate() {
        let r = Rect::new(lx + i as f32 * (sw + 6.0), slots_y + 20.0, sw, 32.0);
        cv.register(r);
        let hov = r.contains(inp.mx, inp.my);
        let sel = ui.color_slot == i;
        cv.rounded_ink(r, 8.0, p.raised, 255);
        cv.ring_alpha(
            r,
            8.0,
            if sel { 1.6 } else { 1.0 },
            if sel { p.accent } else { p.line },
            220,
        );
        let col = ui.settings.theme.custom[i];
        cv.dot(r.x + 14.0, r.y + 16.0, 6.0, col);
        cv.text_clip(
            if sel { Font::Semibold } else { Font::Regular },
            11.5,
            Rect::new(r.x + 24.0, r.y, r.w - 26.0, r.h),
            p.fg,
            name,
            false,
        );
        if hov && inp.clicked {
            ui.commit_edit();
            ui.color_slot = i;
        }
    }

    let slot = ui.color_slot.min(3);
    let cur_rgb = ui.settings.theme.custom[slot];
    let hex_y = slots_y + 64.0;
    cv.text(Font::Semibold, 12.0, lx, hex_y + 7.0, p.muted, "Hex");
    let hex_str = format!("#{cur_rgb:06X}");
    draw_input(
        ui,
        cv,
        p,
        EditField::CustomHex,
        Rect::new(lx + 42.0, hex_y, 118.0, 30.0),
        &hex_str,
        "#78B7FF",
        inp,
    );
    cv.rounded_ink(Rect::new(lx + 170.0, hex_y + 2.0, 44.0, 26.0), 7.0, cur_rgb, 255);
    cv.ring_alpha(Rect::new(lx + 170.0, hex_y + 2.0, 44.0, 26.0), 7.0, 1.0, p.edge, 200);

    let mut r_ch = ((cur_rgb >> 16) & 255) as f32;
    let mut g_ch = ((cur_rgb >> 8) & 255) as f32;
    let mut b_ch = (cur_rgb & 255) as f32;
    let mut rgb_changed = false;
    rgb_changed |= draw_slider(
        ui,
        cv,
        p,
        "rgb_r",
        Rect::new(lx, hex_y + 42.0, col_w, 34.0),
        "Red",
        &format!("{}", r_ch.round() as u32),
        &mut r_ch,
        0.0,
        255.0,
        inp,
    );
    rgb_changed |= draw_slider(
        ui,
        cv,
        p,
        "rgb_g",
        Rect::new(lx, hex_y + 82.0, col_w, 34.0),
        "Green",
        &format!("{}", g_ch.round() as u32),
        &mut g_ch,
        0.0,
        255.0,
        inp,
    );
    rgb_changed |= draw_slider(
        ui,
        cv,
        p,
        "rgb_b",
        Rect::new(lx, hex_y + 122.0, col_w, 34.0),
        "Blue",
        &format!("{}", b_ch.round() as u32),
        &mut b_ch,
        0.0,
        255.0,
        inp,
    );
    if rgb_changed {
        let next = ((r_ch.round() as u32) << 16)
            | ((g_ch.round() as u32) << 8)
            | (b_ch.round() as u32);
        ui.settings.theme.custom[slot] = next;
        ui.settings.theme.index = 6;
    }

    // ── Right Column: Liquid Glass Material, Scale & Accessibility ──
    cv.text(
        Font::Semibold,
        12.5,
        rx,
        top_y,
        p.muted,
        "MATERIAL & ACCESSIBILITY",
    );

    let mut ry = top_y + 24.0;
    let mut hue = f32::from(ui.settings.theme.hue_shift);
    let hue_txt = if ui.settings.theme.hue_shift == 0 {
        "0°".to_owned()
    } else {
        format!("{:+}°", ui.settings.theme.hue_shift)
    };
    if draw_slider(
        ui,
        cv,
        p,
        "hue_shift",
        Rect::new(rx, ry, col_w, 38.0),
        "Accent hue shift",
        &hue_txt,
        &mut hue,
        -180.0,
        180.0,
        inp,
    ) {
        ui.settings.theme.hue_shift = hue.round().clamp(-180.0, 180.0) as i16;
    }
    ry += 48.0;

    let mut opacity = f32::from(ui.settings.theme.background_opacity);
    let op_txt = format!("{}%", ui.settings.theme.background_opacity);
    if draw_slider(
        ui,
        cv,
        p,
        "bg_opacity",
        Rect::new(rx, ry, col_w, 38.0),
        "Background opacity",
        &op_txt,
        &mut opacity,
        0.0,
        100.0,
        inp,
    ) {
        ui.settings.theme.background_opacity = opacity.round().clamp(0.0, 100.0) as u8;
    }
    ry += 48.0;

    let mut blur = f32::from(ui.settings.theme.background_blur);
    let blur_txt = format!("{}%", ui.settings.theme.background_blur);
    if draw_slider(
        ui,
        cv,
        p,
        "bg_blur",
        Rect::new(rx, ry, col_w, 38.0),
        "Background blur",
        &blur_txt,
        &mut blur,
        0.0,
        100.0,
        inp,
    ) {
        ui.settings.theme.background_blur = blur.round().clamp(0.0, 100.0) as u8;
    }
    ry += 42.0;

    let blur_note = if p.solid {
        "Backdrop blur paused (Reduce Transparency or opaque fallback active)."
    } else if ui.settings.theme.background_opacity >= 99 {
        "At 100% opacity, desktop blur is hidden behind solid surface."
    } else {
        "Live Windows 11 D2D HostBackdrop blur active behind glass."
    };
    cv.text(Font::Regular, 11.0, rx, ry, p.muted, blur_note);
    ry += 24.0;

    cv.text(Font::Semibold, 12.0, rx, ry, p.muted, "UI SCALE (CTRL + WHEEL)");
    ry += 20.0;
    let labels = scale_stop_labels();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let cur_sc = UI_SCALE_STOPS
        .iter()
        .position(|&s| s == ui.settings.ui_scale)
        .unwrap_or(3);
    if let Some(idx) = draw_segment(cv, p, Rect::new(rx, ry, col_w, 30.0), &label_refs, cur_sc, inp)
    {
        ui.settings.ui_scale = UI_SCALE_STOPS[idx];
    }
    ry += 44.0;

    if draw_toggle(
        cv,
        p,
        Rect::new(rx, ry, col_w, 30.0),
        "Reduce transparency",
        ui.settings.theme.reduce_transparency,
        inp,
    ) {
        ui.settings.theme.reduce_transparency = !ui.settings.theme.reduce_transparency;
    }
    ry += 38.0;
    if draw_toggle(
        cv,
        p,
        Rect::new(rx, ry, col_w, 30.0),
        "Reduce motion",
        ui.settings.theme.reduce_motion,
        inp,
    ) {
        ui.settings.theme.reduce_motion = !ui.settings.theme.reduce_motion;
    }

    // ── Modal Footer ──
    let foot_y = modal.y + modal.h - 52.0;
    cv.fill_ink(
        Rect::new(modal.x + pad, foot_y - 12.0, modal.w - pad * 2.0, 1.0),
        p.line,
        180,
    );
    if draw_btn(
        cv,
        p,
        Rect::new(lx, foot_y, 128.0, 32.0),
        "Reset appearance",
        false,
        false,
        inp,
    ) {
        ui.appearance_undo = Some(ui.settings.theme);
        ui.settings.theme = Theme::default();
        ui.settings.ui_scale = 100;
    }
    if ui.appearance_undo.is_some()
        && draw_btn(
            cv,
            p,
            Rect::new(lx + 138.0, foot_y, 84.0, 32.0),
            "Undo",
            false,
            false,
            inp,
        )
        && let Some(prev) = ui.appearance_undo.take()
    {
        ui.settings.theme = prev;
    }
    if draw_btn(
        cv,
        p,
        Rect::new(modal.x + modal.w - pad - 96.0, foot_y, 96.0, 32.0),
        "Done",
        true,
        false,
        inp,
    ) {
        ui.commit_edit();
        ui.overlay = Overlay::None;
    }

    UiAction::None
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
    if draw_modal_header(
        cv,
        p,
        modal,
        "Options",
        "Polling cadence, Windows startup, updates, and local data tools",
        inp,
    ) {
        ui.overlay = Overlay::None;
        return UiAction::None;
    }

    let pad = 22.0;
    let x = modal.x + pad;
    let w = modal.w - pad * 2.0;
    let mut y = modal.y + 82.0;

    let startup_lbl = match ui.startup {
        Startup::Checking => "Start with Windows (checking…)",
        Startup::Unavailable => "Start with Windows (unavailable)",
        Startup::Enabled(_) => "Start with Windows",
    };
    let startup_on = matches!(ui.startup, Startup::Enabled(true));
    if draw_toggle(cv, p, Rect::new(x, y, w, 30.0), startup_lbl, startup_on, inp) {
        act = UiAction::ToggleStartup;
    }
    y += 44.0;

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
    y += 56.0;

    let hw = (w - 10.0) * 0.5;
    if draw_btn(cv, p, Rect::new(x, y, hw, 32.0), "Refresh now", false, false, inp) {
        act = UiAction::RefreshNow;
        ui.overlay = Overlay::None;
    }
    if draw_btn(
        cv,
        p,
        Rect::new(x + hw + 10.0, y, hw, 32.0),
        "Copy summary",
        false,
        false,
        inp,
    ) {
        act = UiAction::CopySummary;
        ui.overlay = Overlay::None;
    }
    y += 42.0;

    if draw_btn(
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
        cv,
        p,
        Rect::new(x + hw + 10.0, y, hw, 32.0),
        &upd_lbl,
        snap.update.available().is_some(),
        false,
        inp,
    ) {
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
            ui.overlay = Overlay::None;
        } else {
            ui.confirm_reset_until = Some(inp.now + Duration::from_secs(4));
            ui.set_notice("Click Confirm reset again within 4s to clear local stats.", inp.now);
        }
    }

    if draw_btn(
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
    if draw_modal_header(
        cv,
        p,
        modal,
        "Software updates",
        &format!("Quota Watch v{} · GitHub Releases (N1ades/quota-watch)", updater::VERSION),
        inp,
    ) {
        ui.overlay = Overlay::None;
        return UiAction::None;
    }

    let pad = 22.0;
    let x = modal.x + pad;
    let w = modal.w - pad * 2.0;
    let status_r = Rect::new(x, modal.y + 82.0, w, 118.0);
    cv.rounded_ink(status_r, 12.0, p.raised, 255);
    cv.ring_alpha(status_r, 12.0, 1.0, p.line, 180);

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
        11.0,
        Rect::new(status_r.x + 16.0, status_r.y + 82.0, status_r.w - 32.0, 22.0),
        p.muted,
        "Verified via GitHub SHA-256 digest, PE x64 header, private ACLs & auto-rollback.",
        false,
    );

    let foot_y = modal.y + modal.h - 54.0;
    if !snap.update.busy()
        && draw_btn(cv, p, Rect::new(x, foot_y, 108.0, 32.0), "Check now", false, false, inp)
    {
        act = UiAction::CheckUpdate;
    }

    if let Some(offer) = snap.update.available()
        && !snap.update.busy()
        && draw_btn(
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
        cv,
        p,
        Rect::new(x + w - 88.0, foot_y, 88.0, 32.0),
        "Close",
        false,
        false,
        inp,
    ) {
        ui.overlay = Overlay::None;
    }

    act
}
