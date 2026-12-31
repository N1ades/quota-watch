//! Active chats page: sortable per-chat live context & cache telemetry,
//! empirical token pricing, actionable cache-miss alert banner, and context growth chart.

use super::{
    Paint, UiAction, UiState, anim_key, draw_card, draw_scrollbar, draw_segment, range_index,
    sort_chats,
};
use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::config::{ChartRange, ChatSort};
use crate::native::InputState;
use crate::sync;
use crate::theme;
use crate::time_util;
use crate::tracker::DashboardSnapshot;

pub fn draw(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    snap: &DashboardSnapshot,
    area: Rect,
    inp: InputState,
    now_utc: i64,
) -> UiAction {
    let ct = &snap.chat_telemetry;
    let total_in = ct.total_fresh + ct.total_cache;
    let cache_pct = if total_in > 0 {
        (ct.total_cache as f64 / total_in as f64) * 100.0
    } else {
        100.0
    };

    // ── Header metrics bar ──
    let top_h = 34.0;
    let badge_txt = if ct.active_misses_now > 0 {
        format!("{} ACTIVE MISSES", ct.active_misses_now)
    } else if ct.total_misses > 0 {
        format!("{} MISSES · OK NOW", ct.total_misses)
    } else {
        "NO CACHE MISSES".into()
    };
    let badge_col = if ct.active_misses_now > 0 { p.err } else { p.ok };
    let bw = cv.measure(Font::Semibold, 12.0, &badge_txt) + 22.0;
    let br = Rect::new(area.x, area.y + 3.0, bw, 26.0);
    cv.rounded_ink(br, 13.0, badge_col, if p.dark { 45 } else { 32 });
    cv.ring_alpha(br, 13.0, 1.0, badge_col, 170);
    cv.text_clip(Font::Semibold, 12.0, br, badge_col, &badge_txt, true);

    let hit_txt = format!("Cache hit {:.0}% · {} active chats", cache_pct, ct.chats.len());
    cv.text(Font::Semibold, 13.0, area.x + bw + 14.0, area.y + 8.0, p.fg, &hit_txt);

    let pr = snap.pricing_for(ui.settings.group);
    let price_txt = if pr.pct_per_1m_wk > 0.0001 {
        format!(
            "Token price: wk {:.3}%/1M · 5h {:.3}%/1M · fresh ~{:.2}%/1M",
            pr.pct_per_1m_wk, pr.pct_per_1m_5h, pr.pct_per_1m_weighted_wk
        )
    } else {
        "Token price calibrating from live polls…".into()
    };
    cv.text_right(
        Font::Mono,
        11.5,
        area.x + area.w,
        area.y + 9.0,
        p.muted,
        &price_txt,
    );

    // ── Sortable Chats Table Card ──
    let tbl_y = area.y + top_h + 10.0;
    let tbl_h = 310.0;
    let card = Rect::new(area.x, tbl_y, area.w, tbl_h);
    draw_card(ui, cv, p, card, inp);

    let sorted = sort_chats(&ct.chats, ui.settings.chat_sort, ui.settings.chat_sort_asc);
    let row_h = 30.0;
    let max_rows = 8usize;
    let scrollable = sorted.len() > max_rows;
    let pad = 16.0;
    let inner_w = card.w - pad * 2.0 - if scrollable { 14.0 } else { 0.0 };
    let cols: [(ChatSort, &str, f32, bool); 10] = [
        (ChatSort::Chat, "CHAT", 0.00, false),
        (ChatSort::Ctx, "CTX", 0.28, true),
        (ChatSort::Time, "TIME", 0.35, true),
        (ChatSort::Steps, "STEPS", 0.46, true),
        (ChatSort::Fresh, "FRESH", 0.53, true),
        (ChatSort::Cache, "CACHE", 0.62, true),
        (ChatSort::Out, "OUT", 0.71, true),
        (ChatSort::Img, "IMG", 0.78, true),
        (ChatSort::Miss, "MISS", 0.84, true),
        (ChatSort::Share, "SHARE", 0.91, true),
    ];

    let hdr_y = card.y + 12.0;
    // Detect column sort clicks first so the active sort capsule glides immediately on frame 0
    for (idx, &(sort_key, _, frac, _)) in cols.iter().enumerate() {
        let next_frac = cols.get(idx + 1).map_or(1.0, |c| c.2);
        let x0 = card.x + pad + frac * inner_w;
        let w = (next_frac - frac) * inner_w;
        let hr = Rect::new(x0, hdr_y, w.max(36.0), 22.0);
        cv.register(hr);
        if hr.contains(inp.mx, inp.my) && inp.clicked {
            if ui.settings.chat_sort == sort_key {
                ui.settings.chat_sort_asc = !ui.settings.chat_sort_asc;
            } else {
                ui.settings.chat_sort = sort_key;
                ui.settings.chat_sort_asc = sort_key.default_asc();
            }
        }
    }

    // Gliding Liquid Glass highlight pill behind the active sort column
    let act_col_idx = cols
        .iter()
        .position(|c| c.0 == ui.settings.chat_sort)
        .unwrap_or(0);
    let act_x0 = card.x + pad + cols[act_col_idx].2 * inner_w;
    let act_next = cols.get(act_col_idx + 1).map_or(1.0, |c| c.2);
    let act_w = ((act_next - cols[act_col_idx].2) * inner_w).max(36.0);
    let (pill_tgt_x, pill_tgt_w) = if cols[act_col_idx].3 {
        (act_x0 + 4.0, (act_w - 2.0).max(32.0))
    } else {
        (act_x0 - 4.0, act_w)
    };
    let (sx, svx) = ui.kit.anim.spring_px(0xc4a9_0001, pill_tgt_x, 340.0, 25.0, false);
    let (sw, _) = ui.kit.anim.spring_px(0xc4a9_0002, pill_tgt_w, 340.0, 25.0, false);
    let smotion = (svx.abs() / 900.0).clamp(0.0, 1.0);
    let sort_pill = Rect::new(sx, hdr_y - 1.0, sw, 22.0);
    if p.solid {
        cv.rounded_ink(sort_pill, 7.0, p.accent, 34);
    } else {
        cv.push_glass(
            sort_pill,
            7.0,
            GlassCorner::Squircle,
            GlassKind::ActiveBlob,
            2,
            theme::blend(p.raised, p.accent, 0.22),
            0.44 - 0.12 * smotion,
            0.25_f32.max(0.85 * smotion),
            0.0,
            1.0,
            0.78 + 0.35 * smotion,
        );
    }

    for (idx, &(sort_key, label, frac, right)) in cols.iter().enumerate() {
        let next_frac = cols.get(idx + 1).map_or(1.0, |c| c.2);
        let x0 = card.x + pad + frac * inner_w;
        let w = (next_frac - frac) * inner_w;
        let hr = Rect::new(x0, hdr_y, w.max(36.0), 22.0);
        let active = ui.settings.chat_sort == sort_key;
        let hov = hr.contains(inp.mx, inp.my);
        let ht = ui.kit.anim.step(0xc4a0 + idx as u64, if hov && !active { 1.0 } else { 0.0 }, 24.0);
        if ht > 0.02 && !active {
            cv.rounded_ink(hr.inflate(2.0), 6.0, p.fg, (16.0 * ht) as u8);
        }
        let txt = if active {
            format!("{label} {}", if ui.settings.chat_sort_asc { "∧" } else { "∨" })
        } else {
            label.to_owned()
        };
        let col = if active || hov { p.fg } else { p.muted };
        if right {
            cv.text_right(Font::Semibold, 11.0, x0 + w - 2.0, hdr_y + 4.0, col, &txt);
        } else {
            cv.text(Font::Semibold, 11.0, x0, hdr_y + 4.0, col, &txt);
        }
    }
    cv.fill_ink(Rect::new(card.x + pad, hdr_y + 24.0, inner_w, 1.0), p.line, 200);

    if card.contains(inp.mx, inp.my) && inp.wheel != 0.0 && scrollable {
        let max_sc = (sorted.len() - max_rows) as f32;
        ui.chats_scroll = (ui.chats_scroll - inp.wheel).clamp(0.0, max_sc);
    }
    if scrollable {
        let track = Rect::new(
            card.x + card.w - 14.0,
            hdr_y + 30.0,
            6.0,
            max_rows as f32 * row_h,
        );
        let mut sc = ui.chats_scroll;
        draw_scrollbar(
            ui,
            cv,
            p,
            "chats_scroll",
            track,
            &mut sc,
            max_rows,
            sorted.len(),
            inp,
        );
        ui.chats_scroll = sc;
    }
    let start_row = ui.chats_scroll.round() as usize;

    if sorted.is_empty() {
        cv.text_clip(
            Font::Regular,
            13.0,
            Rect::new(card.x + pad, hdr_y + 44.0, inner_w, 180.0),
            p.muted,
            "No active Antigravity chats recorded in this window yet.",
            true,
        );
    } else {
        for (vi, chat) in sorted.iter().skip(start_row).take(max_rows).enumerate() {
            let ry = hdr_y + 30.0 + vi as f32 * row_h;
            let row_r = Rect::new(card.x + pad - 4.0, ry + 1.0, inner_w + 8.0, row_h - 2.0);
            cv.register_hover_zone(row_r);
            let rhov = row_r.contains(inp.mx, inp.my);
            let rht = ui.kit.anim.step(anim_key(0xc4b0 + vi as u64, row_r), if rhov { 1.0 } else { 0.0 }, 24.0);
            if rht > 0.02 {
                cv.rounded_ink(row_r, 7.0, p.fg, (13.0 * rht) as u8);
            }
            if vi > 0 {
                cv.fill_ink(Rect::new(card.x + pad, ry, inner_w, 1.0), p.line, 110);
            }
            let dot_col = if chat.color_idx >= 0 {
                sync::peer_color(chat.color_idx as u8, p.dark)
            } else {
                p.muted
            };
            cv.dot(card.x + pad + 5.0, ry + row_h * 0.5, 3.8, dot_col);
            cv.text_clip(
                Font::Regular,
                13.0,
                Rect::new(card.x + pad + 15.0, ry, inner_w * 0.27 - 16.0, row_h),
                p.fg,
                &chat.title,
                false,
            );
            let ctx_col = if chat.current_ctx >= 350_000 {
                p.err
            } else if chat.current_ctx >= 200_000 {
                p.warn
            } else {
                p.fg
            };
            let cell_r = |idx: usize| -> f32 {
                let next_frac = cols.get(idx + 1).map_or(1.0, |c| c.2);
                card.x + pad + next_frac * inner_w - 2.0
            };
            let ty = ry + 8.0;
            cv.text_right(Font::Mono, 12.0, cell_r(1), ty, ctx_col, &time_util::format_tokens(chat.current_ctx));
            let span_txt = format!(
                "{}-{}",
                time_util::format_local_hm(chat.first_ts, ui.offset_secs),
                time_util::format_local_hm(chat.last_ts, ui.offset_secs)
            );
            cv.text_right(Font::Mono, 11.5, cell_r(2), ty, p.muted, &span_txt);
            cv.text_right(Font::Mono, 12.0, cell_r(3), ty, p.fg, &chat.turns.to_string());
            let fresh_col = if chat.fresh_tokens >= 10_000_000 {
                p.err
            } else if chat.fresh_tokens >= 3_000_000 {
                p.warn
            } else {
                p.fg
            };
            cv.text_right(Font::Mono, 12.0, cell_r(4), ty, fresh_col, &time_util::format_tokens(chat.fresh_tokens));
            cv.text_right(Font::Mono, 12.0, cell_r(5), ty, p.muted, &time_util::format_tokens(chat.cache_tokens));
            cv.text_right(Font::Mono, 12.0, cell_r(6), ty, p.muted, &time_util::format_tokens(chat.output_tokens));
            cv.text_right(
                Font::Mono,
                12.0,
                cell_r(7),
                ty,
                if chat.images >= 20 { p.warn } else { p.muted },
                &chat.images.to_string(),
            );
            let miss_str = if chat.cache_misses > 0 {
                chat.cache_misses.to_string()
            } else {
                "—".into()
            };
            cv.text_right(
                Font::Mono,
                12.0,
                cell_r(8),
                ty,
                if chat.active_misses > 0 { p.err } else if chat.cache_misses > 0 { p.warn } else { p.muted },
                &miss_str,
            );
            cv.text_right(
                Font::Semibold,
                12.0,
                cell_r(9),
                ty,
                p.accent,
                &format!("{:.0}%", chat.share_pct),
            );
        }
    }

    // Actionable cache-miss alert footer inside card (no noisy static hint when healthy)
    if let Some(offender) = sorted.iter().find(|c| c.active_misses > 0) {
        let msg = format!(
            "Cache alert: \"{}\" — {} recent misses (ctx {}) · run /compact or batch image reads",
            offender.title,
            offender.active_misses,
            time_util::format_tokens(offender.current_ctx)
        );
        cv.text_clip(
            Font::Semibold,
            12.0,
            Rect::new(card.x + pad, card.y + card.h - 28.0, inner_w, 20.0),
            p.err,
            &msg,
            false,
        );
    }

    // ── Bottom Card: Context Growth Chart ──
    let cy = tbl_y + tbl_h + 14.0;
    let ch = (area.y + area.h - cy).max(156.0);
    let c_card = Rect::new(area.x, cy, area.w, ch);
    draw_card(ui, cv, p, c_card, inp);
    cv.text(
        Font::Semibold,
        14.0,
        c_card.x + 18.0,
        c_card.y + 13.0,
        p.fg,
        "Context growth & cache-miss events",
    );
    let range_r = Rect::new(c_card.x + c_card.w - 146.0, c_card.y + 9.0, 130.0, 26.0);
    if let Some(idx) = draw_segment(
        ui,
        cv,
        p,
        range_r,
        &["5h", "24h", "7d"],
        range_index(ui.settings.range),
        inp,
    ) {
        ui.settings.range = ChartRange::ALL[idx];
    }

    let plot = Rect::new(c_card.x + 18.0, c_card.y + 52.0, c_card.w - 36.0, (c_card.h - 68.0).max(56.0));
    let span = ui.settings.range.seconds();
    let start = now_utc - span;
    for (i, lbl) in [(0, "500k"), (1, "250k"), (2, "0k")] {
        let y = plot.y + (i as f32 * 0.5) * plot.h;
        cv.fill_ink(Rect::new(plot.x, y, plot.w, 1.0), p.fg, 22);
        let label_y = if i == 0 { y + 3.0 } else { y - 13.0 };
        cv.text_right(Font::Mono, 10.5, plot.x + plot.w - 2.0, label_y, p.muted, lbl);
    }
    let guide_y = plot.y + (1.0 - 200_000.0 / 500_000.0) * plot.h;
    cv.polyline(
        &[(plot.x, guide_y), (plot.x + plot.w, guide_y)],
        1.2,
        theme::blend(p.warn, p.muted, 0.25),
        true,
    );
    for ci in 0u8..4 {
        let col = sync::peer_color(ci, p.dark);
        let pts: Vec<(f32, f32, bool)> = ct
            .ctx_points
            .iter()
            .filter(|pt| pt.chat_idx == ci && pt.ts >= start)
            .map(|pt| {
                let u = ((pt.ts - start) as f32 / span as f32).clamp(0.0, 1.0);
                let x = plot.x + u * plot.w;
                let y = plot.y + (1.0 - (pt.ctx_tokens as f32 / 500_000.0).clamp(0.0, 1.0)) * plot.h;
                (x, y, pt.is_miss)
            })
            .collect();
        if pts.len() >= 2 {
            let xy: Vec<(f32, f32)> = pts.iter().map(|&(x, y, _)| (x, y)).collect();
            cv.polyline(&xy, 2.2, col, false);
        }
        for &(x, y, miss) in &pts {
            if miss {
                cv.dot(x, y, 3.8, p.err);
            }
        }
    }

    UiAction::None
}
