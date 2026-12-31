//! Monthly Billing page: fair subscription cost split (You pay yours, Family pays theirs,
//! unused before reset split 50/50), configurable Prior split, Family transfer ledger,
//! and weekly cycle breakdown.

use super::{
    EditField, Paint, UiAction, UiState, anim_key, draw_btn, draw_card, draw_input, draw_segment,
    draw_slider,
};
use crate::antigravity::BucketId;
use crate::billing::{self, BillingScope, Currency};
use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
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
    let mut act = UiAction::None;

    let summary = billing::compute_month_summary(
        &ui.billing,
        snap,
        ui.bill_year,
        ui.bill_month,
        now_utc,
        ui.offset_secs,
    );
    let cur = ui.billing.currency;

    // ── Top Navigation & Scope Bar ──
    let prev_r = Rect::new(area.x, area.y + 2.0, 32.0, 30.0);
    let lbl_r = Rect::new(area.x + 38.0, area.y + 2.0, 112.0, 30.0);
    let next_r = Rect::new(area.x + 156.0, area.y + 2.0, 32.0, 30.0);

    if draw_btn(ui, cv, p, prev_r, "‹", false, false, inp) {
        let (y, m) = billing::shift_ym(ui.bill_year, ui.bill_month, -1);
        ui.bill_year = y;
        ui.bill_month = m;
    }
    cv.rounded(lbl_r, 10.0, p.raised, 255);
    if p.solid {
        cv.ring_alpha(lbl_r, 10.0, 1.0, p.line, 160);
    } else {
        cv.push_glass(
            lbl_r,
            10.0,
            GlassCorner::Capsule,
            GlassKind::Capsule,
            2,
            p.raised,
            0.44,
            0.0,
            0.0,
            0.0,
            0.85,
        );
    }
    cv.text_clip(
        Font::Semibold,
        13.0,
        lbl_r,
        p.fg,
        &time_util::format_month_label(ui.bill_year, ui.bill_month),
        true,
    );
    if draw_btn(ui, cv, p, next_r, "›", false, false, inp) {
        let (y, m) = billing::shift_ym(ui.bill_year, ui.bill_month, 1);
        ui.bill_year = y;
        ui.bill_month = m;
    }

    let range_txt = format!(
        "{} – {}",
        time_util::format_date_short(summary.period.start_ts, ui.offset_secs),
        time_util::format_date_short(summary.period.end_ts, ui.offset_secs)
    );
    cv.text(Font::Mono, 12.0, area.x + 202.0, area.y + 9.0, p.muted, &range_txt);

    let copy_r = Rect::new(area.x + area.w - 114.0, area.y + 2.0, 114.0, 30.0);
    let scope_r = Rect::new(copy_r.x - 224.0, area.y + 2.0, 212.0, 30.0);
    if let Some(idx) = draw_segment(
        ui,
        cv,
        p,
        scope_r,
        &["To date", "Full month"],
        usize::from(ui.bill_scope == BillingScope::FullMonth),
        inp,
    ) {
        ui.bill_scope = if idx == 0 {
            BillingScope::ToDate
        } else {
            BillingScope::FullMonth
        };
    }
    if draw_btn(ui, cv, p, copy_r, "Copy receipt", false, false, inp) {
        act = UiAction::CopyBill;
    }

    // ── Two-Column Layout ──
    let top_y = area.y + 44.0;
    let body_h = area.h - 44.0;
    let gap = 18.0;
    let left_w = 340.0;
    let right_w = area.w - left_w - gap;

    // ── Left Top Card: Plan Configuration ──
    let plan_h = 282.0;
    let plan_card = Rect::new(area.x, top_y, left_w, plan_h);
    draw_card(ui, cv, p, plan_card, inp);
    let lx = plan_card.x + 18.0;
    let lw = plan_card.w - 36.0;
    let mut y = plan_card.y + 16.0;

    cv.text(Font::Semibold, 15.0, lx, y, p.fg, "Subscription plan");
    y += 30.0;

    cv.text(Font::Semibold, 12.0, lx, y, p.muted, "Monthly price");
    cv.text(Font::Semibold, 12.0, lx + 148.0, y, p.muted, "Currency");
    y += 18.0;
    let price_str = format!("{:.2}", ui.billing.monthly_price);
    draw_input(
        ui,
        cv,
        p,
        EditField::BillPrice,
        Rect::new(lx, y, 136.0, 32.0),
        &price_str,
        "20.00",
        inp,
    );
    let cur_idx = Currency::ALL
        .iter()
        .position(|&c| c == ui.billing.currency)
        .unwrap_or(0);
    if let Some(idx) = draw_segment(
        ui,
        cv,
        p,
        Rect::new(lx + 148.0, y, lw - 148.0, 32.0),
        &["$", "₽", "€"],
        cur_idx,
        inp,
    ) {
        ui.billing.currency = Currency::ALL[idx];
        ui.billing_dirty = true;
    }
    y += 46.0;

    let mut bday = f32::from(ui.billing.billing_day);
    let bday_txt = format!("Day {}", ui.billing.billing_day);
    if draw_slider(
        ui,
        cv,
        p,
        "bill_day",
        Rect::new(lx, y, lw, 38.0),
        "Billing day",
        &bday_txt,
        &mut bday,
        1.0,
        28.0,
        inp,
    ) {
        let next = bday.round().clamp(1.0, 28.0) as u8;
        if next != ui.billing.billing_day {
            ui.billing.billing_day = next;
            let cur_p = billing::BillingPeriod::for_ts(now_utc, next, ui.offset_secs);
            ui.bill_year = cur_p.year;
            ui.bill_month = cur_p.month;
            ui.billing_dirty = true;
        }
    }
    y += 46.0;

    let mut gem_w = f32::from(ui.billing.gemini_weight_pct);
    let gw_txt = format!(
        "Gem {}% / 3P {}%",
        ui.billing.gemini_weight_pct,
        100u8.saturating_sub(ui.billing.gemini_weight_pct)
    );
    if draw_slider(
        ui,
        cv,
        p,
        "bill_pool",
        Rect::new(lx, y, lw, 38.0),
        "Pool weight",
        &gw_txt,
        &mut gem_w,
        0.0,
        100.0,
        inp,
    ) {
        let next = ((gem_w / 5.0).round() * 5.0).clamp(0.0, 100.0) as u8;
        if next != ui.billing.gemini_weight_pct {
            ui.billing.gemini_weight_pct = next;
            ui.billing_dirty = true;
        }
    }
    y += 46.0;

    let mut prior_you = f32::from(ui.billing.prior_you_pct);
    let pr_txt = format!(
        "Me {}% / Fam {}%",
        ui.billing.prior_you_pct,
        100u8.saturating_sub(ui.billing.prior_you_pct)
    );
    if draw_slider(
        ui,
        cv,
        p,
        "bill_prior",
        Rect::new(lx, y, lw, 38.0),
        "Prior split",
        &pr_txt,
        &mut prior_you,
        0.0,
        100.0,
        inp,
    ) {
        let next = ((prior_you / 5.0).round() * 5.0).clamp(0.0, 100.0) as u8;
        if next != ui.billing.prior_you_pct {
            ui.billing.prior_you_pct = next;
            ui.billing_dirty = true;
        }
    }

    // ── Left Bottom Card: Family Transfers Ledger ──
    let tr_y = top_y + plan_h + 16.0;
    let tr_h = body_h - plan_h - 16.0;
    let tr_card = Rect::new(area.x, tr_y, left_w, tr_h);
    draw_card(ui, cv, p, tr_card, inp);

    cv.text(
        Font::Semibold,
        15.0,
        lx,
        tr_card.y + 16.0,
        p.fg,
        "Family transfers",
    );
    cv.text_right(
        Font::Semibold,
        12.5,
        lx + lw,
        tr_card.y + 18.0,
        p.ok,
        &format!("Paid {}", cur.format(summary.family_paid_month)),
    );

    let add_y = tr_card.y + 46.0;
    let amt_draft = ui.pay_amount_draft.clone();
    let note_draft = ui.pay_note_draft.clone();
    draw_input(
        ui,
        cv,
        p,
        EditField::PayAmount,
        Rect::new(lx, add_y, 88.0, 30.0),
        &amt_draft,
        "Amount",
        inp,
    );
    draw_input(
        ui,
        cv,
        p,
        EditField::PayNote,
        Rect::new(lx + 96.0, add_y, lw - 168.0, 30.0),
        &note_draft,
        "Note (optional)",
        inp,
    );
    if draw_btn(
        ui,
        cv,
        p,
        Rect::new(lx + lw - 64.0, add_y, 64.0, 30.0),
        "+ Add",
        true,
        false,
        inp,
    ) {
        ui.commit_edit();
        ui.try_add_transfer(now_utc, inp.now);
    }

    let month_transfers: Vec<_> = ui
        .billing
        .transfers
        .iter()
        .filter(|t| t.period_year == ui.bill_year && t.period_month == ui.bill_month)
        .rev()
        .cloned()
        .collect();
    let list_y = add_y + 42.0;
    if month_transfers.is_empty() {
        cv.text_clip(
            Font::Regular,
            12.0,
            Rect::new(lx, list_y + 12.0, lw, 80.0),
            p.muted,
            "No transfers logged for this month yet.",
            true,
        );
    } else {
        let mut del_id = None;
        for (i, t) in month_transfers.iter().take(5).enumerate() {
            let ry = list_y + i as f32 * 30.0;
            let row_r = Rect::new(lx - 4.0, ry + 1.0, lw + 8.0, 28.0);
            cv.register_hover_zone(row_r);
            let rhov = row_r.contains(inp.mx, inp.my);
            let rht = ui.kit.anim.step(anim_key(0xb110 + i as u64, row_r), if rhov { 1.0 } else { 0.0 }, 24.0);
            if rht > 0.02 {
                cv.rounded_ink(row_r, 7.0, p.fg, (13.0 * rht) as u8);
            }
            if i > 0 {
                cv.fill_ink(Rect::new(lx, ry, lw, 1.0), p.line, 90);
            }
            let d = time_util::format_date_short(t.ts, ui.offset_secs);
            cv.text(Font::Mono, 11.0, lx, ry + 8.0, p.muted, &d);
            let note = if t.note.is_empty() {
                "Transfer".to_owned()
            } else {
                t.note.clone()
            };
            cv.text_clip(
                Font::Regular,
                12.0,
                Rect::new(lx + 54.0, ry, lw - 156.0, 28.0),
                p.fg,
                &note,
                false,
            );
            cv.text_right(
                Font::Mono,
                12.0,
                lx + lw - 28.0,
                ry + 8.0,
                p.ok,
                &cur.format(t.amount),
            );
            let del_r = Rect::new(lx + lw - 22.0, ry + 4.0, 22.0, 22.0);
            cv.register(del_r);
            let hov = del_r.contains(inp.mx, inp.my);
            let dht = ui.kit.anim.step(anim_key(0xb120 + i as u64, del_r), if hov { 1.0 } else { 0.0 }, 24.0);
            let dpt = ui.kit.anim.step(
                anim_key(0xb130 + i as u64, del_r),
                if hov && inp.down { 1.0 } else { 0.0 },
                34.0,
            );
            if dht > 0.02 {
                cv.rounded_ink(del_r.inflate(-0.8 * dpt), 6.0, p.err, ((52.0 + 38.0 * dpt) * dht) as u8);
            }
            cv.text_clip(
                Font::Semibold,
                12.0,
                del_r,
                if hov { p.err } else { p.muted },
                "×",
                true,
            );
            if hov && inp.clicked {
                del_id = Some(t.id);
            }
        }
        if let Some(id) = del_id {
            ui.billing.remove_transfer(id);
            ui.billing_dirty = true;
            ui.set_notice("Removed transfer entry.", inp.now);
        }
    }

    // ── Right Top Card: Monthly Split KPI & Bar ──
    let rx = area.x + left_w + gap;
    let kpi_h = 264.0;
    let kpi_card = Rect::new(rx, top_y, right_w, kpi_h);
    draw_card(ui, cv, p, kpi_card, inp);
    let kx = kpi_card.x + 18.0;
    let kw = kpi_card.w - 36.0;

    let is_to_date = ui.bill_scope == BillingScope::ToDate;
    let (you_due, fam_due, half_unused, balance, all_time_bal) = if is_to_date {
        (
            summary.to_date_you_total,
            summary.to_date_family_total,
            summary.to_date_half_unused_cost + summary.to_date_past_untracked_cost * 0.5,
            summary.month_balance_to_date,
            summary.all_time_balance_to_date,
        )
    } else {
        (
            summary.you_total,
            summary.family_total,
            summary.half_unused_cost + summary.untracked_cost * 0.5,
            summary.month_balance_full,
            summary.all_time_balance_full,
        )
    };

    cv.text(
        Font::Semibold,
        15.0,
        kx,
        kpi_card.y + 16.0,
        p.fg,
        "Monthly cost split",
    );
    cv.text_right(
        Font::Regular,
        11.5,
        kx + kw,
        kpi_card.y + 18.0,
        p.muted,
        if is_to_date {
            "Accrued to date (future days excluded)"
        } else {
            "Full billing month (unused 50/50)"
        },
    );

    let box_y = kpi_card.y + 46.0;
    let box_w = (kw - 14.0) * 0.5;
    let box_h = 98.0;

    // You KPI box
    let you_box = Rect::new(kx, box_y, box_w, box_h);
    cv.rounded(you_box, 12.0, p.raised, 255);
    if p.solid {
        cv.ring_alpha(you_box, 12.0, 1.0, p.accent, 110);
    } else {
        cv.push_glass(
            you_box,
            12.0,
            GlassCorner::Squircle,
            GlassKind::Card,
            2,
            p.raised,
            0.44,
            0.0,
            0.0,
            0.55,
            0.9,
        );
    }
    cv.text(
        Font::Semibold,
        11.0,
        you_box.x + 14.0,
        you_box.y + 12.0,
        p.muted,
        "YOUR SHARE",
    );
    cv.text(
        Font::Bold,
        24.0,
        you_box.x + 14.0,
        you_box.y + 30.0,
        theme::legible(p.accent, &[p.raised]),
        &cur.format(you_due),
    );
    cv.text(
        Font::Regular,
        11.0,
        you_box.x + 14.0,
        you_box.y + 66.0,
        p.muted,
        &format!(
            "Usage {} · ½ unused {}",
            cur.format(summary.you_usage_cost + summary.you_prior_cost),
            cur.format(half_unused)
        ),
    );

    // Family KPI box
    let fam_box = Rect::new(kx + box_w + 14.0, box_y, box_w, box_h);
    let (bal_title, bal_col) = if balance > 0.005 {
        ("FAMILY OWES", p.secondary)
    } else if balance < -0.005 {
        ("FAMILY OVERPAID", p.ok)
    } else {
        ("SETTLED", p.ok)
    };
    cv.rounded(fam_box, 12.0, p.raised, 255);
    if p.solid {
        cv.ring_alpha(fam_box, 12.0, 1.0, bal_col, 110);
    } else {
        cv.push_glass(
            fam_box,
            12.0,
            GlassCorner::Squircle,
            GlassKind::Card,
            2,
            p.raised,
            0.44,
            0.0,
            0.0,
            0.35,
            0.9,
        );
    }
    cv.text(
        Font::Semibold,
        11.0,
        fam_box.x + 14.0,
        fam_box.y + 12.0,
        p.muted,
        bal_title,
    );
    cv.text(
        Font::Bold,
        24.0,
        fam_box.x + 14.0,
        fam_box.y + 30.0,
        theme::legible(bal_col, &[p.raised]),
        &cur.format(balance.abs()),
    );
    cv.text(
        Font::Regular,
        11.0,
        fam_box.x + 14.0,
        fam_box.y + 66.0,
        p.muted,
        &format!(
            "Share {} · All-time {}",
            cur.format(fam_due),
            cur.format(all_time_bal)
        ),
    );

    // Stacked cost bar
    let bar_y = box_y + box_h + 18.0;
    let bar = Rect::new(kx, bar_y, kw, 14.0);
    let track = theme::blend(p.panel, p.fg, if p.dark { 0.14 } else { 0.10 });
    cv.rounded_ink(bar, 7.0, track, 255);
    let denom = summary.monthly_price.max(0.01);
    let you_u = ((summary.you_usage_cost + summary.you_prior_cost) / denom).clamp(0.0, 1.0) as f32;
    let fam_u = ((summary.family_usage_cost + summary.family_prior_cost) / denom).clamp(0.0, 1.0) as f32;
    let shared_u = ((half_unused * 2.0) / denom).clamp(0.0, 1.0) as f32;

    let mut cx = bar.x;
    for (frac, col) in [
        (you_u, p.accent),
        (fam_u, p.secondary),
        (shared_u, theme::blend(p.panel, p.fg, 0.36)),
    ] {
        let w = (bar.w * frac).clamp(0.0, bar.x + bar.w - cx);
        if w >= 2.0 {
            cv.rounded_ink(Rect::new(cx, bar.y, w, bar.h), 4.0, col, 255);
            cx += w + 1.0;
        }
    }

    let leg_y = bar_y + 22.0;
    cv.dot(kx + 5.0, leg_y + 6.0, 3.5, p.accent);
    cv.text(Font::Regular, 11.5, kx + 14.0, leg_y, p.muted, "You");
    cv.dot(kx + 60.0, leg_y + 6.0, 3.5, p.secondary);
    cv.text(Font::Regular, 11.5, kx + 69.0, leg_y, p.muted, "Family");
    cv.dot(kx + 132.0, leg_y + 6.0, 3.5, theme::blend(p.panel, p.fg, 0.38));
    cv.text(Font::Regular, 11.5, kx + 141.0, leg_y, p.muted, "50/50 unused");
    if is_to_date && summary.future_excluded_cost > 0.01 {
        cv.text_right(
            Font::Mono,
            11.0,
            kx + kw,
            leg_y,
            p.muted,
            &format!("Future excl: {}", cur.format(summary.future_excluded_cost)),
        );
    }

    // Optional live multi-PC peer share footer when Team Sync is active
    if !snap.sync.peers.is_empty() {
        let shares = sync::reconcile_bucket(
            snap,
            BucketId::GeminiWeekly,
            &ui.sync_cfg.member_name,
            ui.sync_cfg.color_idx,
            now_utc,
        );
        let parts: Vec<String> = shares
            .iter()
            .take(4)
            .map(|m| format!("{} {:.0}%", m.name, m.pct))
            .collect();
        cv.text_clip(
            Font::Mono,
            11.0,
            Rect::new(kx, kpi_card.y + kpi_card.h - 28.0, kw, 20.0),
            p.muted,
            &format!("Synced Gem Wk: {}", parts.join(" · ")),
            false,
        );
    }

    // ── Right Bottom Card: Weekly Cycles Ledger ──
    let cyc_y = top_y + kpi_h + 16.0;
    let cyc_h = body_h - kpi_h - 16.0;
    let cyc_card = Rect::new(rx, cyc_y, right_w, cyc_h);
    draw_card(ui, cv, p, cyc_card, inp);

    cv.text(
        Font::Semibold,
        15.0,
        kx,
        cyc_card.y + 16.0,
        p.fg,
        "Weekly cycles in period",
    );
    cv.text_right(
        Font::Mono,
        11.5,
        kx + kw,
        cyc_card.y + 18.0,
        p.muted,
        &format!("{} locked · {} live", summary.closed_count, summary.live_count),
    );

    let ch_y = cyc_card.y + 46.0;
    cv.text(Font::Semibold, 10.5, kx, ch_y, p.muted, "STATE");
    cv.text(Font::Semibold, 10.5, kx + 54.0, ch_y, p.muted, "POOL");
    cv.text(Font::Semibold, 10.5, kx + 132.0, ch_y, p.muted, "DATES");
    cv.text_right(Font::Semibold, 10.5, kx + kw * 0.62, ch_y, p.muted, "YOU");
    cv.text_right(Font::Semibold, 10.5, kx + kw * 0.72, ch_y, p.muted, "FAM");
    cv.text_right(Font::Semibold, 10.5, kx + kw * 0.85, ch_y, p.muted, "COST");
    cv.text_right(Font::Semibold, 10.5, kx + kw, ch_y, p.muted, "FAM $");
    cv.fill_ink(Rect::new(kx, ch_y + 18.0, kw, 1.0), p.line, 180);

    if summary.rows.is_empty() {
        cv.text_clip(
            Font::Regular,
            12.5,
            Rect::new(kx, ch_y + 40.0, kw, 120.0),
            p.muted,
            "No weekly cycles overlap this billing month yet.",
            true,
        );
    } else {
        for (i, row) in summary.rows.iter().take(6).enumerate() {
            let ry = ch_y + 24.0 + i as f32 * 32.0;
            if i > 0 {
                cv.fill_ink(Rect::new(kx, ry, kw, 1.0), p.line, 90);
            }
            let badge_col = if row.closed { p.ok } else { p.accent };
            let br = Rect::new(kx, ry + 6.0, 44.0, 20.0);
            cv.rounded_ink(br, 6.0, badge_col, if p.dark { 42 } else { 28 });
            cv.text_clip(
                Font::Semibold,
                10.0,
                br,
                theme::legible(badge_col, &[p.panel]),
                if row.closed { "LOCK" } else { "LIVE" },
                true,
            );
            let pool = if row.bucket == BucketId::GeminiWeekly {
                "Gem Wk"
            } else {
                "3P Wk"
            };
            cv.text(Font::Semibold, 12.0, kx + 54.0, ry + 8.5, p.fg, pool);
            let dates = format!(
                "{}–{}",
                time_util::format_date_short(row.start_ts, ui.offset_secs),
                time_util::format_date_short(row.end_ts, ui.offset_secs)
            );
            cv.text(Font::Mono, 11.0, kx + 132.0, ry + 9.0, p.muted, &dates);
            cv.text_right(
                Font::Mono,
                11.5,
                kx + kw * 0.62,
                ry + 9.0,
                theme::legible(p.accent, &[p.panel]),
                &format!("{:.0}%", row.you_pct),
            );
            cv.text_right(
                Font::Mono,
                11.5,
                kx + kw * 0.72,
                ry + 9.0,
                theme::legible(p.secondary, &[p.panel]),
                &format!("{:.0}%", row.family_pct),
            );
            let (rcost, rfam) = if is_to_date {
                (row.to_date_cost, row.to_date_family_cost)
            } else {
                (row.cycle_cost, row.family_cost)
            };
            cv.text_right(
                Font::Mono,
                11.5,
                kx + kw * 0.85,
                ry + 9.0,
                p.muted,
                &cur.format(rcost),
            );
            cv.text_right(
                Font::Semibold,
                12.0,
                kx + kw,
                ry + 8.5,
                p.fg,
                &cur.format(rfam),
            );
        }
    }

    act
}
