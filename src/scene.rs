use crate::antigravity::BucketId;
use crate::billing::{self, BillingScope, Currency, MonthBillingSummary};
use crate::canvas::{Canvas, Font};
use crate::config::{ChartMode, ChartRange, ChatSort, ModelGroup, UI_SCALE_MAX, UI_SCALE_MIN};
use crate::ids::*;
use crate::layout::{BoxRect, Layout, Page};
use crate::theme::Theme;
use crate::time_util;
use crate::tracker::{
    Actor, BucketSnapshot, DashboardSnapshot, DropEvent, ForecastVerdict, WeeklySlice,
};
use crate::widgets::{Menu, Startup, Widgets};
use std::time::Instant;

fn mix(a: u32, b: u32, weight: f32) -> u32 {
    let channel = |shift: u32| {
        let x = ((a >> shift) & 255) as f32;
        let y = ((b >> shift) & 255) as f32;
        ((x + (y - x) * weight).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn ink(bg: u32) -> u32 {
    let linear = |s: u32| {
        let v = ((bg >> s) & 255) as f32 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    if 0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0) > 0.179 {
        0
    } else {
        0xffffff
    }
}

#[derive(Clone, Copy)]
struct Paint {
    bg: u32,
    panel: u32,
    fg: u32,
    accent: u32,
    family: u32,
    ok: u32,
    danger: u32,
    prior: u32,
    prior_stripe: u32,
    raised: u32,
    line: u32,
    edge: u32,
    muted: u32,
    on_accent: u32,
    on_family: u32,
    chat_colors: [u32; 4],
}

impl From<Theme> for Paint {
    fn from(theme: Theme) -> Self {
        let [bg, panel, fg, accent] = theme.palette();
        let family = theme.family_accent();
        let light_panel = ink(panel) == 0;
        Self {
            bg,
            panel,
            fg,
            accent,
            family,
            ok: if light_panel { 0x16a34a } else { 0x4ade80 },
            danger: if light_panel { 0xc9363b } else { 0xe5484d },
            prior: mix(panel, fg, 0.24),
            prior_stripe: mix(panel, fg, 0.42),
            raised: mix(panel, fg, 0.06),
            line: mix(panel, fg, 0.16),
            edge: mix(panel, fg, 0.35),
            muted: mix(panel, fg, 0.68),
            on_accent: ink(accent),
            on_family: ink(family),
            chat_colors: [
                accent,
                family,
                if light_panel { 0x267c52 } else { 0x89dbac },
                if light_panel { 0x7450bd } else { 0xb9a2ff },
            ],
        }
    }
}

fn dims(r: BoxRect) -> [f32; 4] {
    [r.x as f32, r.y as f32, r.w as f32, r.h as f32]
}

fn surface(c: &mut Canvas, r: BoxRect, fill: u32, stroke: u32) {
    let [x, y, w, h] = dims(r);
    c.fill_rect(x, y, w, h, fill);
    c.stroke_rect(x + 0.5, y + 0.5, w - 1., h - 1., 1., stroke);
}

fn clipped<'a>(
    c: &Canvas,
    text: &'a str,
    width: f32,
    size: f32,
    font: Font,
) -> std::borrow::Cow<'a, str> {
    if c.text_width(text, size, font) <= width {
        return text.into();
    }
    let mut end = text.len();
    let dots = c.text_width("…", size, font);
    while end != 0 && c.text_width(&text[..end], size, font) + dots > width {
        end = text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
    }
    format!("{}…", &text[..end]).into()
}

fn line_text(
    c: &mut Canvas,
    r: BoxRect,
    text: &str,
    size: f32,
    font: Font,
    color: u32,
    centered: bool,
) {
    let [x, y, w, h] = dims(r);
    let text = clipped(c, text, w, size, font);
    let dx = if centered {
        ((w - c.text_width(&text, size, font)) / 2.).max(0.)
    } else {
        0.
    };
    c.text(x + dx, y + (h - size) / 2., &text, size, font, color);
}

fn inset(r: BoxRect, x: i32) -> BoxRect {
    BoxRect {
        x: r.x + x,
        w: (r.w - 2 * x).max(1),
        ..r
    }
}

fn swatches(c: &mut Canvas, x: f32, cy: f32, colors: [u32; 4], p: Paint) {
    c.fill_rect(x - 1., cy - 8., 30., 16., p.edge);
    for (i, color) in colors.into_iter().enumerate() {
        c.fill_rect(x + i as f32 * 7., cy - 7., 7., 14., color);
    }
}

fn chevron(c: &mut Canvas, x: f32, cy: f32, color: u32) {
    c.line(x - 4., cy - 2., x, cy + 2., 1.4, color);
    c.line(x, cy + 2., x + 4., cy - 2., 1.4, color);
}

fn sort_caret(c: &mut Canvas, x: f32, cy: f32, asc: bool, color: u32) {
    if asc {
        c.line(x - 3., cy + 1.5, x, cy - 1.5, 1.3, color);
        c.line(x, cy - 1.5, x + 3., cy + 1.5, 1.3, color);
    } else {
        c.line(x - 3., cy - 1.5, x, cy + 1.5, 1.3, color);
        c.line(x, cy + 1.5, x + 3., cy - 1.5, 1.3, color);
    }
}

fn border(w: &Widgets, id: u16, p: Paint) -> u32 {
    if w.focus == Some(id) {
        p.accent
    } else if w.hover == Some(id) || w.pressed == Some(id) {
        p.muted
    } else {
        p.edge
    }
}

fn button(c: &mut Canvas, w: &Widgets, p: Paint, id: u16, r: BoxRect, text: &str, danger: bool) {
    let down = w.pressed == Some(id);
    let active = w.hover == Some(id);
    let primary = id == SAVE || id == BILL_PAY_ADD;
    let fill = if primary {
        if down {
            mix(p.accent, p.panel, 0.19)
        } else {
            p.accent
        }
    } else if danger {
        if down {
            mix(p.family, p.panel, 0.25)
        } else {
            p.family
        }
    } else if down {
        mix(p.raised, p.fg, 0.14)
    } else if active {
        mix(p.raised, p.fg, 0.07)
    } else {
        p.raised
    };
    let stroke = if primary {
        p.accent
    } else if danger {
        p.family
    } else {
        border(w, id, p)
    };
    surface(c, r, fill, stroke);
    if (primary || danger) && w.focus == Some(id) {
        let [x, y, width, h] = dims(r);
        let ring_col = if primary { p.on_accent } else { p.on_family };
        c.stroke_rect(x + 3.5, y + 3.5, width - 7., h - 7., 1., ring_col);
    }
    line_text(
        c,
        inset(r, 6),
        text,
        14.,
        if primary || danger {
            Font::Semibold
        } else {
            Font::Regular
        },
        if primary {
            p.on_accent
        } else if danger {
            p.on_family
        } else {
            p.fg
        },
        true,
    );
}

fn toggle(
    c: &mut Canvas,
    w: &Widgets,
    p: Paint,
    id: u16,
    r: BoxRect,
    label: &str,
    selected: Option<bool>,
) {
    let [x, y, width, h] = dims(r);
    let enabled = selected == Some(true);
    let active = selected.is_some() && (w.pressed == Some(id) || w.hover == Some(id));
    surface(
        c,
        r,
        if enabled { p.accent } else { p.panel },
        if enabled || active { p.accent } else { p.line },
    );
    if w.focus == Some(id) {
        c.stroke_rect(x - 2.5, y - 2.5, width + 5., h + 5., 1., p.accent);
    }
    line_text(
        c,
        inset(r, 6),
        label,
        13.,
        if enabled {
            Font::Semibold
        } else {
            Font::Regular
        },
        match selected {
            None => p.muted,
            Some(true) => p.on_accent,
            Some(false) => p.fg,
        },
        true,
    );
}

fn slider(
    c: &mut Canvas,
    w: &Widgets,
    p: Paint,
    id: u16,
    r: BoxRect,
    label: &str,
    value: &str,
    pct: f32,
) {
    let [x, y, width, h] = dims(r);
    surface(
        c,
        r,
        p.panel,
        if w.hover == Some(id) || w.focus == Some(id) {
            p.accent
        } else {
            p.line
        },
    );
    let filled = (width - 2.) * pct.clamp(0., 1.);
    c.fill_rect(x + 1., y + 1., filled, h - 2., mix(p.panel, p.accent, 0.35));
    let right = c.text_width(value, 13., Font::Semibold);
    c.text(x + 10., y + (h - 13.) / 2., label, 13., Font::Regular, p.fg);
    c.text(
        x + width - 10. - right,
        y + (h - 13.) / 2.,
        value,
        13.,
        Font::Semibold,
        p.fg,
    );
}

fn dropdown(c: &mut Canvas, w: &Widgets, p: Paint, id: u16, r: BoxRect, label: &str) {
    let [x, y, width, h] = dims(r);
    let active = w.hover == Some(id) || matches!(w.popup, Some(Menu::Theme | Menu::Color(_)));
    surface(
        c,
        r,
        if active {
            mix(p.raised, p.fg, 0.07)
        } else {
            p.raised
        },
        border(w, id, p),
    );
    swatches(c, x + 10., y + h / 2., w.settings.theme.palette(), p);
    line_text(
        c,
        BoxRect {
            x: r.x + 46,
            w: (r.w - 72).max(1),
            ..r
        },
        label,
        14.,
        Font::Regular,
        p.fg,
        false,
    );
    chevron(c, x + width - 14., y + h / 2., p.muted);
}

fn scale_segment(c: &mut Canvas, w: &Widgets, p: Paint, id: u16, r: BoxRect) {
    let [x, y, width, h] = dims(r);
    let disabled = (id == SCALE_DOWN && w.settings.ui_scale <= UI_SCALE_MIN)
        || (id == SCALE_UP && w.settings.ui_scale >= UI_SCALE_MAX);
    let open = id == SCALE_VALUE && w.popup == Some(Menu::Scale);
    let down = !disabled && w.pressed == Some(id);
    let hover = !disabled && w.hover == Some(id);
    let fill = if down {
        mix(p.raised, p.fg, 0.14)
    } else if hover || open {
        mix(p.raised, p.fg, 0.07)
    } else {
        p.raised
    };
    c.fill_rect(x, y, width, h, fill);

    // Unified 3-part studio-instrument outer border + hairline inner separators.
    c.fill_rect(x, y, width, 1., p.edge);
    c.fill_rect(x, y + h - 1., width, 1., p.edge);
    if id == SCALE_DOWN {
        c.fill_rect(x, y, 1., h, p.edge);
        c.fill_rect(x + width - 1., y + 1., 1., h - 2., p.line);
    } else if id == SCALE_UP {
        c.fill_rect(x, y + 1., 1., h - 2., p.line);
        c.fill_rect(x + width - 1., y, 1., h, p.edge);
    }

    if w.focus == Some(id) || open {
        c.stroke_rect(x + 0.5, y + 0.5, width - 1., h - 1., 1., p.accent);
    } else if hover || down {
        c.stroke_rect(x + 0.5, y + 0.5, width - 1., h - 1., 1., p.muted);
    }

    match id {
        SCALE_DOWN => line_text(
            c,
            r,
            "−",
            15.,
            Font::Semibold,
            if disabled { p.muted } else { p.fg },
            true,
        ),
        SCALE_UP => line_text(
            c,
            r,
            "+",
            15.,
            Font::Semibold,
            if disabled { p.muted } else { p.fg },
            true,
        ),
        _ => {
            let scaled = w.settings.ui_scale != 100;
            let label = format!("{}%", w.settings.ui_scale);
            line_text(
                c,
                inset(r, 2),
                &label,
                13.,
                if scaled || open {
                    Font::Semibold
                } else {
                    Font::Regular
                },
                if scaled || open { p.accent } else { p.fg },
                true,
            );
        }
    }
}

fn text_field(c: &mut Canvas, w: &Widgets, p: Paint, id: u16, r: BoxRect, value: &str) {
    surface(c, r, p.bg, border(w, id, p));
    let [x, y, width, h] = dims(r);
    let edit = w.edit.as_ref().filter(|e| e.id == id);
    let shown = edit.map_or(value, |e| e.text.as_str());
    let size = 14.;
    let available = (width - 20.).max(1.);
    let displayed = clipped(c, shown, available, size, Font::Regular);
    if let Some(edit) = edit {
        if edit.select_all {
            let selected = c.text_width(&displayed, size, Font::Regular);
            c.fill_rect(
                x + 9.,
                y + (h - size) / 2. - 1.,
                selected + 2.,
                size + 2.,
                mix(p.bg, p.accent, 0.36),
            );
        } else {
            let prefix = shown.get(..edit.cursor.min(shown.len())).unwrap_or(shown);
            let dx = c.text_width(prefix, size, Font::Regular);
            c.fill_rect(
                x + 10. + dx,
                y + (h - size) / 2. - 1.,
                1.,
                size + 3.,
                p.accent,
            );
        }
    }
    c.text(x + 10., y + (h - size) / 2., &displayed, size, Font::Regular, p.fg);
}

#[allow(clippy::too_many_arguments)]
fn gauge_card(
    c: &mut Canvas,
    r: BoxRect,
    title: &str,
    b: &BucketSnapshot,
    slices: &[WeeklySlice],
    price_per_1m: f64,
    hover_x: Option<f32>,
    now: i64,
    offset_secs: i64,
    p: Paint,
) {
    let [x, y, w, h] = dims(r);
    surface(c, r, p.bg, p.line);

    // Top row: title on left (+ 5h window count badge on weekly), remaining % + reset on right.
    let weekly = b.bucket.is_weekly();
    c.text(x + 10., y + 9., title, 12., Font::Semibold, p.fg);
    if weekly && b.available && !slices.is_empty() {
        let tw = c.text_width(title, 12., Font::Semibold);
        let tag = format!("· {}×5h", slices.len());
        c.text(x + 10. + tw + 6., y + 10., &tag, 10.5, Font::Regular, p.muted);
    }
    let right_text = if !b.available {
        "NO DATA".to_owned()
    } else {
        let reset = b
            .reset_ts
            .map_or_else(|| "FULL".into(), |rt| format!("RESET {}", time_util::format_countdown(rt, now).to_uppercase()));
        format!("{:.1}% LEFT · {reset}", b.remaining_pct)
    };
    let rw = c.text_width(&right_text, 11., Font::Semibold);
    c.text(
        x + w - 10. - rw,
        y + 10.,
        &right_text,
        11.,
        Font::Semibold,
        if !b.available {
            p.muted
        } else if b.remaining_pct <= 15.0 {
            p.family
        } else {
            p.accent
        },
    );

    // Progress rail:
    // - Weekly: live spend divided chronologically by 5-hour windows (with crisp cutout gaps) +
    //   hatched Prior + 7-day scale ruler (D1..D7) + live cycle pace marker + interactive hover pill.
    // - 5-Hour: continuous segmented rail + 25/50/75% graduation marks.
    let bar_x = x + 10.;
    let bar_y = y + 28.;
    let bar_w = (w - 20.).max(10.);
    let bar_h = if weekly { 14. } else { 13. };

    let mut hover_pill: Option<(f32, String)> = None;

    if weekly {
        c.fill_rect(bar_x, bar_y, bar_w, bar_h, p.raised);
        c.stroke_rect(bar_x + 0.5, bar_y + 0.5, bar_w - 1., bar_h - 1., 1., p.line);

        let inner_x = bar_x + 1.;
        let inner_w = (bar_w - 2.).max(1.);
        let inner_y = bar_y + 1.;
        let inner_h = bar_h - 2.;
        let px_at = |pct: f64| -> f32 {
            inner_x + ((pct.clamp(0.0, 100.0) as f32 / 100.) * inner_w)
        };

        if b.available {
            if !slices.is_empty() {
                let gap = if slices.len() > 14 { 1. } else { 2. };
                let mut cum = 0.0_f64;
                let has_prior = b.prior_pct >= 0.05;
                for (idx, sl) in slices.iter().enumerate() {
                    let tot = sl.total();
                    if tot < 0.005 {
                        continue;
                    }
                    let next_cum = (cum + tot).min(100.0);
                    let raw_x0 = px_at(cum).round();
                    let raw_x1 = px_at(next_cum).round();
                    let is_last_chunk = idx + 1 == slices.len() && !has_prior;
                    let draw_x1 = if is_last_chunk {
                        raw_x1
                    } else {
                        (raw_x1 - gap).max(raw_x0 + 2.).min(inner_x + inner_w)
                    };
                    let seg_w = (draw_x1 - raw_x0).max(0.);
                    if seg_w >= 1. {
                        let you_frac = (sl.you_pct / tot).clamp(0.0, 1.0) as f32;
                        let you_w = (seg_w * you_frac).round();
                        if you_w >= 1. {
                            c.fill_rect(raw_x0, inner_y, you_w.min(seg_w), inner_h, p.accent);
                        }
                        let fam_x = raw_x0 + you_w;
                        let fam_w = (draw_x1 - fam_x).max(0.);
                        if fam_w >= 1. {
                            c.fill_rect(fam_x, inner_y, fam_w, inner_h, p.family);
                        }
                        if !is_last_chunk && draw_x1 < inner_x + inner_w {
                            let sep_w = (raw_x1 - draw_x1).max(gap).min(inner_x + inner_w - draw_x1);
                            c.fill_rect(draw_x1, inner_y, sep_w, inner_h, p.bg);
                        }
                        // Highlight hovered 5h block & build readout pill.
                        if let Some(hx) = hover_x
                            && hx >= raw_x0
                            && hx <= raw_x1.max(draw_x1)
                        {
                            c.stroke_rect(
                                raw_x0 + 0.5,
                                inner_y + 0.5,
                                (seg_w - 1.).max(1.),
                                inner_h - 1.,
                                1.,
                                p.fg,
                            );
                            let is_current = idx + 1 == slices.len() && now - sl.end_ts < 5 * 3600;
                            let span = if is_current {
                                format!("5h #{} ({}–now)", idx + 1, time_util::format_local_hm(sl.start_ts, offset_secs))
                            } else {
                                format!(
                                    "{}–{}",
                                    time_util::format_local_short(sl.start_ts, now, offset_secs),
                                    time_util::format_local_hm(sl.end_ts, offset_secs)
                                )
                            };
                            let detail = if sl.family_pct >= 0.05 && sl.you_pct >= 0.05 {
                                format!(
                                    "{span} · {:.1}% (You {:.1}% · Fam {:.1}%)",
                                    tot, sl.you_pct, sl.family_pct
                                )
                            } else if sl.family_pct >= 0.05 {
                                format!("{span} · Family {:.1}%", sl.family_pct)
                            } else {
                                format!("{span} · You {:.1}%", sl.you_pct)
                            };
                            hover_pill = Some(((raw_x0 + draw_x1) * 0.5, detail));
                        }
                    }
                    cum = next_cum;
                }
                if has_prior && cum < 100.0 {
                    let px0 = px_at(cum).round();
                    let px1 = px_at((cum + b.prior_pct).min(100.0)).round().min(inner_x + inner_w);
                    let pw = px1 - px0;
                    if pw >= 1. {
                        c.fill_hatched_rect(px0, inner_y, pw, inner_h, p.prior, p.prior_stripe);
                        if let Some(hx) = hover_x
                            && hx >= px0
                            && hx <= px1
                        {
                            c.stroke_rect(px0 + 0.5, inner_y + 0.5, (pw - 1.).max(1.), inner_h - 1., 1., p.fg);
                            hover_pill = Some((
                                (px0 + px1) * 0.5,
                                format!("Prior (before tracking) · {:.1}%", b.prior_pct),
                            ));
                        }
                    }
                }
            } else {
                // Fallback when no live 5h slices exist yet (e.g. 100% Prior).
                let you_w = (b.you_pct.clamp(0., 100.) as f32 / 100.) * inner_w;
                let fam_w = (b.family_pct.clamp(0., 100.) as f32 / 100.) * inner_w;
                let prior_w = (b.prior_pct.clamp(0., 100.) as f32 / 100.) * inner_w;
                let mut cursor = inner_x;
                if you_w >= 0.5 {
                    c.fill_rect(cursor, inner_y, you_w.min(inner_x + inner_w - cursor), inner_h, p.accent);
                    cursor += you_w;
                }
                if fam_w >= 0.5 && cursor < inner_x + inner_w {
                    let draw_w = fam_w.min(inner_x + inner_w - cursor);
                    c.fill_rect(cursor, inner_y, draw_w, inner_h, p.family);
                    cursor += draw_w;
                }
                if prior_w >= 0.5 && cursor < inner_x + inner_w {
                    let draw_w = prior_w.min(inner_x + inner_w - cursor);
                    c.fill_hatched_rect(cursor, inner_y, draw_w, inner_h, p.prior, p.prior_stripe);
                }
            }
        }

        // 7-day weekly scale ruler (D1..D7, each = 14.3% daily budget) + live elapsed pace caret.
        let elapsed_frac = if b.available
            && let Some(rt) = b.reset_ts
        {
            let window = b.bucket.window_secs();
            let cycle_start = rt - window;
            Some(((now - cycle_start) as f64 / window as f64).clamp(0.0, 1.0))
        } else {
            None
        };
        let active_day = elapsed_frac.map(|f| ((f * 7.0).floor() as usize).min(6));
        let dim_label = mix(p.panel, p.fg, 0.42);
        let day_w = bar_w / 7.;

        for day in 1..7usize {
            let tx = (bar_x + day as f32 * day_w).round() + 0.5;
            c.line(tx, bar_y + bar_h, tx, bar_y + bar_h + 3., 1., p.edge);
        }
        for day in 0..7usize {
            let cx0 = bar_x + day as f32 * day_w;
            let label = format!("D{}", day + 1);
            let (lfont, lcol) = match active_day {
                Some(cur) if day == cur => (Font::Semibold, p.fg),
                Some(cur) if day < cur => (Font::Regular, p.muted),
                _ => (Font::Regular, dim_label),
            };
            let lw = c.text_width(&label, 9.5, lfont);
            c.text(cx0 + (day_w - lw) * 0.5, bar_y + bar_h + 3.5, &label, 9.5, lfont, lcol);
        }
        if let Some(ef) = elapsed_frac {
            let px = (bar_x + ef as f32 * bar_w)
                .round()
                .clamp(bar_x, bar_x + bar_w - 2.);
            c.fill_rect(px, bar_y - 4., 2., 4., p.accent);
        }
    } else {
        c.fill_rect(bar_x, bar_y, bar_w, bar_h, p.raised);
        c.stroke_rect(bar_x + 0.5, bar_y + 0.5, bar_w - 1., bar_h - 1., 1., p.line);

        if b.available {
            let inner_x = bar_x + 1.;
            let inner_w = (bar_w - 2.).max(1.);
            let inner_h = bar_h - 2.;
            let you_w = (b.you_pct.clamp(0., 100.) as f32 / 100.) * inner_w;
            let fam_w = (b.family_pct.clamp(0., 100.) as f32 / 100.) * inner_w;
            let prior_w = (b.prior_pct.clamp(0., 100.) as f32 / 100.) * inner_w;
            let mut cursor = inner_x;
            if you_w >= 0.5 {
                c.fill_rect(
                    cursor,
                    bar_y + 1.,
                    you_w.min(inner_x + inner_w - cursor),
                    inner_h,
                    p.accent,
                );
                cursor += you_w;
            }
            if fam_w >= 0.5 && cursor < inner_x + inner_w {
                let draw_w = fam_w.min(inner_x + inner_w - cursor);
                c.fill_rect(cursor, bar_y + 1., draw_w, inner_h, p.family);
                cursor += draw_w;
            }
            if prior_w >= 0.5 && cursor < inner_x + inner_w {
                let draw_w = prior_w.min(inner_x + inner_w - cursor);
                c.fill_hatched_rect(cursor, bar_y + 1., draw_w, inner_h, p.prior, p.prior_stripe);
            }
        }

        // Subtle 25/50/75% graduation marks right below the rail.
        for tick in 1..4 {
            let tx = (bar_x + bar_w * (tick as f32 / 4.)).round() + 0.5;
            c.line(tx, bar_y + bar_h, tx, bar_y + bar_h + 3., 1., p.edge);
        }
    }

    // Middle breakdown row: You / Family / Prior / Used.
    let row1_y = if weekly { y + 59. } else { y + 48. };
    if b.available {
        let mut cx = x + 10.;
        let you_str = format!("You {:.1}%", b.you_pct);
        c.fill_rect(cx, row1_y + 3., 7., 7., p.accent);
        c.text(cx + 11., row1_y, &you_str, 12., Font::Semibold, p.fg);
        cx += 11. + c.text_width(&you_str, 12., Font::Semibold) + 14.;

        let fam_str = format!("Family {:.1}%", b.family_pct);
        c.fill_rect(cx, row1_y + 3., 7., 7., p.family);
        c.text(cx + 11., row1_y, &fam_str, 12., Font::Semibold, p.family);
        cx += 11. + c.text_width(&fam_str, 12., Font::Semibold) + 14.;

        if b.prior_pct >= 0.05 {
            let pre_str = format!("Prior {:.1}%", b.prior_pct);
            c.fill_hatched_rect(cx, row1_y + 3., 7., 7., p.prior, p.prior_stripe);
            c.text(cx + 11., row1_y, &pre_str, 12., Font::Regular, p.muted);
        }

        let used_str = format!("Used {:.1}%", b.total_used());
        let uw = c.text_width(&used_str, 12., Font::Regular);
        c.text(x + w - 10. - uw, row1_y, &used_str, 12., Font::Regular, p.muted);
    } else {
        c.text(
            x + 10.,
            row1_y,
            "Waiting for Antigravity quota summary…",
            12.,
            Font::Regular,
            p.muted,
        );
    }

    // Forecast row: will remaining quota last until the next reset?
    let fc_y = if weekly { y + 78. } else { y + 67. };
    if b.available {
        let fc = b.forecast(now);
        let (badge_bg, badge_fg, badge_stroke, msg_col, msg_font, msg, pace) = match fc.verdict {
            ForecastVerdict::Idle => (
                p.raised,
                p.muted,
                Some(p.line),
                p.muted,
                Font::Regular,
                "Full · no active burn".to_owned(),
                String::new(),
            ),
            ForecastVerdict::Exhausted => (
                p.danger,
                0xffffff,
                None,
                p.danger,
                Font::Semibold,
                "Exhausted until reset".to_owned(),
                String::new(),
            ),
            ForecastVerdict::Safe => (
                p.accent,
                p.on_accent,
                None,
                p.fg,
                Font::Regular,
                format!("Lasts to reset · ~{:.0}% left", fc.projected_at_reset_pct),
                format!("{:.1}%/h", fc.burn_pct_per_hr),
            ),
            ForecastVerdict::Tight => (
                p.family,
                p.on_family,
                None,
                p.family,
                Font::Semibold,
                format!("Tight · ~{:.0}% left at reset", fc.projected_at_reset_pct),
                format!("{:.1}%/h", fc.burn_pct_per_hr),
            ),
            ForecastVerdict::Short => {
                let runway = time_util::format_countdown(now + fc.runway_secs.unwrap_or(0), now);
                let early = time_util::format_countdown(now + fc.short_by_secs, now);
                (
                    p.danger,
                    0xffffff,
                    None,
                    p.danger,
                    Font::Semibold,
                    format!("Out in {runway} · {early} early"),
                    format!("{:.1}/h (max {:.1})", fc.burn_pct_per_hr, fc.budget_pct_per_hr),
                )
            }
        };

        let bw = 42.;
        let bh = 16.;
        c.fill_rect(x + 10., fc_y, bw, bh, badge_bg);
        if let Some(st) = badge_stroke {
            c.stroke_rect(x + 10.5, fc_y + 0.5, bw - 1., bh - 1., 1., st);
        }
        line_text(
            c,
            BoxRect::new(r.x + 10, fc_y as i32, bw as i32, bh as i32),
            fc.verdict.badge(),
            10.,
            Font::Semibold,
            badge_fg,
            true,
        );

        let pace_w = if pace.is_empty() {
            0.
        } else {
            let pw = c.text_width(&pace, 11., Font::Regular);
            c.text(x + w - 10. - pw, fc_y + 2.5, &pace, 11., Font::Regular, p.muted);
            pw + 8.
        };
        let msg_x = r.x + 58;
        let msg_w = (w - 68. - pace_w).max(20.) as i32;
        line_text(
            c,
            BoxRect::new(msg_x, fc_y as i32, msg_w, bh as i32),
            &msg,
            11.,
            msg_font,
            msg_col,
            false,
        );
    }

    // Bottom footer row: local PC evidence for this window.
    let row2_y = y + h - 20.;
    c.line(x + 1., row2_y - 4., x + w - 1., row2_y - 4., 1., p.line);
    let local_note = if !b.available {
        String::from("Local PC activity will appear once connected.")
    } else if b.local_turns == 0 && b.total_used() >= 0.1 {
        format!(
            "This PC: 0 turns in {} window → 100% Family / other device",
            if b.bucket.is_weekly() { "7d" } else { "5h" }
        )
    } else {
        format!(
            "This PC: {} turns · {} tok in {}",
            b.local_turns,
            time_util::format_tokens(b.local_tokens),
            if b.bucket.is_weekly() { "7d" } else { "5h" }
        )
    };
    let price_w = if b.available && price_per_1m >= 0.001 {
        let ps = format!("{price_per_1m:.3}%/1M");
        let pw = c.text_width(&ps, 10.5, Font::Regular);
        c.text(
            x + w - 10. - pw,
            y + h - 18.5,
            &ps,
            10.5,
            Font::Regular,
            p.muted,
        );
        pw + 8.
    } else {
        0.
    };
    line_text(
        c,
        BoxRect::new(r.x + 10, r.y + r.h - 21, (r.w - 20 - price_w as i32).max(1), 16),
        &local_note,
        11.,
        Font::Regular,
        p.muted,
        false,
    );

    // Floating hover readout pill over top header when scrubbing across 5h weekly slices.
    if let Some((cx, pill_text)) = hover_pill {
        let max_w = (w - 16.).max(40.);
        let shown = clipped(c, &pill_text, max_w - 12., 10.5, Font::Semibold);
        let tw = c.text_width(&shown, 10.5, Font::Semibold);
        let pill_w = (tw + 12.).min(max_w);
        let pill_x = (cx - pill_w * 0.5).clamp(x + 8., x + w - 8. - pill_w);
        let pill_y = y + 5.;
        c.fill_rect(pill_x, pill_y, pill_w, 18., p.panel);
        c.stroke_rect(pill_x + 0.5, pill_y + 0.5, pill_w - 1., 17., 1., p.accent);
        c.text(pill_x + 6., pill_y + 3.5, &shown, 10.5, Font::Semibold, p.fg);
    }
}

fn pools_table(
    c: &mut Canvas,
    r: BoxRect,
    snap: &DashboardSnapshot,
    active_group: ModelGroup,
    now: i64,
    p: Paint,
) {
    let [x, y, w, _h] = dims(r);
    surface(c, r, p.bg, p.line);

    // Header row (6 columns: POOL, LEFT, YOU, FAM, RESET, FIT)
    let cols = [
        x + 10.,
        x + w * 0.34,
        x + w * 0.47,
        x + w * 0.59,
        x + w * 0.72,
        x + w - 10.,
    ];
    c.fill_rect(x + 1., y + 1., w - 2., 23., p.raised);
    c.line(x + 1., y + 24., x + w - 1., y + 24., 1., p.line);
    for (i, head) in ["POOL", "LEFT", "YOU", "FAM", "RESET", "FIT"]
        .into_iter()
        .enumerate()
    {
        let tw = c.text_width(head, 10., Font::Semibold);
        let tx = if i == 0 {
            cols[0]
        } else if i == 5 {
            cols[5] - tw
        } else {
            cols[i]
        };
        c.text(tx, y + 7., head, 10., Font::Semibold, p.muted);
    }

    for (i, bucket) in BucketId::ALL.into_iter().enumerate() {
        let b = &snap.buckets[bucket.index()];
        let ry = y + 25. + i as f32 * 22.;
        if i > 0 {
            c.line(x + 1., ry, x + w - 1., ry, 1., p.line);
        }
        let selected_group = bucket.group() == active_group;
        if selected_group {
            c.fill_rect(x + 1., ry + 1., 2., 20., p.accent);
        }
        c.text(
            cols[0],
            ry + 5.,
            bucket.table_label(),
            12.,
            if selected_group { Font::Semibold } else { Font::Regular },
            if selected_group { p.fg } else { p.muted },
        );
        if b.available {
            let left_s = format!("{:.1}%", b.remaining_pct);
            let you_s = format!("{:.1}%", b.you_pct);
            let fam_s = format!("{:.1}%", b.family_pct);
            let rst_s = b
                .reset_ts
                .map_or_else(|| "Full".into(), |rt| time_util::format_countdown(rt, now));
            let fc = b.forecast(now);
            let (fit_s, fit_col, fit_font) = match fc.verdict {
                ForecastVerdict::Idle => ("—".to_owned(), p.muted, Font::Regular),
                ForecastVerdict::Exhausted => ("OUT".to_owned(), p.danger, Font::Semibold),
                ForecastVerdict::Safe => ("OK".to_owned(), p.accent, Font::Semibold),
                ForecastVerdict::Tight => ("TIGHT".to_owned(), p.family, Font::Semibold),
                ForecastVerdict::Short => (
                    time_util::format_countdown(now + fc.runway_secs.unwrap_or(0), now),
                    p.danger,
                    Font::Semibold,
                ),
            };
            c.text(cols[1], ry + 5., &left_s, 12., Font::Semibold, p.fg);
            c.text(cols[2], ry + 5., &you_s, 12., Font::Regular, p.accent);
            c.text(
                cols[3],
                ry + 5.,
                &fam_s,
                12.,
                if b.family_pct >= 0.1 { Font::Semibold } else { Font::Regular },
                if b.family_pct >= 0.1 { p.family } else { p.muted },
            );
            c.text(cols[4], ry + 5.5, &rst_s, 11., Font::Regular, p.muted);
            let fw = c.text_width(&fit_s, 11., fit_font);
            c.text(cols[5] - fw, ry + 5.5, &fit_s, 11., fit_font, fit_col);
        } else {
            c.text(cols[1], ry + 5., "—", 12., Font::Regular, p.muted);
        }
    }
}

fn timeline_chart(
    c: &mut Canvas,
    r: BoxRect,
    snap: &DashboardSnapshot,
    group: ModelGroup,
    range: ChartRange,
    hover_x: Option<f32>,
    now: i64,
    offset_secs: i64,
    p: Paint,
) {
    let [x, y, w, h] = dims(r);
    surface(c, r, p.bg, p.line);

    let pad_l = 36.;
    let pad_r = 12.;
    let pad_t = 14.;
    let pad_b = 24.;
    let plot_x = x + pad_l;
    let plot_y = y + pad_t;
    let plot_w = (w - pad_l - pad_r).max(20.);
    let plot_h = (h - pad_t - pad_b).max(20.);

    let span = range.seconds();
    let t_end = now;
    let t_start = now - span;
    let map_x = |ts: i64| -> f32 {
        let u = ((ts - t_start) as f64 / span as f64).clamp(0., 1.) as f32;
        plot_x + u * plot_w
    };
    let map_y = |pct: f64| -> f32 {
        let u = (pct.clamp(0., 100.) / 100.) as f32;
        plot_y + (1. - u) * plot_h
    };

    // Gridlines and Y-axis ticks (0%, 25%, 50%, 75%, 100%).
    let grid = mix(p.bg, p.fg, 0.12);
    for step in 0..=4 {
        let pct = step as f64 * 25.;
        let gy = map_y(pct).round() + 0.5;
        c.line(plot_x, gy, plot_x + plot_w, gy, 1., if step == 0 { p.edge } else { grid });
        if step % 2 == 0 {
            let label = format!("{}%", step * 25);
            let lw = c.text_width(&label, 10., Font::Regular);
            c.text(plot_x - lw - 5., gy - 5., &label, 10., Font::Regular, p.muted);
        }
    }
    // Vertical axis line
    c.line(plot_x + 0.5, plot_y, plot_x + 0.5, plot_y + plot_h, 1., p.edge);

    // X-axis time ticks & subtle vertical day/interval gridlines.
    let x_labels: &[&str] = match range {
        ChartRange::FiveHours => &["-5h", "-4h", "-3h", "-2h", "-1h", "now"],
        ChartRange::Day => &["-24h", "-18h", "-12h", "-6h", "now"],
        ChartRange::Week => &["-7d", "-6d", "-5d", "-4d", "-3d", "-2d", "-1d", "now"],
    };
    let steps = (x_labels.len() - 1) as f32;
    for (i, label) in x_labels.iter().enumerate() {
        let tx = (plot_x + plot_w * (i as f32 / steps)).round() + 0.5;
        if i > 0 && i < x_labels.len() - 1 {
            c.line(tx, plot_y, tx, plot_y + plot_h, 1., grid);
        }
        c.line(tx, plot_y + plot_h, tx, plot_y + plot_h + 3., 1., p.edge);
        let lw = c.text_width(label, 10., Font::Regular);
        let lx = if i == 0 {
            plot_x
        } else if i == x_labels.len() - 1 {
            plot_x + plot_w - lw
        } else {
            tx - lw * 0.5
        };
        c.text(lx, plot_y + plot_h + 6., label, 10., Font::Regular, p.muted);
    }

    let [b_5h, b_wk] = BucketId::for_group(group);

    // Draw attributed drop impulse bars along bottom baseline (height scaled to 15% = 55% of chart).
    for ev in &snap.events {
        if ev.ts < t_start || ev.ts > t_end || ev.bucket.group() != group {
            continue;
        }
        if ev.actor == Actor::Reset || ev.actor == Actor::Prior {
            continue;
        }
        let ex = map_x(ev.ts);
        let bar_h = ((ev.delta_pct as f32 / 15.).clamp(0.06, 1.) * (plot_h * 0.42)).max(4.);
        let col = match ev.actor {
            Actor::You => p.accent,
            Actor::Family => p.family,
            Actor::Mixed => mix(p.accent, p.family, 0.5),
            _ => p.muted,
        };
        c.fill_rect(ex - 2., plot_y + plot_h - bar_h, 4., bar_h, col);
    }

    // Subtle top-edge red ticks whenever a big prefix cache miss occurred in this window.
    for m in &snap.chat_telemetry.miss_events {
        if m.ts >= t_start && m.ts <= t_end {
            let mx = map_x(m.ts).round();
            c.fill_rect(mx - 1., plot_y + 1., 2., 5., p.danger);
        }
    }

    // Draw Weekly remaining curve (muted) and 5h remaining curve (bright fg).
    let draw_series = |c: &mut Canvas, bucket: BucketId, color: u32, width: f32| {
        let mut pts: Vec<(f32, f32)> = snap
            .timeline
            .iter()
            .filter(|pt| pt.bucket == bucket && pt.ts >= t_start && pt.ts <= t_end)
            .map(|pt| (map_x(pt.ts), map_y(pt.remaining_pct)))
            .collect();
        // Extend the latest live point to "now" so the chart always feels alive right after launch.
        let cur = snap.buckets[bucket.index()];
        if cur.available && cur.last_sample_ts >= t_start {
            let end_pt = (map_x(now), map_y(cur.remaining_pct));
            if pts.is_empty() {
                pts.push((map_x(cur.last_sample_ts.max(t_start)), map_y(cur.remaining_pct)));
                pts.push(end_pt);
            } else if pts.last().is_some_and(|&(lx, _)| (end_pt.0 - lx).abs() > 1.) {
                pts.push(end_pt);
            }
        }
        if pts.len() >= 2 {
            c.polyline(&pts, width, color);
        }
        if let Some(&(lx, ly)) = pts.last() {
            c.circle(lx, ly, 3., color);
        }
    };

    draw_series(c, b_wk, p.muted, 1.5);
    draw_series(c, b_5h, p.fg, 2.0);

    // If no timeline history yet, show a subtle centered hint.
    if !snap.buckets[b_5h.index()].available && !snap.buckets[b_wk.index()].available {
        line_text(
            c,
            BoxRect::new(r.x + 12, r.y + r.h / 2 - 10, r.w - 24, 20),
            "Timeline populates automatically as Antigravity is polled.",
            12.,
            Font::Regular,
            p.muted,
            true,
        );
    }

    // Interactive hover crosshair + readout pill.
    if let Some(hx) = hover_x
        && hx >= plot_x
        && hx <= plot_x + plot_w
    {
        let u = ((hx - plot_x) / plot_w).clamp(0., 1.) as f64;
        let target_ts = t_start + (u * span as f64).round() as i64;
        c.line(hx.round() + 0.5, plot_y, hx.round() + 0.5, plot_y + plot_h, 1., p.edge);

        // Find nearest event within 3% of plot width, else nearest timeline sample.
        let nearest_ev = snap
            .events
            .iter()
            .filter(|ev| ev.bucket.group() == group && ev.ts >= t_start && ev.ts <= t_end)
            .min_by_key(|ev| (ev.ts - target_ts).abs())
            .filter(|ev| ((ev.ts - target_ts).abs() as f64 / span as f64) < 0.045);

        let nearest_miss = snap
            .chat_telemetry
            .miss_events
            .iter()
            .filter(|m| m.ts >= t_start && m.ts <= t_end)
            .min_by_key(|m| (m.ts - target_ts).abs())
            .filter(|m| ((m.ts - target_ts).abs() as f64 / span as f64) < 0.035);

        let pill_text = if let Some(ev) = nearest_ev {
            format!(
                "{} · {} {} −{:.1}% (rem {:.1}%)",
                time_util::format_local_short(ev.ts, now, offset_secs),
                ev.actor.badge(),
                ev.bucket.short_label(),
                ev.delta_pct,
                ev.remaining_pct
            )
        } else if let Some(m) = nearest_miss {
            format!(
                "{} · MISS {} fresh · {}",
                time_util::format_local_short(m.ts, now, offset_secs),
                time_util::format_tokens(m.fresh_tokens as u64),
                m.chat_title
            )
        } else {
            let nearest_5h = snap
                .timeline
                .iter()
                .filter(|pt| pt.bucket == b_5h && pt.ts >= t_start)
                .min_by_key(|pt| (pt.ts - target_ts).abs());
            let nearest_wk = snap
                .timeline
                .iter()
                .filter(|pt| pt.bucket == b_wk && pt.ts >= t_start)
                .min_by_key(|pt| (pt.ts - target_ts).abs());
            let mut parts = vec![time_util::format_local_short(target_ts, now, offset_secs)];
            if let Some(pt) = nearest_5h {
                parts.push(format!("5h {:.1}%", pt.remaining_pct));
            }
            if let Some(pt) = nearest_wk {
                parts.push(format!("Wk {:.1}%", pt.remaining_pct));
            }
            parts.join(" · ")
        };

        let max_pill_w = (plot_w - 4.).max(40.);
        let shown = clipped(c, &pill_text, max_pill_w - 12., 11., Font::Semibold);
        let tw = c.text_width(&shown, 11., Font::Semibold);
        let pill_w = (tw + 12.).min(max_pill_w);
        let pill_x = (hx - pill_w * 0.5).clamp(plot_x + 2., plot_x + plot_w - pill_w - 2.);
        let pill_y = plot_y + 2.;
        c.fill_rect(pill_x, pill_y, pill_w, 19., p.panel);
        c.stroke_rect(pill_x + 0.5, pill_y + 0.5, pill_w - 1., 18., 1., p.accent);
        c.text(pill_x + 6., pill_y + 4., &shown, 11., Font::Semibold, p.fg);
    }
}

#[allow(clippy::too_many_arguments)]
fn context_chart(
    c: &mut Canvas,
    r: BoxRect,
    snap: &DashboardSnapshot,
    range: ChartRange,
    hover_x: Option<f32>,
    now: i64,
    offset_secs: i64,
    p: Paint,
) {
    let [x, y, w, h] = dims(r);
    surface(c, r, p.bg, p.line);

    let pad_l = 40.;
    let pad_r = 12.;
    let pad_t = 14.;
    let pad_b = 24.;
    let plot_x = x + pad_l;
    let plot_y = y + pad_t;
    let plot_w = (w - pad_l - pad_r).max(20.);
    let plot_h = (h - pad_t - pad_b).max(20.);

    let span = range.seconds();
    let t_end = now;
    let t_start = now - span;
    let peak_raw = snap
        .chat_telemetry
        .ctx_points
        .iter()
        .filter(|pt| pt.ts >= t_start && pt.ts <= t_end)
        .map(|pt| pt.ctx_tokens)
        .max()
        .unwrap_or(200_000);
    let max_ctx = (((peak_raw.max(200_000) + 99_999) / 100_000) * 100_000) as f64;

    let map_x = |ts: i64| -> f32 {
        let u = ((ts - t_start) as f64 / span as f64).clamp(0., 1.) as f32;
        plot_x + u * plot_w
    };
    let map_y = |ctx: f64| -> f32 {
        let u = (ctx / max_ctx).clamp(0., 1.) as f32;
        plot_y + (1. - u) * plot_h
    };

    let grid = mix(p.bg, p.fg, 0.12);
    for step in 0..=4 {
        let val = max_ctx * (step as f64 / 4.);
        let gy = map_y(val).round() + 0.5;
        c.line(plot_x, gy, plot_x + plot_w, gy, 1., if step == 0 { p.edge } else { grid });
        if step % 2 == 0 {
            let label = format!("{}k", (val / 1000.).round() as u64);
            let lw = c.text_width(&label, 10., Font::Regular);
            c.text(plot_x - lw - 5., gy - 5., &label, 10., Font::Regular, p.muted);
        }
    }
    if max_ctx > 200_000.0 {
        let warn_y = map_y(200_000.0).round() + 0.5;
        c.line(plot_x, warn_y, plot_x + plot_w, warn_y, 1., mix(p.bg, p.family, 0.35));
    }
    c.line(plot_x + 0.5, plot_y, plot_x + 0.5, plot_y + plot_h, 1., p.edge);

    let x_labels: &[&str] = match range {
        ChartRange::FiveHours => &["-5h", "-4h", "-3h", "-2h", "-1h", "now"],
        ChartRange::Day => &["-24h", "-18h", "-12h", "-6h", "now"],
        ChartRange::Week => &["-7d", "-6d", "-5d", "-4d", "-3d", "-2d", "-1d", "now"],
    };
    let steps = (x_labels.len() - 1) as f32;
    for (i, label) in x_labels.iter().enumerate() {
        let tx = (plot_x + plot_w * (i as f32 / steps)).round() + 0.5;
        if i > 0 && i < x_labels.len() - 1 {
            c.line(tx, plot_y, tx, plot_y + plot_h, 1., grid);
        }
        c.line(tx, plot_y + plot_h, tx, plot_y + plot_h + 3., 1., p.edge);
        let lw = c.text_width(label, 10., Font::Regular);
        let lx = if i == 0 {
            plot_x
        } else if i == x_labels.len() - 1 {
            plot_x + plot_w - lw
        } else {
            tx - lw * 0.5
        };
        c.text(lx, plot_y + plot_h + 6., label, 10., Font::Regular, p.muted);
    }

    if snap.chat_telemetry.ctx_points.is_empty() {
        line_text(
            c,
            BoxRect::new(r.x + 12, r.y + r.h / 2 - 10, r.w - 24, 20),
            "No local chat turns in this window yet.",
            12.,
            Font::Regular,
            p.muted,
            true,
        );
        return;
    }

    // Draw top 4 chat context curves (oldest/lowest first so top chat stays on top).
    for chat_idx in (0..4u8).rev() {
        let col = p.chat_colors[chat_idx as usize];
        let mut pts: Vec<(f32, f32)> = Vec::new();
        let mut misses: Vec<(f32, f32)> = Vec::new();
        for pt in &snap.chat_telemetry.ctx_points {
            if pt.chat_idx == chat_idx && pt.ts >= t_start && pt.ts <= t_end {
                let xy = (map_x(pt.ts), map_y(pt.ctx_tokens as f64));
                pts.push(xy);
                if pt.is_miss {
                    misses.push(xy);
                }
            }
        }
        if pts.len() >= 2 {
            c.polyline(&pts, if chat_idx == 0 { 2.0 } else { 1.5 }, col);
        }
        if let Some(&(lx, ly)) = pts.last() {
            c.circle(lx, ly, 3., col);
        }
        for (mx, my) in misses {
            c.circle(mx, my, 2.8, p.danger);
        }
    }

    if let Some(hx) = hover_x
        && hx >= plot_x
        && hx <= plot_x + plot_w
    {
        let u = ((hx - plot_x) / plot_w).clamp(0., 1.) as f64;
        let target_ts = t_start + (u * span as f64).round() as i64;
        c.line(hx.round() + 0.5, plot_y, hx.round() + 0.5, plot_y + plot_h, 1., p.edge);

        let nearest_miss = snap
            .chat_telemetry
            .ctx_points
            .iter()
            .filter(|pt| pt.is_miss && pt.ts >= t_start && pt.ts <= t_end)
            .min_by_key(|pt| (pt.ts - target_ts).abs())
            .filter(|pt| ((pt.ts - target_ts).abs() as f64 / span as f64) < 0.045);

        let pill_text = if let Some(pt) = nearest_miss {
            let name = snap
                .chat_telemetry
                .chats
                .get(pt.chat_idx as usize)
                .map_or("chat", |c| c.title.as_str());
            format!(
                "{} · MISS {} fresh (ctx {}) · {}",
                time_util::format_local_short(pt.ts, now, offset_secs),
                time_util::format_tokens(pt.fresh_tokens as u64),
                time_util::format_tokens(pt.ctx_tokens as u64),
                name
            )
        } else {
            let mut parts = vec![time_util::format_local_short(target_ts, now, offset_secs)];
            for ci in 0..3u8 {
                if let Some(pt) = snap
                    .chat_telemetry
                    .ctx_points
                    .iter()
                    .filter(|p| p.chat_idx == ci && p.ts >= t_start && p.ts <= t_end)
                    .min_by_key(|p| (p.ts - target_ts).abs())
                {
                    parts.push(format!("#{} {}", ci + 1, time_util::format_tokens(pt.ctx_tokens as u64)));
                }
            }
            parts.join(" · ")
        };

        let max_pill_w = (plot_w - 4.).max(40.);
        let shown = clipped(c, &pill_text, max_pill_w - 12., 11., Font::Semibold);
        let tw = c.text_width(&shown, 11., Font::Semibold);
        let pill_w = (tw + 12.).min(max_pill_w);
        let pill_x = (hx - pill_w * 0.5).clamp(plot_x + 2., plot_x + plot_w - pill_w - 2.);
        let pill_y = plot_y + 2.;
        c.fill_rect(pill_x, pill_y, pill_w, 19., p.panel);
        c.stroke_rect(pill_x + 0.5, pill_y + 0.5, pill_w - 1., 18., 1., p.accent);
        c.text(pill_x + 6., pill_y + 4., &shown, 11., Font::Semibold, p.fg);
    }
}

fn chats_header(
    c: &mut Canvas,
    r: BoxRect,
    snap: &DashboardSnapshot,
    group: ModelGroup,
    p: Paint,
) {
    let [x, y, w, h] = dims(r);
    let title = "Active chats";
    line_text(c, r, title, 18., Font::Semibold, p.fg, false);
    let tw = c.text_width(title, 18., Font::Semibold);
    let ct = &snap.chat_telemetry;
    let total_in = ct.total_fresh.saturating_add(ct.total_cache);
    let hit_pct = if total_in > 0 {
        ct.total_cache as f64 / total_in as f64 * 100.0
    } else {
        100.0
    };

    let mut left_end = x + tw + 10.;
    if ct.active_misses_now > 0 {
        let badge = format!("{} ACTIVE MISSES", ct.active_misses_now);
        let bw = (c.text_width(&badge, 10., Font::Semibold) + 12.).round();
        let by = y + (h - 17.) * 0.5;
        c.fill_rect(left_end, by, bw, 17., p.danger);
        line_text(
            c,
            BoxRect::new(left_end as i32, by as i32, bw as i32, 17),
            &badge,
            10.,
            Font::Semibold,
            0xffffff,
            true,
        );
        left_end += bw + 8.;
        if total_in > 0 {
            let hs = format!("{hit_pct:.0}% cache");
            let hw = c.text_width(&hs, 11., Font::Regular);
            c.text(left_end, y + (h - 11.) * 0.5, &hs, 11., Font::Regular, p.muted);
            left_end += hw + 10.;
        }
    } else if total_in > 0 {
        let badge = format!("CACHE {hit_pct:.0}%");
        let bw = (c.text_width(&badge, 10., Font::Semibold) + 12.).round();
        let by = y + (h - 17.) * 0.5;
        c.fill_rect(left_end, by, bw, 17., p.raised);
        c.stroke_rect(left_end + 0.5, by + 0.5, bw - 1., 16., 1., p.line);
        line_text(
            c,
            BoxRect::new(left_end as i32, by as i32, bw as i32, 17),
            &badge,
            10.,
            Font::Semibold,
            p.accent,
            true,
        );
        left_end += bw + 8.;
        if ct.total_misses > 0 {
            let hs = format!("{} past misses", ct.total_misses);
            let hw = c.text_width(&hs, 11., Font::Regular);
            c.text(left_end, y + (h - 11.) * 0.5, &hs, 11., Font::Regular, p.muted);
            left_end += hw + 10.;
        }
    }

    // Right-aligned live empirical token pricing readout.
    let pr = snap.pricing_for(group);
    let mut parts = Vec::new();
    if pr.pct_per_1m_wk >= 0.001 {
        parts.push(format!("wk {:.3}%/1M", pr.pct_per_1m_wk));
    }
    if pr.pct_per_1m_5h >= 0.001 {
        parts.push(format!("5h {:.3}%/1M", pr.pct_per_1m_5h));
    }
    if pr.pct_per_1m_weighted_wk >= 0.001 {
        parts.push(format!("fresh ~{:.2}%/1M", pr.pct_per_1m_weighted_wk));
    }
    let price_text = if parts.is_empty() {
        String::from("Token price: calibrating…")
    } else {
        format!("Token price: {}", parts.join(" · "))
    };
    let avail = (x + w - left_end - 4.).max(0.);
    if avail >= 72. {
        let shown = clipped(c, &price_text, avail, 11.5, Font::Regular);
        let pw = c.text_width(&shown, 11.5, Font::Regular);
        c.text(
            x + w - pw,
            y + (h - 11.5) * 0.5,
            &shown,
            11.5,
            Font::Regular,
            p.muted,
        );
    }
}

fn sorted_chats<'a>(
    chats: &'a [crate::local_logs::ChatSummary],
    sort: ChatSort,
    asc: bool,
) -> Vec<&'a crate::local_logs::ChatSummary> {
    let mut rows: Vec<&crate::local_logs::ChatSummary> = chats.iter().collect();
    rows.sort_by(|a, b| {
        let ord = match sort {
            ChatSort::Chat => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            ChatSort::Ctx => a.current_ctx.cmp(&b.current_ctx),
            ChatSort::Time => a.last_ts.cmp(&b.last_ts),
            ChatSort::Steps => a.turns.cmp(&b.turns),
            ChatSort::Fresh => a.fresh_tokens.cmp(&b.fresh_tokens),
            ChatSort::Cache => a.cache_tokens.cmp(&b.cache_tokens),
            ChatSort::Out => a.output_tokens.cmp(&b.output_tokens),
            ChatSort::Img => a.images.cmp(&b.images),
            ChatSort::Miss => a.cache_misses.cmp(&b.cache_misses),
            ChatSort::Share => a
                .share_pct
                .partial_cmp(&b.share_pct)
                .unwrap_or(std::cmp::Ordering::Equal),
        };
        let ord = if ord == std::cmp::Ordering::Equal {
            a.share_pct
                .partial_cmp(&b.share_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
        } else {
            ord
        };
        if asc { ord } else { ord.reverse() }
    });
    rows
}

fn chats_table(
    c: &mut Canvas,
    r: BoxRect,
    w_state: &Widgets,
    snap: &DashboardSnapshot,
    offset_secs: i64,
    p: Paint,
) {
    let [x, y, w, h] = dims(r);
    surface(c, r, p.bg, p.line);
    let wide = w >= 680.;
    let sort = w_state.settings.chat_sort;
    let asc = w_state.settings.chat_sort_asc;
    let hovered_col = w_state.chat_sort_hover;

    c.fill_rect(x + 1., y + 1., w - 2., 21., p.raised);
    c.line(x + 1., y + 22., x + w - 1., y + 22., 1., p.line);

    let sorted = sorted_chats(&snap.chat_telemetry.chats, sort, asc);

    if wide {
        let cols = [
            x + 10.,
            x + w * 0.28,
            x + w * 0.36,
            x + w * 0.49,
            x + w * 0.56,
            x + w * 0.65,
            x + w * 0.73,
            x + w * 0.80,
            x + w * 0.86,
            x + w - 10.,
        ];
        let headers = [
            ("CHAT", ChatSort::Chat),
            ("CTX", ChatSort::Ctx),
            ("TIME", ChatSort::Time),
            ("STEPS", ChatSort::Steps),
            ("FRESH", ChatSort::Fresh),
            ("CACHE", ChatSort::Cache),
            ("OUT", ChatSort::Out),
            ("IMG", ChatSort::Img),
            ("MISS", ChatSort::Miss),
            ("SHARE", ChatSort::Share),
        ];
        for (i, (head, kind)) in headers.into_iter().enumerate() {
            let active = sort == kind;
            let hov = hovered_col == Some(kind);
            let hcol = if active {
                p.accent
            } else if hov {
                p.fg
            } else {
                p.muted
            };
            let tw = c.text_width(head, 10., Font::Semibold);
            if i == 9 {
                let tx = cols[9] - tw - if active { 9. } else { 0. };
                c.text(tx, y + 6., head, 10., Font::Semibold, hcol);
                if active {
                    sort_caret(c, cols[9] - 3.5, y + 11., asc, p.accent);
                }
            } else {
                c.text(cols[i], y + 6., head, 10., Font::Semibold, hcol);
                if active {
                    sort_caret(c, cols[i] + tw + 6., y + 11., asc, p.accent);
                }
            }
        }

        if sorted.is_empty() {
            line_text(
                c,
                BoxRect::new(r.x + 12, r.y + r.h / 2 - 4, r.w - 24, 20),
                "No active local chats recorded in this time range.",
                12.,
                Font::Regular,
                p.muted,
                true,
            );
            return;
        }
        let row_h = ((h - 23.) / 6.).floor().max(19.);
        for (i, ch) in sorted.iter().take(6).enumerate() {
            let ry = y + 23. + i as f32 * row_h;
            if i > 0 {
                c.line(x + 1., ry, x + w - 1., ry, 1., p.line);
            }
            let ty = ry + (row_h - 11.5) * 0.5;
            let dot_col = if ch.color_idx >= 0 && (ch.color_idx as usize) < 4 {
                p.chat_colors[ch.color_idx as usize]
            } else {
                p.edge
            };
            c.fill_rect(cols[0], ry + (row_h - 7.) * 0.5, 7., 7., dot_col);
            let title_x = cols[0] + 12.;
            let title_max = (cols[1] - title_x - 8.).max(20.);
            let title_s = clipped(c, &ch.title, title_max, 11.5, Font::Regular);
            c.text(title_x, ty, &title_s, 11.5, Font::Regular, p.fg);

            let ctx_s = time_util::format_tokens(ch.current_ctx);
            let ctx_col = if ch.current_ctx >= 350_000 {
                p.danger
            } else if ch.current_ctx >= 200_000 {
                p.family
            } else {
                p.fg
            };
            c.text(
                cols[1],
                ty,
                &ctx_s,
                11.5,
                if ch.current_ctx >= 200_000 { Font::Semibold } else { Font::Regular },
                ctx_col,
            );

            let span_s = format!(
                "{}–{}",
                time_util::format_local_hm(ch.first_ts, offset_secs),
                time_util::format_local_hm(ch.last_ts, offset_secs)
            );
            c.text(cols[2], ty + 0.5, &span_s, 10.5, Font::Regular, p.muted);

            let steps_s = ch.turns.to_string();
            c.text(cols[3], ty, &steps_s, 11.5, Font::Regular, p.fg);

            let fresh_s = time_util::format_tokens(ch.fresh_tokens);
            let fresh_hot = ch.fresh_tokens >= 10_000_000 || ch.cache_misses >= 10;
            c.text(
                cols[4],
                ty,
                &fresh_s,
                11.5,
                if fresh_hot { Font::Semibold } else { Font::Regular },
                if fresh_hot {
                    p.danger
                } else if ch.fresh_tokens >= 3_000_000 {
                    p.family
                } else {
                    p.fg
                },
            );

            let cache_s = time_util::format_tokens(ch.cache_tokens);
            c.text(cols[5], ty, &cache_s, 11.5, Font::Regular, p.muted);

            let out_s = time_util::format_tokens(ch.output_tokens);
            c.text(cols[6], ty, &out_s, 11.5, Font::Regular, p.fg);

            let img_s = if ch.images > 0 {
                ch.images.to_string()
            } else {
                "—".into()
            };
            c.text(
                cols[7],
                ty,
                &img_s,
                11.5,
                if ch.images >= 30 { Font::Semibold } else { Font::Regular },
                if ch.images >= 30 { p.family } else { p.muted },
            );

            let miss_s = if ch.cache_misses > 0 {
                ch.cache_misses.to_string()
            } else {
                "—".into()
            };
            c.text(
                cols[8],
                ty,
                &miss_s,
                11.5,
                if ch.cache_misses > 0 { Font::Semibold } else { Font::Regular },
                if ch.active_misses > 0 {
                    p.danger
                } else if ch.cache_misses > 0 {
                    p.family
                } else {
                    p.muted
                },
            );

            let share_s = format!("{:.0}%", ch.share_pct);
            let sw = c.text_width(&share_s, 11.5, Font::Semibold);
            c.text(cols[9] - sw, ty, &share_s, 11.5, Font::Semibold, p.accent);
        }
    } else {
        // Compact 6-column table for narrow 520px windows.
        let cols = [
            x + 10.,
            x + w * 0.40,
            x + w * 0.53,
            x + w * 0.67,
            x + w * 0.79,
            x + w - 10.,
        ];
        let headers = [
            ("CHAT", ChatSort::Chat),
            ("CTX", ChatSort::Ctx),
            ("FRESH", ChatSort::Fresh),
            ("OUT", ChatSort::Out),
            ("MISS", ChatSort::Miss),
            ("SHARE", ChatSort::Share),
        ];
        for (i, (head, kind)) in headers.into_iter().enumerate() {
            let active = sort == kind;
            let hov = hovered_col == Some(kind);
            let hcol = if active {
                p.accent
            } else if hov {
                p.fg
            } else {
                p.muted
            };
            let tw = c.text_width(head, 10., Font::Semibold);
            if i == 5 {
                let tx = cols[5] - tw - if active { 9. } else { 0. };
                c.text(tx, y + 6., head, 10., Font::Semibold, hcol);
                if active {
                    sort_caret(c, cols[5] - 3.5, y + 11., asc, p.accent);
                }
            } else {
                c.text(cols[i], y + 6., head, 10., Font::Semibold, hcol);
                if active {
                    sort_caret(c, cols[i] + tw + 6., y + 11., asc, p.accent);
                }
            }
        }
        if sorted.is_empty() {
            line_text(
                c,
                BoxRect::new(r.x + 12, r.y + r.h / 2 - 4, r.w - 24, 20),
                "No active local chats in this window.",
                12.,
                Font::Regular,
                p.muted,
                true,
            );
            return;
        }
        let row_h = ((h - 23.) / 6.).floor().max(19.);
        for (i, ch) in sorted.iter().take(6).enumerate() {
            let ry = y + 23. + i as f32 * row_h;
            if i > 0 {
                c.line(x + 1., ry, x + w - 1., ry, 1., p.line);
            }
            let ty = ry + (row_h - 11.5) * 0.5;
            let dot_col = if ch.color_idx >= 0 && (ch.color_idx as usize) < 4 {
                p.chat_colors[ch.color_idx as usize]
            } else {
                p.edge
            };
            c.fill_rect(cols[0], ry + (row_h - 7.) * 0.5, 7., 7., dot_col);
            let title_x = cols[0] + 11.;
            let title_s = clipped(c, &ch.title, (cols[1] - title_x - 6.).max(20.), 11.5, Font::Regular);
            c.text(title_x, ty, &title_s, 11.5, Font::Regular, p.fg);

            let ctx_s = time_util::format_tokens(ch.current_ctx);
            c.text(
                cols[1],
                ty,
                &ctx_s,
                11.,
                Font::Regular,
                if ch.current_ctx >= 350_000 { p.danger } else if ch.current_ctx >= 200_000 { p.family } else { p.fg },
            );
            let fresh_s = time_util::format_tokens(ch.fresh_tokens);
            c.text(
                cols[2],
                ty,
                &fresh_s,
                11.,
                if ch.cache_misses >= 10 { Font::Semibold } else { Font::Regular },
                if ch.cache_misses >= 10 { p.danger } else { p.fg },
            );
            let out_s = time_util::format_tokens(ch.output_tokens);
            c.text(cols[3], ty, &out_s, 11., Font::Regular, p.muted);
            let miss_s = if ch.cache_misses > 0 { ch.cache_misses.to_string() } else { "—".into() };
            c.text(
                cols[4],
                ty,
                &miss_s,
                11.,
                if ch.cache_misses > 0 { Font::Semibold } else { Font::Regular },
                if ch.active_misses > 0 { p.danger } else if ch.cache_misses > 0 { p.family } else { p.muted },
            );
            let share_s = format!("{:.0}%", ch.share_pct);
            let sw = c.text_width(&share_s, 11., Font::Semibold);
            c.text(cols[5] - sw, ty, &share_s, 11., Font::Semibold, p.accent);
        }
    }
}

fn events_list(
    c: &mut Canvas,
    r: BoxRect,
    snap: &DashboardSnapshot,
    family_only: bool,
    now: i64,
    offset_secs: i64,
    p: Paint,
) {
    let [x, y, w, h] = dims(r);
    surface(c, r, p.bg, p.line);

    let filtered: Vec<&DropEvent> = snap
        .events
        .iter()
        .rev()
        .filter(|e| !family_only || matches!(e.actor, Actor::Family | Actor::Mixed))
        .take(9)
        .collect();

    if filtered.is_empty() {
        let msg = if family_only {
            "No family drops recorded yet."
        } else {
            "No quota drops recorded yet. Keep running in tray to catch family spend."
        };
        line_text(
            c,
            BoxRect::new(r.x + 12, r.y + r.h / 2 - 10, r.w - 24, 20),
            msg,
            12.,
            Font::Regular,
            p.muted,
            true,
        );
        return;
    }

    let row_h = ((h - 2.) / 9.).floor().max(24.);
    for (i, ev) in filtered.into_iter().enumerate() {
        let ry = y + 1. + i as f32 * row_h;
        if i > 0 {
            c.line(x + 1., ry, x + w - 1., ry, 1., p.line);
        }
        let badge_col = match ev.actor {
            Actor::You => p.accent,
            Actor::Family => p.family,
            Actor::Mixed => mix(p.accent, p.family, 0.5),
            Actor::Prior => p.prior_stripe,
            Actor::Reset => p.muted,
        };
        let badge_ink = match ev.actor {
            Actor::You => p.on_accent,
            Actor::Family => p.on_family,
            _ => ink(badge_col),
        };

        // Colored actor badge pill (sharp 1px flat style).
        let bx = x + 8.;
        let by = ry + (row_h - 17.) * 0.5;
        c.fill_rect(bx, by, 34., 17., badge_col);
        line_text(
            c,
            BoxRect::new(bx as i32, by as i32, 34, 17),
            ev.actor.badge(),
            10.,
            Font::Semibold,
            badge_ink,
            true,
        );

        let ts_s = time_util::format_local_short(ev.ts, now, offset_secs);
        c.text(bx + 42., ry + (row_h - 12.) * 0.5, &ts_s, 11., Font::Regular, p.muted);

        let ts_col = bx + 122.;
        c.text(
            ts_col,
            ry + (row_h - 12.) * 0.5,
            ev.bucket.short_label(),
            12.,
            Font::Semibold,
            p.fg,
        );

        let delta_s = if ev.actor == Actor::Reset {
            "RESET".to_owned()
        } else if ev.delta_pct < 0.1 {
            format!("−{:.2}%", ev.delta_pct)
        } else {
            format!("−{:.1}%", ev.delta_pct)
        };
        c.text(
            ts_col + 54.,
            ry + (row_h - 12.) * 0.5,
            &delta_s,
            12.,
            Font::Semibold,
            if ev.actor == Actor::Family {
                p.family
            } else if ev.actor == Actor::You {
                p.accent
            } else {
                p.fg
            },
        );

        let detail = match ev.actor {
            Actor::Reset => format!("{:.0}% left", ev.remaining_pct),
            Actor::Family if ev.local_turns == 0 => "0 local turns".into(),
            Actor::Mixed => format!("You {:.1}% · Fam {:.1}%", ev.you_delta, ev.family_delta),
            Actor::Prior => format!("{} local turns", ev.local_turns),
            _ => format!(
                "{}t · {}",
                ev.local_turns,
                time_util::format_tokens(ev.local_tokens)
            ),
        };
        let min_detail_x = ts_col + 104.;
        let avail_w = (x + w - 10. - min_detail_x).max(1.);
        let shown = clipped(c, &detail, avail_w, 11., Font::Regular);
        let sw = c.text_width(&shown, 11., Font::Regular);
        let detail_x = (x + w - 10. - sw).max(min_detail_x);
        c.text(detail_x, ry + (row_h - 11.) * 0.5, &shown, 11., Font::Regular, p.muted);
    }
}

fn popup(c: &mut Canvas, p: Paint, w: &Widgets, l: &Layout) {
    let rows = w.popup_rows(l);
    if rows.is_empty() {
        return;
    }
    let left = rows.iter().map(|r| r.rect.x).min().unwrap() - 4;
    let top = rows.iter().map(|r| r.rect.y).min().unwrap() - 4;
    let right = rows.iter().map(|r| r.rect.x + r.rect.w).max().unwrap() + 4;
    let bottom = rows.iter().map(|r| r.rect.y + r.rect.h).max().unwrap() + 4;
    let bounds = BoxRect::new(left, top, right - left, bottom - top);
    c.fill_rect(
        left as f32 + 3.,
        top as f32 + 4.,
        bounds.w as f32,
        bounds.h as f32,
        mix(p.bg, 0, 0.6),
    );
    surface(c, bounds, p.panel, p.edge);
    for (i, row) in rows.iter().enumerate() {
        let r = row.rect;
        let [x, y, width, h] = dims(r);
        let cy = y + h / 2.;
        let highlighted = w.hover.map_or(i == w.menu_index, |id| {
            if id >= 100 {
                id == row.id
            } else {
                i == w.menu_index
            }
        });
        let fill = if highlighted {
            mix(p.raised, p.fg, 0.08)
        } else {
            p.panel
        };
        c.fill_rect(x, y, width, h, fill);
        match (w.popup, row.id) {
            (Some(Menu::Scale), 140..=151) => {
                surface(
                    c,
                    r,
                    if highlighted { p.raised } else { p.bg },
                    if row.selected || highlighted {
                        p.accent
                    } else {
                        p.line
                    },
                );
                if row.selected {
                    c.stroke_rect(x + 1.5, y + 1.5, width - 3., h - 3., 1., p.accent);
                }
                line_text(
                    c,
                    r,
                    &row.label,
                    13.,
                    if row.selected {
                        Font::Semibold
                    } else {
                        Font::Regular
                    },
                    if row.selected { p.accent } else { p.fg },
                    true,
                );
            }
            (Some(Menu::Theme), 100..=106) => {
                let palette = Theme {
                    index: (row.id - 100) as u8,
                    ..w.settings.theme
                }
                .palette();
                surface(
                    c,
                    r,
                    if highlighted { p.raised } else { p.bg },
                    if row.selected || highlighted {
                        p.accent
                    } else {
                        p.line
                    },
                );
                if row.selected {
                    c.stroke_rect(x + 1.5, y + 1.5, width - 3., h - 3., 1., p.accent);
                }
                swatches(c, x + 9., cy, palette, p);
                c.text(x + 46., cy - 7., &row.label, 14., Font::Regular, p.fg);
            }
            (Some(Menu::Theme), _) => {
                c.text(x + 8., cy - 7., &row.label, 14., Font::Regular, p.fg);
                let val = row.swatch.unwrap_or(p.bg);
                c.fill_rect(x + width - 51., cy - 10., 43., 20., p.edge);
                c.fill_rect(x + width - 49., cy - 8., 39., 16., val);
            }
            (Some(Menu::Color(_)), 130..=132) => {
                let value = (w.color >> (8 * (132 - row.id))) & 255;
                let start = x + 76.;
                let end = x + width - 36.;
                let cx = start + (end - start) * value as f32 / 255.;
                c.text(x + 8., cy - 7., &row.label, 14., Font::Regular, p.fg);
                c.fill_rect(start, cy - 2., end - start, 4., p.edge);
                c.fill_rect(start, cy - 2., cx - start, 4., p.accent);
                c.circle(cx, cy, 5., p.accent);
                let num = value.to_string();
                let tw = c.text_width(&num, 13., Font::Semibold);
                c.text(x + width - 7. - tw, cy - 6.5, &num, 13., Font::Semibold, p.fg);
            }
            (Some(Menu::Color(_)), HEX) => {
                c.text(x + 8., cy - 7., "Hex", 14., Font::Regular, p.fg);
                let field = BoxRect::new(r.x + 76, r.y + 2, r.w - 116, r.h - 4);
                text_field(c, w, p, row.id, field, &row.label);
                c.fill_rect(x + width - 31., cy - 10., 24., 20., p.edge);
                c.fill_rect(x + width - 30., cy - 9., 22., 18., w.color);
            }
            (Some(Menu::Color(_)), _) => {
                if row.id == APPLY_COLOR {
                    surface(c, r, p.accent, if highlighted { p.fg } else { p.accent });
                }
                line_text(
                    c,
                    r,
                    &row.label,
                    14.,
                    Font::Semibold,
                    if row.id == APPLY_COLOR { p.on_accent } else { p.fg },
                    true,
                );
            }
            _ => {}
        }
        if highlighted {
            c.stroke_rect(x + 0.5, y + 0.5, width - 1., h - 1., 1., p.accent);
        }
    }
}

fn text_input(
    c: &mut Canvas,
    w: &Widgets,
    p: Paint,
    id: u16,
    r: BoxRect,
    prefix: &str,
    display_val: &str,
    placeholder: &str,
) {
    let active_edit = w.edit.as_ref().filter(|e| e.id == id);
    let editing = active_edit.is_some();
    let stroke = if editing { p.accent } else { border(w, id, p) };
    surface(c, r, if editing { p.panel } else { p.raised }, stroke);
    let [x, y, width, h] = dims(r);
    let mut tx = x + 10.;
    if !prefix.is_empty() {
        c.text(tx, y + (h - 12.) / 2., prefix, 12., Font::Regular, p.muted);
        tx += c.text_width(prefix, 12., Font::Regular) + 8.;
    }
    let avail = (x + width - tx - 8.).max(16.);
    let font_sz = 13.5;
    let ty = y + (h - font_sz) / 2.;
    if let Some(e) = active_edit {
        let shown = clipped(c, &e.text, avail, font_sz, Font::Semibold);
        if e.select_all && !e.text.is_empty() {
            let sw = c.text_width(&shown, font_sz, Font::Semibold).min(avail);
            c.fill_rect(tx - 1., y + 6., sw + 2., h - 12., mix(p.panel, p.accent, 0.34));
        }
        c.text(tx, ty, &shown, font_sz, Font::Semibold, p.fg);
        let cursor_pos = e.cursor.min(e.text.len());
        let caret_dx = c
            .text_width(&e.text[..cursor_pos], font_sz, Font::Semibold)
            .min(avail);
        c.fill_rect(tx + caret_dx, y + 6., 1.5, h - 12., p.accent);
    } else if display_val.is_empty() {
        let ph = clipped(c, placeholder, avail, 13., Font::Regular);
        c.text(tx, y + (h - 13.) / 2., &ph, 13., Font::Regular, p.muted);
    } else {
        let shown = clipped(c, display_val, avail, font_sz, Font::Semibold);
        c.text(tx, ty, &shown, font_sz, Font::Semibold, p.fg);
    }
}

fn billing_kpi_box(
    c: &mut Canvas,
    r: BoxRect,
    w: &Widgets,
    summary: &MonthBillingSummary,
    offset_secs: i64,
    p: Paint,
) {
    let [x, y, width, _] = dims(r);
    let cur = w.billing.currency;
    let col_w = width / 3.;
    let to_date = w.bill_scope == BillingScope::ToDate;
    let total_plan = summary.monthly_price.max(0.0001);

    let (you_val, fam_val, bal_val, all_bal_val, denom) = if to_date {
        (
            summary.to_date_you_total,
            summary.to_date_family_total,
            summary.month_balance_to_date,
            summary.all_time_balance_to_date,
            summary.to_date_total_cost.max(0.0001),
        )
    } else {
        (
            summary.you_total,
            summary.family_total,
            summary.month_balance_full,
            summary.all_time_balance_full,
            total_plan,
        )
    };
    let you_pct = if you_val + fam_val > 0.001 {
        (you_val / denom * 100.).clamp(0., 100.)
    } else {
        0.0
    };
    let fam_pct = if you_val + fam_val > 0.001 {
        (fam_val / denom * 100.).clamp(0., 100.)
    } else {
        0.0
    };

    // 3-column hero KPI strip separated by clean 1px hairlines (no nested boxes)
    let kpi_h = 56.;
    c.line(x + col_w, y + 2., x + col_w, y + kpi_h - 2., 1., p.line);
    c.line(x + col_w * 2., y + 2., x + col_w * 2., y + kpi_h - 2., 1., p.line);

    // Col 1: YOU PAY / YOU SO FAR
    c.text(
        x,
        y + 2.,
        if to_date { "YOU SO FAR" } else { "YOU PAY" },
        11.,
        Font::Semibold,
        p.muted,
    );
    let you_str = cur.format(you_val);
    c.text(x, y + 18., &you_str, 18., Font::Semibold, p.fg);
    let you_sub = if to_date {
        format!("{you_pct:.1}% of accrued")
    } else {
        format!("{you_pct:.1}% of plan")
    };
    c.text(x, y + 41., &you_sub, 11., Font::Regular, p.muted);

    // Col 2: FAMILY PAYS / FAMILY SO FAR
    let c2x = x + col_w + 12.;
    c.text(
        c2x,
        y + 2.,
        if to_date { "FAMILY SO FAR" } else { "FAMILY PAYS" },
        11.,
        Font::Semibold,
        p.muted,
    );
    let fam_str = cur.format(fam_val);
    c.text(c2x, y + 18., &fam_str, 18., Font::Semibold, p.family);
    let fam_sub = if to_date {
        format!("{fam_pct:.1}% of accrued")
    } else {
        format!("{fam_pct:.1}% of plan")
    };
    c.text(c2x, y + 41., &fam_sub, 11., Font::Regular, p.muted);

    // Col 3: BALANCE
    let c3x = x + col_w * 2. + 12.;
    c.text(
        c3x,
        y + 2.,
        if to_date { "DUE SO FAR" } else { "MONTH BALANCE" },
        11.,
        Font::Semibold,
        p.muted,
    );
    let (bal_str, bal_col, bal_sub) = if bal_val > 0.005 {
        (
            format!("Owes {}", cur.format(bal_val)),
            p.family,
            format!("Paid {}", cur.format(summary.family_paid_month)),
        )
    } else if bal_val < -0.005 {
        (
            format!("+{} credit", cur.format(-bal_val)),
            p.ok,
            format!("Paid {}", cur.format(summary.family_paid_month)),
        )
    } else {
        (
            "Settled".into(),
            p.ok,
            format!("Paid {}", cur.format(summary.family_paid_month)),
        )
    };
    let bal_clipped = clipped(c, &bal_str, col_w - 14., 17., Font::Semibold);
    c.text(c3x, y + 19., &bal_clipped, 17., Font::Semibold, bal_col);
    c.text(c3x, y + 41., &bal_sub, 11., Font::Regular, p.muted);

    // Stacked flat split bar scaled against full monthly plan:
    // In To-date mode, future unelapsed portion stays empty on the right so progress is visible.
    let bar_y = y + 66.;
    let bar_h = 16.;
    c.fill_rect(x, bar_y, width, bar_h, p.raised);
    if summary.monthly_price > 0.001 {
        let (you_u, you_s, fam_u, fam_s) = if to_date {
            let sh = summary.to_date_half_unused_cost + summary.to_date_past_untracked_cost * 0.5;
            (
                (summary.to_date_you_total - sh).max(0.0),
                sh,
                (summary.to_date_family_total - sh).max(0.0),
                sh,
            )
        } else {
            let sh = summary.half_unused_cost + summary.untracked_cost * 0.5;
            (summary.you_usage_cost, sh, summary.family_usage_cost, sh)
        };
        let w_you_u = (you_u / total_plan * width as f64) as f32;
        let w_you_s = (you_s / total_plan * width as f64) as f32;
        let w_fam_u = (fam_u / total_plan * width as f64) as f32;
        let w_fam_s = (fam_s / total_plan * width as f64) as f32;

        let mut cx = x;
        let cap_w = |cur_x: f32, seg: f32| seg.min((x + width - cur_x).max(0.));
        let s1 = cap_w(cx, w_you_u);
        if s1 > 0.5 {
            c.fill_rect(cx, bar_y, s1, bar_h, p.accent);
            cx += s1;
        }
        let s2 = cap_w(cx, w_you_s);
        if s2 > 0.5 {
            c.fill_hatched_rect(
                cx,
                bar_y,
                s2,
                bar_h,
                mix(p.panel, p.accent, 0.28),
                mix(p.panel, p.accent, 0.52),
            );
            cx += s2;
        }
        let s3 = cap_w(cx, w_fam_u);
        if s3 > 0.5 {
            c.fill_rect(cx, bar_y, s3, bar_h, p.family);
            cx += s3;
        }
        let s4 = cap_w(cx, w_fam_s);
        if s4 > 0.5 {
            c.fill_hatched_rect(
                cx,
                bar_y,
                s4,
                bar_h,
                mix(p.panel, p.family, 0.28),
                mix(p.panel, p.family, 0.52),
            );
        }
    }
    c.stroke_rect(x + 0.5, bar_y + 0.5, width - 1., bar_h - 1., 1., p.edge);

    // 3 breakdown lines below bar
    let p_start = time_util::format_date_short(summary.period.start_ts, offset_secs);
    let p_end = time_util::format_date_short(summary.period.end_ts, offset_secs);
    let el_end = time_util::format_date_short(summary.elapsed_end_ts, offset_secs);
    let (l1, l2) = if to_date {
        (
            format!(
                "Family so far: usage {} + ½ unused/prior {} + ½ past {}",
                cur.format((summary.to_date_family_total - summary.to_date_half_unused_cost - summary.to_date_past_untracked_cost * 0.5).max(0.0)),
                cur.format(summary.to_date_half_unused_cost),
                cur.format(summary.to_date_past_untracked_cost * 0.5),
            ),
            format!(
                "Accrued ({p_start}–{el_end}): {} of {} · Future {} excluded",
                cur.format(summary.to_date_total_cost),
                cur.format(summary.monthly_price),
                cur.format(summary.future_excluded_cost),
            ),
        )
    } else {
        (
            format!(
                "Family: usage {} + ½ unused/prior {} + ½ rest {}",
                cur.format(summary.family_usage_cost),
                cur.format(summary.half_unused_cost),
                cur.format(summary.untracked_cost * 0.5),
            ),
            format!(
                "Period: {p_start}–{p_end} · Accrued so far: Fam {} ({} of {})",
                cur.format(summary.to_date_family_total),
                cur.format(summary.to_date_total_cost),
                cur.format(summary.monthly_price),
            ),
        )
    };
    let all_tag = if to_date { "to date" } else { "full mo" };
    let (l3, l3_col) = if all_bal_val > 0.005 {
        (
            format!(
                "All-time ({all_tag}): Family owes {} (paid {} total)",
                cur.format(all_bal_val),
                cur.format(summary.all_time_family_paid),
            ),
            p.family,
        )
    } else if all_bal_val < -0.005 {
        (
            format!(
                "All-time ({all_tag}): Family credit {} (paid {} total)",
                cur.format(-all_bal_val),
                cur.format(summary.all_time_family_paid),
            ),
            p.ok,
        )
    } else {
        (
            format!(
                "All-time ({all_tag}): Settled (paid {} total)",
                cur.format(summary.all_time_family_paid),
            ),
            p.ok,
        )
    };
    line_text(c, BoxRect::new(r.x, r.y + 90, r.w, 18), &l1, 11.5, Font::Regular, p.fg, false);
    line_text(c, BoxRect::new(r.x, r.y + 110, r.w, 18), &l2, 11.5, Font::Regular, p.muted, false);
    line_text(c, BoxRect::new(r.x, r.y + 130, r.w, 18), &l3, 11.5, Font::Semibold, l3_col, false);
}

fn billing_cycles_table(
    c: &mut Canvas,
    r: BoxRect,
    w: &Widgets,
    summary: &MonthBillingSummary,
    offset_secs: i64,
    p: Paint,
) {
    let [x, y, width, height] = dims(r);
    let cur = w.billing.currency;
    let to_date = w.bill_scope == BillingScope::ToDate;
    let header_h = 22.;
    c.line(x, y + header_h, x + width, y + header_h, 1., p.line);

    let cols = [
        ("POOL", 0.00f32, false),
        ("DATES", 0.17, false),
        ("YOU", 0.45, true),
        ("FAM", 0.58, true),
        ("50/50", 0.71, true),
        ("FAM $", 0.87, true),
        ("STATE", 1.00, true),
    ];
    for &(label, frac, right) in &cols {
        let cx = x + frac * width;
        let dx = if right {
            cx - c.text_width(label, 10.5, Font::Semibold)
        } else {
            cx
        };
        c.text(dx, y + 5., label, 10.5, Font::Semibold, p.muted);
    }

    if summary.rows.is_empty() {
        line_text(
            c,
            BoxRect::new(r.x, r.y + 44, r.w, 24),
            "No tracked weekly cycles overlap this billing month (split defaults to 50/50).",
            12.5,
            Font::Regular,
            p.muted,
            true,
        );
        return;
    }

    let row_h = 25.;
    let max_rows = ((height - header_h) / row_h).floor().max(1.) as usize;
    for (idx, row) in summary.rows.iter().take(max_rows).enumerate() {
        let ry = y + header_h + idx as f32 * row_h;
        if idx > 0 {
            c.line(x, ry, x + width, ry, 1., p.line);
        }
        let ty = ry + 6.;
        let pool_col = if row.bucket == BucketId::GeminiWeekly {
            p.accent
        } else {
            p.fg
        };
        c.text(x, ty, row.bucket.short_label(), 12., Font::Semibold, pool_col);

        let dates = format!(
            "{}–{}",
            time_util::format_date_short(row.start_ts, offset_secs),
            time_util::format_date_short(row.end_ts, offset_secs),
        );
        c.text(x + 0.17 * width, ty, &dates, 12., Font::Regular, p.muted);

        let y_s = format!("{:.0}%", row.you_pct);
        c.text(
            x + 0.45 * width - c.text_width(&y_s, 12., Font::Regular),
            ty,
            &y_s,
            12.,
            Font::Regular,
            p.fg,
        );

        let f_s = format!("{:.0}%", row.family_pct);
        c.text(
            x + 0.58 * width - c.text_width(&f_s, 12., Font::Semibold),
            ty,
            &f_s,
            12.,
            Font::Semibold,
            if row.family_pct >= 0.5 { p.family } else { p.muted },
        );

        let u_s = format!("{:.0}%", row.unused_pct + row.prior_pct);
        c.text(
            x + 0.71 * width - c.text_width(&u_s, 12., Font::Regular),
            ty,
            &u_s,
            12.,
            Font::Regular,
            p.muted,
        );

        let fam_cost = if to_date {
            row.to_date_family_cost
        } else {
            row.family_cost
        };
        let cost_s = cur.format(fam_cost);
        c.text(
            x + 0.87 * width - c.text_width(&cost_s, 12., Font::Semibold),
            ty,
            &cost_s,
            12.,
            Font::Semibold,
            if fam_cost >= 0.005 { p.family } else { p.muted },
        );

        let (tag, tag_bg, tag_fg) = if row.closed {
            ("LOCK", p.raised, p.muted)
        } else {
            ("LIVE", mix(p.panel, p.accent, 0.24), p.accent)
        };
        let bw = 38.;
        let bx = x + width - bw;
        c.fill_rect(bx, ry + 4., bw, 17., tag_bg);
        c.stroke_rect(bx + 0.5, ry + 4.5, bw - 1., 16., 1., if row.closed { p.line } else { p.accent });
        let tw = c.text_width(tag, 10., Font::Semibold);
        c.text(bx + (bw - tw) / 2., ry + 7., tag, 10., Font::Semibold, tag_fg);
    }
}

fn billing_transfers_list(
    c: &mut Canvas,
    r: BoxRect,
    w: &Widgets,
    offset_secs: i64,
    p: Paint,
) {
    let [x, y, width, height] = dims(r);
    let cur = w.billing.currency;
    let header_h = 22.;
    c.line(x, y + header_h, x + width, y + header_h, 1., p.line);

    c.text(x, y + 5., "DATE", 10.5, Font::Semibold, p.muted);
    c.text(x + 62., y + 5., "NOTE", 10.5, Font::Semibold, p.muted);
    let amt_lbl = "AMOUNT";
    c.text(
        x + width - 34. - c.text_width(amt_lbl, 10.5, Font::Semibold),
        y + 5.,
        amt_lbl,
        10.5,
        Font::Semibold,
        p.muted,
    );

    let list = w.month_transfers();
    if list.is_empty() {
        let empty = format!(
            "No transfers recorded for {} yet.",
            time_util::format_month_label(w.bill_year, w.bill_month)
        );
        line_text(
            c,
            BoxRect::new(r.x, r.y + 44, r.w, 24),
            &empty,
            12.5,
            Font::Regular,
            p.muted,
            true,
        );
        return;
    }

    let row_h = 26.;
    let max_rows = ((height - header_h) / row_h).floor().max(1.) as usize;
    for (idx, tr) in list.iter().take(max_rows).enumerate() {
        let ry = y + header_h + idx as f32 * row_h;
        if idx > 0 {
            c.line(x, ry, x + width, ry, 1., p.line);
        }
        let ty = ry + 6.;
        let dt = time_util::format_date_short(tr.ts, offset_secs);
        c.text(x, ty, &dt, 12., Font::Regular, p.muted);

        let amt_s = cur.format(tr.amount);
        let amt_w = c.text_width(&amt_s, 12.5, Font::Semibold);
        let amt_x = x + width - 34. - amt_w;
        c.text(amt_x, ty, &amt_s, 12.5, Font::Semibold, p.family);

        let note_avail = (amt_x - (x + 62.) - 10.).max(20.);
        let note_txt = if tr.note.is_empty() { "Transfer" } else { tr.note.as_str() };
        let shown = clipped(c, note_txt, note_avail, 12., Font::Regular);
        c.text(
            x + 62.,
            ty,
            &shown,
            12.,
            Font::Regular,
            if tr.note.is_empty() { p.muted } else { p.fg },
        );

        // Crisp [ x ] remove icon on right
        let hovered = w.transfer_del_hover == Some(tr.id);
        let bx = x + width - 24.;
        let by = ry + 4.;
        if hovered {
            c.fill_rect(bx, by, 20., 18., p.danger);
        }
        let xcol = if hovered { 0xffffff } else { p.muted };
        c.line(bx + 6., by + 5., bx + 14., by + 13., 1.4, xcol);
        c.line(bx + 14., by + 5., bx + 6., by + 13., 1.4, xcol);
    }
}

pub fn render(
    c: &mut Canvas,
    l: &Layout,
    w: &Widgets,
    snap: &DashboardSnapshot,
    scroll_y: i32,
    now_utc: i64,
    offset_secs: i64,
    now_inst: Instant,
) {
    let p = Paint::from(w.settings.theme);
    c.set_offset(0., -(scroll_y as f32));
    c.clear(p.bg);
    for &r in &l.panels {
        surface(c, r, p.panel, p.line);
    }

    let [b_5h, b_wk] = BucketId::for_group(w.settings.group);
    let bill_summary = if w.page == Page::Billing {
        Some(billing::compute_month_summary(
            &w.billing,
            snap,
            w.bill_year,
            w.bill_month,
            now_utc,
            offset_secs,
        ))
    } else {
        None
    };

    for &(id, r) in &l.controls {
        let [x, y, width, height] = dims(r);
        if y + height < scroll_y as f32 || y > scroll_y as f32 + c.logical_height() {
            continue;
        }
        match id {
            BRAND => line_text(c, r, "QUOTA WATCH", 28., Font::Brand, p.fg, false),
            STARTUP => toggle(
                c,
                w,
                p,
                id,
                r,
                w.startup.label(),
                match w.startup {
                    Startup::Checking => None,
                    Startup::Unavailable => Some(false),
                    Startup::Enabled(on) => Some(on),
                },
            ),
            SCALE_DOWN | SCALE_VALUE | SCALE_UP => scale_segment(c, w, p, id, r),
            THEME => dropdown(c, w, p, id, r, w.settings.theme.name()),
            id if NAV_TAB.contains(&id) => {
                let target = if id == NAV_TAB[0] {
                    Page::Dashboard
                } else {
                    Page::Billing
                };
                let label = match target {
                    Page::Dashboard => "Dashboard",
                    Page::Billing => "Billing",
                };
                toggle(c, w, p, id, r, label, Some(w.page == target));
            }
            BILL_PLAN_HEAD => line_text(c, r, "Plan & settings", 18., Font::Semibold, p.fg, false),
            BILL_PRICE_INPUT => {
                let val = format!("{:.2}", w.billing.monthly_price);
                let prefix = format!("Monthly ({})", w.billing.currency.symbol());
                text_input(c, w, p, id, r, &prefix, &val, "20.00");
            }
            id if BILL_CURR.contains(&id) => {
                let idx = BILL_CURR.iter().position(|&k| k == id).unwrap_or(0);
                let cur = Currency::ALL[idx];
                toggle(
                    c,
                    w,
                    p,
                    id,
                    r,
                    cur.symbol(),
                    Some(w.billing.currency == cur),
                );
            }
            BILL_DAY_DOWN => button(c, w, p, id, r, "−", false),
            BILL_DAY_UP => button(c, w, p, id, r, "+", false),
            BILL_DAY_VALUE => {
                let lbl = format!("Billing day · {}", w.billing.billing_day);
                button(c, w, p, id, r, &lbl, false);
            }
            BILL_WEIGHT_SLIDER => {
                let g = w.billing.gemini_weight_pct.min(100);
                let tp = 100 - g;
                let val = format!("Gem {g}% · 3P {tp}%");
                slider(c, w, p, id, r, "Pool split", &val, g as f32 / 100.);
            }
            BILL_PLAN_NOTE => {
                let cur = w.billing.currency;
                let gem_m = w.billing.monthly_price * w.billing.pool_weight(BucketId::GeminiWeekly);
                let tp_m =
                    w.billing.monthly_price * w.billing.pool_weight(BucketId::ThirdPartyWeekly);
                let alloc = format!(
                    "Pool budgets: Gemini {} · Claude/GPT {} / mo",
                    cur.format(gem_m),
                    cur.format(tp_m),
                );
                line_text(
                    c,
                    BoxRect::new(r.x, r.y + 4, r.w, 16),
                    "Split rule: You pay You · Family pays Family",
                    11.5,
                    Font::Semibold,
                    p.fg,
                    false,
                );
                line_text(
                    c,
                    BoxRect::new(r.x, r.y + 24, r.w, 16),
                    "Unused quota before reset & untracked days split 50/50.",
                    11.,
                    Font::Regular,
                    p.muted,
                    false,
                );
                line_text(
                    c,
                    BoxRect::new(r.x, r.y + 44, r.w, 16),
                    &alloc,
                    11.,
                    Font::Regular,
                    p.muted,
                    false,
                );
                line_text(
                    c,
                    BoxRect::new(r.x, r.y + 64, r.w, 16),
                    "Saved in billing.ini · independent of Reset stats.",
                    11.,
                    Font::Regular,
                    p.muted,
                    false,
                );
            }
            BILL_SUMMARY_HEAD => {
                line_text(c, r, "Monthly split", 18., Font::Semibold, p.fg, false);
            }
            id if BILL_SCOPE.contains(&id) => {
                let target = if id == BILL_SCOPE[0] {
                    BillingScope::ToDate
                } else {
                    BillingScope::FullMonth
                };
                let label = match target {
                    BillingScope::ToDate => "To date (no future)",
                    BillingScope::FullMonth => "Full month",
                };
                toggle(c, w, p, id, r, label, Some(w.bill_scope == target));
            }
            BILL_MONTH_PREV => button(c, w, p, id, r, "←", false),
            BILL_MONTH_NEXT => button(c, w, p, id, r, "→", false),
            BILL_MONTH_LABEL => {
                let lbl = time_util::format_month_label(w.bill_year, w.bill_month);
                button(c, w, p, id, r, &lbl, false);
            }
            BILL_KPI_BOX => {
                if let Some(summary) = &bill_summary {
                    billing_kpi_box(c, r, w, summary, offset_secs, p);
                }
            }
            BILL_COPY => button(c, w, p, id, r, "Copy split summary", false),
            BILL_PAY_HEAD => {
                line_text(c, r, "Family transfers", 18., Font::Semibold, p.fg, false);
                if let Some(summary) = &bill_summary {
                    let right_lbl = format!(
                        "Paid {}",
                        w.billing.currency.format(summary.family_paid_month)
                    );
                    let rw = c.text_width(&right_lbl, 12.5, Font::Semibold);
                    c.text(
                        x + width - rw,
                        y + (height - 12.5) / 2.,
                        &right_lbl,
                        12.5,
                        Font::Semibold,
                        p.family,
                    );
                }
            }
            BILL_PAY_AMOUNT => {
                text_input(
                    c,
                    w,
                    p,
                    id,
                    r,
                    w.billing.currency.symbol(),
                    &w.pay_amount_draft,
                    "Amount",
                );
            }
            BILL_PAY_NOTE => {
                text_input(c, w, p, id, r, "", &w.pay_note_draft, "Note (optional)");
            }
            BILL_PAY_ADD => button(c, w, p, id, r, "+ Add", false),
            BILL_PAY_LIST => billing_transfers_list(c, r, w, offset_secs, p),
            BILL_PAY_FOOTER => line_text(
                c,
                r,
                "Press Enter to log transfer · Click × to remove · Auto-saved",
                11.,
                Font::Regular,
                p.muted,
                false,
            ),
            BILL_CYCLES_HEAD => {
                line_text(c, r, "Weekly cycles", 18., Font::Semibold, p.fg, false);
                if let Some(summary) = &bill_summary {
                    let meta = format!(
                        "{} locked · {} live",
                        summary.closed_count, summary.live_count
                    );
                    let mw = c.text_width(&meta, 12., Font::Regular);
                    c.text(
                        x + width - mw,
                        y + (height - 12.) / 2.,
                        &meta,
                        12.,
                        Font::Regular,
                        p.muted,
                    );
                }
            }
            BILL_CYCLES_TABLE => {
                if let Some(summary) = &bill_summary {
                    billing_cycles_table(c, r, w, summary, offset_secs, p);
                }
            }
            BILL_CYCLES_NOTE => line_text(
                c,
                r,
                "50/50 = unused before reset + untracked prior · archived in weekly_cycles.tsv",
                11.,
                Font::Regular,
                p.muted,
                false,
            ),
            SPLIT_HEAD => {
                line_text(c, r, "Quota split", 18., Font::Semibold, p.fg, false);
                let mut right = x + width;
                let cy = y + height / 2.;
                for (label, col, hatched) in [
                    ("Prior", p.prior, true),
                    ("Family", p.family, false),
                    ("You", p.accent, false),
                ] {
                    right -= c.text_width(label, 12., Font::Regular);
                    c.text(right, cy - 6., label, 12., Font::Regular, p.muted);
                    let sx = right - 12.;
                    if hatched {
                        c.fill_hatched_rect(sx, cy - 4., 8., 8., p.prior, p.prior_stripe);
                    } else {
                        c.fill_rect(sx, cy - 4., 8., 8., col);
                    }
                    right = sx - 12.;
                }
            }
            id if GROUP_TAB.contains(&id) => {
                let g = if id == GROUP_TAB[0] {
                    ModelGroup::Gemini
                } else {
                    ModelGroup::ThirdParty
                };
                let wk = snap.buckets[BucketId::for_group(g)[1].index()];
                let label = if wk.available {
                    format!("{} · {:.0}% wk", g.short(), wk.remaining_pct)
                } else {
                    g.label().to_owned()
                };
                toggle(c, w, p, id, r, &label, Some(w.settings.group == g));
            }
            GAUGE_5H => gauge_card(
                c,
                r,
                "5-HOUR LIMIT",
                &snap.buckets[b_5h.index()],
                &[],
                snap.pricing_for(w.settings.group).pct_per_1m_5h,
                None,
                now_utc,
                offset_secs,
                p,
            ),
            GAUGE_WK => gauge_card(
                c,
                r,
                "WEEKLY LIMIT",
                &snap.buckets[b_wk.index()],
                snap.slices_for(b_wk),
                snap.pricing_for(w.settings.group).pct_per_1m_wk,
                w.weekly_hover_x,
                now_utc,
                offset_secs,
                p,
            ),
            STATUS => {
                let cy = y + height / 2.;
                c.circle(x + 4., cy, 3.8, if snap.connected { p.accent } else { p.muted });
                if !snap.connected {
                    c.circle(x + 4., cy, 2.4, p.panel);
                }
                let meta = if snap.connected && snap.hub_port > 0 {
                    format!(
                        "HTTP {} · {}",
                        snap.hub_port,
                        time_util::format_age(snap.updated_at, now_utc)
                    )
                } else {
                    String::new()
                };
                let mw = c.text_width(&meta, 12., Font::Regular);
                if !meta.is_empty() {
                    c.text(x + width - mw, cy - 6., &meta, 12., Font::Regular, p.muted);
                }
                line_text(
                    c,
                    BoxRect::new(r.x + 15, r.y, (width - mw - 24.).max(1.) as i32, r.h),
                    &snap.status,
                    13.,
                    Font::Regular,
                    p.muted,
                    false,
                );
            }
            POOLS_HEAD => line_text(c, r, "All quota pools", 18., Font::Semibold, p.fg, false),
            POOLS_TABLE => pools_table(c, r, snap, w.settings.group, now_utc, p),
            POLL_SLIDER => {
                let pct = (w.settings.poll_secs as f32 - 5.) / 115.;
                let val = format!("{}s", w.settings.poll_secs);
                slider(c, w, p, id, r, "Poll", &val, pct);
            }
            GRACE_SLIDER => {
                let pct = (w.settings.grace_secs as f32 - 10.) / 110.;
                let val = format!("{}s", w.settings.grace_secs);
                slider(c, w, p, id, r, "Grace", &val, pct);
            }
            REFRESH => button(c, w, p, id, r, "Refresh now", false),
            COPY => button(c, w, p, id, r, "Copy summary", false),
            CHART_HEAD => line_text(c, r, "Timeline", 18., Font::Semibold, p.fg, false),
            id if CHART_MODE.contains(&id) => {
                let idx = CHART_MODE.iter().position(|&k| k == id).unwrap_or(0);
                let mode = ChartMode::ALL[idx];
                toggle(
                    c,
                    w,
                    p,
                    id,
                    r,
                    mode.label(),
                    Some(w.settings.chart_mode == mode),
                );
            }
            id if RANGE_TAB.contains(&id) => {
                let idx = RANGE_TAB.iter().position(|&k| k == id).unwrap_or(0);
                let range = ChartRange::ALL[idx];
                toggle(c, w, p, id, r, range.label(), Some(w.settings.range == range));
            }
            CHART => match w.settings.chart_mode {
                ChartMode::Quota => timeline_chart(
                    c,
                    r,
                    snap,
                    w.settings.group,
                    w.settings.range,
                    w.chart_hover_x,
                    now_utc,
                    offset_secs,
                    p,
                ),
                ChartMode::Context => context_chart(
                    c,
                    r,
                    snap,
                    w.settings.range,
                    w.chart_hover_x,
                    now_utc,
                    offset_secs,
                    p,
                ),
            },
            CHART_NOTE => line_text(
                c,
                r,
                match w.settings.chart_mode {
                    ChartMode::Quota => {
                        "Primary: 5h · Muted: weekly · Bars: You/Family · Top red ticks: cache misses"
                    }
                    ChartMode::Context => {
                        "Lines: top 4 active chats context size · Red dots: >=30k fresh cache misses"
                    }
                },
                11.,
                Font::Regular,
                p.muted,
                false,
            ),
            CHATS_HEAD => chats_header(c, r, snap, w.settings.group, p),
            CHATS_TABLE => chats_table(c, r, w, snap, offset_secs, p),
            CHATS_NOTE => {
                let active_worst = snap
                    .chat_telemetry
                    .chats
                    .iter()
                    .filter(|ch| ch.active_misses > 0)
                    .max_by_key(|ch| ch.active_misses);
                if let Some(ch) = active_worst {
                    let alert = format!(
                        "Active cache misses: \"{}\" — {} recent (ctx {}) · run /compact or batch image reads",
                        ch.title,
                        ch.active_misses,
                        time_util::format_tokens(ch.current_ctx)
                    );
                    line_text(c, r, &alert, 11., Font::Semibold, p.danger, false);
                } else {
                    let note = if snap.chat_telemetry.total_misses > 0 {
                        format!(
                            "Cache healthy right now ({} past misses in range) · Click any column header to sort",
                            snap.chat_telemetry.total_misses
                        )
                    } else {
                        "Cache healthy · Click any column header to sort · Switch Timeline to Context for curves".into()
                    };
                    line_text(c, r, &note, 11., Font::Regular, p.muted, false);
                }
            }
            EVENTS_HEAD => line_text(c, r, "Recent drops", 18., Font::Semibold, p.fg, false),
            FAMILY_ONLY => toggle(
                c,
                w,
                p,
                id,
                r,
                "Family only",
                Some(w.settings.family_only),
            ),
            EVENTS_LIST => events_list(
                c,
                r,
                snap,
                w.settings.family_only,
                now_utc,
                offset_secs,
                p,
            ),
            EVENTS_NOTE => line_text(
                c,
                r,
                "Auto-subtracts local logs · Saved in %LOCALAPPDATA%\\Quota Watch",
                11.,
                Font::Regular,
                p.muted,
                false,
            ),
            FEEDBACK => {
                c.line(x, y - 2., x + width, y - 2., 1., p.line);
                line_text(c, r, &w.notice, 14., Font::Regular, p.fg, false);
            }
            RESET_STATS => {
                let armed = w.reset_armed(now_inst);
                button(
                    c,
                    w,
                    p,
                    id,
                    r,
                    if armed { "Confirm?" } else { "Reset stats" },
                    armed,
                );
            }
            OPEN_DIR => button(c, w, p, id, r, "Data folder", false),
            HIDE => button(c, w, p, id, r, "Hide to tray", false),
            SAVE => button(c, w, p, id, r, "Save", false),
            _ => {}
        }
    }

    if w.popup.is_some() {
        popup(c, p, w, l);
    }
    c.set_offset(0., 0.);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use crate::layout::arrange;

    #[test]
    fn renders_themes_and_compact_layout_without_clipping() {
        let dir = std::env::var_os("QUOTA_WATCH_RENDER_DIR").map(std::path::PathBuf::from);
        let now = 1_796_620_000i64;
        let offset = 3 * 3600;
        let snap = crate::tracker::demo_snapshot(now);
        for (name, width, theme_idx, ui_scale, range, mode, page, menu) in [
            ("dark-wide", 960, 0, 100u16, ChartRange::Week, ChartMode::Quota, Page::Dashboard, None),
            ("dark-context", 960, 0, 100, ChartRange::FiveHours, ChartMode::Context, Page::Dashboard, None),
            ("dark-billing", 960, 0, 100, ChartRange::Week, ChartMode::Quota, Page::Billing, None),
            ("rose-billing", 960, 3, 100, ChartRange::Week, ChartMode::Quota, Page::Billing, None),
            ("light-billing-compact", 520, 1, 100, ChartRange::Week, ChartMode::Quota, Page::Billing, None),
            ("ocean-wide", 960, 4, 100, ChartRange::FiveHours, ChartMode::Quota, Page::Dashboard, None),
            ("violet-theme-menu", 960, 2, 100, ChartRange::Day, ChartMode::Quota, Page::Dashboard, Some(Menu::Theme)),
            ("dark-scale-menu", 960, 0, 125, ChartRange::Week, ChartMode::Quota, Page::Dashboard, Some(Menu::Scale)),
            ("light-compact", 520, 1, 100, ChartRange::Week, ChartMode::Context, Page::Dashboard, None),
            ("rose-wide", 960, 3, 80, ChartRange::FiveHours, ChartMode::Quota, Page::Dashboard, None),
        ] {
            let mut s = Settings::default();
            s.theme.index = theme_idx;
            s.ui_scale = ui_scale;
            s.range = range;
            s.chart_mode = mode;
            let mut billing = billing::BillingStore::default();
            billing.add_transfer(2026, 12, now - 3600, 6.50, "SBP");
            let mut w = Widgets::with_billing(s, billing, now, offset);
            w.page = page;
            w.startup = Startup::Enabled(theme_idx % 2 == 0);
            w.popup = menu;
            w.notice = "Tracking live · Family spend subtracted automatically.".into();
            let l = arrange(width, page);
            w.set_view(0., l.viewport_height as f32);
            let scale = s.ui_scale_factor();
            let px_w = (width as f32 * scale).ceil() as u32;
            let px_h = (l.viewport_height as f32 * scale).ceil() as u32;
            let mut c = Canvas::new(px_w, px_h).unwrap();
            c.set_scale(scale);
            render(&mut c, &l, &w, &snap, 0, now, offset, Instant::now());
            assert!(
                c.buffer()
                    .iter()
                    .filter(|v| **v & 0xffffff == s.theme.palette()[2])
                    .count()
                    > 200
            );
            if let Some(out_dir) = &dir {
                std::fs::create_dir_all(out_dir).unwrap();
                c.save_bmp(&out_dir.join(format!("{name}.bmp"))).unwrap();
            }
        }
    }
}
