//! Team Sync page: encrypted multi-PC peer sharing configuration, live member table,
//! and multi-member quota pool breakdown bars.

use super::{
    EditField, Paint, UiAction, UiState, draw_btn, draw_card, draw_input, draw_segment,
    draw_toggle, group_index, group_tabs,
};
use crate::antigravity::BucketId;
use crate::canvas::{Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::config::ModelGroup;
use crate::native::InputState;
use crate::sync;
use crate::theme;
use crate::time_util;
use crate::tracker::DashboardSnapshot;
use std::time::Duration;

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

    // ── Top status bar ──
    let sw_r = Rect::new(area.x, area.y + 3.0, 142.0, 28.0);
    if draw_toggle(cv, p, sw_r, "Team sync", ui.sync_cfg.enabled, inp) {
        ui.commit_edit();
        ui.sync_cfg.enabled = !ui.sync_cfg.enabled;
        if ui.sync_cfg.enabled && ui.sync_cfg.group_code.trim().len() < 8 {
            ui.sync_cfg.group_code = sync::generate_group_code();
            ui.set_notice("Generated a new encrypted Group code.", inp.now);
        }
        ui.sync_dirty = false;
        act = UiAction::ApplySync;
    }

    let (status_txt, status_col) = if !ui.sync_cfg.enabled {
        ("Sync paused · Local only".to_owned(), p.muted)
    } else if snap.sync.ok {
        let total = snap.sync.peers.len() + 1;
        let online = snap.sync.online_peers(now_utc) + 1;
        (format!("E2E live · {online}/{total} online"), p.ok)
    } else {
        (snap.sync.status.clone(), p.warn)
    };
    let pill_w = (cv.measure(Font::Semibold, 12.0, &status_txt) + 26.0).clamp(130.0, 340.0);
    let pill_r = Rect::new(area.x + 156.0, area.y + 4.0, pill_w, 26.0);
    cv.rounded_ink(pill_r, 13.0, status_col, if p.dark { 40 } else { 28 });
    cv.ring_alpha(pill_r, 13.0, 1.0, status_col, 150);
    cv.text_clip(
        Font::Semibold,
        12.0,
        pill_r,
        theme::legible(status_col, &[p.panel]),
        &status_txt,
        true,
    );

    let tabs = group_tabs(snap);
    let grp_r = Rect::new(area.x + area.w - 280.0, area.y + 2.0, 280.0, 30.0);
    if let Some(idx) = draw_segment(
        cv,
        p,
        grp_r,
        &[tabs[0].as_str(), tabs[1].as_str()],
        group_index(ui.settings.group),
        inp,
    ) {
        ui.settings.group = if idx == 0 {
            ModelGroup::Gemini
        } else {
            ModelGroup::ThirdParty
        };
    }

    // ── Main 2-column layout ──
    let top_y = area.y + 46.0;
    let body_h = area.h - 46.0;
    let gap = 18.0;
    let left_w = 342.0;
    let right_w = area.w - left_w - gap;

    // ── Left Card: Group Setup & Identity ──
    let left_card = Rect::new(area.x, top_y, left_w, body_h);
    draw_card(cv, p, left_card);
    let lx = left_card.x + 18.0;
    let lw = left_card.w - 36.0;
    let mut y = left_card.y + 18.0;

    cv.text(Font::Semibold, 15.0, lx, y, p.fg, "Encrypted group");
    let enc_r = Rect::new(lx + lw - 104.0, y - 1.0, 104.0, 22.0);
    cv.rounded_ink(enc_r, 11.0, p.accent, if p.dark { 38 } else { 26 });
    cv.text_clip(
        Font::Mono,
        10.5,
        enc_r,
        theme::legible(p.accent, &[p.panel]),
        "AES-256-GCM",
        true,
    );
    y += 32.0;

    cv.text(Font::Semibold, 12.0, lx, y, p.muted, "Display name");
    y += 18.0;
    draw_input(
        ui,
        cv,
        p,
        EditField::MemberName,
        Rect::new(lx, y, lw, 32.0),
        &ui.sync_cfg.member_name.clone(),
        "e.g. Alex",
        inp,
    );
    y += 44.0;

    cv.text(Font::Semibold, 12.0, lx, y, p.muted, "Member color");
    y += 22.0;
    for i in 0..6u8 {
        let cx = lx + 14.0 + f32::from(i) * 34.0;
        let cy = y + 8.0;
        let hit = Rect::new(cx - 13.0, cy - 13.0, 26.0, 26.0);
        cv.register(hit);
        let col = sync::peer_color(i, p.dark);
        let selected = ui.sync_cfg.color_idx % 6 == i;
        if selected {
            cv.ring(Rect::new(cx - 12.0, cy - 12.0, 24.0, 24.0), 12.0, 2.0, p.fg);
        }
        cv.dot(cx, cy, if selected { 8.5 } else { 9.5 }, col);
        if hit.contains(inp.mx, inp.my) && inp.clicked {
            ui.sync_cfg.color_idx = i;
            ui.sync_dirty = true;
            if ui.sync_cfg.enabled {
                act = UiAction::ApplySync;
                ui.sync_dirty = false;
            }
        }
    }
    y += 32.0;

    cv.text(
        Font::Semibold,
        12.0,
        lx,
        y,
        p.muted,
        "Shared group code (same on each PC)",
    );
    y += 18.0;
    draw_input(
        ui,
        cv,
        p,
        EditField::GroupCode,
        Rect::new(lx, y, lw, 32.0),
        &ui.sync_cfg.group_code.clone(),
        "QW-XXXX-XXXX-XXXX-XXXX",
        inp,
    );
    y += 40.0;

    let half_w = (lw - 10.0) * 0.5;
    if draw_btn(
        cv,
        p,
        Rect::new(lx, y, half_w, 30.0),
        "Create new code",
        false,
        false,
        inp,
    ) {
        ui.commit_edit();
        ui.sync_cfg.group_code = sync::generate_group_code();
        ui.sync_cfg.enabled = true;
        ui.sync_dirty = false;
        ui.set_notice("Created new Group code — share it with teammates.", inp.now);
        act = UiAction::ApplySync;
    }
    if draw_btn(
        cv,
        p,
        Rect::new(lx + half_w + 10.0, y, half_w, 30.0),
        "Copy code",
        false,
        false,
        inp,
    ) {
        ui.commit_edit();
        act = UiAction::CopyGroupCode;
    }
    y += 44.0;

    cv.text(Font::Semibold, 12.0, lx, y, p.muted, "Relay server URL");
    y += 18.0;
    draw_input(
        ui,
        cv,
        p,
        EditField::RelayUrl,
        Rect::new(lx, y, lw, 32.0),
        &ui.sync_cfg.server_url.clone(),
        sync::DEFAULT_RELAY_URL,
        inp,
    );
    y += 44.0;

    let save_w = lw - 104.0;
    if draw_btn(
        cv,
        p,
        Rect::new(lx, y, save_w, 34.0),
        if ui.sync_dirty {
            "Save & sync now*"
        } else {
            "Save & sync now"
        },
        true,
        false,
        inp,
    ) {
        ui.commit_edit();
        if ui.sync_cfg.group_code.trim().len() >= 8 {
            ui.sync_cfg.enabled = true;
            ui.sync_dirty = false;
            act = UiAction::ApplySync;
        } else {
            ui.set_notice("Enter or create a Group code (8+ chars) first.", inp.now);
        }
    }
    let confirming_leave = ui.confirm_leave_until.is_some_and(|t| inp.now < t);
    if draw_btn(
        cv,
        p,
        Rect::new(lx + save_w + 10.0, y, 94.0, 34.0),
        if confirming_leave { "Confirm" } else { "Leave" },
        false,
        confirming_leave,
        inp,
    ) {
        if confirming_leave {
            ui.confirm_leave_until = None;
            ui.sync_cfg.enabled = false;
            ui.sync_cfg.group_code.clear();
            ui.sync_dirty = false;
            act = UiAction::LeaveSync;
        } else {
            ui.confirm_leave_until = Some(inp.now + Duration::from_secs(4));
            ui.set_notice("Click Confirm to delete this PC from the relay.", inp.now);
        }
    }

    // Zero-knowledge privacy box at bottom of left card
    let priv_y = (left_card.y + left_card.h - 92.0).max(y + 48.0);
    let priv_r = Rect::new(lx, priv_y, lw, (left_card.y + left_card.h - 16.0 - priv_y).max(52.0));
    cv.rounded(priv_r, 11.0, p.raised, 255);
    if p.solid {
        cv.ring_alpha(priv_r, 11.0, 1.0, p.line, 150);
    } else {
        cv.push_glass(
            priv_r,
            11.0,
            GlassCorner::Squircle,
            GlassKind::Card,
            2,
            p.raised,
            0.44,
            0.0,
            0.0,
            0.0,
            0.85,
        );
    }
    cv.text(
        Font::Semibold,
        11.5,
        priv_r.x + 12.0,
        priv_r.y + 10.0,
        p.fg,
        "Zero-knowledge E2E relay",
    );
    cv.text(
        Font::Regular,
        11.0,
        priv_r.x + 12.0,
        priv_r.y + 28.0,
        p.muted,
        "Keys stay on your PCs via HKDF-SHA256.",
    );
    cv.text(
        Font::Regular,
        11.0,
        priv_r.x + 12.0,
        priv_r.y + 44.0,
        p.muted,
        "Shares quota % & token counts — never chats.",
    );

    // ── Right Column: Live Members Table + Shared Pool Breakdown ──
    let rx = area.x + left_w + gap;
    let members_h = 286.0;
    let members_card = Rect::new(rx, top_y, right_w, members_h);
    draw_card(cv, p, members_card);

    let (b5, bwk) = match ui.settings.group {
        ModelGroup::Gemini => (BucketId::Gemini5h, BucketId::GeminiWeekly),
        ModelGroup::ThirdParty => (BucketId::ThirdParty5h, BucketId::ThirdPartyWeekly),
    };
    let shares_5h = sync::reconcile_bucket(
        snap,
        b5,
        &ui.sync_cfg.member_name,
        ui.sync_cfg.color_idx,
        now_utc,
    );
    let shares_wk = sync::reconcile_bucket(
        snap,
        bwk,
        &ui.sync_cfg.member_name,
        ui.sync_cfg.color_idx,
        now_utc,
    );

    let mx = members_card.x + 18.0;
    let mw = members_card.w - 36.0;
    cv.text(
        Font::Semibold,
        15.0,
        mx,
        members_card.y + 16.0,
        p.fg,
        &format!("Live members · {}", ui.settings.group.short()),
    );
    let sync_age = if snap.sync.last_sync_ts > 0 {
        format!("Synced {}", time_util::format_age(snap.sync.last_sync_ts, now_utc))
    } else if ui.sync_cfg.enabled {
        "Waiting for first sync…".to_owned()
    } else {
        "Local device only".to_owned()
    };
    cv.text_right(
        Font::Mono,
        11.5,
        mx + mw,
        members_card.y + 18.0,
        p.muted,
        &sync_age,
    );

    let th_y = members_card.y + 46.0;
    cv.text(Font::Semibold, 10.5, mx, th_y, p.muted, "MEMBER");
    cv.text_right(Font::Semibold, 10.5, mx + mw * 0.48, th_y, p.muted, "5H");
    cv.text_right(
        Font::Semibold,
        10.5,
        mx + mw * 0.62,
        th_y,
        p.muted,
        "WEEKLY",
    );
    cv.text_right(
        Font::Semibold,
        10.5,
        mx + mw * 0.76,
        th_y,
        p.muted,
        "BURN/H",
    );
    cv.text_right(
        Font::Semibold,
        10.5,
        mx + mw * 0.89,
        th_y,
        p.muted,
        "TOKENS",
    );
    cv.text_right(Font::Semibold, 10.5, mx + mw, th_y, p.muted, "SHARE");
    cv.fill_ink(Rect::new(mx, th_y + 18.0, mw, 1.0), p.line, 180);

    let total_wk_used: f64 = shares_wk.iter().map(|m| m.pct).sum();
    let row_h = 33.0;
    for (i, m) in shares_wk.iter().take(6).enumerate() {
        let ry = th_y + 24.0 + i as f32 * row_h;
        if i > 0 {
            cv.fill_ink(Rect::new(mx, ry, mw, 1.0), p.line, 90);
        }
        let col = if m.is_self {
            p.accent
        } else if m.is_other {
            p.family
        } else {
            sync::peer_color(m.color_idx, p.dark)
        };
        let m5 = shares_5h
            .iter()
            .find(|x| x.is_self == m.is_self && x.is_other == m.is_other && x.name == m.name);
        let pct_5h = m5.map_or(0.0, |x| x.pct);

        // Online presence dot + member swatch
        cv.dot(
            mx + 4.0,
            ry + row_h * 0.5,
            3.2,
            if m.is_other {
                p.muted
            } else if m.online {
                p.ok
            } else {
                p.warn
            },
        );
        cv.rounded_ink(Rect::new(mx + 13.0, ry + 11.0, 9.0, 9.0), 3.0, col, 255);
        let label = if m.is_self {
            format!("{} (You)", m.name)
        } else {
            m.name.clone()
        };
        cv.text_clip(
            if m.is_self {
                Font::Semibold
            } else {
                Font::Regular
            },
            13.0,
            Rect::new(mx + 28.0, ry, mw * 0.40 - 28.0, row_h),
            p.fg,
            &label,
            false,
        );
        cv.text_right(
            Font::Mono,
            12.0,
            mx + mw * 0.48,
            ry + 9.0,
            if pct_5h > 0.05 { p.fg } else { p.muted },
            &format!("{pct_5h:.1}%"),
        );
        cv.text_right(
            Font::Mono,
            12.5,
            mx + mw * 0.62,
            ry + 9.0,
            theme::legible(col, &[p.panel]),
            &format!("{:.1}%", m.pct),
        );
        let burn_s = if m.burn_pct_per_hr > 0.05 {
            format!("{:.1}%", m.burn_pct_per_hr)
        } else {
            "—".into()
        };
        cv.text_right(Font::Mono, 11.5, mx + mw * 0.76, ry + 9.5, p.muted, &burn_s);
        let tok_s = if m.tokens > 0 {
            time_util::format_tokens(m.tokens)
        } else {
            "—".into()
        };
        cv.text_right(Font::Mono, 11.5, mx + mw * 0.89, ry + 9.5, p.muted, &tok_s);
        let share = if total_wk_used > 0.01 {
            (m.pct / total_wk_used) * 100.0
        } else {
            0.0
        };
        cv.text_right(
            Font::Semibold,
            12.0,
            mx + mw,
            ry + 9.0,
            p.fg,
            &format!("{share:.0}%"),
        );
    }

    if snap.sync.peers.is_empty() {
        let hint_y = members_card.y + members_card.h - 32.0;
        cv.text(
            Font::Regular,
            11.5,
            mx,
            hint_y,
            p.muted,
            "Share your Group code with other PCs running Quota Watch to see each member live.",
        );
    }

    // ── Bottom Right Card: 4-Pool Multi-Member Comparison Bars ──
    let bars_y = top_y + members_h + 16.0;
    let bars_h = body_h - members_h - 16.0;
    let bars_card = Rect::new(rx, bars_y, right_w, bars_h);
    draw_card(cv, p, bars_card);

    let bx = bars_card.x + 18.0;
    let bw = bars_card.w - 36.0;
    cv.text(
        Font::Semibold,
        15.0,
        bx,
        bars_card.y + 16.0,
        p.fg,
        "All pools by member",
    );
    cv.text_right(
        Font::Regular,
        11.5,
        bx + bw,
        bars_card.y + 18.0,
        p.muted,
        "Reconciled across synced PCs",
    );

    let pool_top = bars_card.y + 48.0;
    let pool_step = ((bars_card.h - 62.0) / 4.0).clamp(42.0, 52.0);
    for (idx, bucket) in BucketId::ALL.iter().copied().enumerate() {
        let py = pool_top + idx as f32 * pool_step;
        let b = snap.bucket(bucket);
        let shares = sync::reconcile_bucket(
            snap,
            bucket,
            &ui.sync_cfg.member_name,
            ui.sync_cfg.color_idx,
            now_utc,
        );
        cv.text(Font::Semibold, 12.5, bx, py, p.fg, bucket.label());
        let right_txt = if b.available {
            format!("{:.1}% left", b.remaining_pct)
        } else {
            "Unavailable".into()
        };
        cv.text_right(
            Font::Mono,
            12.0,
            bx + bw,
            py + 1.0,
            if b.remaining_pct <= 20.0 {
                p.err
            } else {
                p.muted
            },
            &right_txt,
        );

        let bar = Rect::new(bx, py + 20.0, bw, 11.0);
        let track = theme::blend(p.panel, p.fg, if p.dark { 0.13 } else { 0.10 });
        cv.rounded_ink(bar, 5.5, track, 255);
        let mut cursor = bar.x;
        for m in &shares {
            let seg_w = (bar.w * (m.pct as f32 / 100.0)).clamp(0.0, bar.x + bar.w - cursor);
            if seg_w >= 1.5 {
                let col = if m.is_self {
                    p.accent
                } else if m.is_other {
                    p.family
                } else {
                    sync::peer_color(m.color_idx, p.dark)
                };
                cv.rounded_ink(Rect::new(cursor, bar.y, seg_w, bar.h), 4.0, col, 255);
                cursor += seg_w + 1.0;
            }
        }
        if b.prior_pct > 0.2 {
            let pw = (bar.w * (b.prior_pct as f32 / 100.0)).clamp(0.0, bar.x + bar.w - cursor);
            if pw >= 1.5 {
                cv.hatched_ink(
                    Rect::new(cursor, bar.y, pw, bar.h),
                    theme::blend(p.panel, p.fg, 0.34),
                    p.panel,
                );
            }
        }
    }

    act
}
