//! Activity page: chronological quota drop log with actor badges,
//! Family-only filter, quick refresh, and summary copy.

use super::{Paint, UiAction, UiState, draw_btn, draw_card};
use crate::canvas::{Canvas, Font, Rect};
use crate::native::InputState;
use crate::theme;
use crate::time_util;
use crate::tracker::{Actor, DashboardSnapshot};

pub fn draw(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    snap: &DashboardSnapshot,
    area: Rect,
    inp: InputState,
    now_utc: i64,
) -> UiAction {
    let mut act = UiAction::None;

    let fam_count = snap
        .events
        .iter()
        .filter(|e| matches!(e.actor, Actor::Family | Actor::Mixed))
        .count();
    let you_count = snap
        .events
        .iter()
        .filter(|e| matches!(e.actor, Actor::You | Actor::Mixed))
        .count();

    // ── Top filter & action bar ──
    let fam_btn = Rect::new(area.x, area.y + 2.0, 118.0, 30.0);
    if draw_btn(
        cv,
        p,
        fam_btn,
        if ui.settings.family_only {
            "Family only · On"
        } else {
            "Family only"
        },
        ui.settings.family_only,
        false,
        inp,
    ) {
        ui.settings.family_only = !ui.settings.family_only;
        ui.activity_scroll = 0.0;
    }

    let summary_txt = format!(
        "{} drops · {} You · {} Family",
        snap.events.len(),
        you_count,
        fam_count
    );
    cv.text(
        Font::Regular,
        13.0,
        area.x + 132.0,
        area.y + 9.0,
        p.muted,
        &summary_txt,
    );

    let copy_r = Rect::new(area.x + area.w - 120.0, area.y + 2.0, 120.0, 30.0);
    let ref_r = Rect::new(copy_r.x - 114.0, area.y + 2.0, 104.0, 30.0);
    if draw_btn(cv, p, ref_r, "Refresh now", false, false, inp) {
        act = UiAction::RefreshNow;
    }
    if draw_btn(cv, p, copy_r, "Copy summary", false, false, inp) {
        act = UiAction::CopySummary;
    }

    // ── Drops Table Card ──
    let card = Rect::new(area.x, area.y + 44.0, area.w, area.h - 44.0);
    draw_card(cv, p, card);

    let pad = 18.0;
    let inner_w = card.w - pad * 2.0;
    let hdr_y = card.y + 14.0;

    cv.text(Font::Semibold, 11.0, card.x + pad, hdr_y, p.muted, "ACTOR");
    cv.text(
        Font::Semibold,
        11.0,
        card.x + pad + 82.0,
        hdr_y,
        p.muted,
        "TIME",
    );
    cv.text(
        Font::Semibold,
        11.0,
        card.x + pad + 218.0,
        hdr_y,
        p.muted,
        "QUOTA POOL",
    );
    cv.text_right(
        Font::Semibold,
        11.0,
        card.x + pad + 425.0,
        hdr_y,
        p.muted,
        "DROP",
    );
    cv.text_right(
        Font::Semibold,
        11.0,
        card.x + pad + 530.0,
        hdr_y,
        p.muted,
        "REMAINING",
    );
    cv.text_right(
        Font::Semibold,
        11.0,
        card.x + pad + inner_w,
        hdr_y,
        p.muted,
        "LOCAL ACTIVITY",
    );
    cv.fill_ink(
        Rect::new(card.x + pad, hdr_y + 20.0, inner_w, 1.0),
        p.line,
        190,
    );

    let filtered: Vec<_> = snap
        .events
        .iter()
        .rev()
        .filter(|e| !ui.settings.family_only || matches!(e.actor, Actor::Family | Actor::Mixed))
        .collect();

    let list_y = hdr_y + 28.0;
    let footer_h = 30.0;
    let list_h = (card.y + card.h - footer_h - list_y).max(64.0);
    let row_h = 32.0;
    let visible = (list_h / row_h).floor().max(1.0) as usize;

    if card.contains(inp.mx, inp.my) && inp.wheel != 0.0 && filtered.len() > visible {
        let max_sc = (filtered.len() - visible) as f32;
        ui.activity_scroll = (ui.activity_scroll - inp.wheel * 2.0).clamp(0.0, max_sc);
    }
    let start = ui.activity_scroll.round() as usize;

    if filtered.is_empty() {
        cv.text_clip(
            Font::Regular,
            13.5,
            Rect::new(card.x + pad, list_y + 24.0, inner_w, 140.0),
            p.muted,
            if ui.settings.family_only {
                "No Family or shared-device drops recorded yet."
            } else {
                "No quota changes recorded yet. Events appear automatically as Antigravity polls."
            },
            true,
        );
    } else {
        for (vi, ev) in filtered.iter().skip(start).take(visible).enumerate() {
            let ry = list_y + vi as f32 * row_h;
            if vi > 0 {
                cv.fill_ink(Rect::new(card.x + pad, ry, inner_w, 1.0), p.line, 95);
            }
            let badge_col = match ev.actor {
                Actor::You => p.accent,
                Actor::Family => p.family,
                Actor::Mixed => p.warn,
                Actor::Prior => p.muted,
                Actor::Reset => p.ok,
            };
            let badge_r = Rect::new(card.x + pad, ry + 6.0, 52.0, 20.0);
            cv.rounded_ink(badge_r, 6.0, badge_col, if p.dark { 46 } else { 32 });
            cv.text_clip(
                Font::Semibold,
                10.5,
                badge_r,
                theme::legible(badge_col, &[p.panel]),
                ev.actor.badge(),
                true,
            );

            let ts_str = time_util::format_local_short(ev.ts, now_utc, ui.offset_secs);
            cv.text(
                Font::Mono,
                12.0,
                card.x + pad + 82.0,
                ry + 9.0,
                p.muted,
                &ts_str,
            );
            cv.text(
                Font::Semibold,
                12.5,
                card.x + pad + 218.0,
                ry + 8.5,
                p.fg,
                ev.bucket.label(),
            );

            let delta_str = if ev.actor == Actor::Reset {
                format!("+{:.1}%", ev.delta_pct.abs())
            } else {
                format!("-{:.1}%", ev.delta_pct.abs())
            };
            let delta_col = if ev.actor == Actor::Reset {
                p.ok
            } else {
                badge_col
            };
            cv.text_right(
                Font::Mono,
                12.5,
                card.x + pad + 425.0,
                ry + 9.0,
                theme::legible(delta_col, &[p.panel]),
                &delta_str,
            );

            cv.text_right(
                Font::Mono,
                12.0,
                card.x + pad + 530.0,
                ry + 9.0,
                p.muted,
                &format!("{:.1}%", ev.remaining_pct),
            );

            let detail = if ev.actor == Actor::Reset {
                "Quota cycle reset".to_owned()
            } else if ev.local_turns > 0 {
                format!(
                    "{} turn{} · {} tok",
                    ev.local_turns,
                    if ev.local_turns == 1 { "" } else { "s" },
                    time_util::format_tokens(ev.local_tokens)
                )
            } else {
                "0 local turns (other PC)".to_owned()
            };
            cv.text_right(
                Font::Regular,
                12.0,
                card.x + pad + inner_w,
                ry + 9.0,
                if ev.local_turns > 0 { p.fg } else { p.muted },
                &detail,
            );
        }

        // Thin scrollbar indicator when more rows exist
        if filtered.len() > visible {
            let max_sc = (filtered.len() - visible) as f32;
            let frac = (ui.activity_scroll / max_sc).clamp(0.0, 1.0);
            let track_h = visible as f32 * row_h;
            let thumb_h = ((visible as f32 / filtered.len() as f32) * track_h).clamp(24.0, track_h);
            let ty = list_y + frac * (track_h - thumb_h);
            cv.rounded_ink(
                Rect::new(card.x + card.w - 7.0, ty, 3.5, thumb_h),
                1.75,
                p.muted,
                140,
            );
        }
    }

    // Footer status note
    let foot_y = card.y + card.h - 24.0;
    cv.text(
        Font::Regular,
        11.5,
        card.x + pad,
        foot_y,
        p.muted,
        "Auto-subtracts local Antigravity logs · Persisted in %LOCALAPPDATA%\\Quota Watch",
    );
    if filtered.len() > visible {
        cv.text_right(
            Font::Mono,
            11.0,
            card.x + pad + inner_w,
            foot_y,
            p.muted,
            &format!(
                "{}–{} of {}",
                start + 1,
                (start + visible).min(filtered.len()),
                filtered.len()
            ),
        );
    }

    act
}
