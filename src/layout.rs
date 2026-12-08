use crate::ids::*;

pub const MIN_WIDTH: i32 = 520;
pub const WIDE_WIDTH: i32 = 860;

const GAP: i32 = 16;
const INSET: i32 = 16;
const CONTROL_HEIGHT: i32 = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoxRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl BoxRect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }
}

pub struct Layout {
    pub controls: Vec<(u16, BoxRect)>,
    pub panels: Vec<BoxRect>,
    pub viewport_width: i32,
    pub viewport_height: i32,
}

impl Layout {
    fn add(&mut self, id: u16, x: i32, y: i32, w: i32, h: i32) {
        self.controls.push((id, BoxRect::new(x, y, w, h)));
    }

    fn quota_split(&mut self, x: i32, y: i32, width: i32) -> i32 {
        let panel = BoxRect::new(x, y, width, 366);
        self.panels.push(panel);
        let left = x + INSET;
        let inner = width - 2 * INSET;
        self.add(SPLIT_HEAD, left, y + 14, inner, 22);
        let split = (inner - 8) / 2;
        self.add(GROUP_TAB[0], left, y + 44, split, CONTROL_HEIGHT);
        self.add(
            GROUP_TAB[1],
            left + split + 8,
            y + 44,
            inner - split - 8,
            CONTROL_HEIGHT,
        );
        self.add(GAUGE_5H, left, y + 86, inner, 112);
        self.add(GAUGE_WK, left, y + 206, inner, 124);
        self.add(STATUS, left, y + 338, inner, 20);
        panel.bottom()
    }

    fn pools_and_controls(&mut self, x: i32, y: i32, width: i32) -> i32 {
        let panel = BoxRect::new(x, y, width, 256);
        self.panels.push(panel);
        let left = x + INSET;
        let inner = width - 2 * INSET;
        self.add(POOLS_HEAD, left, y + 14, inner, 22);
        self.add(POOLS_TABLE, left, y + 44, inner, 114);
        let split = (inner - 8) / 2;
        self.add(POLL_SLIDER, left, y + 168, split, CONTROL_HEIGHT);
        self.add(
            GRACE_SLIDER,
            left + split + 8,
            y + 168,
            inner - split - 8,
            CONTROL_HEIGHT,
        );
        self.add(REFRESH, left, y + 208, split, CONTROL_HEIGHT);
        self.add(
            COPY,
            left + split + 8,
            y + 208,
            inner - split - 8,
            CONTROL_HEIGHT,
        );
        panel.bottom()
    }

    fn timeline_panel(&mut self, x: i32, y: i32, width: i32) -> i32 {
        let panel = BoxRect::new(x, y, width, 270);
        self.panels.push(panel);
        let left = x + INSET;
        let inner = width - 2 * INSET;
        let right = left + inner;
        let tab_w = 34;
        let tabs_total = tab_w * 3 + 8;
        let mode_w = [50, 68];
        let modes_total = mode_w[0] + mode_w[1] + 4;
        let controls_total = modes_total + 8 + tabs_total;
        self.add(CHART_HEAD, left, y + 16, (inner - controls_total - 8).max(60), 22);
        let mode_x = right - controls_total;
        self.add(CHART_MODE[0], mode_x, y + 12, mode_w[0], 28);
        self.add(CHART_MODE[1], mode_x + mode_w[0] + 4, y + 12, mode_w[1], 28);
        for (i, &id) in RANGE_TAB.iter().enumerate() {
            let tx = right - tabs_total + i as i32 * (tab_w + 4);
            self.add(id, tx, y + 12, tab_w, 28);
        }
        self.add(CHART, left, y + 48, inner, 188);
        self.add(CHART_NOTE, left, y + 242, inner, 18);
        panel.bottom()
    }

    fn events_panel(&mut self, x: i32, y: i32, width: i32) -> i32 {
        let panel = BoxRect::new(x, y, width, 352);
        self.panels.push(panel);
        let left = x + INSET;
        let inner = width - 2 * INSET;
        let right = left + inner;
        let toggle_w = 112;
        self.add(EVENTS_HEAD, left, y + 16, inner - toggle_w - 8, 22);
        self.add(FAMILY_ONLY, right - toggle_w, y + 12, toggle_w, 28);
        self.add(EVENTS_LIST, left, y + 48, inner, 270);
        self.add(EVENTS_NOTE, left, y + 324, inner, 18);
        panel.bottom()
    }

    fn chats_panel(&mut self, x: i32, y: i32, width: i32) -> i32 {
        let panel = BoxRect::new(x, y, width, 214);
        self.panels.push(panel);
        let left = x + INSET;
        let inner = width - 2 * INSET;
        self.add(CHATS_HEAD, left, y + 14, inner, 22);
        self.add(CHATS_TABLE, left, y + 44, inner, 142);
        self.add(CHATS_NOTE, left, y + 190, inner, 18);
        panel.bottom()
    }
}

/// All dimensions are logical 96-DPI pixels. Scale only when rendering.
pub fn arrange(width: i32) -> Layout {
    let width = width.max(MIN_WIDTH);
    let wide = width >= WIDE_WIDTH;
    let mut layout = Layout {
        controls: Vec::with_capacity(40),
        panels: Vec::with_capacity(5),
        viewport_width: width,
        viewport_height: 0,
    };
    let body_width = width - 2 * INSET;
    let right = width - INSET;
    let scale_btn = 26;
    let scale_val = 52;
    let scale_width = scale_btn * 2 + scale_val;
    let theme_width = 132;
    let wide_startup = 188;
    let group_width = wide_startup + 8 + scale_width + 8 + theme_width;
    let (brand_width, group_x, group_y, startup_width) = if width >= 804 {
        (
            body_width - group_width - GAP,
            right - group_width,
            INSET,
            wide_startup,
        )
    } else {
        (
            body_width,
            INSET,
            INSET + CONTROL_HEIGHT + 8,
            (body_width - scale_width - theme_width - 16).max(160),
        )
    };
    layout.add(BRAND, INSET, INSET, brand_width, CONTROL_HEIGHT);
    layout.add(STARTUP, group_x, group_y, startup_width, CONTROL_HEIGHT);
    let scale_x = group_x + startup_width + 8;
    layout.add(SCALE_DOWN, scale_x, group_y, scale_btn, CONTROL_HEIGHT);
    layout.add(
        SCALE_VALUE,
        scale_x + scale_btn,
        group_y,
        scale_val,
        CONTROL_HEIGHT,
    );
    layout.add(
        SCALE_UP,
        scale_x + scale_btn + scale_val,
        group_y,
        scale_btn,
        CONTROL_HEIGHT,
    );
    layout.add(
        THEME,
        scale_x + scale_width + 8,
        group_y,
        theme_width,
        CONTROL_HEIGHT,
    );

    let top = group_y + CONTROL_HEIGHT + GAP;
    let (left_width, right_width) = if wide {
        let available = body_width - GAP;
        let left = (available * 49 / 100).clamp(420, 500);
        (left, available - left)
    } else {
        (body_width, body_width)
    };

    let split_bottom = layout.quota_split(INSET, top, left_width);
    let left_bottom = layout.pools_and_controls(INSET, split_bottom + GAP, left_width);

    let (right_x, right_y) = if wide {
        (INSET + left_width + GAP, top)
    } else {
        (INSET, left_bottom + GAP)
    };
    let chart_bottom = layout.timeline_panel(right_x, right_y, right_width);
    let right_bottom = layout.events_panel(right_x, chart_bottom + GAP, right_width);

    let chats_bottom = layout.chats_panel(INSET, right_bottom.max(left_bottom) + GAP, body_width);

    let footer = chats_bottom + GAP;
    layout.add(FEEDBACK, INSET, footer, body_width, 24);
    let actions = footer + 32;
    layout.add(RESET_STATS, INSET, actions, 106, CONTROL_HEIGHT);
    layout.add(OPEN_DIR, INSET + 114, actions, 102, CONTROL_HEIGHT);
    layout.add(HIDE, right - 196, actions, 104, CONTROL_HEIGHT);
    layout.add(SAVE, right - 84, actions, 84, CONTROL_HEIGHT);
    layout.viewport_height = actions + CONTROL_HEIGHT + INSET;
    layout
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn intersects(a: BoxRect, b: BoxRect) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.bottom() && b.y < a.bottom()
    }

    #[test]
    fn every_control_fits_without_colliding_at_supported_sizes() {
        for width in [520, 620, 703, 704, 803, 804, 859, 860, 940, 1200, 1920] {
            let layout = arrange(width);
            assert_eq!(layout.viewport_width, width);
            assert_eq!(layout.panels.len(), 5);
            let mut ids = BTreeSet::new();
            for (i, &(id, r)) in layout.controls.iter().enumerate() {
                assert!(ids.insert(id), "duplicate id {id}");
                assert!(r.x >= INSET && r.y >= 0 && r.w > 0 && r.h > 0);
                assert!(
                    r.x + r.w <= width - INSET && r.bottom() <= layout.viewport_height - INSET,
                    "control {id} out of bounds at {width}px"
                );
                for &(other, s) in &layout.controls[..i] {
                    assert!(
                        !intersects(r, s),
                        "overlap {id}/{other} at {width}px"
                    );
                }
            }
        }
    }
}
