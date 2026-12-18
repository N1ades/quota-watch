//! Overview page: Hero 5h & Weekly quota gauges (with multi-peer segments, 5h weekly slices,
//! D1–D7 day ruler & runway forecasts), live interactive Timeline with Liquid Glass inspection
//! loupe, and compact All Quota Pools summary.

use super::{
    Paint, UiAction, UiState, anim_key, anim_peek, anim_step, anim_step_from, draw_btn, draw_card,
    draw_segment, group_index, group_tabs, mode_index, range_index, spring_peek, spring_step,
    spring_step_snap,
};
use crate::antigravity::BucketId;
use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::config::{ChartMode, ChartRange, ModelGroup};
use crate::native::InputState;
use crate::sync;
use crate::theme;
use crate::time_util;
use crate::tracker::{DashboardSnapshot, ForecastVerdict};

const PLOT_RECT: Rect = Rect::new(270.0, 362.0, 848.0, 140.0);

/// Returns `(elapsed_frac, elapsed_secs)` within the active 5h or 7d cycle when `reset_ts` is known.
pub fn cycle_elapsed(bucket_id: BucketId, reset_ts: Option<i64>, now_utc: i64) -> Option<(f32, i64)> {
    let reset = reset_ts?;
    let window = bucket_id.window_secs();
    if window <= 0 {
        return None;
    }
    let rem = (reset - now_utc).clamp(0, window);
    let elapsed = (window - rem).clamp(0, window);
    Some(((elapsed as f64 / window as f64) as f32, elapsed))
}

pub fn draw_underlay(
    cv: &mut Canvas,
    p: Paint,
    ui: &UiState,
    snap: &DashboardSnapshot,
    now_utc: i64,
) {
    if p.solid || ui.settings.chart_mode != ChartMode::Quota {
        return;
    }
    let primary = match ui.settings.group {
        ModelGroup::Gemini => BucketId::Gemini5h,
        ModelGroup::ThirdParty => BucketId::ThirdParty5h,
    };
    let span = ui.settings.range.seconds();
    let start = now_utc - span;
    let pts: Vec<(f32, f32)> = snap
        .timeline
        .iter()
        .filter(|pt| pt.bucket == primary && pt.ts >= start)
        .map(|pt| {
            let u = ((pt.ts - start) as f32 / span as f32).clamp(0.0, 1.0);
            let x = PLOT_RECT.x + u * PLOT_RECT.w;
            let y = PLOT_RECT.y + (1.0 - (pt.remaining_pct as f32 / 100.0).clamp(0.0, 1.0)) * PLOT_RECT.h;
            (x, y)
        })
        .collect();
    if pts.len() >= 2 {
        cv.chart_area(&pts, PLOT_RECT.y + PLOT_RECT.h, p.accent);
    }
}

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

    // ── Row 1: Model group selector + Refresh / Copy summary ──
    let tabs = group_tabs(snap);
    let tab_refs = [tabs[0].as_str(), tabs[1].as_str()];
    if let Some(idx) = draw_segment(
        cv,
        p,
        Rect::new(area.x, area.y, 336.0, 34.0),
        &tab_refs,
        group_index(ui.settings.group),
        inp,
    ) {
        ui.settings.group = if idx == 0 {
            ModelGroup::Gemini
        } else {
            ModelGroup::ThirdParty
        };
    }

    // Legend dots right of group toggle
    let lx = area.x + 354.0;
    let ly = area.y + 17.0;
    cv.dot(lx, ly, 4.0, p.accent);
    cv.text(Font::Semibold, 12.0, lx + 9.0, ly - 7.0, p.fg, "You");
    let mut cur_x = lx + 44.0;
    if !snap.sync.peers.is_empty() {
        for peer in snap.sync.peers.iter().take(3) {
            let col = sync::peer_color(peer.color_idx, p.dark);
            cv.dot(cur_x, ly, 4.0, col);
            let w = cv.measure(Font::Regular, 12.0, &peer.name).min(72.0);
            cv.text_clip(
                Font::Regular,
                12.0,
                Rect::new(cur_x + 9.0, ly - 10.0, w + 10.0, 20.0),
                p.muted,
                &peer.name,
                false,
            );
            cur_x += w + 22.0;
        }
    } else {
        cv.dot(cur_x, ly, 4.0, p.family);
        cv.text(Font::Regular, 12.0, cur_x + 9.0, ly - 7.0, p.muted, "Family");
    }

    let copy_r = Rect::new(area.x + area.w - 112.0, area.y, 112.0, 34.0);
    let ref_r = Rect::new(copy_r.x - 94.0, area.y, 86.0, 34.0);
    if draw_btn(cv, p, ref_r, "Refresh", false, false, inp) {
        act = UiAction::RefreshNow;
    }
    if draw_btn(cv, p, copy_r, "Copy summary", false, false, inp) {
        act = UiAction::CopySummary;
    }

    // ── Row 2: Two side-by-side Hero Gauge Cards (5-Hour Limit & Weekly Limit) ──
    let gy = area.y + 46.0;
    let gh = 166.0;
    let gw_half = (area.w - 16.0) * 0.5;
    let r_5h = Rect::new(area.x, gy, gw_half, gh);
    let r_wk = Rect::new(area.x + gw_half + 16.0, gy, gw_half, gh);

    let (b5_id, bwk_id) = match ui.settings.group {
        ModelGroup::Gemini => (BucketId::Gemini5h, BucketId::GeminiWeekly),
        ModelGroup::ThirdParty => (BucketId::ThirdParty5h, BucketId::ThirdPartyWeekly),
    };
    draw_gauge_card(cv, p, ui, snap, b5_id, r_5h, inp, now_utc);
    draw_gauge_card(cv, p, ui, snap, bwk_id, r_wk, inp, now_utc);

    // ── Row 3: Live Interactive Timeline with Liquid Glass Inspection Loupe ──
    let ty = gy + gh + 16.0;
    let th = 228.0;
    let t_card = Rect::new(area.x, ty, area.w, th);
    draw_card(cv, p, t_card);

    cv.text(
        Font::Semibold,
        14.5,
        t_card.x + 18.0,
        t_card.y + 15.0,
        p.fg,
        if ui.settings.chart_mode == ChartMode::Quota {
            "Quota timeline"
        } else {
            "Context growth"
        },
    );

    let range_r = Rect::new(t_card.x + t_card.w - 146.0, t_card.y + 10.0, 130.0, 28.0);
    if let Some(idx) = draw_segment(
        cv,
        p,
        range_r,
        &["5h", "24h", "7d"],
        range_index(ui.settings.range),
        inp,
    ) {
        ui.settings.range = ChartRange::ALL[idx];
    }
    let mode_r = Rect::new(range_r.x - 142.0, t_card.y + 10.0, 132.0, 28.0);
    if let Some(idx) = draw_segment(
        cv,
        p,
        mode_r,
        &["Quota", "Context"],
        mode_index(ui.settings.chart_mode),
        inp,
    ) {
        ui.settings.chart_mode = ChartMode::ALL[idx];
    }

    let plot = Rect::new(t_card.x + 18.0, t_card.y + 56.0, t_card.w - 36.0, 140.0);
    draw_timeline(cv, p, ui, snap, plot, inp, now_utc);

    // ── Row 4: Compact All Quota Pools Summary Strip ──
    let py = ty + th + 14.0;
    let ph = (area.y + area.h - py).max(118.0);
    let p_card = Rect::new(area.x, py, area.w, ph);
    draw_card(cv, p, p_card);
    draw_pools_strip(cv, p, ui, snap, p_card, inp, now_utc);

    act
}

#[allow(clippy::too_many_arguments)]
fn draw_gauge_card(
    cv: &mut Canvas,
    p: Paint,
    ui: &UiState,
    snap: &DashboardSnapshot,
    bucket_id: BucketId,
    r: Rect,
    inp: InputState,
    now_utc: i64,
) {
    draw_card(cv, p, r);
    let b = snap.bucket(bucket_id);
    let fc = b.forecast(now_utc);
    let pad = 18.0;
    let inner_w = r.w - pad * 2.0;

    // Header: Pool label + Reset countdown
    let title = if bucket_id.is_weekly() {
        "WEEKLY LIMIT"
    } else {
        "5-HOUR LIMIT"
    };
    cv.text(Font::Semibold, 11.5, r.x + pad, r.y + 14.0, p.muted, title);
    let reset_txt = b
        .reset_ts
        .map_or_else(|| "Full".into(), |ts| format!("Reset {}", time_util::format_countdown(ts, now_utc)));
    cv.text_right(Font::Semibold, 11.5, r.x + r.w - pad, r.y + 14.0, p.muted, &reset_txt);

    // Hero KPI numeral (Apple/Nyades Pulse style)
    let hero = format!("{:.1}%", b.remaining_pct);
    cv.text(Font::Bold, 34.0, r.x + pad, r.y + 32.0, p.fg, &hero);
    let hero_w = cv.measure(Font::Bold, 34.0, &hero);
    cv.text(Font::Regular, 13.0, r.x + pad + hero_w + 8.0, r.y + 49.0, p.muted, "left");

    // Forecast pill right-aligned beside hero KPI
    let (badge_col, badge_txt) = match fc.verdict {
        ForecastVerdict::Idle => (p.muted, "IDLE".to_owned()),
        ForecastVerdict::Safe => (p.ok, format!("OK · ~{:.0}% left", fc.projected_at_reset_pct)),
        ForecastVerdict::Tight => (p.warn, format!("TIGHT · ~{:.0}% left", fc.projected_at_reset_pct)),
        ForecastVerdict::Short => (
            p.err,
            format!(
                "OUT IN {}",
                time_util::format_countdown(now_utc + fc.runway_secs.unwrap_or(0), now_utc)
            ),
        ),
        ForecastVerdict::Exhausted => (p.err, "EXHAUSTED".to_owned()),
    };
    let bw = (cv.measure(Font::Semibold, 11.5, &badge_txt) + 18.0).clamp(60.0, 170.0);
    let badge_r = Rect::new(r.x + r.w - pad - bw, r.y + 41.0, bw, 24.0);
    cv.rounded_ink(badge_r, 12.0, badge_col, if p.dark { 42 } else { 32 });
    cv.ring_alpha(badge_r, 12.0, 1.0, badge_col, 160);
    cv.text_clip(Font::Semibold, 11.5, badge_r, badge_col, &badge_txt, true);

    // Segmented / Sliced Usage Bar
    let bar = Rect::new(r.x + pad, r.y + 78.0, inner_w, 16.0);
    cv.register_continuous_zone(bar.inflate(5.0));
    let track_bg = theme::blend(p.panel, p.fg, if p.dark { 0.13 } else { 0.10 });
    cv.rounded_ink(bar, 8.0, track_bg, 255);

    let shares = sync::reconcile_bucket(
        snap,
        bucket_id,
        &ui.sync_cfg.member_name,
        ui.sync_cfg.color_idx,
        now_utc,
    );
    let mut cursor = bar.x;
    let mut hover_tip: Option<String> = None;

    if bucket_id.is_weekly() && !snap.slices_for(bucket_id).is_empty() && snap.sync.peers.is_empty()
    {
        // Classic 5h session slices + D1..D7 ruler when in solo/family mode
        let slices = snap.slices_for(bucket_id);
        for sl in slices {
            let sw = ((sl.total() / 100.0) as f32 * bar.w).max(0.0);
            if sw < 0.8 {
                continue;
            }
            let slice_start = cursor;
            let yw = ((sl.you_pct / 100.0) as f32 * bar.w).min(bar.x + bar.w - cursor);
            if yw >= 0.6 {
                cv.rounded_ink(Rect::new(cursor, bar.y, yw, bar.h), 3.0, p.accent, 255);
                cursor += yw;
            }
            let fw = ((sl.family_pct / 100.0) as f32 * bar.w).min(bar.x + bar.w - cursor);
            if fw >= 0.6 {
                cv.rounded_ink(Rect::new(cursor, bar.y, fw, bar.h), 3.0, p.family, 255);
                cursor += fw;
            }
            // Subtle 1px slice divider without inflating bar width
            if sw >= 3.0 && cursor > slice_start + 1.5 && cursor < bar.x + bar.w - 1.0 {
                cv.fill_ink(Rect::new(cursor - 0.5, bar.y + 1.0, 1.0, bar.h - 2.0), p.bg, 125);
            }
            if bar.contains(inp.mx, inp.my) && inp.mx >= slice_start && inp.mx <= cursor {
                hover_tip = Some(format!(
                    "5h block {} · You {:.1}% · Fam {:.1}%",
                    time_util::format_local_short(sl.start_ts, now_utc, ui.offset_secs),
                    sl.you_pct,
                    sl.family_pct
                ));
            }
        }
    } else {
        for sh in &shares {
            let sw = ((sh.pct / 100.0) as f32 * bar.w).min(bar.x + bar.w - cursor);
            if sw < 0.8 {
                continue;
            }
            let col = if sh.is_self {
                p.accent
            } else if sh.is_other {
                p.family
            } else {
                sync::peer_color(sh.color_idx, p.dark)
            };
            cv.rounded_ink(Rect::new(cursor, bar.y, sw, bar.h), 4.0, col, 255);
            if bar.contains(inp.mx, inp.my) && inp.mx >= cursor && inp.mx <= cursor + sw {
                hover_tip = Some(format!("{}: {:.1}% of pool", sh.name, sh.pct));
            }
            cursor += sw + 1.0;
        }
    }

    // Hatched Prior baseline
    if b.prior_pct >= 0.1 {
        let pw = ((b.prior_pct / 100.0) as f32 * bar.w).min(bar.x + bar.w - cursor);
        if pw >= 1.5 {
            cv.hatched_ink(
                Rect::new(cursor, bar.y + 1.0, pw, bar.h - 2.0),
                theme::blend(p.panel, p.fg, 0.22),
                theme::blend(p.panel, p.fg, 0.42),
            );
        }
    }

    // Symmetrical cycle ruler beneath both bars (H1..H5 for 5-hour window, D1..D7 for weekly window)
    let now_cycle = cycle_elapsed(bucket_id, b.reset_ts, now_utc);
    let now_vis_key = anim_key(0x0902, bar);
    let prev_now_vis = anim_peek(now_vis_key).unwrap_or(if now_cycle.is_some() { 1.0 } else { 0.0 });
    let now_vis = anim_step(
        now_vis_key,
        if now_cycle.is_some() { 1.0 } else { 0.0 },
        22.0,
    );
    let now_pos_key = anim_key(0x0901, bar);
    let now_target = now_cycle
        .map(|(f, _)| f)
        .or_else(|| spring_peek(now_pos_key))
        .unwrap_or(0.0);
    let (now_f, now_vel) = spring_step_snap(
        now_pos_key,
        now_target,
        300.0,
        24.5,
        now_cycle.is_some() && prev_now_vis <= 0.02,
    );
    let now_frac_clamped = now_f.clamp(0.0, 1.0);

    let (slots, prefix) = if bucket_id.is_weekly() {
        (7usize, "D")
    } else {
        (5usize, "H")
    };
    let active_slot = now_cycle
        .map(|_| ((now_frac_clamped * slots as f32).floor() as usize).min(slots - 1));
    for s in 1..=slots {
        let tx = bar.x + (s as f32 / slots as f32) * bar.w;
        if s < slots {
            cv.fill_ink(Rect::new(tx, bar.y + bar.h + 2.0, 1.0, 4.0), p.muted, 130);
        }
        let lbl = format!("{prefix}{s}");
        let is_cur = active_slot == Some(s - 1);
        cv.text(
            if is_cur { Font::Semibold } else { Font::Regular },
            10.0,
            bar.x + ((s as f32 - 0.5) / slots as f32) * bar.w - 6.0,
            bar.y + bar.h + 5.0,
            if is_cur { p.fg } else { p.muted },
            &lbl,
        );
    }

    // Current-moment ("Now") Liquid Glass pace marker straddling the quota bar
    if now_vis > 0.02 {
        let nx = (bar.x + now_frac_clamped * bar.w).clamp(bar.x + 2.0, bar.x + bar.w - 2.0);
        let hov_now = bar.inflate(5.0).contains(inp.mx, inp.my) && (inp.mx - nx).abs() <= 9.0;
        let nht = anim_step(
            anim_key(0x0903, bar),
            if hov_now { 1.0 } else { 0.0 },
            24.0,
        );
        let motion = (now_vel.abs() / 4.0).clamp(0.0, 1.0);

        if !p.solid && (nht > 0.05 || motion > 0.08) {
            let halo = Rect::new(nx - 6.0, bar.y - 4.0, 12.0, bar.h + 8.0);
            cv.push_glass(
                halo,
                6.0,
                GlassCorner::Capsule,
                GlassKind::ActiveBlob,
                3,
                p.accent,
                0.28 * nht.max(motion) * now_vis,
                1.0,
                0.0,
                1.0,
                1.2,
            );
        }

        // High-contrast casing so the current-time pill pops cleanly over both dark tracks & bright fills
        let cw = 5.6 + 1.2 * nht;
        let ch = bar.h + 6.0 + 1.4 * nht;
        cv.rounded_ink(
            Rect::new(nx - cw * 0.5, bar.y - (ch - bar.h) * 0.5, cw, ch),
            cw * 0.5,
            if p.dark { 0x09_0b10 } else { 0xff_ffff },
            (210.0 * now_vis) as u8,
        );
        let pw = 3.0 + 0.9 * nht;
        let ph = bar.h + 4.0 + 1.0 * nht;
        let base_needle = if p.dark { 0xff_ffff } else { 0x16_1820 };
        let needle_col = theme::blend(base_needle, p.accent, 0.35 * nht);
        cv.rounded_ink(
            Rect::new(nx - pw * 0.5, bar.y - (ph - bar.h) * 0.5, pw, ph),
            pw * 0.5,
            needle_col,
            (250.0 * now_vis) as u8,
        );

        if hov_now && let Some((frac, elapsed)) = now_cycle {
            let elapsed_s = if elapsed < 60 {
                "0m".to_owned()
            } else {
                time_util::format_countdown(now_utc + elapsed, now_utc)
            };
            let total_lbl = if bucket_id.is_weekly() { "7d" } else { "5h" };
            let used_pct = b.total_used();
            let elapsed_pct = f64::from(frac) * 100.0;
            let delta = used_pct - elapsed_pct;
            let pace_txt = if delta <= -3.0 {
                format!("{:.0}% under pace", -delta)
            } else if delta >= 3.0 {
                format!("+{:.0}% over pace", delta)
            } else {
                "on pace".to_owned()
            };
            hover_tip = Some(format!(
                "Now · {elapsed_s} / {total_lbl} ({elapsed_pct:.0}%) · {used_pct:.1}% used ({pace_txt})"
            ));
        }
    }

    // Member breakdown line (aligned identically across both 5h & Weekly cards)
    let row_y = r.y + 116.0;
    if let Some(tip) = hover_tip {
        cv.text_clip(
            Font::Semibold,
            12.0,
            Rect::new(r.x + pad, row_y, inner_w, 18.0),
            p.fg,
            &tip,
            false,
        );
    } else {
        let mut mx = r.x + pad;
        for sh in shares.iter().take(4) {
            if sh.pct < 0.05 && !sh.is_self {
                continue;
            }
            let col = if sh.is_self {
                p.accent
            } else if sh.is_other {
                p.family
            } else {
                sync::peer_color(sh.color_idx, p.dark)
            };
            let lbl = format!("{} {:.1}%", if sh.is_self { "You" } else { &sh.name }, sh.pct);
            let tw = cv.measure(Font::Semibold, 12.0, &lbl);
            if mx + tw + 18.0 > r.x + r.w - pad {
                break;
            }
            cv.dot(mx + 4.0, row_y + 8.0, 3.5, col);
            cv.text(Font::Semibold, 12.0, mx + 11.0, row_y + 1.0, p.fg, &lbl);
            mx += tw + 20.0;
        }
        if b.prior_pct >= 0.1 && mx + 72.0 <= r.x + r.w - pad {
            let lbl = format!("Prior {:.1}%", b.prior_pct);
            cv.text(Font::Regular, 12.0, mx, row_y + 1.0, p.muted, &lbl);
        }
    }

    // Footer: local turns, tokens, burn rate & empirical token price
    let pricing = snap.pricing_for(ui.settings.group);
    let price_str = if bucket_id.is_weekly() && pricing.pct_per_1m_wk > 0.0001 {
        format!("{:.3}%/1M", pricing.pct_per_1m_wk)
    } else if !bucket_id.is_weekly() && pricing.pct_per_1m_5h > 0.0001 {
        format!("{:.3}%/1M", pricing.pct_per_1m_5h)
    } else {
        format!("{:.1}%/h", fc.burn_pct_per_hr)
    };
    let foot = format!(
        "This PC: {} turns · {} tok",
        b.local_turns,
        time_util::format_tokens(b.local_tokens)
    );
    cv.text(Font::Regular, 11.5, r.x + pad, r.y + r.h - 24.0, p.muted, &foot);
    cv.text_right(
        Font::Mono,
        11.5,
        r.x + r.w - pad,
        r.y + r.h - 24.0,
        p.muted,
        &price_str,
    );
}

fn draw_timeline(
    cv: &mut Canvas,
    p: Paint,
    ui: &UiState,
    snap: &DashboardSnapshot,
    plot: Rect,
    inp: InputState,
    now_utc: i64,
) {
    let span = ui.settings.range.seconds();
    let start = now_utc - span;

    // Quiet horizontal grid lines (0%, 50%, 100%)
    for (i, pct) in [(0, "100%"), (1, "50%"), (2, "0%")] {
        let y = plot.y + (i as f32 * 0.5) * plot.h;
        cv.fill_ink(Rect::new(plot.x, y, plot.w, 1.0), p.fg, 22);
        let label_y = if i == 0 { y + 3.0 } else { y - 13.0 };
        cv.text_right(
            Font::Mono,
            10.5,
            plot.x + plot.w - 4.0,
            label_y,
            p.muted,
            if ui.settings.chart_mode == ChartMode::Quota {
                pct
            } else {
                ["500k", "250k", "0k"][i]
            },
        );
    }

    if ui.settings.chart_mode == ChartMode::Quota {
        let (b5, bwk) = match ui.settings.group {
            ModelGroup::Gemini => (BucketId::Gemini5h, BucketId::GeminiWeekly),
            ModelGroup::ThirdParty => (BucketId::ThirdParty5h, BucketId::ThirdPartyWeekly),
        };
        let to_pts = |bucket: BucketId| -> Vec<(f32, f32, f64, i64)> {
            snap.timeline
                .iter()
                .filter(|pt| pt.bucket == bucket && pt.ts >= start)
                .map(|pt| {
                    let u = ((pt.ts - start) as f32 / span as f32).clamp(0.0, 1.0);
                    let x = plot.x + u * plot.w;
                    let y = plot.y
                        + (1.0 - (pt.remaining_pct as f32 / 100.0).clamp(0.0, 1.0)) * plot.h;
                    (x, y, pt.remaining_pct, pt.ts)
                })
                .collect()
        };
        let p5 = to_pts(b5);
        let pwk = to_pts(bwk);

        // Drop delta bars along bottom
        for ev in &snap.events {
            if (ev.bucket != b5 && ev.bucket != bwk) || ev.ts < start || ev.delta_pct < 0.05 {
                continue;
            }
            let u = ((ev.ts - start) as f32 / span as f32).clamp(0.0, 1.0);
            let x = plot.x + u * plot.w;
            let h = ((ev.delta_pct as f32 / 25.0).clamp(0.05, 0.55)) * plot.h;
            let col = if ev.family_delta > ev.you_delta {
                p.family
            } else {
                p.accent
            };
            cv.rounded_ink(
                Rect::new(x - 2.0, plot.y + plot.h - h, 4.0, h),
                1.5,
                col,
                190,
            );
        }

        // Top-edge cache miss ticks
        for m in &snap.chat_telemetry.miss_events {
            if m.ts >= start {
                let u = ((m.ts - start) as f32 / span as f32).clamp(0.0, 1.0);
                let x = plot.x + u * plot.w;
                cv.fill_ink(Rect::new(x - 1.0, plot.y + 1.0, 2.0, 7.0), p.err, 220);
            }
        }

        // Weekly muted dashed curve + 5h bold primary curve
        if pwk.len() >= 2 {
            let xy: Vec<(f32, f32)> = pwk.iter().map(|&(x, y, _, _)| (x, y)).collect();
            cv.polyline(&xy, 1.8, p.muted, true);
        }
        if p5.len() >= 2 {
            let xy: Vec<(f32, f32)> = p5.iter().map(|&(x, y, _, _)| (x, y)).collect();
            if p.solid {
                cv.chart_area(&xy, plot.y + plot.h, p.accent);
            }
            cv.polyline(&xy, 2.8, p.accent, false);
            if let Some(&(lx, ly, _, _)) = p5.last() {
                cv.dot(lx, ly, 4.2, p.accent);
            }
        } else if p5.is_empty() && pwk.is_empty() {
            cv.text_clip(
                Font::Regular,
                13.0,
                plot,
                p.muted,
                "Collecting live quota samples…",
                true,
            );
        }

        // Interactive Liquid Glass Magnifying Loupe on hover (MasterKPG/rust-glass Material::LENS)
        if !p5.is_empty() {
            cv.register_continuous_zone(plot);
        }
        if plot.contains(inp.mx, inp.my) && !p5.is_empty() {
            if let Some(&(nx, ny, rem, ts)) = p5
                .iter()
                .min_by(|a, b| (a.0 - inp.mx).abs().total_cmp(&(b.0 - inp.mx).abs()))
            {
                cv.fill_ink(Rect::new(nx, plot.y, 1.0, plot.h), p.fg, 70);
                cv.dot(nx, ny, 5.0, p.accent);
                if !p.still && !p.solid {
                    let lt = anim_step_from(0x100b_0001, 0.55, 1.0, 26.0);
                    let lr = 28.0 * lt;
                    cv.snapshot_rect_to_content(Rect::new(nx - 42.0, ny - 42.0, 84.0, 84.0));
                    cv.push_glass(
                        Rect::new(nx - lr, ny - lr, lr * 2.0, lr * 2.0),
                        lr,
                        GlassCorner::Circle,
                        GlassKind::Loupe,
                        4,
                        p.fg,
                        0.04,
                        1.0,
                        if inp.down { 1.0 } else { 0.0 },
                        1.0,
                        1.0,
                    );
                }
                let tip = format!(
                    "{} · 5h {:.1}%",
                    time_util::format_local_short(ts, now_utc, ui.offset_secs),
                    rem
                );
                let tw = cv.measure(Font::Semibold, 11.5, &tip) + 16.0;
                let tx = if nx + 34.0 + tw <= plot.x + plot.w - 4.0 {
                    nx + 34.0
                } else {
                    (nx - tw - 34.0).max(plot.x + 4.0)
                };
                let tr = Rect::new(tx, (ny - 11.0).clamp(plot.y + 4.0, plot.y + plot.h - 26.0), tw, 22.0);
                if p.solid {
                    cv.rounded_ink(tr, 11.0, p.panel, 235);
                    cv.ring_alpha(tr, 11.0, 1.0, p.accent, 170);
                } else {
                    cv.push_glass(
                        tr,
                        11.0,
                        GlassCorner::Capsule,
                        GlassKind::Capsule,
                        4,
                        p.panel,
                        0.68,
                        0.0,
                        0.0,
                        1.0,
                        0.85,
                    );
                }
                cv.text_clip(Font::Semibold, 11.5, tr, p.fg, &tip, true);
            }
        }
    } else {
        // Context growth mode (top 4 chats + 200k compact guide)
        let guide_y = plot.y + (1.0 - 200_000.0 / 500_000.0) * plot.h;
        cv.polyline(
            &[(plot.x, guide_y), (plot.x + plot.w, guide_y)],
            1.2,
            p.warn,
            true,
        );
        for ci in 0u8..4 {
            let col = sync::peer_color(ci, p.dark);
            let pts: Vec<(f32, f32, bool)> = snap
                .chat_telemetry
                .ctx_points
                .iter()
                .filter(|pt| pt.chat_idx == ci && pt.ts >= start)
                .map(|pt| {
                    let u = ((pt.ts - start) as f32 / span as f32).clamp(0.0, 1.0);
                    let x = plot.x + u * plot.w;
                    let y = plot.y
                        + (1.0 - (pt.ctx_tokens as f32 / 500_000.0).clamp(0.0, 1.0)) * plot.h;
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
    }

    // Footer legend
    let note = if ui.settings.chart_mode == ChartMode::Quota {
        "Solid: 5h · Dashed: weekly · Bars: drops · Red top ticks: cache misses"
    } else {
        "Top 4 active chats context size · Dashed: 200k compact guide · Red dots: cache misses"
    };
    cv.text(Font::Regular, 11.5, plot.x, plot.y + plot.h + 10.0, p.muted, note);
}

fn draw_pools_strip(
    cv: &mut Canvas,
    p: Paint,
    ui: &mut UiState,
    snap: &DashboardSnapshot,
    r: Rect,
    inp: InputState,
    now_utc: i64,
) {
    let pad = 16.0;
    let gap = 8.0;
    let cw = (r.w - pad * 2.0 - gap * 3.0) / 4.0;
    let cy = r.y + 12.0;
    let ch = r.h - 24.0;
    let pair_w = cw * 2.0 + gap;
    let pair_rects = [
        Rect::new(r.x + pad, cy, pair_w, ch),
        Rect::new(r.x + pad + 2.0 * (cw + gap), cy, pair_w, ch),
    ];
    cv.register_hover_zone(pair_rects[0]);
    cv.register_hover_zone(pair_rects[1]);

    // Detect clicks on either pair FIRST so the unified Liquid Glass capsule starts gliding on frame 0!
    for (i, bucket_id) in BucketId::ALL.into_iter().enumerate() {
        let cell = Rect::new(r.x + pad + i as f32 * (cw + gap), cy, cw, ch);
        cv.register(cell);
        if cell.contains(inp.mx, inp.my) && inp.clicked {
            ui.settings.group = if bucket_id.is_gemini() {
                ModelGroup::Gemini
            } else {
                ModelGroup::ThirdParty
            };
        }
    }

    let active_pair = usize::from(ui.settings.group == ModelGroup::ThirdParty);
    let inactive_pair = 1 - active_pair;
    let hov_active = pair_rects[active_pair].contains(inp.mx, inp.my);
    let hov_inactive = pair_rects[inactive_pair].contains(inp.mx, inp.my);

    // Subtle unified hover cue on the inactive 2-pool pair so both pools clearly act as one group.
    let inact_ht = anim_step(
        anim_key(0x0a50_0002, r),
        if hov_inactive { 1.0 } else { 0.0 },
        20.0,
    );
    let inact_pt = anim_step(
        anim_key(0x0a50_0003, r),
        if hov_inactive && inp.down { 1.0 } else { 0.0 },
        32.0,
    );
    if inact_ht > 0.01 {
        let ir = pair_rects[inactive_pair].inflate(-1.1 * inact_pt + 0.35 * inact_ht * (1.0 - inact_pt));
        let h_tint = theme::blend(p.raised, p.fg, 0.07 * inact_ht);
        if p.solid {
            cv.rounded(ir, 12.0, h_tint, (210.0 * inact_ht) as u8);
            cv.ring_alpha(ir, 12.0, 1.0, p.edge, (130.0 * inact_ht) as u8);
        } else {
            cv.push_glass(
                ir,
                12.0,
                GlassCorner::Squircle,
                GlassKind::Button,
                2,
                h_tint,
                0.32 * inact_ht,
                inact_ht,
                inact_pt,
                0.0,
                0.82 + 0.14 * inact_pt,
            );
        }
    }

    // ONE unified Liquid Glass 2026 capsule spanning both 5h + Weekly pools, gliding smoothly
    // left <-> right with underdamped spring rebound & velocity-driven crystal refraction!
    let (group_f, vel) = spring_step(
        anim_key(0x0a50_0001, r),
        active_pair as f32,
        285.0,
        23.5,
    );
    let act_ht = anim_step(
        anim_key(0x0a50_0004, r),
        if hov_active { 1.0 } else { 0.0 },
        20.0,
    );
    let act_pt = anim_step(
        anim_key(0x0a50_0005, r),
        if hov_active && inp.down { 1.0 } else { 0.0 },
        32.0,
    );
    let speed = vel.abs();
    let motion = (speed / 8.0).clamp(0.0, 1.0);
    let stretch_x = (speed * 2.8).min(26.0);
    let swell_y = motion * 3.0;
    let travel = pair_rects[1].x - pair_rects[0].x;
    let raw_x = pair_rects[0].x + group_f * travel - stretch_x * 0.5;
    let raw_w = pair_w + stretch_x;
    let min_x = r.x + pad - 3.0;
    let max_r = r.x + r.w - pad + 3.0;
    let x0 = raw_x.clamp(min_x, (max_r - 40.0).max(min_x));
    let x1 = (raw_x + raw_w).clamp(x0 + 40.0, max_r);
    let unified = Rect::new(x0, cy - swell_y * 0.5, x1 - x0, ch + swell_y)
        .inflate(-1.1 * act_pt + 0.35 * act_ht * (1.0 - act_pt));
    let active_tint = theme::blend(p.raised, p.accent, if p.dark { 0.22 } else { 0.13 });
    if p.solid {
        cv.rounded(unified, 12.0, active_tint, 255);
        cv.ring_alpha(unified, 12.0, 1.25, p.accent, 195);
    } else {
        cv.rounded(unified, 12.0, active_tint, 255);
        cv.push_glass(
            unified,
            12.0,
            GlassCorner::Squircle,
            GlassKind::ActiveBlob,
            2,
            active_tint,
            0.54 - 0.18 * motion,
            (0.28 + 0.60 * act_ht).max(0.95 * motion),
            act_pt,
            1.0,
            0.94 + 0.52 * motion + 0.16 * act_pt,
        );
    }
    // Subtle internal glass hairline separating 5h & Weekly inside the unified liquid capsule
    let div_a = ((if p.dark { 58.0 } else { 44.0 }) * (1.0 - 0.55 * motion)).max(12.0) as u8;
    cv.fill_ink(
        Rect::new(unified.x + unified.w * 0.5, unified.y + 12.0, 1.0, (unified.h - 24.0).max(8.0)),
        p.fg,
        div_a,
    );
    // Subtle gliding accent jewel bar centered on the bottom inner rim of the unified capsule
    cv.rounded_ink(
        Rect::new(
            unified.x + unified.w * 0.42,
            unified.y + unified.h - 3.0,
            unified.w * 0.16,
            1.8,
        ),
        0.9,
        theme::legible(p.accent, &[active_tint]),
        230,
    );

    // Draw crisp pool typography on top of the gliding Liquid Glass capsule
    for (i, bucket_id) in BucketId::ALL.into_iter().enumerate() {
        let cell = Rect::new(r.x + pad + i as f32 * (cw + gap), cy, cw, ch);
        let b = snap.bucket(bucket_id);
        let fc = b.forecast(now_utc);
        let prox = if i < 2 {
            (1.0 - group_f).clamp(0.0, 1.0)
        } else {
            group_f.clamp(0.0, 1.0)
        };
        let title_col = theme::blend(p.muted, p.fg, prox);
        cv.text(
            Font::Semibold,
            12.0,
            cell.x + 12.0,
            cell.y + 10.0,
            title_col,
            bucket_id.table_label(),
        );
        let fit_col = match fc.verdict {
            ForecastVerdict::Safe => p.ok,
            ForecastVerdict::Tight => p.warn,
            ForecastVerdict::Short | ForecastVerdict::Exhausted => p.err,
            ForecastVerdict::Idle => p.muted,
        };
        cv.text_right(
            Font::Semibold,
            11.0,
            cell.x + cell.w - 12.0,
            cell.y + 11.0,
            fit_col,
            fc.verdict.badge(),
        );
        let val = format!("{:.1}%", b.remaining_pct);
        cv.text(Font::Bold, 20.0, cell.x + 12.0, cell.y + 30.0, p.fg, &val);
        let sub = format!("You {:.1}% · Fam {:.1}%", b.you_pct, b.family_pct);
        cv.text_clip(
            Font::Regular,
            11.5,
            Rect::new(cell.x + 12.0, cell.y + cell.h - 24.0, cell.w - 24.0, 18.0),
            p.muted,
            &sub,
            false,
        );
    }
}
