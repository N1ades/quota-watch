//! Liquid Glass modals: Appearance (Nyades Pulse translucent 2-column material studio
//! with visual 2D HSV color picker, rainbow hue spectrum, and curated quick swatches),
//! Options (startup, polling, quick tools, quit), and Software Updates.

use super::{
    EditField, Overlay, Paint, Startup, UiAction, UiState, draw_btn, draw_input, draw_segment,
    draw_slider, draw_toggle, scale_stop_labels,
};
use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::config::UI_SCALE_STOPS;
use crate::native::InputState;
use crate::theme::{self, GLASS_PRESETS, NAMES, PRESETS, Theme};
use crate::tracker::DashboardSnapshot;
use crate::updater::{self, UpdateStatus};
use std::time::Duration;

/// Curated one-click swatches for `BG` / `Panel` slots (dark glass to porcelain light).
const SURFACE_SWATCHES: [u32; 12] = [
    0x08_080a, 0x18_181c, 0x0b_1724, 0x14_283b, 0x14_0e21, 0x21_1018,
    0x0d_1c16, 0x1f_1b18, 0x2c_2c34, 0xee_f2f7, 0xfa_fafd, 0xff_ffff,
];

/// Curated one-click swatches for `Text` / `Accent` slots (high-clarity accents & inks).
const INK_SWATCHES: [u32; 12] = [
    0x78_b7ff, 0x06_63cd, 0x5e_ead4, 0x89_dbac, 0xb8_9aff, 0xff_9ac4,
    0xff_9f5a, 0xfb_bf24, 0xf8_7171, 0xff_ffff, 0xd8_dce6, 0x18_1920,
];

pub fn draw(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    snap: &DashboardSnapshot,
    lw: f32,
    lh: f32,
    inp: InputState,
) -> UiAction {
    let (mw, mh) = match ui.overlay {
        Overlay::Appearance => (816.0, 644.0),
        Overlay::Options => (496.0, 444.0),
        Overlay::Updates => (496.0, 344.0),
        Overlay::None => return UiAction::None,
    };
    let modal = Rect::new((lw - mw) * 0.5, (lh - mh) * 0.5, mw, mh);
    // Allow dragging the entire Quota Watch window smoothly by any open modal's title strip
    // (excluding the modal's top-right close button).
    ui.modal_drag = Some(Rect::new(modal.x, modal.y, (modal.w - 54.0).max(0.0), 56.0));

    // Click outside modal dismisses cleanly (never dismiss while dragging a color/slider).
    if inp.clicked && ui.drag_slider.is_none() && !modal.contains(inp.mx, inp.my) {
        ui.commit_edit();
        ui.overlay = Overlay::None;
        ui.focus_idx = None;
        return UiAction::None;
    }

    // Elevated Apple Liquid Glass modal sheet:
    // Snapshot the live dashboard strictly inside `modal` + refraction margin (zero ghosting outside!),
    // then clear underlying sharp ink strictly inside `modal`.
    if !p.solid {
        cv.snapshot_backdrop_region(modal.inflate(36.0));
    }
    cv.cut_ink(modal, 18.0);
    let sheet_bg = if p.dark {
        theme::blend(p.panel, p.bg, 0.18)
    } else {
        0xfd_fdff
    };
    cv.rounded(modal, 18.0, sheet_bg, 255);
    if p.solid {
        cv.ring_alpha(modal, 18.0, 1.15, p.edge, 255);
    } else {
        cv.push_glass(
            modal,
            18.0,
            GlassCorner::Squircle,
            GlassKind::Modal,
            3,
            sheet_bg,
            0.54,
            0.0,
            0.0,
            0.0,
            1.15,
        );
    }

    cv.glass_z_boost = 4;
    let act = match ui.overlay {
        Overlay::Appearance => draw_appearance(cv, p, ui, modal, inp),
        Overlay::Options => draw_options(cv, p, ui, snap, modal, inp),
        Overlay::Updates => draw_updates(cv, p, ui, snap, modal, inp),
        Overlay::None => UiAction::None,
    };
    cv.glass_z_boost = 0;
    act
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
        modal.y + 16.0,
        p.fg,
        title,
    );
    if !subtitle.is_empty() {
        cv.text(
            Font::Regular,
            12.0,
            modal.x + 22.0,
            modal.y + 40.0,
            p.muted,
            subtitle,
        );
    }
    let close_r = Rect::new(modal.x + modal.w - 46.0, modal.y + 14.0, 30.0, 30.0);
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
        Rect::new(modal.x + 22.0, modal.y + 62.0, modal.w - 44.0, 1.0),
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
    let preset_name = NAMES
        .get(usize::from(ui.settings.theme.index))
        .copied()
        .unwrap_or("Dark");
    if draw_modal_header(
        cv,
        p,
        modal,
        &format!("Appearance  ·  {preset_name}"),
        "Apple Liquid Glass refraction, Cauchy RGB prism dispersion, blur, and visual palette studio",
        inp,
    ) {
        ui.commit_edit();
        ui.overlay = Overlay::None;
        return UiAction::None;
    }

    let pad = 22.0;
    let gap = 26.0;
    let col_w = (modal.w - pad * 2.0 - gap) * 0.5;
    let lx = modal.x + pad;
    let rx = lx + col_w + gap;
    let top_y = modal.y + 74.0;

    // Subtle column divider
    cv.fill_ink(
        Rect::new(lx + col_w + gap * 0.5, top_y, 1.0, modal.h - 146.0),
        p.line,
        140,
    );

    // ── Left Column: Theme Presets + Visual 2D HSV Color Picker ──
    cv.text(Font::Semibold, 11.5, lx, top_y, p.muted, "THEME PRESET");
    let pw = (col_w - 16.0) / 3.0;
    for i in 0..6u8 {
        let row = (i / 3) as f32;
        let col = (i % 3) as f32;
        let r = Rect::new(lx + col * (pw + 8.0), top_y + 18.0 + row * 34.0, pw, 29.0);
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
        cv.rounded(r, 8.5, fill, 255);
        if p.solid {
            cv.ring_alpha(
                r,
                8.5,
                if active { 1.6 } else { 1.0 },
                if active { p.accent } else { p.line },
                if active { 255 } else { 170 },
            );
        } else {
            cv.push_glass(
                r,
                8.5,
                GlassCorner::Squircle,
                if active { GlassKind::ActiveBlob } else { GlassKind::Button },
                4,
                fill,
                if active { 0.58 } else { 0.44 },
                if hov { 1.0 } else { 0.0 },
                if hov && inp.down { 1.0 } else { 0.0 },
                if active { 1.0 } else { 0.0 },
                0.8,
            );
        }
        // 4-color mini swatch strip (always in crisp ink)
        let pr = PRESETS[usize::from(i)];
        for (si, &sw_col) in pr.iter().enumerate() {
            cv.fill_ink(
                Rect::new(r.x + 8.0 + si as f32 * 5.0, r.y + 8.0, 5.0, 13.0),
                sw_col,
                255,
            );
        }
        cv.ring_alpha(Rect::new(r.x + 7.5, r.y + 7.5, 21.0, 14.0), 2.5, 0.8, p.edge, 210);
        cv.text_clip(
            if active { Font::Semibold } else { Font::Regular },
            12.0,
            Rect::new(r.x + 33.0, r.y, r.w - 37.0, r.h),
            p.fg,
            NAMES[usize::from(i)],
            false,
        );
        if hov && inp.clicked {
            ui.appearance_undo = Some(ui.settings.theme);
            ui.settings.theme.index = i;
        }
    }

    let custom_y = top_y + 90.0;
    let is_custom = ui.settings.theme.index == 6;
    if draw_btn(
        cv,
        p,
        Rect::new(lx, custom_y, col_w * 0.46, 28.0),
        "Custom",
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
        Rect::new(lx + col_w * 0.50, custom_y, col_w * 0.50, 28.0),
        "Copy preset → Custom",
        false,
        false,
        inp,
    ) {
        ui.appearance_undo = Some(ui.settings.theme);
        ui.settings.theme.custom = ui.settings.theme.original();
        ui.settings.theme.index = 6;
        let slot = ui.color_slot.min(3);
        let (h, s, v) = theme::rgb_to_hsv(ui.settings.theme.custom[slot]);
        ui.picker_hsv = Some((slot, h, s, v));
    }

    // 4 custom role tabs: BG | Panel | Text | Accent
    let slots_y = custom_y + 40.0;
    let slot_names = ["BG", "Panel", "Text", "Accent"];
    let sw = (col_w - 18.0) / 4.0;
    for (i, &name) in slot_names.iter().enumerate() {
        let r = Rect::new(lx + i as f32 * (sw + 6.0), slots_y, sw, 30.0);
        cv.register(r);
        let hov = r.contains(inp.mx, inp.my);
        let sel = ui.color_slot == i;
        let fill = if sel {
            theme::blend(p.raised, p.accent, 0.22)
        } else {
            p.raised
        };
        cv.rounded(r, 8.0, fill, 255);
        if p.solid {
            cv.ring_alpha(
                r,
                8.0,
                if sel { 1.6 } else { 1.0 },
                if sel { p.accent } else { p.line },
                if sel { 255 } else { 170 },
            );
        } else {
            cv.push_glass(
                r,
                8.0,
                GlassCorner::Squircle,
                if sel { GlassKind::ActiveBlob } else { GlassKind::Button },
                4,
                fill,
                if sel { 0.56 } else { 0.42 },
                if hov { 1.0 } else { 0.0 },
                if hov && inp.down { 1.0 } else { 0.0 },
                if sel { 1.0 } else { 0.0 },
                0.75,
            );
        }
        let col = ui.settings.theme.custom[i];
        cv.dot(r.x + 13.0, r.y + 15.0, 5.5, col);
        cv.ring_alpha(Rect::new(r.x + 7.5, r.y + 9.5, 11.0, 11.0), 5.5, 0.9, p.edge, 210);
        cv.text_clip(
            if sel { Font::Semibold } else { Font::Regular },
            11.5,
            Rect::new(r.x + 23.0, r.y, r.w - 25.0, r.h),
            p.fg,
            name,
            false,
        );
        if hov && inp.clicked {
            ui.commit_edit();
            ui.color_slot = i;
            let (h, s, v) = theme::rgb_to_hsv(ui.settings.theme.custom[i]);
            ui.picker_hsv = Some((i, h, s, v));
        }
    }

    // Keep HSV state synced for the selected slot (preserving Hue when Sat/Val hit 0!)
    let slot = ui.color_slot.min(3);
    let cur_rgb = ui.settings.theme.custom[slot];
    let (mut hue_deg, mut sat, mut val) = match ui.picker_hsv {
        Some((s_idx, h, s, v)) if s_idx == slot => (h, s, v),
        _ => {
            let (h, s, v) = theme::rgb_to_hsv(cur_rgb);
            ui.picker_hsv = Some((slot, h, s, v));
            (h, s, v)
        }
    };

    // ── 2D Saturation × Brightness Color Canvas ──
    let sv_r = Rect::new(lx, slots_y + 38.0, col_w, 128.0);
    cv.register(sv_r);
    cv.hsv_square(sv_r, hue_deg, 10.0);
    cv.ring_alpha(sv_r, 10.0, 1.0, p.edge, 210);

    let mut color_picked = false;
    if inp.pressed && sv_r.contains(inp.mx, inp.my) {
        ui.commit_edit();
        ui.appearance_undo = Some(ui.settings.theme);
        ui.drag_slider = Some("hsv_sv");
    }
    if inp.down && ui.drag_slider == Some("hsv_sv") {
        sat = ((inp.mx - sv_r.x) / sv_r.w.max(1.0)).clamp(0.0, 1.0);
        val = (1.0 - (inp.my - sv_r.y) / sv_r.h.max(1.0)).clamp(0.0, 1.0);
        color_picked = true;
    }

    // Tactile crosshair reticle on 2D SV square
    let rx_dot = sv_r.x + sat * sv_r.w;
    let ry_dot = sv_r.y + (1.0 - val) * sv_r.h;
    let picked_preview = theme::hsv_to_rgb(hue_deg, sat, val);
    cv.dot(rx_dot, ry_dot, 7.5, 0x00_0000);
    cv.dot(rx_dot, ry_dot, 6.2, 0xff_ffff);
    cv.dot(rx_dot, ry_dot, 4.2, picked_preview);

    // ── Rainbow Hue Spectrum Bar ──
    let hue_r = Rect::new(lx, sv_r.y + sv_r.h + 10.0, col_w, 18.0);
    cv.register(hue_r);
    cv.hue_bar(hue_r, 9.0, 0.0);
    cv.ring_alpha(hue_r, 9.0, 0.9, p.edge, 190);
    if inp.pressed && hue_r.contains(inp.mx, inp.my) {
        ui.commit_edit();
        ui.appearance_undo = Some(ui.settings.theme);
        ui.drag_slider = Some("hsv_hue");
    }
    if inp.down && ui.drag_slider == Some("hsv_hue") {
        hue_deg = (((inp.mx - hue_r.x) / hue_r.w.max(1.0)).clamp(0.0, 0.999) * 360.0)
            .rem_euclid(360.0);
        if sat < 0.05 && val < 0.05 {
            sat = 0.7;
            val = 0.9;
        }
        color_picked = true;
    }
    let hx = hue_r.x + (hue_deg / 360.0).clamp(0.0, 1.0) * hue_r.w;
    let hy = hue_r.y + hue_r.h * 0.5;
    cv.dot(hx, hy, 8.5, 0x00_0000);
    cv.dot(hx, hy, 7.2, 0xff_ffff);
    cv.dot(hx, hy, 4.6, theme::hsv_to_rgb(hue_deg, 1.0, 1.0));

    if color_picked {
        let next = theme::hsv_to_rgb(hue_deg, sat, val);
        ui.picker_hsv = Some((slot, hue_deg, sat, val));
        ui.settings.theme.custom[slot] = next;
        ui.settings.theme.index = 6;
    }

    // ── 12 Role-Aware Quick-Pick Swatches ──
    let sw_y = hue_r.y + hue_r.h + 12.0;
    let swatches = if slot <= 1 {
        &SURFACE_SWATCHES
    } else {
        &INK_SWATCHES
    };
    let step = col_w / 12.0;
    for (i, &c) in swatches.iter().enumerate() {
        let cx = lx + (i as f32 + 0.5) * step;
        let cy = sw_y + 11.0;
        let hit = Rect::new(cx - 11.5, cy - 11.5, 23.0, 23.0);
        cv.register(hit);
        let hov = hit.contains(inp.mx, inp.my);
        let matched = ui.settings.theme.custom[slot] == c;
        if matched || hov {
            cv.ring(
                Rect::new(cx - 10.5, cy - 10.5, 21.0, 21.0),
                10.5,
                if matched { 1.8 } else { 1.2 },
                if matched { p.fg } else { p.muted },
            );
        }
        cv.dot(cx, cy, 8.0, c);
        cv.ring_alpha(Rect::new(cx - 8.0, cy - 8.0, 16.0, 16.0), 8.0, 0.8, p.edge, 170);
        if hov && inp.clicked {
            ui.commit_edit();
            ui.appearance_undo = Some(ui.settings.theme);
            ui.settings.theme.custom[slot] = c;
            ui.settings.theme.index = 6;
            let (nh, ns, nv) = theme::rgb_to_hsv(c);
            ui.picker_hsv = Some((slot, nh, ns, nv));
        }
    }

    // ── Hex Field + Live Swatch + Contrast Pill ──
    let hex_y = sw_y + 32.0;
    let live_rgb = ui.settings.theme.custom[slot];
    let hex_str = format!("#{live_rgb:06X}");
    draw_input(
        ui,
        cv,
        p,
        EditField::CustomHex,
        Rect::new(lx, hex_y, 118.0, 30.0),
        &hex_str,
        "#78B7FF",
        inp,
    );
    let sample_r = Rect::new(lx + 126.0, hex_y, col_w - 126.0, 30.0);
    cv.rounded_ink(sample_r, 9.0, live_rgb, 255);
    cv.ring_alpha(sample_r, 9.0, 1.0, p.edge, 210);
    let role_full = ["Background", "Panel", "Text", "Accent"][slot];
    let sample_label = if slot >= 2 {
        let cr = theme::ratio(live_rgb, ui.settings.theme.custom[1]);
        format!("{role_full} · {cr:.1}:1")
    } else {
        role_full.to_owned()
    };
    cv.text_clip(
        Font::Semibold,
        12.0,
        sample_r,
        theme::ink(live_rgb),
        &sample_label,
        true,
    );

    // ── UI Scale cleanly anchored at bottom of Left Column ──
    let scale_y = hex_y + 44.0;
    cv.fill_ink(Rect::new(lx, scale_y - 8.0, col_w, 1.0), p.line, 150);
    cv.text(Font::Semibold, 11.5, lx, scale_y + 2.0, p.muted, "UI SCALE (CTRL + WHEEL)");
    let labels = scale_stop_labels();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let cur_sc = UI_SCALE_STOPS
        .iter()
        .position(|&s| s == ui.settings.ui_scale)
        .unwrap_or(3);
    if let Some(idx) = draw_segment(
        cv,
        p,
        Rect::new(lx, scale_y + 20.0, col_w, 30.0),
        &label_refs,
        cur_sc,
        inp,
    ) {
        ui.settings.ui_scale = UI_SCALE_STOPS[idx];
    }

    // ── Right Column: Accent Hue Shift + Apple Liquid Glass Optical Studio + Accessibility ──
    let mut ry = top_y;
    let shift = ui.settings.theme.hue_shift;
    cv.text(Font::Semibold, 12.5, rx, ry + 3.0, p.muted, "Accent hue");
    let shift_txt = if shift == 0 {
        "0°".to_owned()
    } else {
        format!("{shift:+}°")
    };
    cv.text(
        Font::Semibold,
        12.5,
        rx + 84.0,
        ry + 3.0,
        theme::blend(p.accent, p.fg, 0.25),
        &shift_txt,
    );
    if draw_btn(
        cv,
        p,
        Rect::new(rx + col_w - 80.0, ry - 2.0, 80.0, 26.0),
        "Reset hue",
        false,
        false,
        inp,
    ) {
        ui.settings.theme.hue_shift = 0;
    }
    ry += 28.0;

    // Full rainbow Accent Hue Shift rail (matching Nyades Pulse)
    let shift_r = Rect::new(rx, ry, col_w, 22.0);
    cv.register(shift_r);
    let bar_r = Rect::new(rx, ry + 6.0, col_w, 10.0);
    let base_acc = ui.settings.theme.original()[3];
    let (base_h, _, _) = theme::rgb_to_hsv(if base_acc == 0 || base_acc == 0xffffff {
        0x6d_dbd9
    } else {
        base_acc
    });
    cv.hue_bar(bar_r, 5.0, base_h - 180.0);
    let sx = bar_r.x + ((f32::from(shift) + 180.0) / 360.0).clamp(0.0, 1.0) * bar_r.w;
    let sy = bar_r.y + bar_r.h * 0.5;
    cv.dot(sx, sy, 8.0, p.fg);
    cv.dot(sx, sy, 5.5, p.accent);
    if inp.pressed && shift_r.contains(inp.mx, inp.my) {
        ui.drag_slider = Some("hue_shift");
    }
    if inp.down && ui.drag_slider == Some("hue_shift") {
        let frac = ((inp.mx - bar_r.x) / bar_r.w.max(1.0)).clamp(0.0, 1.0);
        ui.settings.theme.hue_shift = (frac * 360.0 - 180.0).round().clamp(-180.0, 180.0) as i16;
    }
    ry += 30.0;

    cv.fill_ink(Rect::new(rx, ry, col_w, 1.0), p.line, 160);
    ry += 10.0;
    cv.text(Font::Semibold, 11.5, rx, ry, p.muted, "APPLE LIQUID GLASS OPTICS");
    ry += 18.0;

    // 4 one-click Apple Liquid Glass optical presets (Clear | Frost | Prism | Subtle)
    let g_names: [&str; 4] = [
        GLASS_PRESETS[0].name,
        GLASS_PRESETS[1].name,
        GLASS_PRESETS[2].name,
        GLASS_PRESETS[3].name,
    ];
    let active_gp = ui.settings.theme.active_glass_preset().unwrap_or(usize::MAX);
    if let Some(idx) = draw_segment(cv, p, Rect::new(rx, ry, col_w, 28.0), &g_names, active_gp, inp)
    {
        ui.appearance_undo = Some(ui.settings.theme);
        ui.settings.theme.apply_glass_preset(idx);
    }
    ry += 36.0;

    // Background opacity (0..100%)
    if p.solid {
        cv.text(
            Font::Semibold,
            12.5,
            rx,
            ry + 8.0,
            p.muted,
            &format!(
                "Background opacity · saved {}%",
                ui.settings.theme.background_opacity
            ),
        );
    } else {
        let mut opacity = f32::from(ui.settings.theme.background_opacity);
        let op_txt = format!("{}%", ui.settings.theme.background_opacity);
        if draw_slider(
            ui,
            cv,
            p,
            "bg_opacity",
            Rect::new(rx, ry, col_w, 36.0),
            "Background opacity",
            &op_txt,
            &mut opacity,
            0.0,
            100.0,
            inp,
        ) {
            ui.settings.theme.background_opacity = opacity.round().clamp(0.0, 100.0) as u8;
        }
    }
    ry += 42.0;

    // Background blur (0..100%)
    let optics_paused = p.solid || ui.settings.theme.background_opacity >= 100;
    if optics_paused {
        cv.text(Font::Semibold, 12.5, rx, ry + 8.0, p.muted, "Background blur");
        cv.text_right(
            Font::Semibold,
            12.5,
            rx + col_w,
            ry + 8.0,
            p.muted,
            &format!("Paused ({}%)", ui.settings.theme.background_blur),
        );
    } else {
        let mut blur = f32::from(ui.settings.theme.background_blur);
        let blur_txt = format!("{}%", ui.settings.theme.background_blur);
        if draw_slider(
            ui,
            cv,
            p,
            "bg_blur",
            Rect::new(rx, ry, col_w, 36.0),
            "Background blur",
            &blur_txt,
            &mut blur,
            0.0,
            100.0,
            inp,
        ) {
            ui.settings.theme.background_blur = blur.round().clamp(0.0, 100.0) as u8;
        }
    }
    ry += 42.0;

    // Optical Lens Refraction (0..100%)
    if optics_paused {
        cv.text(Font::Semibold, 12.5, rx, ry + 8.0, p.muted, "Refraction");
        cv.text_right(
            Font::Semibold,
            12.5,
            rx + col_w,
            ry + 8.0,
            p.muted,
            &format!("Paused ({}%)", ui.settings.theme.glass_refraction),
        );
    } else {
        let mut refr = f32::from(ui.settings.theme.glass_refraction);
        let refr_txt = format!("{}%", ui.settings.theme.glass_refraction);
        if draw_slider(
            ui,
            cv,
            p,
            "glass_refraction",
            Rect::new(rx, ry, col_w, 36.0),
            "Refraction",
            &refr_txt,
            &mut refr,
            0.0,
            100.0,
            inp,
        ) {
            ui.settings.theme.glass_refraction = refr.round().clamp(0.0, 100.0) as u8;
        }
    }
    ry += 42.0;

    // Cauchy RGB Chromatic Dispersion (0..100%)
    if optics_paused {
        cv.text(Font::Semibold, 12.5, rx, ry + 8.0, p.muted, "Dispersion (RGB prism)");
        cv.text_right(
            Font::Semibold,
            12.5,
            rx + col_w,
            ry + 8.0,
            p.muted,
            &format!("Paused ({}%)", ui.settings.theme.glass_dispersion),
        );
    } else {
        let mut disp = f32::from(ui.settings.theme.glass_dispersion);
        let disp_txt = format!("{}%", ui.settings.theme.glass_dispersion);
        if draw_slider(
            ui,
            cv,
            p,
            "glass_dispersion",
            Rect::new(rx, ry, col_w, 36.0),
            "Dispersion (RGB prism)",
            &disp_txt,
            &mut disp,
            0.0,
            100.0,
            inp,
        ) {
            ui.settings.theme.glass_dispersion = disp.round().clamp(0.0, 100.0) as u8;
        }
    }
    ry += 42.0;

    // Glass Depth, Bevel Thickness & Specular Rim (0..100%)
    if optics_paused {
        cv.text(Font::Semibold, 12.5, rx, ry + 8.0, p.muted, "Glass depth & rim");
        cv.text_right(
            Font::Semibold,
            12.5,
            rx + col_w,
            ry + 8.0,
            p.muted,
            &format!("Paused ({}%)", ui.settings.theme.glass_depth),
        );
    } else {
        let mut depth = f32::from(ui.settings.theme.glass_depth);
        let depth_txt = format!("{}%", ui.settings.theme.glass_depth);
        if draw_slider(
            ui,
            cv,
            p,
            "glass_depth",
            Rect::new(rx, ry, col_w, 36.0),
            "Glass depth & rim",
            &depth_txt,
            &mut depth,
            0.0,
            100.0,
            inp,
        ) {
            ui.settings.theme.glass_depth = depth.round().clamp(0.0, 100.0) as u8;
        }
    }
    ry += 40.0;

    // Truthful live optical status note
    let blur_note = if cv.accessibility.high_contrast {
        "Windows high contrast active. Glass optics are paused."
    } else if cv.accessibility.solid {
        "Transparency effects are turned off in Windows settings."
    } else if p.solid && !ui.settings.theme.reduce_transparency {
        "Desktop glass compositor unavailable. Preferences are saved."
    } else if p.solid {
        "Turn off Reduce transparency to enable Liquid Glass optics."
    } else if ui.settings.theme.background_opacity >= 100 {
        "Lower opacity below 100% to see desktop refraction and blur."
    } else if ui.settings.theme.live_desktop_refraction {
        "GPU refracting live desktop · Visible in Discord, OBS & screenshots (Ctrl+Shift+S)."
    } else {
        "Classic DWM frosted blur mode (live optical refraction off)."
    };
    cv.text(Font::Regular, 10.5, rx, ry, p.muted, blur_note);
    ry += 18.0;

    cv.fill_ink(Rect::new(rx, ry, col_w, 1.0), p.line, 160);
    ry += 8.0;

    if draw_toggle(
        cv,
        p,
        Rect::new(rx, ry, col_w, 26.0),
        "Live desktop refraction (GPU)",
        ui.settings.theme.live_desktop_refraction,
        inp,
    ) {
        ui.settings.theme.live_desktop_refraction = !ui.settings.theme.live_desktop_refraction;
    }
    ry += 30.0;
    if draw_toggle(
        cv,
        p,
        Rect::new(rx, ry, col_w, 26.0),
        "Reduce transparency",
        ui.settings.theme.reduce_transparency,
        inp,
    ) {
        ui.settings.theme.reduce_transparency = !ui.settings.theme.reduce_transparency;
    }
    ry += 30.0;
    let motion_lbl = if cv.accessibility.still || cv.accessibility.high_contrast {
        "Reduce motion · Windows"
    } else {
        "Reduce motion"
    };
    if draw_toggle(
        cv,
        p,
        Rect::new(rx, ry, col_w, 26.0),
        motion_lbl,
        ui.settings.theme.reduce_motion,
        inp,
    ) {
        ui.settings.theme.reduce_motion = !ui.settings.theme.reduce_motion;
    }

    // ── Modal Footer ──
    let mut act = UiAction::None;
    let foot_y = modal.y + modal.h - 48.0;
    cv.fill_ink(
        Rect::new(modal.x + pad, foot_y - 12.0, modal.w - pad * 2.0, 1.0),
        p.line,
        180,
    );
    if draw_btn(
        cv,
        p,
        Rect::new(lx, foot_y, 134.0, 32.0),
        "Reset appearance",
        false,
        false,
        inp,
    ) {
        ui.appearance_undo = Some(ui.settings.theme);
        ui.settings.theme = Theme::default();
        ui.settings.ui_scale = 100;
        let (h, s, v) = theme::rgb_to_hsv(ui.settings.theme.custom[slot]);
        ui.picker_hsv = Some((slot, h, s, v));
    }
    if ui.appearance_undo.is_some()
        && draw_btn(
            cv,
            p,
            Rect::new(lx + 144.0, foot_y, 84.0, 32.0),
            "Undo",
            false,
            false,
            inp,
        )
        && let Some(prev) = ui.appearance_undo.take()
    {
        ui.settings.theme = prev;
        let (h, s, v) = theme::rgb_to_hsv(ui.settings.theme.custom[slot]);
        ui.picker_hsv = Some((slot, h, s, v));
    }
    if draw_btn(
        cv,
        p,
        Rect::new(modal.x + modal.w - pad - 234.0, foot_y, 128.0, 32.0),
        "Copy glass shot",
        false,
        false,
        inp,
    ) {
        act = UiAction::CopyScreenshot;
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

    act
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
    let mut y = modal.y + 80.0;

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
    let status_r = Rect::new(x, modal.y + 80.0, w, 118.0);
    cv.rounded(status_r, 12.0, p.raised, 255);
    if p.solid {
        cv.ring_alpha(status_r, 12.0, 1.0, p.line, 180);
    } else {
        cv.push_glass(
            status_r,
            12.0,
            GlassCorner::Squircle,
            GlassKind::Card,
            4,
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
