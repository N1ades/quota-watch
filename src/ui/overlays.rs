//! Liquid Glass 2026 modals: streamlined Appearance studio with 8 independent element color
//! groups and a floating Liquid Glass 2D HSV Color Picker popover, compact Options sheet,
//! and Software Updates sheet.

use super::{
    EditField, Overlay, Paint, Startup, UiAction, UiState, anim_key, anim_peek, anim_step,
    anim_step_from, draw_btn, draw_input, draw_segment, draw_slider, draw_toggle,
    scale_stop_labels, spring_peek, spring_step_px, spring_step_snap,
};
use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::config::UI_SCALE_STOPS;
use crate::native::InputState;
use crate::theme::{self, COLOR_SLOT_COUNT, GLASS_PRESETS, NAMES, PRESETS};
use crate::tracker::DashboardSnapshot;
use crate::updater::{self, UpdateStatus};
use std::time::Duration;

/// Curated one-click swatches for surface slots (`Background`, `Panels`, `Sidebar`, `Controls`).
const SURFACE_SWATCHES: [u32; 12] = [
    0x08_080a, 0x18_181c, 0x0b_1724, 0x14_283b, 0x14_0e21, 0x21_1018, 0x0d_1c16, 0x1f_1b18,
    0x2c_2c34, 0xee_f2f7, 0xfa_fafd, 0xff_ffff,
];

/// Curated one-click swatches for ink/accent/border/series slots (`Text`, `Accent`, `Borders`, `Family`).
const INK_SWATCHES: [u32; 12] = [
    0x78_b7ff, 0x06_63cd, 0x5e_ead4, 0x89_dbac, 0xb8_9aff, 0xff_9ac4, 0xff_9f5a, 0xfb_bf24,
    0xf8_7171, 0xff_ffff, 0xd8_dce6, 0x18_1920,
];

/// Full readable names for the 8 element color groups shown on chips and in the color popover.
const GROUP_LABELS: [&str; COLOR_SLOT_COUNT] = [
    "Background",
    "Panels",
    "Text",
    "Accent",
    "Sidebar",
    "Controls",
    "Borders",
    "Family",
];

fn inert_input(inp: InputState) -> InputState {
    InputState {
        mx: -999.0,
        my: -999.0,
        pressed: false,
        down: false,
        clicked: false,
        wheel: 0.0,
        ctrl: inp.ctrl,
        now: inp.now,
    }
}

fn appearance_metrics(modal: Rect) -> (f32, f32, f32, f32, f32) {
    let pad = 22.0;
    let gap = 28.0;
    let col_w = (modal.w - pad * 2.0 - gap) * 0.5;
    let lx = modal.x + pad;
    let rx = lx + col_w + gap;
    let top_y = modal.y + 64.0;
    (pad, col_w, lx, rx, top_y)
}

fn color_chip_rect(modal: Rect, slot: usize) -> Rect {
    let (_, col_w, lx, _, top_y) = appearance_metrics(modal);
    let cw = (col_w - 8.0) * 0.5;
    let col = (slot % 2) as f32;
    let row = (slot / 2) as f32;
    Rect::new(lx + col * (cw + 8.0), top_y + 138.0 + row * 42.0, cw, 34.0)
}

fn color_popover_rect(modal: Rect, slot: usize, lw: f32, lh: f32) -> Rect {
    let chip = color_chip_rect(modal, slot);
    let pop_w = 328.0;
    let pop_h = 300.0;
    let x = (chip.x + chip.w + 12.0).clamp(14.0, (lw - pop_w - 14.0).max(14.0));
    let y = (chip.y - 54.0).clamp(14.0, (lh - pop_h - 14.0).max(14.0));
    Rect::new(x, y, pop_w, pop_h)
}

fn rect_union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

/// Conservative bounding rect for any open modal sheet (plus popover & entrance animation margin)
/// so `Canvas` skips rasterizing `surfaces` outside the modal when `live_desktop` is active.
pub fn modal_backdrop_clip(ui: &UiState, lw: f32, lh: f32) -> Option<Rect> {
    if ui.modal_drag_anchor.is_some() {
        return None;
    }
    let (mw, mh) = match ui.overlay {
        Overlay::Appearance => (760.0, 520.0),
        Overlay::Options => (496.0, 488.0),
        Overlay::Updates => (496.0, 336.0),
        Overlay::None => return None,
    };
    let base_x = (lw - mw) * 0.5;
    let base_y = (lh - mh) * 0.5;
    let ox = ui.modal_offset.0.clamp(160.0 - mw - base_x, lw - 160.0 - base_x);
    let oy = ui.modal_offset.1.clamp(8.0 - base_y, lh - 64.0 - base_y);
    let modal = Rect::new(base_x + ox, base_y + oy, mw, mh);
    let union = if ui.overlay == Overlay::Appearance
        && let Some(s) = ui.color_popup
    {
        rect_union(modal, color_popover_rect(modal, s.min(COLOR_SLOT_COUNT - 1), lw, lh))
    } else {
        modal
    };
    Some(union.inflate(10.0))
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
    let (mw, mh, ov_tag) = match ui.overlay {
        Overlay::Appearance => (760.0, 520.0, 1u64),
        Overlay::Options => (496.0, 488.0, 2u64),
        Overlay::Updates => (496.0, 336.0, 3u64),
        Overlay::None => return UiAction::None,
    };
    let base_x = (lw - mw) * 0.5;
    let base_y = (lh - mh) * 0.5;
    let clamp_offset = |ox: f32, oy: f32| -> (f32, f32) {
        let min_x = 160.0 - mw - base_x;
        let max_x = lw - 160.0 - base_x;
        let min_y = 8.0 - base_y;
        let max_y = lh - 64.0 - base_y;
        (ox.clamp(min_x, max_x), oy.clamp(min_y, max_y))
    };

    let (ox0, oy0) = clamp_offset(ui.modal_offset.0, ui.modal_offset.1);
    ui.modal_offset = (ox0, oy0);
    let mut modal = Rect::new(base_x + ox0, base_y + oy0, mw, mh);

    let active_pop = if ui.overlay == Overlay::Appearance {
        ui.color_popup.map(|s| {
            let slot = s.min(COLOR_SLOT_COUNT - 1);
            (slot, color_popover_rect(modal, slot, lw, lh))
        })
    } else {
        ui.color_popup = None;
        None
    };
    let pointer_in_pop = active_pop.is_some_and(|(_, pr)| pr.contains(inp.mx, inp.my));
    let pointer_on_chip = ui.overlay == Overlay::Appearance
        && (0..COLOR_SLOT_COUNT).any(|i| color_chip_rect(modal, i).contains(inp.mx, inp.my));

    // Drag modal freely by its title strip (excluding top-right close button and active color popover).
    let drag_bar = Rect::new(modal.x, modal.y, (modal.w - 54.0).max(0.0), 50.0);
    if inp.pressed {
        if let Some((_, pop_r)) = active_pop {
            ui.color_popup_backdrop_pressed = !pop_r.contains(inp.mx, inp.my) && !pointer_on_chip;
            ui.modal_backdrop_pressed = false;
        } else {
            ui.color_popup_backdrop_pressed = false;
            ui.modal_backdrop_pressed = !modal.contains(inp.mx, inp.my);
        }
        if !pointer_in_pop && drag_bar.contains(inp.mx, inp.my) {
            ui.modal_drag_anchor = Some((inp.mx, inp.my, ui.modal_offset.0, ui.modal_offset.1));
        }
    }
    if let Some((sx, sy, ax, ay)) = ui.modal_drag_anchor
        && inp.down
    {
        ui.modal_offset = clamp_offset(ax + (inp.mx - sx), ay + (inp.my - sy));
        modal = Rect::new(base_x + ui.modal_offset.0, base_y + ui.modal_offset.1, mw, mh);
    }

    let active_pop = if ui.overlay == Overlay::Appearance {
        ui.color_popup.map(|s| {
            let slot = s.min(COLOR_SLOT_COUNT - 1);
            (slot, color_popover_rect(modal, slot, lw, lh))
        })
    } else {
        None
    };

    // Keep WM_NCHITTEST from treating either the modal or an open floating color popover as titlebar.
    ui.modal_rect = Some(match active_pop {
        Some((_, pr)) => rect_union(modal, pr),
        None => modal,
    });

    let text_dragging = ui.active_edit.as_ref().is_some_and(|e| e.drag_selecting);
    // If the Color Picker popover is open, an outside click (press + release outside popover and
    // outside color chips, while not dragging HSV/Hue/text/modal) closes ONLY the popover — never Appearance!
    if let Some((_, pop_r)) = active_pop
        && inp.clicked
        && ui.color_popup_backdrop_pressed
        && ui.drag_slider.is_none()
        && ui.modal_drag_anchor.is_none()
        && !text_dragging
        && !pop_r.contains(inp.mx, inp.my)
        && !pointer_on_chip
    {
        ui.commit_edit();
        ui.color_popup = None;
        ui.color_popup_backdrop_pressed = false;
    } else if active_pop.is_none()
        && inp.clicked
        && ui.modal_backdrop_pressed
        && ui.drag_slider.is_none()
        && ui.modal_drag_anchor.is_none()
        && !text_dragging
        && !modal.contains(inp.mx, inp.my)
    {
        // Dismiss modal ONLY when BOTH press AND release occurred cleanly outside the modal
        // (never dismiss when releasing a slider, color picker, or modal drag outside bounds!).
        ui.commit_edit();
        ui.overlay = Overlay::None;
        ui.color_popup = None;
        ui.modal_offset = (0.0, 0.0);
        ui.modal_backdrop_pressed = false;
        ui.focus_idx = None;
        return UiAction::None;
    }

    // Liquid Glass 2026 spring sheet entrance animation (visual only; hit-testing stays 1:1 with `modal`).
    let enter_t = anim_step_from(0x000a_1000 + ov_tag, 0.0, 1.0, 26.0);
    let sheet_inset = -5.0 * (1.0 - enter_t);
    let vis_modal = Rect::new(
        modal.x - sheet_inset,
        modal.y - sheet_inset + 4.0 * (1.0 - enter_t),
        modal.w + sheet_inset * 2.0,
        modal.h + sheet_inset * 2.0,
    );

    if cv.live_desktop && !p.solid && active_pop.is_none() {
        cv.disable_surfaces();
        if ui.modal_backdrop_reused && enter_t >= 0.995 && ui.modal_drag_anchor.is_none() && cv.reuse_cached_overlay_bg() {
            cv.cut_ink(vis_modal, 18.0);
        } else {
            cv.snapshot_and_cut_modal(vis_modal, 18.0, true);
            if enter_t >= 0.995 && ui.modal_drag_anchor.is_none() {
                ui.modal_backdrop_key = ui.modal_backdrop_pending_key;
            } else {
                ui.modal_backdrop_key = 0;
            }
        }
    } else {
        ui.modal_backdrop_key = 0;
        if !p.solid {
            cv.snapshot_backdrop_region(vis_modal);
        }
        cv.cut_ink(vis_modal, 18.0);
    }
    let sheet_bg = if p.dark {
        theme::blend(p.panel, p.bg, 0.18)
    } else {
        0xfd_fdff
    };
    cv.rounded(vis_modal, 18.0, sheet_bg, 255);
    if p.solid {
        cv.ring_alpha(vis_modal, 18.0, 1.15, p.edge, 255);
    } else {
        cv.push_glass(
            vis_modal,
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
    // While dragging any slider, color picker, or modal sheet, suppress `clicked` so releasing
    // never triggers unintended button activations. Also block underlying modal controls when the
    // pointer is inside the floating Color Picker popover.
    let mut modal_inp = if ui.drag_slider.is_some() || ui.modal_drag_anchor.is_some() || text_dragging {
        InputState {
            clicked: false,
            ..inp
        }
    } else {
        inp
    };
    let pop_active_now = ui.overlay == Overlay::Appearance && ui.color_popup.is_some();
    if pop_active_now
        && (pointer_in_pop
            || matches!(ui.drag_slider, Some("hsv_sv" | "hsv_hue"))
            || text_dragging)
    {
        modal_inp = inert_input(inp);
    }

    let act = match ui.overlay {
        Overlay::Appearance => draw_appearance(cv, p, ui, modal, modal_inp, lw, lh, inp),
        Overlay::Options => draw_options(cv, p, ui, snap, modal, modal_inp),
        Overlay::Updates => draw_updates(cv, p, ui, snap, modal, modal_inp),
        Overlay::None => UiAction::None,
    };
    cv.glass_z_boost = 0;
    act
}

fn draw_modal_header(
    cv: &mut Canvas,
    p: Paint,
    ui: &UiState,
    modal: Rect,
    title: &str,
    subtitle: &str,
    inp: InputState,
) -> (bool, f32) {
    // Subtle centered glass sheet grab handle (hints that the modal itself is draggable)
    let grip = Rect::new(modal.x + (modal.w - 38.0) * 0.5, modal.y + 6.0, 38.0, 3.5);
    cv.rounded_ink(grip, 1.75, p.fg, if p.dark { 46 } else { 36 });

    cv.text(
        Font::Semibold,
        18.0,
        modal.x + 22.0,
        modal.y + 16.0,
        p.fg,
        title,
    );
    let (close_y, div_y) = if subtitle.is_empty() {
        (modal.y + 11.0, modal.y + 50.0)
    } else {
        cv.text(
            Font::Regular,
            12.0,
            modal.x + 22.0,
            modal.y + 40.0,
            p.muted,
            subtitle,
        );
        (modal.y + 14.0, modal.y + 62.0)
    };

    let close_r = Rect::new(modal.x + modal.w - 46.0, close_y, 30.0, 30.0);
    cv.register(close_r);
    let hov = close_r.contains(inp.mx, inp.my);
    let ht = anim_step(anim_key(0xc105, close_r), if hov { 1.0 } else { 0.0 }, 24.0);
    let pt = anim_step(
        anim_key(0xc106, close_r),
        if hov && inp.down { 1.0 } else { 0.0 },
        34.0,
    );
    if ht > 0.01 {
        let cr = close_r.inflate(-1.0 * pt);
        if p.solid {
            cv.rounded_ink(cr, 9.0, p.fg, ((20.0 + 18.0 * pt) * ht) as u8);
        } else {
            cv.push_glass(
                cr,
                9.0,
                GlassCorner::Squircle,
                GlassKind::Button,
                1,
                p.raised,
                0.44 * ht,
                ht,
                pt,
                0.0,
                0.85,
            );
        }
    }
    let cx = close_r.x + 15.0;
    let cy = close_r.y + 15.0;
    cv.line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, 1.5, p.fg);
    cv.line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, 1.5, p.fg);
    cv.fill_ink(
        Rect::new(modal.x + 22.0, div_y, modal.w - 44.0, 1.0),
        p.line,
        190,
    );
    let closed = hov && inp.clicked && ui.drag_slider.is_none() && ui.modal_drag_anchor.is_none();
    (closed, div_y)
}

#[allow(clippy::too_many_arguments)]
fn draw_appearance(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    modal: Rect,
    inp: InputState,
    lw: f32,
    lh: f32,
    raw_inp: InputState,
) -> UiAction {
    let preset_name = NAMES
        .get(usize::from(ui.settings.theme.index))
        .copied()
        .unwrap_or("Dark");
    let (closed, _) = draw_modal_header(
        cv,
        p,
        ui,
        modal,
        &format!("Appearance  ·  {preset_name}"),
        "",
        inp,
    );
    if closed {
        ui.commit_edit();
        ui.color_popup = None;
        ui.overlay = Overlay::None;
        return UiAction::None;
    }

    let (pad, col_w, lx, rx, top_y) = appearance_metrics(modal);

    // Subtle column divider
    cv.fill_ink(
        Rect::new(lx + col_w + 14.0, top_y, 1.0, modal.h - 134.0),
        p.line,
        140,
    );

    // ── Left Column: 6 Theme Presets + 8 Element Color Groups (popover) + UI Scale ──
    cv.text(Font::Semibold, 11.5, lx, top_y, p.muted, "THEME PRESET");
    let pw = (col_w - 16.0) / 3.0;
    let preset_rect = |i: u8| -> Rect {
        let row = (i / 3) as f32;
        let col = (i % 3) as f32;
        Rect::new(lx + col * (pw + 8.0), top_y + 20.0 + row * 40.0, pw, 33.0)
    };
    // Detect preset clicks FIRST so the 2D Liquid Glass capsule glides on frame 0!
    for i in 0..6u8 {
        let r = preset_rect(i);
        cv.register(r);
        if r.contains(inp.mx, inp.my) && inp.clicked {
            ui.commit_edit();
            ui.settings.theme.apply_preset(i);
            if let Some(open_slot) = ui.color_popup {
                let c = ui.settings.theme.color_slot(open_slot);
                let (h, s, v) = theme::rgb_to_hsv(c);
                ui.picker_hsv = Some((open_slot, h, s, v));
            }
        }
    }
    let active_preset = (ui.settings.theme.custom_ext_mask == 0 && ui.settings.theme.index < 6)
        .then_some(ui.settings.theme.index);

    // Base recessed preset buttons
    for i in 0..6u8 {
        let r = preset_rect(i);
        let active = active_preset == Some(i);
        let hov = r.contains(inp.mx, inp.my);
        let ht = anim_step(0xaa10 + u64::from(i), if hov { 1.0 } else { 0.0 }, 22.0);
        let pt = anim_step(
            0xaa20 + u64::from(i),
            if hov && inp.down { 1.0 } else { 0.0 },
            34.0,
        );
        let dr = r.inflate(-1.0 * pt + 0.25 * ht * (1.0 - pt));
        let fill = theme::blend(p.raised, p.fg, 0.09 * ht);
        cv.rounded(dr, 9.0, fill, 255);
        if p.solid {
            if !active {
                cv.ring_alpha(dr, 9.0, 1.0, p.line, (165.0 + 70.0 * ht) as u8);
            }
        } else {
            cv.push_glass(
                dr,
                9.0,
                GlassCorner::Squircle,
                GlassKind::Button,
                1,
                fill,
                0.42,
                if active { 0.0 } else { ht },
                pt,
                0.0,
                0.80 + 0.12 * pt,
            );
        }
    }

    // ONE unified 2D gliding Liquid Glass capsule across the 2x3 Theme Preset grid!
    let prev_pr_vis = anim_peek(0xaa50_0003).unwrap_or(if active_preset.is_some() { 1.0 } else { 0.0 });
    let pr_vis = anim_step(
        0xaa50_0003,
        if active_preset.is_some() { 1.0 } else { 0.0 },
        24.0,
    );
    let pr_snap = active_preset.is_some() && prev_pr_vis <= 0.02;
    let tgt_pcol = active_preset
        .map(|i| (i % 3) as f32)
        .or_else(|| spring_peek(0xaa50_0001))
        .unwrap_or(0.0);
    let tgt_prow = active_preset
        .map(|i| (i / 3) as f32)
        .or_else(|| spring_peek(0xaa50_0002))
        .unwrap_or(0.0);
    let (pcol_f, pvx) = spring_step_snap(0xaa50_0001, tgt_pcol, 330.0, 24.5, pr_snap);
    let (prow_f, pvy) = spring_step_snap(0xaa50_0002, tgt_prow, 330.0, 24.5, pr_snap);
    if pr_vis > 0.01 {
        let pmotion = ((pvx * pvx + pvy * pvy).sqrt() / 10.0).clamp(0.0, 1.0);
        let sx = (pvx.abs() * 1.6).min(12.0);
        let sy = (pvy.abs() * 1.5).min(8.0);
        let bx = lx + pcol_f * (pw + 8.0) - sx * 0.5;
        let by = top_y + 20.0 + prow_f * 40.0 - sy * 0.5;
        let blob = Rect::new(bx, by, pw + sx, 33.0 + sy);
        let bhov = blob.contains(inp.mx, inp.my);
        let bpt = anim_step(
            0xaa50_0004,
            if bhov && inp.down { 1.0 } else { 0.0 },
            32.0,
        );
        let bdraw = blob.inflate(-1.0 * bpt);
        let bfill = theme::blend(p.raised, p.accent, 0.24 + 0.08 * if bhov { 1.0 } else { 0.0 });
        if p.solid {
            cv.rounded(bdraw, 9.0, bfill, (255.0 * pr_vis) as u8);
            cv.ring_alpha(bdraw, 9.0, 1.6, p.accent, (255.0 * pr_vis) as u8);
        } else {
            cv.push_glass(
                bdraw,
                9.0,
                GlassCorner::Squircle,
                GlassKind::ActiveBlob,
                2,
                bfill,
                (0.60 - 0.18 * pmotion) * pr_vis,
                (if bhov { 0.85_f32 } else { 0.30_f32 }).max(0.95 * pmotion) * pr_vis,
                bpt,
                pr_vis,
                0.88 + 0.50 * pmotion + 0.16 * bpt,
            );
        }
    }

    // Crisp swatches & labels on top of the gliding 2D capsule
    for i in 0..6u8 {
        let r = preset_rect(i);
        let hov = r.contains(inp.mx, inp.my);
        let ht = anim_peek(0xaa10 + u64::from(i)).unwrap_or(0.0);
        let pt = anim_peek(0xaa20 + u64::from(i)).unwrap_or(0.0);
        let dr = r.inflate(-1.0 * pt + 0.25 * ht * (1.0 - pt));
        let dist = (((i % 3) as f32 - pcol_f).hypot((i / 3) as f32 - prow_f)).clamp(0.0, 1.0);
        let prox = (1.0 - dist) * pr_vis;
        let pr = PRESETS[usize::from(i)];
        for (si, &sw_col) in pr.iter().enumerate() {
            cv.fill_ink(
                Rect::new(dr.x + 8.0 + si as f32 * 5.0, dr.y + 10.0, 5.0, 13.0),
                sw_col,
                255,
            );
        }
        cv.ring_alpha(
            Rect::new(dr.x + 7.5, dr.y + 9.5, 21.0, 14.0),
            2.5,
            0.8,
            p.edge,
            210,
        );
        cv.text_clip(
            if prox > 0.5 || hov {
                Font::Semibold
            } else {
                Font::Regular
            },
            12.0,
            Rect::new(dr.x + 33.0, dr.y, dr.w - 37.0, dr.h),
            p.fg,
            NAMES[usize::from(i)],
            false,
        );
    }

    cv.fill_ink(Rect::new(lx, top_y + 106.0, col_w, 1.0), p.line, 150);
    cv.text(Font::Semibold, 11.5, lx, top_y + 118.0, p.muted, "ELEMENT COLORS");

    // Detect Element Color chip clicks FIRST so the 2D highlight & floating Color Popover glide immediately!
    let pop_blocks_ptr = ui.color_popup.is_some_and(|open| {
        color_popover_rect(modal, open.min(COLOR_SLOT_COUNT - 1), lw, lh)
            .contains(raw_inp.mx, raw_inp.my)
    });
    for i in 0..COLOR_SLOT_COUNT {
        let r = color_chip_rect(modal, i);
        cv.register(r);
        let hov = r.contains(raw_inp.mx, raw_inp.my) && !pop_blocks_ptr;
        if hov && raw_inp.clicked && ui.drag_slider.is_none() && ui.modal_drag_anchor.is_none() {
            ui.commit_edit();
            if ui.color_popup == Some(i) {
                ui.color_popup = None;
            } else {
                ui.color_slot = i;
                ui.color_popup = Some(i);
                let col = ui.settings.theme.color_slot(i);
                let (h, s, v) = theme::rgb_to_hsv(col);
                ui.picker_hsv = Some((i, h, s, v));
            }
        }
    }

    // Base Element Color chips
    let open_slot = ui.color_popup.map(|s| s.min(COLOR_SLOT_COUNT - 1));
    for i in 0..COLOR_SLOT_COUNT {
        let r = color_chip_rect(modal, i);
        let hov = r.contains(raw_inp.mx, raw_inp.my) && !pop_blocks_ptr;
        let open = open_slot == Some(i);
        let ht = anim_step(0xab10 + i as u64, if hov { 1.0 } else { 0.0 }, 22.0);
        let pt = anim_step(
            0xab20 + i as u64,
            if hov && raw_inp.down { 1.0 } else { 0.0 },
            34.0,
        );
        let dr = r.inflate(-1.0 * pt + 0.3 * ht * (1.0 - pt));
        let fill = theme::blend(p.raised, p.fg, 0.09 * ht);
        cv.rounded(dr, 9.0, fill, 255);
        if p.solid {
            if !open {
                cv.ring_alpha(dr, 9.0, 1.0, p.line, (165.0 + 75.0 * ht) as u8);
            }
        } else {
            cv.push_glass(
                dr,
                9.0,
                GlassCorner::Squircle,
                GlassKind::Button,
                1,
                fill,
                0.42,
                if open { 0.0 } else { ht },
                pt,
                0.0,
                0.80 + 0.14 * pt,
            );
        }
    }

    // ONE unified 2D gliding Liquid Glass capsule across the 2x4 Element Color chips!
    let prev_ch_vis = anim_peek(0xab50_0003).unwrap_or(0.0);
    let ch_vis = anim_step(
        0xab50_0003,
        if open_slot.is_some() { 1.0 } else { 0.0 },
        24.0,
    );
    let ch_snap = open_slot.is_some() && prev_ch_vis <= 0.02;
    let tgt_ccol = open_slot
        .map(|s| (s % 2) as f32)
        .or_else(|| spring_peek(0xab50_0001))
        .unwrap_or(0.0);
    let tgt_crow = open_slot
        .map(|s| (s / 2) as f32)
        .or_else(|| spring_peek(0xab50_0002))
        .unwrap_or(0.0);
    let (ccol_f, cvx) = spring_step_snap(0xab50_0001, tgt_ccol, 330.0, 24.5, ch_snap);
    let (crow_f, cvy) = spring_step_snap(0xab50_0002, tgt_crow, 330.0, 24.5, ch_snap);
    let chip_w = (col_w - 8.0) * 0.5;
    if ch_vis > 0.01 {
        let cmotion = ((cvx * cvx + cvy * cvy).sqrt() / 10.0).clamp(0.0, 1.0);
        let sx = (cvx.abs() * 1.8).min(14.0);
        let sy = (cvy.abs() * 1.6).min(10.0);
        let bx = lx + ccol_f * (chip_w + 8.0) - sx * 0.5;
        let by = top_y + 138.0 + crow_f * 42.0 - sy * 0.5;
        let blob = Rect::new(bx, by, chip_w + sx, 34.0 + sy);
        let bfill = theme::blend(p.raised, p.accent, 0.24);
        if p.solid {
            cv.rounded(blob, 9.0, bfill, (255.0 * ch_vis) as u8);
            cv.ring_alpha(blob, 9.0, 1.6, p.accent, (255.0 * ch_vis) as u8);
        } else {
            cv.push_glass(
                blob,
                9.0,
                GlassCorner::Squircle,
                GlassKind::ActiveBlob,
                2,
                bfill,
                (0.60 - 0.18 * cmotion) * ch_vis,
                (0.45 + 0.50 * cmotion) * ch_vis,
                0.0,
                ch_vis,
                0.88 + 0.52 * cmotion,
            );
        }
    }

    // Crisp swatches, labels & hex tags on top of the 2D gliding Element Color capsule
    for (i, &label) in GROUP_LABELS.iter().enumerate() {
        let r = color_chip_rect(modal, i);
        let hov = r.contains(raw_inp.mx, raw_inp.my) && !pop_blocks_ptr;
        let open = open_slot == Some(i);
        let ht = anim_peek(0xab10 + i as u64).unwrap_or(0.0);
        let pt = anim_peek(0xab20 + i as u64).unwrap_or(0.0);
        let dr = r.inflate(-1.0 * pt + 0.3 * ht * (1.0 - pt));
        let fill = if open {
            theme::blend(p.raised, p.accent, 0.24)
        } else {
            theme::blend(p.raised, p.fg, 0.09 * ht)
        };
        let col = ui.settings.theme.color_slot(i);
        let dot_r = 6.0 + 0.8 * ht;
        cv.dot(dr.x + 15.0, dr.y + dr.h * 0.5, dot_r, col);
        cv.ring_alpha(
            Rect::new(
                dr.x + 15.0 - dot_r,
                dr.y + dr.h * 0.5 - dot_r,
                dot_r * 2.0,
                dot_r * 2.0,
            ),
            dot_r,
            0.9,
            p.edge,
            215,
        );
        cv.text_clip(
            if open || hov {
                Font::Semibold
            } else {
                Font::Regular
            },
            12.0,
            Rect::new(dr.x + 28.0, dr.y, dr.w - 86.0, dr.h),
            p.fg,
            label,
            false,
        );
        let hex_tag = format!("#{col:06X}");
        cv.text_right(
            Font::Mono,
            10.0,
            dr.x + dr.w - 9.0,
            dr.y + 11.0,
            if open {
                theme::legible(p.accent, &[fill])
            } else {
                p.muted
            },
            &hex_tag,
        );
    }

    // ── UI Scale cleanly anchored at bottom of Left Column ──
    let scale_y = top_y + 324.0;
    cv.fill_ink(Rect::new(lx, top_y + 312.0, col_w, 1.0), p.line, 150);
    cv.text(
        Font::Semibold,
        11.5,
        lx,
        scale_y,
        p.muted,
        "UI SCALE (CTRL + WHEEL)",
    );
    let labels = scale_stop_labels();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let cur_sc = UI_SCALE_STOPS
        .iter()
        .position(|&s| s == ui.settings.ui_scale)
        .unwrap_or(3);
    if let Some(idx) = draw_segment(
        cv,
        p,
        Rect::new(lx, scale_y + 20.0, col_w, 32.0),
        &label_refs,
        cur_sc,
        inp,
    ) {
        ui.settings.ui_scale = UI_SCALE_STOPS[idx];
    }

    // ── Right Column: Apple Liquid Glass Optical Studio + Toggles ──
    let mut ry = top_y;
    cv.text(
        Font::Semibold,
        11.5,
        rx,
        ry,
        p.muted,
        "APPLE LIQUID GLASS OPTICS",
    );
    ry += 20.0;

    let g_names: [&str; 4] = [
        GLASS_PRESETS[0].name,
        GLASS_PRESETS[1].name,
        GLASS_PRESETS[2].name,
        GLASS_PRESETS[3].name,
    ];
    let active_gp = ui.settings.theme.active_glass_preset().unwrap_or(usize::MAX);
    if let Some(idx) = draw_segment(
        cv,
        p,
        Rect::new(rx, ry, col_w, 30.0),
        &g_names,
        active_gp,
        inp,
    ) {
        ui.settings.theme.apply_glass_preset(idx);
    }
    ry += 40.0;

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
    ry += 41.0;

    let optics_paused = p.solid || ui.settings.theme.background_opacity >= 100;

    // Background blur (0..100%)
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
    ry += 41.0;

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
    ry += 41.0;

    // Cauchy RGB Chromatic Dispersion (0..100%)
    if optics_paused {
        cv.text(
            Font::Semibold,
            12.5,
            rx,
            ry + 8.0,
            p.muted,
            "Dispersion (RGB prism)",
        );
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
    ry += 41.0;

    // Glass Depth, Bevel Thickness & Specular Rim (0..100%)
    if optics_paused {
        cv.text(
            Font::Semibold,
            12.5,
            rx,
            ry + 8.0,
            p.muted,
            "Glass depth & rim",
        );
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
    ry += 46.0;

    cv.fill_ink(Rect::new(rx, ry, col_w, 1.0), p.line, 160);
    ry += 12.0;

    if draw_toggle(
        cv,
        p,
        Rect::new(rx, ry, col_w, 28.0),
        "Live desktop refraction (GPU)",
        ui.settings.theme.live_desktop_refraction,
        inp,
    ) {
        ui.settings.theme.live_desktop_refraction = !ui.settings.theme.live_desktop_refraction;
    }
    ry += 32.0;
    if draw_toggle(
        cv,
        p,
        Rect::new(rx, ry, col_w, 28.0),
        "Reduce transparency",
        ui.settings.theme.reduce_transparency,
        inp,
    ) {
        ui.settings.theme.reduce_transparency = !ui.settings.theme.reduce_transparency;
    }
    ry += 32.0;
    let motion_lbl = if cv.accessibility.still || cv.accessibility.high_contrast {
        "Reduce motion · Windows"
    } else {
        "Reduce motion"
    };
    if draw_toggle(
        cv,
        p,
        Rect::new(rx, ry, col_w, 28.0),
        motion_lbl,
        ui.settings.theme.reduce_motion,
        inp,
    ) {
        ui.settings.theme.reduce_motion = !ui.settings.theme.reduce_motion;
    }

    // ── Minimal Clean Footer (single primary Done button) ──
    let foot_y = modal.y + modal.h - 52.0;
    cv.fill_ink(
        Rect::new(modal.x + pad, foot_y - 14.0, modal.w - pad * 2.0, 1.0),
        p.line,
        180,
    );
    if draw_btn(
        cv,
        p,
        Rect::new(modal.x + modal.w - pad - 104.0, foot_y, 104.0, 34.0),
        "Done",
        true,
        false,
        inp,
    ) {
        ui.commit_edit();
        ui.color_popup = None;
        ui.overlay = Overlay::None;
    }

    // ── Floating Liquid Glass Color Picker Popover (opens ONLY on element chip click) ──
    if let Some(slot_raw) = ui.color_popup {
        let slot = slot_raw.min(COLOR_SLOT_COUNT - 1);
        let pop = color_popover_rect(modal, slot, lw, lh);
        let pop_inp = if ui.drag_slider.is_some() || ui.modal_drag_anchor.is_some() {
            InputState {
                clicked: false,
                ..raw_inp
            }
        } else {
            raw_inp
        };
        draw_color_popover(cv, p, ui, slot, pop, pop_inp);
    }

    UiAction::None
}

fn draw_color_popover(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    slot: usize,
    target_pop: Rect,
    inp: InputState,
) {
    // Shared entrance spring + gliding (x, y) spring so switching element chips glides the popover!
    let pop_t = anim_step_from(0xc010_0000, 0.0, 1.0, 28.0);
    let snap_pos = ui.modal_drag_anchor.is_some();
    let (px, _) = spring_step_px(0xc010_0001, target_pop.x, 300.0, 25.0, snap_pos);
    let (py, _) = spring_step_px(0xc010_0002, target_pop.y, 300.0, 25.0, snap_pos);
    let pop = Rect::new(px, py, target_pop.w, target_pop.h);

    let inset = -4.0 * (1.0 - pop_t);
    let vis_pop = Rect::new(
        pop.x - inset,
        pop.y - inset + 3.0 * (1.0 - pop_t),
        pop.w + inset * 2.0,
        pop.h + inset * 2.0,
    );

    if cv.live_desktop && !p.solid {
        cv.disable_surfaces();
        cv.snapshot_and_cut_modal(vis_pop, 16.0, true);
    } else {
        if !p.solid {
            cv.snapshot_backdrop_region(vis_pop);
        }
        cv.cut_ink(vis_pop, 16.0);
    }
    let pop_bg = if p.dark {
        theme::blend(p.panel, p.bg, 0.10)
    } else {
        0xff_ffff
    };
    cv.rounded(vis_pop, 16.0, pop_bg, 255);
    if p.solid {
        cv.ring_alpha(vis_pop, 16.0, 1.25, p.accent, 230);
    } else {
        cv.push_glass(
            vis_pop,
            16.0,
            GlassCorner::Squircle,
            GlassKind::Modal,
            2,
            pop_bg,
            0.76,
            0.0,
            0.0,
            0.65,
            1.15,
        );
    }

    let prev_z = cv.glass_z_boost;
    cv.glass_z_boost = 6;

    let pad = 16.0;
    let ix = pop.x + pad;
    let iw = pop.w - pad * 2.0;
    let cur_rgb = ui.settings.theme.color_slot(slot);

    // Popover header: swatch dot + element group name + optional Auto reset + close ×
    cv.dot(ix + 7.0, pop.y + 22.0, 6.0, cur_rgb);
    cv.ring_alpha(
        Rect::new(ix + 1.0, pop.y + 16.0, 12.0, 12.0),
        6.0,
        0.9,
        p.edge,
        215,
    );
    cv.text(
        Font::Semibold,
        14.0,
        ix + 20.0,
        pop.y + 13.5,
        p.fg,
        GROUP_LABELS[slot],
    );

    let ext_customized = slot >= 4 && (ui.settings.theme.custom_ext_mask & (1 << (slot - 4))) != 0;
    if ext_customized {
        let auto_r = Rect::new(pop.x + pop.w - 94.0, pop.y + 10.0, 50.0, 24.0);
        if draw_btn(cv, p, auto_r, "Auto", false, false, inp) {
            ui.commit_edit();
            ui.settings.theme.custom_ext_mask &= !(1 << (slot - 4));
            let c = ui.settings.theme.color_slot(slot);
            let (h, s, v) = theme::rgb_to_hsv(c);
            ui.picker_hsv = Some((slot, h, s, v));
        }
    }

    let close_r = Rect::new(pop.x + pop.w - 38.0, pop.y + 10.0, 24.0, 24.0);
    cv.register(close_r);
    let chov = close_r.contains(inp.mx, inp.my);
    let cht = anim_step(0xc010_c105, if chov { 1.0 } else { 0.0 }, 24.0);
    if cht > 0.01 {
        cv.rounded_ink(close_r, 7.0, p.fg, (24.0 * cht) as u8);
    }
    let ccx = close_r.x + 12.0;
    let ccy = close_r.y + 12.0;
    cv.line(ccx - 4.0, ccy - 4.0, ccx + 4.0, ccy + 4.0, 1.4, p.fg);
    cv.line(ccx + 4.0, ccy - 4.0, ccx - 4.0, ccy + 4.0, 1.4, p.fg);
    if chov && inp.clicked {
        ui.commit_edit();
        ui.color_popup = None;
        cv.glass_z_boost = prev_z;
        return;
    }

    // Keep HSV state synced for the selected slot (preserving Hue when Sat/Val hit 0!)
    let (mut hue_deg, mut sat, mut val) = match ui.picker_hsv {
        Some((s_idx, h, s, v)) if s_idx == slot => (h, s, v),
        _ => {
            let (h, s, v) = theme::rgb_to_hsv(cur_rgb);
            ui.picker_hsv = Some((slot, h, s, v));
            (h, s, v)
        }
    };

    // ── 2D Saturation × Brightness Color Canvas ──
    let sv_r = Rect::new(ix, pop.y + 42.0, iw, 136.0);
    cv.register(sv_r);
    cv.hsv_square(sv_r, hue_deg, 10.0);
    cv.ring_alpha(sv_r, 10.0, 1.0, p.edge, 210);

    let mut color_picked = false;
    if inp.pressed && sv_r.contains(inp.mx, inp.my) {
        ui.commit_edit();
        ui.drag_slider = Some("hsv_sv");
    }
    if inp.down && ui.drag_slider == Some("hsv_sv") {
        sat = ((inp.mx - sv_r.x) / sv_r.w.max(1.0)).clamp(0.0, 1.0);
        val = (1.0 - (inp.my - sv_r.y) / sv_r.h.max(1.0)).clamp(0.0, 1.0);
        color_picked = true;
    }

    let sv_drag_t = anim_step(
        0xc010_5a70,
        if ui.drag_slider == Some("hsv_sv") { 1.0 } else { 0.0 },
        30.0,
    );
    let rx_dot = sv_r.x + sat * sv_r.w;
    let ry_dot = sv_r.y + (1.0 - val) * sv_r.h;
    let picked_preview = theme::hsv_to_rgb(hue_deg, sat, val);
    cv.dot(rx_dot, ry_dot, 7.6 + 1.8 * sv_drag_t, 0x00_0000);
    cv.dot(rx_dot, ry_dot, 6.2 + 1.6 * sv_drag_t, 0xff_ffff);
    cv.dot(rx_dot, ry_dot, 4.2 + 1.2 * sv_drag_t, picked_preview);

    // ── Rainbow Hue Spectrum Bar ──
    let hue_r = Rect::new(ix, sv_r.y + sv_r.h + 10.0, iw, 18.0);
    cv.register(hue_r);
    cv.hue_bar(hue_r, 9.0, 0.0);
    cv.ring_alpha(hue_r, 9.0, 0.9, p.edge, 190);
    if inp.pressed && hue_r.contains(inp.mx, inp.my) {
        ui.commit_edit();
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
    let hue_drag_t = anim_step(
        0xc010_4a00,
        if ui.drag_slider == Some("hsv_hue") { 1.0 } else { 0.0 },
        30.0,
    );
    let hx = hue_r.x + (hue_deg / 360.0).clamp(0.0, 1.0) * hue_r.w;
    let hy = hue_r.y + hue_r.h * 0.5;
    cv.dot(hx, hy, 8.4 + 1.6 * hue_drag_t, 0x00_0000);
    cv.dot(hx, hy, 7.1 + 1.4 * hue_drag_t, 0xff_ffff);
    cv.dot(
        hx,
        hy,
        4.6 + 1.0 * hue_drag_t,
        theme::hsv_to_rgb(hue_deg, 1.0, 1.0),
    );

    if color_picked {
        let next = theme::hsv_to_rgb(hue_deg, sat, val);
        ui.picker_hsv = Some((slot, hue_deg, sat, val));
        ui.settings.theme.set_color_slot(slot, next);
    }

    // ── 12 Role-Aware Quick Swatches with Gliding Selection Ring ──
    let sw_y = hue_r.y + hue_r.h + 12.0;
    let swatches = if matches!(slot, 0 | 1 | 4 | 5) {
        &SURFACE_SWATCHES
    } else {
        &INK_SWATCHES
    };
    let step = iw / 12.0;
    for (i, &c) in swatches.iter().enumerate() {
        let cx = ix + (i as f32 + 0.5) * step;
        let cy = sw_y + 10.0;
        let hit = Rect::new(cx - 11.0, cy - 11.0, 22.0, 22.0);
        cv.register(hit);
        if hit.contains(inp.mx, inp.my) && inp.clicked {
            ui.commit_edit();
            ui.settings.theme.set_color_slot(slot, c);
            let (nh, ns, nv) = theme::rgb_to_hsv(c);
            ui.picker_hsv = Some((slot, nh, ns, nv));
        }
    }
    let live_now = ui.settings.theme.color_slot(slot);
    let matched_idx = swatches.iter().position(|&c| c == live_now);
    let prev_sw_vis = anim_peek(0xc010_5101).unwrap_or(if matched_idx.is_some() { 1.0 } else { 0.0 });
    let sw_vis = anim_step(
        0xc010_5101,
        if matched_idx.is_some() { 1.0 } else { 0.0 },
        24.0,
    );
    let sw_tgt = matched_idx
        .map(|i| i as f32)
        .or_else(|| spring_peek(0xc010_5102))
        .unwrap_or(0.0);
    let (sw_f, sw_vel) = spring_step_snap(
        0xc010_5102,
        sw_tgt,
        360.0,
        26.0,
        matched_idx.is_some() && prev_sw_vis <= 0.02,
    );
    for (i, &c) in swatches.iter().enumerate() {
        let cx = ix + (i as f32 + 0.5) * step;
        let cy = sw_y + 10.0;
        let hit = Rect::new(cx - 11.0, cy - 11.0, 22.0, 22.0);
        let hov = hit.contains(inp.mx, inp.my);
        let matched = matched_idx == Some(i);
        let st = anim_step(0xc010_5000 + i as u64, if hov { 1.0 } else { 0.0 }, 26.0);
        if !matched && st > 0.02 {
            let rr = 9.5 + 1.2 * st;
            cv.ring(
                Rect::new(cx - rr, cy - rr, rr * 2.0, rr * 2.0),
                rr,
                1.2,
                p.muted,
            );
        }
        let dr = 7.4 + 0.9 * st;
        cv.dot(cx, cy, dr, c);
        cv.ring_alpha(
            Rect::new(cx - dr, cy - dr, dr * 2.0, dr * 2.0),
            dr,
            0.8,
            p.edge,
            175,
        );
    }
    if sw_vis > 0.02 {
        let sx = ix + (sw_f + 0.5) * step;
        let sy = sw_y + 10.0;
        let stretch = (sw_vel.abs() * 0.65).min(10.0);
        let rr = 9.8;
        cv.ring_alpha(
            Rect::new(sx - rr - stretch * 0.5, sy - rr, rr * 2.0 + stretch, rr * 2.0),
            rr,
            1.8,
            p.fg,
            (255.0 * sw_vis) as u8,
        );
    }

    // ── Hex Input + Live Swatch / Contrast Badge ──
    let hex_y = sw_y + 30.0;
    let live_rgb = ui.settings.theme.color_slot(slot);
    let hex_str = format!("#{live_rgb:06X}");
    draw_input(
        ui,
        cv,
        p,
        EditField::CustomHex,
        Rect::new(ix, hex_y, 108.0, 30.0),
        &hex_str,
        "#78B7FF",
        inp,
    );
    let sample_r = Rect::new(ix + 116.0, hex_y, iw - 116.0, 30.0);
    cv.rounded_ink(sample_r, 9.0, live_rgb, 255);
    cv.ring_alpha(sample_r, 9.0, 1.0, p.edge, 210);
    let sample_label = if matches!(slot, 2 | 3 | 7) {
        let cr = theme::ratio(live_rgb, ui.settings.theme.color_slot(1));
        format!("{} · {cr:.1}:1", GROUP_LABELS[slot])
    } else {
        GROUP_LABELS[slot].to_owned()
    };
    cv.text_clip(
        Font::Semibold,
        12.0,
        sample_r,
        theme::ink(live_rgb),
        &sample_label,
        true,
    );

    cv.glass_z_boost = prev_z;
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
    let (closed, div_y) = draw_modal_header(cv, p, ui, modal, "Options", "", inp);
    if closed {
        ui.overlay = Overlay::None;
        return UiAction::None;
    }

    let pad = 22.0;
    let x = modal.x + pad;
    let w = modal.w - pad * 2.0;
    let mut y = div_y + 18.0;

    let startup_lbl = match ui.startup {
        Startup::Checking => "Start with Windows (checking…)",
        Startup::Unavailable => "Start with Windows (unavailable)",
        Startup::Enabled(_) => "Start with Windows",
    };
    let startup_on = matches!(ui.startup, Startup::Enabled(true));
    if draw_toggle(cv, p, Rect::new(x, y, w, 28.0), startup_lbl, startup_on, inp) {
        act = UiAction::ToggleStartup;
    }
    y += 34.0;
    if draw_toggle(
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
            ui.set_notice(
                "Click Confirm reset again within 4s to clear local stats.",
                inp.now,
            );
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
    let (closed, div_y) = draw_modal_header(
        cv,
        p,
        ui,
        modal,
        "Software updates",
        &format!(
            "Quota Watch v{} · GitHub Releases (N1ades/quota-watch)",
            updater::VERSION
        ),
        inp,
    );
    if closed {
        ui.overlay = Overlay::None;
        return UiAction::None;
    }

    let pad = 22.0;
    let x = modal.x + pad;
    let w = modal.w - pad * 2.0;
    let status_r = Rect::new(x, div_y + 18.0, w, 118.0);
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
        11.0,
        Rect::new(status_r.x + 16.0, status_r.y + 82.0, status_r.w - 32.0, 22.0),
        p.muted,
        "Verified via GitHub SHA-256 digest, PE x64 header, private ACLs & auto-rollback.",
        false,
    );

    let foot_y = modal.y + modal.h - 52.0;
    if !snap.update.busy()
        && draw_btn(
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
