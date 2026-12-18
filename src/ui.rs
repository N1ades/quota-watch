//! Nyades Pulse Liquid Glass UI shell, shared Apple-HIG-2026 controls,
//! floating sidebar rail, free-floating header bar, and keyboard/pointer model.

pub mod activity;
pub mod billing_view;
pub mod chats;
pub mod overlays;
pub mod overview;
pub mod team;

use crate::billing::{BillingPeriod, BillingScope, BillingStore};
use crate::canvas::{Accessibility, Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::config::{ChartMode, ChartRange, ChatSort, ModelGroup, Settings, UI_SCALE_STOPS};
use crate::native::{InputState, Key};
use crate::sync::SyncConfig;
use crate::theme::{self, Theme};
use crate::tracker::DashboardSnapshot;
use std::cell::RefCell;
use std::time::{Duration, Instant};

// ── Liquid Glass 2026 Underdamped 2nd-Order Spring Animator (0% idle CPU when settled) ──

struct AnimBank {
    dt: f32,
    still: bool,
    active: bool,
    frame: u64,
    entries: Vec<(u64, f32, u64)>,
    springs: Vec<(u64, f32, f32, u64)>,
}

impl AnimBank {
    const fn new() -> Self {
        Self {
            dt: 0.016,
            still: false,
            active: false,
            frame: 0,
            entries: Vec::new(),
            springs: Vec::new(),
        }
    }
}

thread_local! {
    static ANIM: RefCell<AnimBank> = const { RefCell::new(AnimBank::new()) };
}

fn anim_begin(dt: f32, still: bool) {
    ANIM.with(|b| {
        let mut bank = b.borrow_mut();
        bank.dt = dt.clamp(0.001, 0.032);
        bank.still = still;
        bank.active = false;
        bank.frame = bank.frame.wrapping_add(1);
    });
}

fn anim_end() -> bool {
    ANIM.with(|b| {
        let mut bank = b.borrow_mut();
        let cur = bank.frame;
        bank.entries.retain(|e| cur.wrapping_sub(e.2) <= 2);
        bank.springs.retain(|s| cur.wrapping_sub(s.3) <= 2);
        bank.active
    })
}

/// Integrates a 2nd-order harmonic spring (2 substeps of semi-implicit Euler for rock-solid
/// stability across 30–240 Hz frame times). Returns `true` while still in motion.
#[allow(clippy::too_many_arguments)]
pub fn integrate_spring(
    pos: &mut f32,
    vel: &mut f32,
    target: f32,
    dt: f32,
    stiffness: f32,
    damping: f32,
    eps: f32,
    still: bool,
) -> bool {
    let vel_eps = eps * 8.0;
    if still || ((*pos - target).abs() <= eps && vel.abs() <= vel_eps) {
        *pos = target;
        *vel = 0.0;
        return false;
    }
    let h = dt.clamp(0.001, 0.032) * 0.5;
    for _ in 0..2 {
        let acc = stiffness * (target - *pos) - damping * *vel;
        *vel += acc * h;
        *pos += *vel * h;
    }
    if (*pos - target).abs() <= eps && vel.abs() <= vel_eps {
        *pos = target;
        *vel = 0.0;
        false
    } else {
        true
    }
}

pub fn spring_peek(key: u64) -> Option<f32> {
    ANIM.with(|b| b.borrow().springs.iter().find(|s| s.0 == key).map(|s| s.1))
}

pub fn anim_peek(key: u64) -> Option<f32> {
    ANIM.with(|b| b.borrow().entries.iter().find(|e| e.0 == key).map(|e| e.1))
}

fn spring_step_inner(
    key: u64,
    target: f32,
    stiffness: f32,
    damping: f32,
    eps: f32,
    snap_now: bool,
) -> (f32, f32) {
    ANIM.with(|b| {
        let mut bank = b.borrow_mut();
        let cur_frame = bank.frame;
        let still = bank.still;
        let dt = bank.dt;
        let mut active = false;
        let out = if let Some(entry) = bank.springs.iter_mut().find(|s| s.0 == key) {
            entry.3 = cur_frame;
            if snap_now {
                entry.1 = target;
                entry.2 = 0.0;
            } else {
                active = integrate_spring(
                    &mut entry.1,
                    &mut entry.2,
                    target,
                    dt,
                    stiffness,
                    damping,
                    eps,
                    still,
                );
            }
            (entry.1, entry.2)
        } else {
            bank.springs.push((key, target, 0.0, cur_frame));
            (target, 0.0)
        };
        if active {
            bank.active = true;
        }
        out
    })
}

/// 2nd-order Liquid Glass spring for normalized indices / toggles (`eps = 0.002`).
pub fn spring_step(key: u64, target: f32, stiffness: f32, damping: f32) -> (f32, f32) {
    spring_step_inner(key, target, stiffness, damping, 0.002, false)
}

/// 2nd-order Liquid Glass spring for normalized indices with optional instant snap.
pub fn spring_step_snap(
    key: u64,
    target: f32,
    stiffness: f32,
    damping: f32,
    snap_now: bool,
) -> (f32, f32) {
    spring_step_inner(key, target, stiffness, damping, 0.002, snap_now)
}

/// 2nd-order Liquid Glass spring for pixel coordinates (`eps = 0.15 px`).
pub fn spring_step_px(
    key: u64,
    target: f32,
    stiffness: f32,
    damping: f32,
    snap_now: bool,
) -> (f32, f32) {
    spring_step_inner(key, target, stiffness, damping, 0.15, snap_now)
}

#[cfg(test)]
pub(crate) fn anim_reset_for_test() {
    ANIM.with(|b| {
        let mut bank = b.borrow_mut();
        bank.entries.clear();
        bank.springs.clear();
        bank.active = false;
        bank.frame = 0;
    });
}

pub fn anim_key(tag: u64, r: Rect) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ tag;
    for v in [
        r.x.round() as i32,
        r.y.round() as i32,
        r.w.round() as i32,
        r.h.round() as i32,
    ] {
        h ^= (v as u32) as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn anim_step(key: u64, target: f32, speed: f32) -> f32 {
    ANIM.with(|b| {
        let mut bank = b.borrow_mut();
        let cur_frame = bank.frame;
        let still = bank.still;
        let dt = bank.dt;
        let mut active = false;
        let out = if let Some(entry) = bank.entries.iter_mut().find(|e| e.0 == key) {
            entry.2 = cur_frame;
            if still || (entry.1 - target).abs() < 0.003 {
                entry.1 = target;
            } else {
                let k = 1.0 - (-speed * dt).exp();
                entry.1 += (target - entry.1) * k;
                if (entry.1 - target).abs() < 0.003 {
                    entry.1 = target;
                } else {
                    active = true;
                }
            }
            entry.1
        } else {
            bank.entries.push((key, target, cur_frame));
            target
        };
        if active {
            bank.active = true;
        }
        out
    })
}

pub fn anim_step_from(key: u64, initial: f32, target: f32, speed: f32) -> f32 {
    ANIM.with(|b| {
        let mut bank = b.borrow_mut();
        let cur_frame = bank.frame;
        let still = bank.still;
        let dt = bank.dt;
        let mut active = false;
        let out = if let Some(entry) = bank.entries.iter_mut().find(|e| e.0 == key) {
            entry.2 = cur_frame;
            if still || (entry.1 - target).abs() < 0.003 {
                entry.1 = target;
            } else {
                let k = 1.0 - (-speed * dt).exp();
                entry.1 += (target - entry.1) * k;
                if (entry.1 - target).abs() < 0.003 {
                    entry.1 = target;
                } else {
                    active = true;
                }
            }
            entry.1
        } else {
            let start = if still { target } else { initial };
            if !still && (start - target).abs() >= 0.003 {
                active = true;
            }
            bank.entries.push((key, start, cur_frame));
            start
        };
        if active {
            bank.active = true;
        }
        out
    })
}

pub const RAIL_W: f32 = 228.0;
pub const HEADER_H: f32 = 64.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Overview,
    Chats,
    Activity,
    Team,
    Billing,
}

impl Page {
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::Chats,
        Self::Activity,
        Self::Team,
        Self::Billing,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Chats => "Active chats",
            Self::Activity => "Activity",
            Self::Team => "Team sync",
            Self::Billing => "Billing",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Overview => "Quota overview",
            Self::Chats => "Active chats",
            Self::Activity => "Recent activity",
            Self::Team => "Team sync",
            Self::Billing => "Monthly billing",
        }
    }

    pub fn nav_y(self) -> f32 {
        match self {
            Self::Overview => 106.0,
            Self::Chats => 144.0,
            Self::Activity => 182.0,
            Self::Team => 256.0,
            Self::Billing => 294.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overlay {
    #[default]
    None,
    Appearance,
    Options,
    Updates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditField {
    CustomHex,
    BillPrice,
    PayAmount,
    PayNote,
    MemberName,
    GroupCode,
    RelayUrl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    Checking,
    Unavailable,
    Enabled(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    None,
    DragWindow,
    Minimize,
    Hide,
    Quit,
    ToggleStartup,
    RefreshNow,
    CopySummary,
    CopyBill,
    ResetStats,
    OpenFolder,
    OpenGitHub,
    ApplySync,
    LeaveSync,
    CheckUpdate,
    InstallUpdate(String),
    CopyReleasesUrl,
    CopyGroupCode,
    CopyScreenshot,
}

#[derive(Clone, Copy, Debug)]
pub struct Paint {
    pub bg: u32,
    pub panel: u32,
    pub sidebar: u32,
    pub raised: u32,
    pub fg: u32,
    pub muted: u32,
    pub line: u32,
    pub edge: u32,
    pub accent: u32,
    pub family: u32,
    pub custom_border: bool,
    pub ok: u32,
    pub warn: u32,
    pub err: u32,
    pub dark: bool,
    pub solid: bool,
    pub still: bool,
}

impl Paint {
    pub fn from_theme(theme: Theme, acc: Accessibility, layered: bool) -> Self {
        let [bg, panel, fg, accent, sidebar, raised, edge, family] = theme.resolved_colors();
        let dark = theme::is_dark(bg);
        let solid = theme.reduce_transparency || acc.solid || acc.high_contrast || !layered;
        let still = theme.reduce_motion || acc.still || acc.high_contrast;
        let muted = if !solid && dark {
            theme::blend(fg, panel, 0.24)
        } else {
            theme::blend(fg, panel, if dark { 0.34 } else { 0.38 })
        };
        let custom_border = theme.has_custom_border();
        let line = if custom_border {
            theme::blend(panel, edge, 0.55)
        } else {
            theme::blend(panel, fg, if dark { 0.14 } else { 0.12 })
        };
        // Semantic colors are never hue-shifted (Nyades Pulse & Apple HIG rule).
        let (ok, warn, err) = if dark {
            (0x4a_de80, 0xfb_bf24, 0xf8_7171)
        } else {
            (0x16_a34a, 0xd9_7706, 0xdc_2626)
        };
        Self {
            bg,
            panel,
            sidebar,
            raised,
            fg,
            muted,
            line,
            edge,
            accent,
            family,
            custom_border,
            ok,
            warn,
            err,
            dark,
            solid,
            still,
        }
    }
}

pub struct ActiveEdit {
    pub field: EditField,
    pub text: String,
    pub original: String,
    pub cursor: usize,
    pub anchor: usize,
    pub scroll_x: f32,
    pub drag_selecting: bool,
    pub caret_blink_at: Instant,
    pub last_click_at: Option<Instant>,
    pub last_click_x: f32,
    pub click_streak: u8,
}

impl ActiveEdit {
    pub fn selection(&self) -> (usize, usize) {
        let a = clamp_char_boundary(&self.text, self.anchor);
        let c = clamp_char_boundary(&self.text, self.cursor);
        (a.min(c), a.max(c))
    }

    pub fn has_selection(&self) -> bool {
        let (lo, hi) = self.selection();
        lo < hi
    }

    pub fn selected_text(&self) -> &str {
        let (lo, hi) = self.selection();
        if lo < hi {
            &self.text[lo..hi]
        } else {
            &self.text
        }
    }

    pub fn delete_selection(&mut self) -> bool {
        let (lo, hi) = self.selection();
        if lo < hi {
            self.text.drain(lo..hi);
            self.cursor = lo;
            self.anchor = lo;
            true
        } else {
            false
        }
    }

    pub fn set_cursor(&mut self, pos: usize, extend: bool, now: Instant) {
        let clamped = clamp_char_boundary(&self.text, pos);
        self.cursor = clamped;
        if !extend {
            self.anchor = clamped;
        }
        self.caret_blink_at = now;
    }
}

pub struct UiState {
    pub settings: Settings,
    pub sync_cfg: SyncConfig,
    pub billing: BillingStore,
    pub page: Page,
    pub overlay: Overlay,
    pub startup: Startup,
    pub bill_scope: BillingScope,
    pub bill_year: i64,
    pub bill_month: u32,
    pub pay_amount_draft: String,
    pub pay_note_draft: String,
    pub billing_dirty: bool,
    pub sync_dirty: bool,
    pub active_edit: Option<ActiveEdit>,
    pub drag_slider: Option<&'static str>,
    pub color_slot: usize,
    pub color_popup: Option<usize>,
    pub color_popup_backdrop_pressed: bool,
    pub picker_hsv: Option<(usize, f32, f32, f32)>,
    pub notice: String,
    pub notice_until: Option<Instant>,
    pub confirm_reset_until: Option<Instant>,
    pub confirm_leave_until: Option<Instant>,
    pub lens_y: f32,
    pub lens_vel: f32,
    pub lens_at: Instant,
    pub animating: bool,
    pub focus_idx: Option<usize>,
    pub by_keyboard: bool,
    pub header_controls: Vec<Rect>,
    pub modal_rect: Option<Rect>,
    pub modal_offset: (f32, f32),
    pub modal_drag_anchor: Option<(f32, f32, f32, f32)>,
    pub modal_backdrop_pressed: bool,
    pub(crate) modal_backdrop_key: u64,
    pub(crate) modal_backdrop_pending_key: u64,
    pub(crate) modal_backdrop_reused: bool,
    pub last_hover_ibeam: bool,
    pub last_hover_hand: bool,
    pub hover_input_this_frame: bool,
    pub input_hit_this_frame: bool,
    pub caret_blink_visible: bool,
    pub activity_scroll: f32,
    pub chats_scroll: f32,
    pub scroll_drag: Option<(&'static str, f32, f32)>,
    pub offset_secs: i64,
}

impl UiState {
    pub fn new(
        settings: Settings,
        sync_cfg: SyncConfig,
        billing: BillingStore,
        now_utc: i64,
        offset_secs: i64,
    ) -> Self {
        let cur = BillingPeriod::for_ts(now_utc, billing.billing_day, offset_secs);
        Self {
            settings,
            sync_cfg,
            billing,
            page: Page::Overview,
            overlay: Overlay::None,
            startup: Startup::Checking,
            bill_scope: BillingScope::ToDate,
            bill_year: cur.year,
            bill_month: cur.month,
            pay_amount_draft: String::new(),
            pay_note_draft: String::new(),
            billing_dirty: false,
            sync_dirty: false,
            active_edit: None,
            drag_slider: None,
            color_slot: 3,
            color_popup: None,
            color_popup_backdrop_pressed: false,
            picker_hsv: None,
            notice: String::new(),
            notice_until: None,
            confirm_reset_until: None,
            confirm_leave_until: None,
            lens_y: Page::Overview.nav_y(),
            lens_vel: 0.0,
            lens_at: Instant::now(),
            animating: false,
            focus_idx: None,
            by_keyboard: false,
            header_controls: Vec::new(),
            modal_rect: None,
            modal_offset: (0.0, 0.0),
            modal_drag_anchor: None,
            modal_backdrop_pressed: false,
            modal_backdrop_key: 0,
            modal_backdrop_pending_key: 0,
            modal_backdrop_reused: false,
            last_hover_ibeam: false,
            last_hover_hand: false,
            hover_input_this_frame: false,
            input_hit_this_frame: false,
            caret_blink_visible: true,
            activity_scroll: 0.0,
            chats_scroll: 0.0,
            scroll_drag: None,
            offset_secs,
        }
    }

    pub fn set_notice(&mut self, msg: impl Into<String>, now: Instant) {
        self.notice = msg.into();
        self.notice_until = Some(now + Duration::from_secs(5));
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if self.notice_until.is_some_and(|t| now >= t) {
            self.notice.clear();
            self.notice_until = None;
            changed = true;
        }
        if self.confirm_reset_until.is_some_and(|t| now >= t) {
            self.confirm_reset_until = None;
            changed = true;
        }
        if self.confirm_leave_until.is_some_and(|t| now >= t) {
            self.confirm_leave_until = None;
            changed = true;
        }
        if let Some(ed) = &self.active_edit {
            let phase = self.settings.theme.reduce_motion
                || ed.drag_selecting
                || ((now.saturating_duration_since(ed.caret_blink_at).as_millis() / 530) % 2) == 0;
            if phase != self.caret_blink_visible {
                self.caret_blink_visible = phase;
                changed = true;
            }
        }
        changed
    }

    pub fn wants_animation(&self) -> bool {
        (self.lens_y - self.page.nav_y()).abs() > 0.15
            || self.lens_vel.abs() > 1.2
            || self.animating
            || self.drag_slider.is_some()
            || self.modal_drag_anchor.is_some()
            || self.scroll_drag.is_some()
            || self.active_edit.as_ref().is_some_and(|e| e.drag_selecting)
    }

    pub fn go(&mut self, page: Page) {
        if self.page != page {
            self.commit_edit();
            self.page = page;
            self.focus_idx = None;
            self.activity_scroll = 0.0;
            self.chats_scroll = 0.0;
        }
    }

    pub fn begin_edit_at(
        &mut self,
        field: EditField,
        initial: String,
        cursor: usize,
        click_x: f32,
        now: Instant,
    ) {
        let pos = clamp_char_boundary(&initial, cursor);
        self.caret_blink_visible = true;
        self.active_edit = Some(ActiveEdit {
            field,
            original: initial.clone(),
            text: initial,
            cursor: pos,
            anchor: pos,
            scroll_x: 0.0,
            drag_selecting: true,
            caret_blink_at: now,
            last_click_at: Some(now),
            last_click_x: click_x,
            click_streak: 1,
        });
    }

    pub fn commit_edit(&mut self) -> UiAction {
        let Some(ed) = self.active_edit.take() else {
            return UiAction::None;
        };
        let t = ed.text.trim();
        match ed.field {
            EditField::CustomHex => {
                let hex = t.trim_start_matches('#');
                if hex.len() == 6
                    && let Ok(val) = u32::from_str_radix(hex, 16)
                {
                    let slot = self.color_slot.min(theme::COLOR_SLOT_COUNT - 1);
                    self.settings.theme.set_color_slot(slot, val);
                    let (h, s, v) = theme::rgb_to_hsv(val);
                    self.picker_hsv = Some((slot, h, s, v));
                }
            }
            EditField::BillPrice => {
                if let Some(v) = crate::billing::parse_amount(t) {
                    self.billing.monthly_price = v;
                    self.billing_dirty = true;
                }
            }
            EditField::PayAmount => {
                self.pay_amount_draft = t.to_owned();
            }
            EditField::PayNote => {
                self.pay_note_draft = t.to_owned();
            }
            EditField::MemberName => {
                let clean = crate::sync::sanitize_name(t);
                if clean != self.sync_cfg.member_name {
                    self.sync_cfg.member_name = clean;
                    self.sync_dirty = true;
                }
            }
            EditField::GroupCode => {
                let clean: String = t.chars().filter(|c| !c.is_control()).take(64).collect();
                if clean != self.sync_cfg.group_code {
                    self.sync_cfg.group_code = clean;
                    self.sync_dirty = true;
                }
            }
            EditField::RelayUrl => {
                let clean = if t.is_empty() {
                    crate::sync::DEFAULT_RELAY_URL.to_owned()
                } else {
                    t.to_owned()
                };
                if clean != self.sync_cfg.server_url {
                    self.sync_cfg.server_url = clean;
                    self.sync_dirty = true;
                }
            }
        }
        UiAction::None
    }

    fn apply_live_hex_preview(&mut self) {
        let Some(ed) = &self.active_edit else {
            return;
        };
        if ed.field != EditField::CustomHex {
            return;
        }
        let hex = ed.text.trim().trim_start_matches('#');
        if hex.len() == 6
            && let Ok(val) = u32::from_str_radix(hex, 16)
        {
            let slot = self.color_slot.min(theme::COLOR_SLOT_COUNT - 1);
            self.settings.theme.set_color_slot(slot, val);
            let (h, s, v) = theme::rgb_to_hsv(val);
            self.picker_hsv = Some((slot, h, s, v));
        }
    }

    fn insert_char_filtered(ed: &mut ActiveEdit, ch: char, now: Instant) -> bool {
        if ch.is_control() {
            return false;
        }
        let max_len = match ed.field {
            EditField::CustomHex => 7,
            EditField::BillPrice | EditField::PayAmount => 12,
            EditField::PayNote => 32,
            EditField::MemberName => 24,
            EditField::GroupCode => 48,
            EditField::RelayUrl => 128,
        };
        let allowed = match ed.field {
            EditField::CustomHex => ch.is_ascii_hexdigit() || ch == '#',
            EditField::BillPrice | EditField::PayAmount => {
                ch.is_ascii_digit() || matches!(ch, '.' | ',')
            }
            _ => true,
        };
        if !allowed {
            return false;
        }
        ed.delete_selection();
        if ed.text.chars().count() < max_len {
            let pos = clamp_char_boundary(&ed.text, ed.cursor);
            ed.text.insert(pos, ch);
            let next = pos + ch.len_utf8();
            ed.cursor = next;
            ed.anchor = next;
            ed.caret_blink_at = now;
            return true;
        }
        false
    }

    pub fn on_char(&mut self, ch: char, now: Instant) {
        let inserted = {
            let Some(ed) = &mut self.active_edit else {
                return;
            };
            Self::insert_char_filtered(ed, ch, now)
        };
        if inserted {
            self.caret_blink_visible = true;
            self.apply_live_hex_preview();
        }
    }

    pub fn on_key(&mut self, key: Key, clipboard: Option<&str>, now: Instant) -> UiAction {
        if let Some(ed) = &mut self.active_edit {
            self.caret_blink_visible = true;
            match key {
                Key::Escape => {
                    let prev = self.active_edit.take();
                    if let Some(ed) = prev
                        && ed.field == EditField::CustomHex
                    {
                        let hex = ed.original.trim().trim_start_matches('#');
                        if hex.len() == 6
                            && let Ok(val) = u32::from_str_radix(hex, 16)
                        {
                            let slot = self.color_slot.min(theme::COLOR_SLOT_COUNT - 1);
                            self.settings.theme.set_color_slot(slot, val);
                            let (h, s, v) = theme::rgb_to_hsv(val);
                            self.picker_hsv = Some((slot, h, s, v));
                        }
                    }
                    return UiAction::None;
                }
                Key::Enter => {
                    let field = ed.field;
                    self.commit_edit();
                    if matches!(field, EditField::PayAmount | EditField::PayNote) {
                        self.try_add_transfer(crate::time_util::now_utc(), now);
                    } else if matches!(
                        field,
                        EditField::MemberName | EditField::GroupCode | EditField::RelayUrl
                    ) && self.sync_cfg.enabled
                    {
                        self.sync_dirty = false;
                        return UiAction::ApplySync;
                    }
                    return UiAction::None;
                }
                Key::Backspace => {
                    if !ed.delete_selection() && ed.cursor > 0 {
                        let prev = prev_char_boundary(&ed.text, ed.cursor);
                        ed.text.drain(prev..ed.cursor);
                        ed.cursor = prev;
                        ed.anchor = prev;
                    }
                    ed.caret_blink_at = now;
                    self.apply_live_hex_preview();
                    return UiAction::None;
                }
                Key::BackspaceWord => {
                    if !ed.delete_selection() && ed.cursor > 0 {
                        let prev = prev_word_boundary(&ed.text, ed.cursor);
                        ed.text.drain(prev..ed.cursor);
                        ed.cursor = prev;
                        ed.anchor = prev;
                    }
                    ed.caret_blink_at = now;
                    self.apply_live_hex_preview();
                    return UiAction::None;
                }
                Key::Delete => {
                    if !ed.delete_selection() && ed.cursor < ed.text.len() {
                        let next = next_char_boundary(&ed.text, ed.cursor);
                        ed.text.drain(ed.cursor..next);
                        ed.anchor = ed.cursor;
                    }
                    ed.caret_blink_at = now;
                    self.apply_live_hex_preview();
                    return UiAction::None;
                }
                Key::DeleteWord => {
                    if !ed.delete_selection() && ed.cursor < ed.text.len() {
                        let next = next_word_boundary(&ed.text, ed.cursor);
                        ed.text.drain(ed.cursor..next);
                        ed.anchor = ed.cursor;
                    }
                    ed.caret_blink_at = now;
                    self.apply_live_hex_preview();
                    return UiAction::None;
                }
                Key::Left => {
                    if ed.has_selection() {
                        let (lo, _) = ed.selection();
                        ed.set_cursor(lo, false, now);
                    } else {
                        let prev = prev_char_boundary(&ed.text, ed.cursor);
                        ed.set_cursor(prev, false, now);
                    }
                    return UiAction::None;
                }
                Key::Right => {
                    if ed.has_selection() {
                        let (_, hi) = ed.selection();
                        ed.set_cursor(hi, false, now);
                    } else {
                        let next = next_char_boundary(&ed.text, ed.cursor);
                        ed.set_cursor(next, false, now);
                    }
                    return UiAction::None;
                }
                Key::SelectLeft => {
                    let prev = prev_char_boundary(&ed.text, ed.cursor);
                    ed.set_cursor(prev, true, now);
                    return UiAction::None;
                }
                Key::SelectRight => {
                    let next = next_char_boundary(&ed.text, ed.cursor);
                    ed.set_cursor(next, true, now);
                    return UiAction::None;
                }
                Key::WordLeft => {
                    let prev = prev_word_boundary(&ed.text, ed.cursor);
                    ed.set_cursor(prev, false, now);
                    return UiAction::None;
                }
                Key::WordRight => {
                    let next = next_word_boundary(&ed.text, ed.cursor);
                    ed.set_cursor(next, false, now);
                    return UiAction::None;
                }
                Key::SelectWordLeft => {
                    let prev = prev_word_boundary(&ed.text, ed.cursor);
                    ed.set_cursor(prev, true, now);
                    return UiAction::None;
                }
                Key::SelectWordRight => {
                    let next = next_word_boundary(&ed.text, ed.cursor);
                    ed.set_cursor(next, true, now);
                    return UiAction::None;
                }
                Key::Home => {
                    ed.set_cursor(0, false, now);
                    return UiAction::None;
                }
                Key::End => {
                    let end = ed.text.len();
                    ed.set_cursor(end, false, now);
                    return UiAction::None;
                }
                Key::SelectHome => {
                    ed.set_cursor(0, true, now);
                    return UiAction::None;
                }
                Key::SelectEnd => {
                    let end = ed.text.len();
                    ed.set_cursor(end, true, now);
                    return UiAction::None;
                }
                Key::SelectAll => {
                    ed.anchor = 0;
                    ed.cursor = ed.text.len();
                    ed.caret_blink_at = now;
                    return UiAction::None;
                }
                Key::Paste => {
                    if let Some(clip) = clipboard {
                        ed.delete_selection();
                        for ch in clip.chars().take(128) {
                            if ch == '\r' || ch == '\n' {
                                continue;
                            }
                            Self::insert_char_filtered(ed, ch, now);
                        }
                        self.apply_live_hex_preview();
                    }
                    return UiAction::None;
                }
                Key::Copy => {
                    let text = ed.selected_text().to_owned();
                    let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
                    return UiAction::None;
                }
                Key::Cut => {
                    let text = ed.selected_text().to_owned();
                    let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
                    if !ed.delete_selection() {
                        ed.text.clear();
                        ed.cursor = 0;
                        ed.anchor = 0;
                    }
                    ed.caret_blink_at = now;
                    self.apply_live_hex_preview();
                    return UiAction::None;
                }
                Key::Tab | Key::BackTab => {
                    self.commit_edit();
                }
                _ => return UiAction::None,
            }
        }

        match key {
            Key::Escape => {
                if self.color_popup.is_some() {
                    self.color_popup = None;
                    UiAction::None
                } else if self.overlay != Overlay::None {
                    self.overlay = Overlay::None;
                    self.focus_idx = None;
                    UiAction::None
                } else {
                    UiAction::Hide
                }
            }
            Key::NextPage if self.overlay == Overlay::None => {
                let idx = Page::ALL
                    .iter()
                    .position(|&p| p == self.page)
                    .unwrap_or(0);
                self.by_keyboard = true;
                self.go(Page::ALL[(idx + 1) % Page::ALL.len()]);
                UiAction::None
            }
            Key::PreviousPage if self.overlay == Overlay::None => {
                let idx = Page::ALL
                    .iter()
                    .position(|&p| p == self.page)
                    .unwrap_or(0);
                self.by_keyboard = true;
                self.go(Page::ALL[(idx + Page::ALL.len() - 1) % Page::ALL.len()]);
                UiAction::None
            }
            Key::ScaleUp => {
                self.step_scale(1, now);
                UiAction::None
            }
            Key::ScaleDown => {
                self.step_scale(-1, now);
                UiAction::None
            }
            Key::ScaleReset => {
                self.settings.ui_scale = 100;
                self.set_notice("UI scale reset to 100%.", now);
                UiAction::None
            }
            Key::Screenshot => UiAction::CopyScreenshot,
            Key::Tab | Key::BackTab => {
                self.by_keyboard = true;
                let step = if key == Key::Tab { 1isize } else { -1 };
                self.focus_idx = Some(match self.focus_idx {
                    None => 0,
                    Some(i) => i.saturating_add_signed(step),
                });
                UiAction::None
            }
            _ => UiAction::None,
        }
    }

    pub fn step_scale(&mut self, delta: i32, now: Instant) -> bool {
        let next = crate::config::step_ui_scale(self.settings.ui_scale, delta);
        if next != self.settings.ui_scale {
            self.settings.ui_scale = next;
            self.set_notice(format!("UI scale {next}%"), now);
            true
        } else {
            false
        }
    }

    pub fn try_add_transfer(&mut self, now_utc: i64, now_inst: Instant) {
        if let Some(amt) = crate::billing::parse_amount(&self.pay_amount_draft)
            && amt > 0.0
        {
            self.billing.add_transfer(
                self.bill_year,
                self.bill_month,
                now_utc,
                amt,
                &self.pay_note_draft,
            );
            self.pay_amount_draft.clear();
            self.pay_note_draft.clear();
            self.billing_dirty = true;
            self.set_notice(
                format!("Added {} transfer from Family.", self.billing.currency.format(amt)),
                now_inst,
            );
        } else {
            self.set_notice("Enter a valid transfer amount first.", now_inst);
        }
    }

    /// Renders a complete Nyades Pulse Liquid Glass frame and returns any triggered `UiAction`.
    pub fn draw(
        &mut self,
        cv: &mut Canvas,
        snap: &DashboardSnapshot,
        inp: InputState,
        layered: bool,
        now_utc: i64,
    ) -> UiAction {
        if inp.pressed || inp.clicked {
            self.by_keyboard = false;
        }
        self.hover_input_this_frame = false;
        self.input_hit_this_frame = false;
        if self.overlay == Overlay::None {
            self.modal_offset = (0.0, 0.0);
            self.modal_drag_anchor = None;
            self.modal_backdrop_pressed = false;
            self.modal_backdrop_key = 0;
            self.modal_backdrop_pending_key = 0;
            self.modal_backdrop_reused = false;
            self.color_popup = None;
            self.color_popup_backdrop_pressed = false;
        }
        let p = Paint::from_theme(self.settings.theme, cv.accessibility, layered);
        let (wpx, hpx) = cv.size();
        let scale = cv.scale();
        let (lw, lh) = (wpx as f32 / scale, hpx as f32 / scale);

        // Advance Liquid Glass 2026 underdamped spring animator + elastic sidebar pill physics.
        let modal_open = self.overlay != Overlay::None;
        if !modal_open && inp.clicked {
            for page in Page::ALL {
                let cy = page.nav_y();
                if Rect::new(12.0, cy - 17.0, RAIL_W - 24.0, 34.0).contains(inp.mx, inp.my) {
                    self.go(page);
                    break;
                }
            }
        }
        let target_y = self.page.nav_y();
        let dt = inp
            .now
            .saturating_duration_since(self.lens_at)
            .as_secs_f32();
        self.lens_at = inp.now;
        anim_begin(dt, p.still);
        let lens_moving = integrate_spring(
            &mut self.lens_y,
            &mut self.lens_vel,
            target_y,
            dt,
            300.0,
            23.5,
            0.15,
            p.still,
        );
        if lens_moving {
            ANIM.with(|b| b.borrow_mut().active = true);
        }

        // Fill ONLY active planes & set shader uniforms (skipping unused content/surfaces in live desktop mode).
        let skip_desktop_planes = cv.live_desktop && !p.solid;
        let need_content = !skip_desktop_planes;
        let mut can_reuse_modal_bg = false;
        self.modal_backdrop_pending_key = 0;
        self.modal_backdrop_reused = false;
        if modal_open
            && skip_desktop_planes
            && self.color_popup.is_none()
            && self.modal_drag_anchor.is_none()
            && !lens_moving
            && !inp.pressed
        {
            let ov_tag = match self.overlay {
                Overlay::Appearance => 1u64,
                Overlay::Options => 2,
                Overlay::Updates => 3,
                Overlay::None => 0,
            };
            let settled = anim_peek(0x000a_1000 + ov_tag).is_some_and(|v| v >= 0.995);
            let k = modal_bg_fingerprint(self, p, snap, wpx, hpx, scale, cv.window_active, now_utc);
            self.modal_backdrop_pending_key = k;
            if settled && k != 0 && k == self.modal_backdrop_key && cv.overlay_bg.len() == wpx * hpx {
                can_reuse_modal_bg = true;
                self.modal_backdrop_reused = true;
            }
        } else if modal_open {
            self.modal_backdrop_key = 0;
        }
        let need_surfaces = !skip_desktop_planes || (modal_open && !can_reuse_modal_bg);
        cv.begin_frame(
            wpx as u32,
            hpx as u32,
            scale,
            p.bg,
            need_content,
            need_surfaces,
        );
        let ch = |c: u32, n: u32| ((c >> n) & 255) as f32 / 255.0;
        let over_chrome = cv.window_active
            && !p.still
            && self.overlay == Overlay::None
            && (inp.mx < RAIL_W || inp.my < HEADER_H);
        let gwk = snap.bucket(crate::antigravity::BucketId::GeminiWeekly);
        let cwk = snap.bucket(crate::antigravity::BucketId::ThirdPartyWeekly);
        let pill_text = if snap.sync.enabled && snap.sync.ok && !snap.sync.peers.is_empty() {
            let n = snap.sync.online_peers(now_utc) + 1;
            format!("Team · {n} online")
        } else if snap.connected {
            format!("{:.0}% · {:.0}%", gwk.remaining_pct, cwk.remaining_pct)
        } else {
            "Offline".into()
        };
        let toolbar_w = 186.0;
        let toolbar_x = lw - 102.0 - toolbar_w;
        let pill_w = (cv.measure(Font::Semibold, 13.0, &pill_text) + 34.0).clamp(108.0, 184.0);
        let pill_x = toolbar_x - pill_w - 12.0;

        cv.glass = [
            wpx as f32,
            hpx as f32,
            scale,
            if p.dark { 1.0 } else { 0.0 },
            if p.solid {
                1.0
            } else {
                f32::from(self.settings.theme.background_opacity) / 100.0
            },
            if cv.window_active { 1.0 } else { 0.0 },
            self.lens_y,
            if over_chrome {
                if inp.down { 1.0 } else { 0.62 }
            } else {
                0.0
            },
            ch(p.accent, 16),
            ch(p.accent, 8),
            ch(p.accent, 0),
            f32::from(self.settings.theme.background_blur) / 100.0,
            ch(p.edge, 16),
            ch(p.edge, 8),
            ch(p.edge, 0),
            if p.custom_border { 0.92 } else { 0.0 },
            RAIL_W,
            toolbar_x + toolbar_w * 0.5,
            toolbar_w * 0.5,
            inp.my,
            inp.mx,
            if p.solid { 1.0 } else { 0.0 },
            pill_x + pill_w * 0.5,
            pill_w * 0.5,
            f32::from(self.settings.theme.glass_refraction) / 100.0,
            f32::from(self.settings.theme.glass_dispersion) / 100.0,
            f32::from(self.settings.theme.glass_depth) / 100.0,
            0.0,
            0.0,
            ch(p.bg, 16),
            ch(p.bg, 8),
            ch(p.bg, 0),
        ];

        // Pass 1: Underlay ambient light + chart wash (only needed when HostBackdrop / solid fallback
        // renders `cv.content`; live desktop mode refracts the real Windows 11 desktop directly!).
        if need_content {
            if !p.solid {
                cv.ambient_wash(140.0, 120.0, 360.0, p.accent, if p.dark { 22 } else { 14 });
                cv.ambient_wash(
                    lw - 180.0,
                    lh - 120.0,
                    420.0,
                    p.family,
                    if p.dark { 18 } else { 11 },
                );
                cv.ambient_wash(lw * 0.55, 80.0, 300.0, p.accent, if p.dark { 12 } else { 8 });
            }
            if self.page == Page::Overview {
                overview::draw_underlay(cv, p, self, snap, now_utc);
            }
        }

        // Switch to split surface + crisp semantic ink pass.
        cv.begin_ink_layer(!p.solid);
        if modal_open && skip_desktop_planes && !can_reuse_modal_bg {
            if let Some(clip) = overlays::modal_backdrop_clip(self, lw, lh) {
                cv.set_surface_clip(clip);
            }
        }

        // Register primary architectural Liquid Glass chrome (floating sidebar rail + active liquid pill).
        let bg_inp = if modal_open {
            InputState {
                mx: -999.0,
                my: -999.0,
                pressed: false,
                down: false,
                clicked: false,
                wheel: 0.0,
                ctrl: false,
                now: inp.now,
            }
        } else {
            inp
        };

        let lens_speed = self.lens_vel.abs();
        let lens_motion = (lens_speed / 900.0).clamp(0.0, 1.0);
        let lens_stretch_y = (lens_speed * 0.014).min(15.0);
        let lens_pinch_x = lens_motion * 2.8;
        let blob_r = Rect::new(
            12.0 + lens_pinch_x * 0.5,
            self.lens_y - 17.0 - lens_stretch_y * 0.5,
            (RAIL_W - 24.0) - lens_pinch_x,
            34.0 + lens_stretch_y,
        );

        if p.solid {
            let rail_bg = p.sidebar;
            cv.rounded(Rect::new(0.0, 0.0, RAIL_W, lh), 8.0, rail_bg, 255);
            cv.rounded(
                blob_r,
                11.0,
                theme::blend(rail_bg, p.accent, if p.dark { 0.22 } else { 0.16 }),
                255,
            );
            cv.rounded(
                Rect::new(toolbar_x, 14.0, toolbar_w, 36.0),
                18.0,
                p.raised,
                255,
            );
            cv.ring_alpha(
                Rect::new(toolbar_x, 14.0, toolbar_w, 36.0),
                18.0,
                1.0,
                p.line,
                255,
            );
            cv.rounded(Rect::new(pill_x, 14.0, pill_w, 36.0), 18.0, p.raised, 255);
            cv.ring_alpha(
                Rect::new(pill_x, 14.0, pill_w, 36.0),
                18.0,
                1.0,
                p.line,
                255,
            );
        } else {
            let rail_tint = p.sidebar;
            let rail_r = Rect::new(0.0, 0.0, RAIL_W, lh);
            let rail_hov = anim_step(
                0x51de_ba01,
                if bg_inp.mx >= 0.0 && bg_inp.mx <= RAIL_W { 0.45 } else { 0.0 },
                14.0,
            );
            cv.push_glass(
                rail_r,
                8.0,
                GlassCorner::Squircle,
                GlassKind::Sidebar,
                0,
                rail_tint,
                0.42,
                rail_hov,
                0.0,
                0.0,
                1.0,
            );

            // Elastic Apple Liquid Glass 2026 pill elongates & becomes crystal-clear mid-glide!
            let blob_in = blob_r.contains(bg_inp.mx, bg_inp.my);
            let blob_hov = anim_step(0x51de_b10b, if blob_in { 1.0 } else { 0.0 }, 20.0);
            let blob_prs = anim_step(0x51de_b10c, if blob_in && bg_inp.down { 1.0 } else { 0.0 }, 30.0);
            let blob_tint = theme::blend(rail_tint, p.accent, if p.dark { 0.34 } else { 0.24 });
            cv.push_glass(
                blob_r.inflate(-1.0 * blob_prs),
                11.0,
                GlassCorner::Capsule,
                GlassKind::ActiveBlob,
                2,
                blob_tint,
                0.56 - 0.22 * lens_motion,
                blob_hov.max(0.95 * lens_motion),
                blob_prs,
                1.0,
                1.0 + 0.55 * lens_motion + 0.16 * blob_prs,
            );
        }

        let mut action = UiAction::None;

        // ── Sidebar Rail ──
        let rail_act = self.draw_sidebar(cv, p, snap, lh, bg_inp, now_utc);
        if rail_act != UiAction::None {
            action = rail_act;
        }

        // ── Top Free-Floating Header Bar ──
        let hdr_act = self.draw_header(
            cv,
            p,
            snap,
            lw,
            toolbar_x,
            toolbar_w,
            pill_x,
            pill_w,
            &pill_text,
            bg_inp,
        );
        if hdr_act != UiAction::None && action == UiAction::None {
            action = hdr_act;
        }

        // ── Workspace Content ──
        let content_rect = Rect::new(RAIL_W + 24.0, HEADER_H + 14.0, lw - RAIL_W - 48.0, lh - HEADER_H - 28.0);
        let page_act = match self.page {
            Page::Overview => overview::draw(cv, p, self, snap, content_rect, bg_inp, now_utc),
            Page::Chats => chats::draw(cv, p, self, snap, content_rect, bg_inp, now_utc),
            Page::Activity => activity::draw(cv, p, self, snap, content_rect, bg_inp, now_utc),
            Page::Team => team::draw(cv, p, self, snap, content_rect, bg_inp, now_utc),
            Page::Billing => billing_view::draw(cv, p, self, snap, content_rect, bg_inp, now_utc),
        };
        if page_act != UiAction::None && action == UiAction::None {
            action = page_act;
        }

        // Subtle toast banner at bottom-right if notice is active.
        if !self.notice.is_empty() && !modal_open {
            let tw = (cv.measure(Font::Semibold, 12.5, &self.notice) + 28.0).clamp(140.0, 480.0);
            let toast = Rect::new(lw - tw - 24.0, lh - 42.0, tw, 28.0);
            if p.solid {
                cv.rounded_ink(toast, 14.0, p.panel, 238);
                cv.ring_alpha(toast, 14.0, 1.0, p.accent, 180);
            } else {
                cv.push_glass(
                    toast,
                    14.0,
                    GlassCorner::Capsule,
                    GlassKind::Capsule,
                    3,
                    p.panel,
                    0.62,
                    0.0,
                    0.0,
                    1.0,
                    1.0,
                );
            }
            cv.text_clip(Font::Semibold, 12.5, toast, p.fg, &self.notice, true);
        }

        // ── Active Modal Overlay (Appearance / Options / Updates) ──
        self.modal_rect = None;
        if modal_open {
            let ov_act = overlays::draw(cv, p, self, snap, lw, lh, inp);
            if ov_act != UiAction::None {
                action = ov_act;
            }
        }

        // Clicking anywhere outside an active text field commits & unfocuses it immediately.
        if inp.pressed && !self.input_hit_this_frame && self.active_edit.is_some() {
            self.commit_edit();
        }

        // Release active drag states AFTER overlays, inputs, sliders & scrollbars have processed release
        if !inp.down {
            self.drag_slider = None;
            self.modal_drag_anchor = None;
            self.modal_backdrop_pressed = false;
            self.color_popup_backdrop_pressed = false;
            self.scroll_drag = None;
            if let Some(ed) = &mut self.active_edit {
                ed.drag_selecting = false;
            }
        }
        self.animating = anim_end();

        // Update hover cursor hints (I-beam strictly on inputs / text drag; Hand on clickable controls).
        self.last_hover_ibeam = self.hover_input_this_frame
            || self.active_edit.as_ref().is_some_and(|e| e.drag_selecting);
        self.last_hover_hand =
            !self.last_hover_ibeam && cv.controls.iter().any(|r| r.contains(inp.mx, inp.my));

        // Clamp keyboard focus index if active.
        if self.by_keyboard && !cv.controls.is_empty() {
            let idx = self.focus_idx.unwrap_or(0) % cv.controls.len();
            self.focus_idx = Some(idx);
            let fr = cv.controls[idx];
            cv.ring(fr.inflate(1.5), (fr.h * 0.35).min(12.0), 1.8, p.accent);
        }

        action
    }

    fn draw_sidebar(
        &mut self,
        cv: &mut Canvas,
        p: Paint,
        snap: &DashboardSnapshot,
        lh: f32,
        inp: InputState,
        now_utc: i64,
    ) -> UiAction {
        let mut act = UiAction::None;
        let ink = if p.dark { 0xf7_f7fa } else { 0x16_1820 };
        let muted = if p.dark { 0x9c_a0ad } else { 0x5c_6170 };

        // Brand mark + title (top-left of floating sidebar)
        draw_brand_mark(cv, 22.0, 21.0, p.accent, p.family);
        cv.text(Font::Semibold, 16.5, 50.0, 21.0, ink, "Quota Watch");

        // Section headings
        cv.text(Font::Semibold, 11.5, 22.0, 68.0, muted, "MONITOR");
        cv.text(Font::Semibold, 11.5, 22.0, 218.0, muted, "SHARING");

        // Unified gliding Liquid Glass hover pill across inactive nav items
        let mut hov_inactive_y = None;
        for page in Page::ALL {
            let cy = page.nav_y();
            let r = Rect::new(12.0, cy - 17.0, RAIL_W - 24.0, 34.0);
            if r.contains(inp.mx, inp.my) && self.page != page {
                hov_inactive_y = Some(cy);
                break;
            }
        }
        let prev_hov_vis = ANIM.with(|b| {
            b.borrow()
                .entries
                .iter()
                .find(|e| e.0 == 0x51de_4001)
                .map_or(0.0, |e| e.1)
        });
        let hov_vis = anim_step(
            0x51de_4001,
            if hov_inactive_y.is_some() { 1.0 } else { 0.0 },
            22.0,
        );
        let hov_pt = anim_step(
            0x51de_4003,
            if hov_inactive_y.is_some() && inp.down { 1.0 } else { 0.0 },
            32.0,
        );
        let hov_target = hov_inactive_y
            .or_else(|| spring_peek(0x51de_4002))
            .unwrap_or(self.page.nav_y());
        let (hov_y, hov_vel) = spring_step_px(
            0x51de_4002,
            hov_target,
            360.0,
            27.0,
            hov_inactive_y.is_some() && prev_hov_vis <= 0.02,
        );
        if hov_vis > 0.01 {
            let h_stretch = (hov_vel.abs() * 0.008).min(7.0);
            let hr = Rect::new(
                12.0,
                hov_y - 17.0 - h_stretch * 0.5,
                RAIL_W - 24.0,
                34.0 + h_stretch,
            )
            .inflate(-0.8 * hov_pt);
            if p.solid {
                cv.rounded(hr, 10.0, ink, ((15.0 + 17.0 * hov_pt) * hov_vis) as u8);
            } else {
                cv.push_glass(
                    hr,
                    10.0,
                    GlassCorner::Squircle,
                    GlassKind::Button,
                    1,
                    p.raised,
                    0.34 * hov_vis,
                    hov_vis,
                    hov_pt,
                    0.0,
                    0.85 + 0.14 * hov_pt,
                );
            }
        }

        for page in Page::ALL {
            let cy = page.nav_y();
            let r = Rect::new(12.0, cy - 17.0, RAIL_W - 24.0, 34.0);
            cv.register(r);
            let hover = r.contains(inp.mx, inp.my);
            let prox = 1.0 - ((cy - self.lens_y).abs() / 34.0).clamp(0.0, 1.0);
            let icon_col = theme::blend(
                theme::blend(muted, ink, 0.25),
                theme::blend(p.accent, ink, 0.22),
                prox,
            );
            draw_nav_icon(cv, page, 24.0, cy - 8.5, icon_col);
            cv.text_clip(
                if prox > 0.5 {
                    Font::Semibold
                } else {
                    Font::Regular
                },
                14.0,
                Rect::new(50.0, cy - 12.0, 134.0, 24.0),
                ink,
                page.label(),
                false,
            );
            // Truthful live status badges on nav rows
            if page == Page::Chats && snap.chat_telemetry.active_misses_now > 0 {
                cv.dot(RAIL_W - 24.0, cy, 3.3, p.err);
            } else if page == Page::Team && snap.sync.enabled {
                cv.dot(
                    RAIL_W - 24.0,
                    cy,
                    3.3,
                    if snap.sync.ok { p.ok } else { p.warn },
                );
            }
            if hover && inp.clicked {
                self.go(page);
            }
        }

        // Compact single-row rail footer: dot + Antigravity + right-aligned version/sync status
        let sep_y = lh - 74.0;
        cv.fill_ink(Rect::new(18.0, sep_y, RAIL_W - 36.0, 1.0), ink, 34);

        let status_dot = if snap.connected { p.ok } else { p.warn };
        cv.dot(26.0, sep_y + 19.0, 3.6, status_dot);
        cv.text_clip(
            Font::Semibold,
            13.0,
            Rect::new(36.0, sep_y + 8.0, 92.0, 22.0),
            ink,
            if snap.connected { "Antigravity" } else { "Waiting…" },
            false,
        );
        let sub = if snap.sync.enabled && snap.sync.ok {
            let n = snap.sync.online_peers(now_utc) + 1;
            format!("{n} PC{} live", if n == 1 { "" } else { "s" })
        } else if snap.connected {
            snap.ls_version.clone()
        } else {
            "Offline".into()
        };
        cv.text_right(Font::Regular, 11.5, RAIL_W - 18.0, sep_y + 12.0, muted, &sub);

        // GitHub link + Version / Update pill (with Liquid Glass 2026 spring animations)
        let gh_r = Rect::new(16.0, lh - 36.0, 92.0, 26.0);
        cv.register(gh_r);
        let gh_hov = gh_r.contains(inp.mx, inp.my);
        let gh_ht = anim_step(0x51de_f001, if gh_hov { 1.0 } else { 0.0 }, 22.0);
        let gh_pt = anim_step(0x51de_f002, if gh_hov && inp.down { 1.0 } else { 0.0 }, 34.0);
        let gh_draw = gh_r.inflate(-0.8 * gh_pt);
        if gh_ht > 0.01 {
            if p.solid {
                cv.rounded_ink(gh_draw, 8.0, ink, ((16.0 + 18.0 * gh_pt) * gh_ht) as u8);
            } else {
                cv.push_glass(
                    gh_draw,
                    8.0,
                    GlassCorner::Squircle,
                    GlassKind::Button,
                    1,
                    p.raised,
                    0.36 * gh_ht,
                    gh_ht,
                    gh_pt,
                    0.0,
                    0.82,
                );
            }
        }
        cv.text_clip(
            if gh_hov { Font::Semibold } else { Font::Regular },
            12.0,
            gh_draw,
            if gh_hov { ink } else { muted },
            "GitHub ↗",
            true,
        );
        if gh_hov && inp.clicked {
            act = UiAction::OpenGitHub;
        }

        let ver_r = Rect::new(112.0, lh - 36.0, 100.0, 26.0);
        cv.register(ver_r);
        let ver_hov = ver_r.contains(inp.mx, inp.my);
        let ver_ht = anim_step(0x51de_f003, if ver_hov { 1.0 } else { 0.0 }, 22.0);
        let ver_pt = anim_step(0x51de_f004, if ver_hov && inp.down { 1.0 } else { 0.0 }, 34.0);
        let ver_draw = ver_r.inflate(-0.8 * ver_pt);
        let has_update = snap.update.available().is_some();
        if has_update {
            cv.rounded_ink(
                ver_draw,
                8.0,
                p.accent,
                (36.0 + 28.0 * ver_ht + 16.0 * ver_pt) as u8,
            );
        } else if ver_ht > 0.01 {
            if p.solid {
                cv.rounded_ink(ver_draw, 8.0, ink, ((16.0 + 18.0 * ver_pt) * ver_ht) as u8);
            } else {
                cv.push_glass(
                    ver_draw,
                    8.0,
                    GlassCorner::Squircle,
                    GlassKind::Button,
                    1,
                    p.raised,
                    0.36 * ver_ht,
                    ver_ht,
                    ver_pt,
                    0.0,
                    0.82,
                );
            }
        }
        let ver_label = if let Some(offer) = snap.update.available() {
            format!("v{} ↑", offer.version)
        } else {
            format!("v{}", crate::updater::VERSION)
        };
        cv.text_clip(
            if has_update || ver_hov {
                Font::Semibold
            } else {
                Font::Regular
            },
            12.0,
            ver_r,
            if has_update {
                p.accent
            } else if ver_hov {
                ink
            } else {
                muted
            },
            &ver_label,
            true,
        );
        if ver_hov && inp.clicked {
            self.commit_edit();
            self.overlay = Overlay::Updates;
        }

        act
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_header(
        &mut self,
        cv: &mut Canvas,
        p: Paint,
        snap: &DashboardSnapshot,
        lw: f32,
        toolbar_x: f32,
        toolbar_w: f32,
        pill_x: f32,
        pill_w: f32,
        pill_text: &str,
        inp: InputState,
    ) -> UiAction {
        let mut act = UiAction::None;
        let ink = if p.dark { 0xf7_f7fa } else { 0x16_1820 };

        // Free-floating page title + crisp hairline scroll divider (Nyades Pulse exact chrome)
        cv.text(Font::Semibold, 22.0, RAIL_W + 24.0, 19.0, ink, self.page.title());
        cv.fill_ink(
            Rect::new(RAIL_W, HEADER_H, lw - RAIL_W, 1.0),
            ink,
            if p.solid { 36 } else { 24 },
        );

        let start_ctrl = cv.controls.len();

        // Context status pill (shows compact live weekly % or synced PCs)
        let cap_tint = p.raised;
        let pill_r = Rect::new(pill_x, 14.0, pill_w, 36.0);
        cv.register(pill_r);
        let pill_hov = pill_r.contains(inp.mx, inp.my);
        let pill_ht = anim_step(0xca01, if pill_hov { 1.0 } else { 0.0 }, 20.0);
        let pill_pt = anim_step(0xca02, if pill_hov && inp.down { 1.0 } else { 0.0 }, 32.0);
        if !p.solid {
            cv.push_glass(
                pill_r.inflate(-1.0 * pill_pt),
                18.0,
                GlassCorner::Capsule,
                GlassKind::Capsule,
                1,
                cap_tint,
                0.38,
                pill_ht,
                pill_pt,
                0.0,
                1.0 + 0.14 * pill_pt,
            );
        } else if pill_ht > 0.01 {
            cv.rounded_ink(pill_r, 18.0, ink, ((15.0 + 17.0 * pill_pt) * pill_ht) as u8);
        }
        cv.text_clip(Font::Semibold, 13.0, pill_r, ink, pill_text, true);
        if pill_hov && inp.clicked {
            self.go(if snap.sync.enabled {
                Page::Team
            } else {
                Page::Overview
            });
        }

        // Floating toolbar capsule: Options | Appearance
        let toolbar_r = Rect::new(toolbar_x, 14.0, toolbar_w, 36.0);
        let tb_hov = toolbar_r.contains(inp.mx, inp.my);
        let tb_ht = anim_step(0xca03, if tb_hov { 1.0 } else { 0.0 }, 18.0);
        let tb_pt = anim_step(0xca04, if tb_hov && inp.down { 1.0 } else { 0.0 }, 30.0);
        if !p.solid {
            cv.push_glass(
                toolbar_r,
                18.0,
                GlassCorner::Capsule,
                GlassKind::Capsule,
                1,
                cap_tint,
                0.40,
                tb_ht,
                tb_pt,
                0.0,
                1.0 + 0.1 * tb_pt,
            );
        }
        let opt_w = 82.0;
        let opt_r = Rect::new(toolbar_x, 14.0, opt_w, 36.0);
        let app_r = Rect::new(toolbar_x + opt_w, 14.0, toolbar_w - opt_w, 36.0);
        cv.fill_ink(Rect::new(toolbar_x + opt_w, 22.0, 1.0, 20.0), ink, 36);

        // Unified gliding Liquid Glass hover pill between Options <-> Appearance
        let tb_items = [(opt_r, "Options", Overlay::Options), (app_r, "Appearance", Overlay::Appearance)];
        let hovered_half = tb_items.iter().find(|(r, _, _)| r.contains(inp.mx, inp.my)).map(|(r, _, _)| *r);
        let prev_tb_vis = ANIM.with(|b| {
            b.borrow()
                .entries
                .iter()
                .find(|e| e.0 == 0xca10)
                .map_or(0.0, |e| e.1)
        });
        let tb_vis = anim_step(0xca10, if hovered_half.is_some() { 1.0 } else { 0.0 }, 22.0);
        let tb_prs = anim_step(0xca13, if hovered_half.is_some() && inp.down { 1.0 } else { 0.0 }, 32.0);
        let snap_tb = hovered_half.is_some() && prev_tb_vis <= 0.02;
        let tgt_x = hovered_half.map(|r| r.x).or_else(|| spring_peek(0xca11)).unwrap_or(opt_r.x);
        let tgt_w = hovered_half.map(|r| r.w).or_else(|| spring_peek(0xca12)).unwrap_or(opt_r.w);
        let (hx, hvx) = spring_step_px(0xca11, tgt_x, 380.0, 27.0, snap_tb);
        let (hw, _) = spring_step_px(0xca12, tgt_w, 380.0, 27.0, snap_tb);
        if tb_vis > 0.01 {
            let stretch = (hvx.abs() * 0.008).min(8.0);
            let min_x = toolbar_x + 2.0;
            let max_r = toolbar_x + toolbar_w - 2.0;
            let x0 = (hx + 2.0 - stretch * 0.5).clamp(min_x, max_r - 24.0);
            let x1 = (hx + hw - 2.0 + stretch * 0.5).clamp(x0 + 24.0, max_r);
            let pill_draw = Rect::new(x0, 16.0, x1 - x0, 32.0).inflate(-0.8 * tb_prs);
            if p.solid {
                cv.rounded_ink(pill_draw, 16.0, ink, ((16.0 + 18.0 * tb_prs) * tb_vis) as u8);
            } else {
                let motion = (hvx.abs() / 600.0).clamp(0.0, 1.0);
                cv.push_glass(
                    pill_draw,
                    16.0,
                    GlassCorner::Capsule,
                    GlassKind::ActiveBlob,
                    2,
                    theme::blend(cap_tint, p.accent, 0.25),
                    (0.42 - 0.10 * motion) * tb_vis,
                    tb_vis,
                    tb_prs,
                    0.65 * tb_vis,
                    0.82 + 0.30 * motion + 0.16 * tb_prs,
                );
            }
        }

        for (r, label, target) in tb_items {
            cv.register(r);
            let hov = r.contains(inp.mx, inp.my);
            cv.text_clip(
                if hov { Font::Semibold } else { Font::Regular },
                13.5,
                r,
                ink,
                label,
                true,
            );
            if hov && inp.clicked {
                self.commit_edit();
                self.overlay = target;
            }
        }
        if snap.update.available().is_some() {
            cv.dot(opt_r.x + opt_r.w - 9.0, opt_r.y + 10.0, 3.0, p.accent);
        }

        // Frameless Minimize (—) & Close-to-tray (×) buttons
        let min_r = Rect::new(lw - 88.0, 14.0, 36.0, 36.0);
        let close_r = Rect::new(lw - 46.0, 14.0, 36.0, 36.0);
        for (i, (r, is_close)) in [(min_r, false), (close_r, true)].into_iter().enumerate() {
            cv.register(r);
            let hov = r.contains(inp.mx, inp.my);
            let ht = anim_step(0xca30 + i as u64, if hov { 1.0 } else { 0.0 }, 22.0);
            let pt = anim_step(0xca40 + i as u64, if hov && inp.down { 1.0 } else { 0.0 }, 34.0);
            if ht > 0.01 {
                if p.solid {
                    cv.rounded_ink(
                        r,
                        12.0,
                        if is_close { p.err } else { ink },
                        if is_close {
                            ((185.0 + 35.0 * pt) * ht) as u8
                        } else {
                            ((20.0 + 16.0 * pt) * ht) as u8
                        },
                    );
                } else {
                    cv.push_glass(
                        r.inflate(-1.1 * pt),
                        12.0,
                        GlassCorner::Squircle,
                        if is_close { GlassKind::PrimaryBtn } else { GlassKind::Button },
                        2,
                        if is_close { p.err } else { cap_tint },
                        if is_close { 0.90 * ht } else { 0.45 * ht },
                        ht,
                        pt,
                        if is_close { ht } else { 0.0 },
                        0.82 + 0.16 * pt,
                    );
                }
            }
            let cx = r.x + 18.0;
            let cy = r.y + 18.0;
            let stroke_col = if is_close && hov { 0xffffff } else { ink };
            if is_close {
                cv.line(cx - 5.0, cy - 5.0, cx + 5.0, cy + 5.0, 1.5, stroke_col);
                cv.line(cx + 5.0, cy - 5.0, cx - 5.0, cy + 5.0, 1.5, stroke_col);
            } else {
                cv.line(cx - 5.5, cy, cx + 5.5, cy, 1.5, stroke_col);
            }
            if hov && inp.clicked {
                act = if is_close {
                    if self.settings.close_to_tray {
                        UiAction::Hide
                    } else {
                        UiAction::Quit
                    }
                } else {
                    UiAction::Minimize
                };
            }
        }

        self.header_controls = cv.controls[start_ctrl..].to_vec();
        if inp.pressed
            && inp.my >= 0.0
            && inp.my < HEADER_H
            && !self.header_controls.iter().any(|r| r.contains(inp.mx, inp.my))
        {
            act = UiAction::DragWindow;
        }
        act
    }
}

// ── Shared Liquid Glass 2026 Widgets (Spring Animations + 8 Color Groups) ────────

#[allow(clippy::too_many_arguments)]
fn modal_bg_fingerprint(
    ui: &UiState,
    p: Paint,
    snap: &DashboardSnapshot,
    wpx: usize,
    hpx: usize,
    scale: f32,
    window_active: bool,
    now_utc: i64,
) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |v: u64| {
        h = (h ^ v).wrapping_mul(0x94d0_49bb_1331_11eb) ^ (h >> 29);
    };
    mix(ui.page as u64);
    mix(ui.overlay as u64);
    mix((wpx as u64) | ((hpx as u64) << 32));
    mix(u64::from(scale.to_bits()) | (u64::from(window_active) << 32));
    mix(u64::from(p.bg) | (u64::from(p.panel) << 32));
    mix(u64::from(p.sidebar) | (u64::from(p.raised) << 32));
    mix(u64::from(p.fg) | (u64::from(p.muted) << 32));
    mix(u64::from(p.accent) | (u64::from(p.family) << 32));
    mix(u64::from(p.line) | (u64::from(p.edge) << 32));
    mix(u64::from(p.dark) | (u64::from(p.solid) << 1) | (u64::from(ui.settings.theme.background_opacity) << 8));
    mix(
        (ui.settings.group as u64)
            | ((ui.settings.chart_mode as u64) << 4)
            | ((ui.settings.range as u64) << 8)
            | ((ui.settings.chat_sort as u64) << 12)
            | (u64::from(ui.settings.chat_sort_asc) << 16),
    );
    mix(u64::from(ui.modal_offset.0.to_bits()) | (u64::from(ui.modal_offset.1.to_bits()) << 32));
    mix(u64::from(ui.chats_scroll.to_bits()) | (u64::from(ui.activity_scroll.to_bits()) << 32));
    mix((ui.bill_year as u64) | ((ui.bill_month as u64) << 16) | ((ui.bill_scope as u64) << 24));
    mix((now_utc / 60) as u64);
    mix(snap.updated_at as u64);
    mix(u64::from(snap.connected) | ((snap.events.len() as u64) << 8) | ((snap.timeline.len() as u64) << 32));
    for b in &snap.buckets {
        mix(b.remaining_pct.to_bits());
        mix(b.you_pct.to_bits() ^ b.family_pct.to_bits().rotate_left(17));
        mix(b.reset_ts.unwrap_or(0) as u64);
    }
    mix(snap.chat_telemetry.total_fresh ^ snap.chat_telemetry.total_cache.rotate_left(13));
    mix((snap.chat_telemetry.total_misses as u64) | ((snap.sync.peers.len() as u64) << 16) | (u64::from(snap.sync.ok) << 32));
    h | 1
}

pub fn draw_card(cv: &mut Canvas, p: Paint, r: Rect) {
    let bg = if p.dark {
        theme::blend(p.panel, p.fg, 0.025)
    } else {
        p.panel
    };
    let hov_now = r.contains(cv.glass[20], cv.glass[19]);
    let ht = anim_step(anim_key(0xc001, r), if hov_now { 0.36 } else { 0.0 }, 12.0);
    cv.rounded(r, 16.0, bg, 255);
    if p.solid {
        cv.ring_alpha(r, 16.0, 1.0, p.line, 255);
    } else {
        cv.push_glass(
            r,
            16.0,
            GlassCorner::Squircle,
            GlassKind::Card,
            1,
            bg,
            0.46,
            ht,
            0.0,
            0.0,
            1.0 + 0.04 * ht,
        );
    }
}

pub fn draw_btn(
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    label: &str,
    primary: bool,
    danger: bool,
    inp: InputState,
) -> bool {
    cv.register(r);
    let hover = r.contains(inp.mx, inp.my);
    let ht = anim_step(anim_key(0xb001, r), if hover { 1.0 } else { 0.0 }, 20.0);
    let pt = anim_step(anim_key(0xb002, r), if hover && inp.down { 1.0 } else { 0.0 }, 34.0);

    let base_fill = if danger {
        p.err
    } else if primary {
        p.accent
    } else {
        p.raised
    };
    let fill = theme::blend(base_fill, p.fg, (if primary || danger { 0.14 } else { 0.10 }) * ht);
    let part = r.inflate(-1.35 * pt + 0.35 * ht * (1.0 - pt));
    let rad = (part.h * 0.45).min(16.0);
    if p.solid {
        if primary || danger {
            cv.rounded_ink(part, rad, fill, 255);
        } else {
            cv.rounded(part, rad, fill, 255);
            cv.ring_alpha(part, rad, 1.0, p.edge, (140.0 + 85.0 * ht) as u8);
        }
    } else {
        cv.rounded(part, rad, fill, 255);
        cv.push_glass(
            part,
            rad,
            GlassCorner::Capsule,
            if primary || danger {
                GlassKind::PrimaryBtn
            } else {
                GlassKind::Button
            },
            2,
            fill,
            if primary || danger { 0.88 } else { 0.46 },
            ht,
            pt,
            if primary || danger { 1.0 } else { 0.0 },
            0.90 + 0.12 * ht + 0.22 * pt,
        );
    }
    let col = if primary || danger {
        theme::ink(fill)
    } else {
        theme::legible(p.fg, &[fill])
    };
    cv.text_clip(
        if primary || danger || hover {
            Font::Semibold
        } else {
            Font::Regular
        },
        if r.h <= 28.0 { 12.5 } else { 13.5 },
        part,
        col,
        label,
        true,
    );
    hover && inp.clicked
}

pub fn draw_toggle(
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    label: &str,
    on: bool,
    inp: InputState,
) -> bool {
    cv.register(r);
    let hover = r.contains(inp.mx, inp.my);
    let clicked = hover && inp.clicked;
    let eff_on = if clicked { !on } else { on };
    let sw_w = 40.0;
    let sw_h = 22.0;
    let sw = Rect::new(r.x + r.w - sw_w, r.y + (r.h - sw_h) * 0.5, sw_w, sw_h);
    let (tt_raw, vel) = spring_step(
        anim_key(0x7001, r),
        if eff_on { 1.0 } else { 0.0 },
        380.0,
        26.0,
    );
    let tt = tt_raw.clamp(0.0, 1.0);
    let ht = anim_step(anim_key(0x7002, r), if hover { 1.0 } else { 0.0 }, 20.0);
    let pt = anim_step(anim_key(0x7003, r), if hover && inp.down { 1.0 } else { 0.0 }, 34.0);

    let off_col = theme::blend(p.raised, p.fg, 0.24 + 0.12 * ht);
    let base = theme::blend(off_col, p.accent, tt);
    cv.text_clip(
        Font::Semibold,
        13.5,
        Rect::new(r.x, r.y, (r.w - sw_w - 8.0).max(20.0), r.h),
        if eff_on || hover { p.fg } else { p.muted },
        label,
        false,
    );
    let sw_draw = sw.inflate(-0.6 * pt);
    if p.solid {
        cv.rounded_ink(sw_draw, sw_draw.h * 0.5, base, 255);
    } else {
        cv.push_glass(
            sw_draw,
            sw_draw.h * 0.5,
            GlassCorner::Capsule,
            if tt > 0.5 {
                GlassKind::PrimaryBtn
            } else {
                GlassKind::Toggle
            },
            2,
            base,
            0.52 + 0.34 * tt,
            ht,
            pt,
            tt,
            0.78 + 0.18 * pt,
        );
    }
    // Signature Apple Liquid Glass 2026 crystal-droplet thumb stretches & liquefies mid-glide!
    let speed = vel.abs();
    let motion = (speed / 7.5).clamp(0.0, 1.0);
    let travel = sw_w - sw_h;
    let kx = sw.x + sw_h * 0.5 + travel * tt_raw;
    let ky = sw.y + sw_h * 0.5;
    let stretch = (speed * 1.15).min(8.5) + 3.2 * pt;
    let kw = 16.8 + stretch;
    let kh = 16.8 + 1.2 * motion + 1.0 * pt;
    let knob = Rect::new(
        (kx - kw * 0.5).clamp(sw.x + 2.2, sw.x + sw.w - kw - 2.2),
        ky - kh * 0.5,
        kw,
        kh,
    );
    let crystal = motion.max(pt);
    if crystal > 0.08 && !p.solid {
        let halo = knob.inflate(1.6 * crystal);
        cv.push_glass(
            halo,
            halo.h * 0.5,
            GlassCorner::Capsule,
            GlassKind::ActiveBlob,
            3,
            0xff_ffff,
            0.22 * crystal,
            1.0,
            pt,
            1.0,
            1.20 + 0.25 * motion,
        );
    }
    let core_a = if p.solid {
        255u8
    } else {
        (255.0 - 95.0 * motion.max(pt * 0.65)).round().clamp(145.0, 255.0) as u8
    };
    cv.rounded_ink(knob, kh * 0.5, 0xffffff, core_a);
    clicked
}

pub fn draw_segment(
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    labels: &[&str],
    current: usize,
    inp: InputState,
) -> Option<usize> {
    let count = labels.len().max(1);
    let pad = 3.0;
    let cell_w = (r.w - pad * 2.0) / count as f32;

    // Detect click FIRST so the Liquid Glass spring accelerates on the exact click frame (0ms lag).
    let mut picked = None;
    for i in 0..count {
        let item = Rect::new(r.x + pad + cell_w * i as f32, r.y + pad, cell_w, r.h - pad * 2.0);
        cv.register(item);
        if item.contains(inp.mx, inp.my) && inp.clicked {
            picked = Some(i);
        }
    }
    let eff_current = picked.unwrap_or(current);
    let has_active = eff_current < count;

    let track = theme::blend(p.raised, p.panel, if p.dark { 0.45 } else { 0.35 });
    let tr_ht = anim_step(
        anim_key(0x5e01, r),
        if r.contains(inp.mx, inp.my) { 0.55 } else { 0.0 },
        16.0,
    );
    cv.rounded(r, 10.0, track, 255);
    if !p.solid {
        cv.push_glass(
            r,
            10.0,
            GlassCorner::Squircle,
            GlassKind::Segment,
            2,
            track,
            0.40,
            tr_ht,
            0.0,
            0.0,
            0.85,
        );
    }

    let slide_key = anim_key(0x5e02, r);
    let vis_key = anim_key(0x5e04, r);
    let prev_vis = ANIM.with(|b| {
        b.borrow()
            .entries
            .iter()
            .find(|e| e.0 == vis_key)
            .map_or(if has_active { 1.0 } else { 0.0 }, |e| e.1)
    });
    let pill_vis = anim_step(vis_key, if has_active { 1.0 } else { 0.0 }, 24.0);
    let target_idx = if has_active {
        eff_current as f32
    } else {
        spring_peek(slide_key).unwrap_or(0.0)
    };
    let (slide_idx, vel) = spring_step_snap(
        slide_key,
        target_idx,
        330.0,
        24.5,
        has_active && prev_vis <= 0.02,
    );

    let active_fill = if p.dark {
        theme::blend(p.raised, p.fg, 0.16)
    } else {
        0xffffff
    };

    if pill_vis > 0.01 {
        let speed = vel.abs();
        let motion = (speed / 9.0).clamp(0.0, 1.0);
        let stretch_x = (speed * 2.2).min(cell_w * 0.34);
        let swell_y = motion * 2.2;
        let raw_x = r.x + pad + cell_w * slide_idx - stretch_x * 0.5;
        let raw_w = cell_w + stretch_x;
        let min_x = r.x + 1.0;
        let max_right = r.x + r.w - 1.0;
        let x0 = raw_x.clamp(min_x, (max_right - 12.0).max(min_x));
        let x1 = (raw_x + raw_w).clamp(x0 + 12.0, max_right);
        let active_pill = Rect::new(
            x0,
            r.y + pad - swell_y * 0.5,
            x1 - x0,
            r.h - pad * 2.0 + swell_y,
        );
        let ap_hov = active_pill.contains(inp.mx, inp.my);
        let ap_pt = anim_step(
            anim_key(0x5e03, r),
            if ap_hov && inp.down { 1.0 } else { 0.0 },
            32.0,
        );
        let ap_draw = active_pill.inflate(-0.8 * ap_pt);
        if p.solid {
            cv.rounded_ink(ap_draw, 7.5, active_fill, (255.0 * pill_vis) as u8);
        } else {
            cv.push_glass(
                ap_draw,
                7.5,
                GlassCorner::Squircle,
                GlassKind::ActiveBlob,
                2,
                theme::blend(active_fill, p.accent, if p.dark { 0.22 } else { 0.12 }),
                (0.62 - 0.18 * motion) * pill_vis,
                (if ap_hov { 0.85_f32 } else { 0.25_f32 }).max(0.95 * motion) * pill_vis,
                ap_pt,
                pill_vis,
                0.86 + 0.52 * motion + 0.18 * ap_pt,
            );
        }
        cv.rounded_ink(
            Rect::new(
                ap_draw.x + ap_draw.w * 0.34,
                ap_draw.y + ap_draw.h - 2.4,
                ap_draw.w * 0.32,
                1.8,
            ),
            0.9,
            theme::legible(p.accent, &[active_fill]),
            (255.0 * pill_vis) as u8,
        );
    }

    for (i, &lbl) in labels.iter().enumerate() {
        let item = Rect::new(r.x + pad + cell_w * i as f32, r.y + pad, cell_w, r.h - pad * 2.0);
        let hov = item.contains(inp.mx, inp.my);
        let active = has_active && i == eff_current;
        let prox = if has_active {
            (1.0 - (i as f32 - slide_idx).abs()).clamp(0.0, 1.0) * pill_vis
        } else {
            0.0
        };
        let ht = anim_step(
            anim_key(0x5e10 + i as u64, r),
            if hov && !active { 1.0 } else { 0.0 },
            22.0,
        );
        if ht > 0.01 && !active {
            let hfill = theme::blend(track, p.fg, 0.09);
            if p.solid {
                cv.rounded_ink(item, 7.5, hfill, (200.0 * ht) as u8);
            } else {
                cv.push_glass(
                    item,
                    7.5,
                    GlassCorner::Squircle,
                    GlassKind::Button,
                    2,
                    hfill,
                    0.32 * ht,
                    ht,
                    if hov && inp.down { 1.0 } else { 0.0 },
                    0.0,
                    0.75,
                );
            }
        }
        let col_idle = theme::legible(p.fg, &[track]);
        let col_act = theme::legible(p.fg, &[active_fill]);
        let col = theme::blend(col_idle, col_act, prox);
        cv.text_clip(
            if prox > 0.5 {
                Font::Semibold
            } else {
                Font::Regular
            },
            if r.h <= 28.0 { 12.0 } else { 13.0 },
            item,
            col,
            lbl,
            true,
        );
    }
    picked
}

#[allow(clippy::too_many_arguments)]
pub fn draw_slider(
    ui: &mut UiState,
    cv: &mut Canvas,
    p: Paint,
    id: &'static str,
    r: Rect,
    label: &str,
    value_text: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    inp: InputState,
) -> bool {
    cv.register(r);
    let hov = r.contains(inp.mx, inp.my);
    let active = ui.drag_slider == Some(id);
    let ht = anim_step(anim_key(0x5101, r), if hov || active { 1.0 } else { 0.0 }, 22.0);
    let pt = anim_step(anim_key(0x5102, r), if active { 1.0 } else { 0.0 }, 32.0);
    let track_y = r.y + r.h - 10.0;
    let track = Rect::new(r.x, track_y, r.w, 6.0);
    cv.text(Font::Semibold, 12.5, r.x, r.y + 1.0, p.fg, label);
    if !value_text.is_empty() {
        cv.text_right(
            Font::Semibold,
            12.5,
            r.x + r.w,
            r.y + 1.0,
            theme::blend(p.accent, p.fg, 0.28),
            value_text,
        );
    }
    let t = ((*value - min) / (max - min).max(1e-5)).clamp(0.0, 1.0);
    let bg_track = theme::blend(p.panel, p.fg, if p.dark { 0.16 } else { 0.14 });
    cv.rounded_ink(track, 3.0, bg_track, 255);
    let fill_w = (track.w * t).max(6.0);
    cv.rounded_ink(Rect::new(track.x, track.y, fill_w, track.h), 3.0, p.accent, 255);
    let kx = track.x + track.w * t;
    let ky = track.y + track.h * 0.5;
    let kr = 6.2 + 1.4 * ht + 1.4 * pt;
    // Liquid Glass 2026 crystal droplet thumb expands into a magnifying capsule on drag!
    if pt > 0.05 && !p.solid {
        let lens_r = Rect::new(kx - kr * 1.45, ky - kr * 1.05, kr * 2.9, kr * 2.1);
        cv.push_glass(
            lens_r,
            kr * 1.05,
            GlassCorner::Capsule,
            GlassKind::ActiveBlob,
            3,
            0xffffff,
            0.22 * pt,
            1.0,
            pt,
            1.0,
            1.15,
        );
    }
    cv.dot(kx, ky, kr, 0xffffff);
    cv.ring(
        Rect::new(kx - kr, ky - kr, kr * 2.0, kr * 2.0),
        kr,
        1.4 + 0.4 * pt,
        p.accent,
    );

    if inp.pressed && hov {
        ui.drag_slider = Some(id);
    }
    if inp.down && ui.drag_slider == Some(id) {
        let frac = ((inp.mx - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
        let next = min + (max - min) * frac;
        if (next - *value).abs() > 1e-4 {
            *value = next;
            return true;
        }
    }
    false
}

/// Interactive, grabbable Liquid Glass scrollbar with generous 18px hit strip, thumb drag,
/// track jump-to-click, and smooth spring width expansion on hover/drag.
#[allow(clippy::too_many_arguments)]
pub fn draw_scrollbar(
    ui: &mut UiState,
    cv: &mut Canvas,
    p: Paint,
    id: &'static str,
    track: Rect,
    scroll: &mut f32,
    visible_items: usize,
    total_items: usize,
    inp: InputState,
) {
    if total_items <= visible_items || track.h < 20.0 {
        *scroll = 0.0;
        return;
    }
    let max_scroll = (total_items - visible_items) as f32;
    *scroll = scroll.clamp(0.0, max_scroll);

    let thumb_h = ((visible_items as f32 / total_items as f32) * track.h).clamp(28.0, track.h);
    let travel = (track.h - thumb_h).max(1.0);
    let thumb_y = track.y + (*scroll / max_scroll) * travel;

    // Generous 18px interactive hit strip centered on the scrollbar track so grabbing is effortless.
    let hit_track = Rect::new(track.x - 10.0, track.y - 4.0, 20.0, track.h + 8.0);
    let hit_thumb = Rect::new(track.x - 10.0, thumb_y - 4.0, 20.0, thumb_h + 8.0);
    cv.register(hit_track);

    let dragging = ui.scroll_drag.is_some_and(|(sid, _, _)| sid == id);
    let hov_thumb = hit_thumb.contains(inp.mx, inp.my);
    let hov_track = hit_track.contains(inp.mx, inp.my);

    if inp.pressed && hov_track {
        if hov_thumb {
            ui.scroll_drag = Some((id, inp.my, *scroll));
        } else {
            // Click directly on track -> jump thumb center to pointer & begin dragging!
            let frac = ((inp.my - track.y - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
            *scroll = frac * max_scroll;
            ui.scroll_drag = Some((id, inp.my, *scroll));
        }
    }
    if let Some((sid, start_y, start_scroll)) = ui.scroll_drag
        && sid == id
        && inp.down
    {
        let dy = inp.my - start_y;
        *scroll = (start_scroll + (dy / travel) * max_scroll).clamp(0.0, max_scroll);
    }

    let thumb_y = track.y + (*scroll / max_scroll) * travel;
    let ht = anim_step(anim_key(0x5c01, track), if hov_track || dragging { 1.0 } else { 0.0 }, 20.0);
    let pt = anim_step(anim_key(0x5c02, track), if dragging { 1.0 } else { 0.0 }, 30.0);

    // Subtle track channel appears smoothly on hover/drag
    if ht > 0.02 {
        let tr_w = 4.0 + 3.0 * ht;
        let tr_r = Rect::new(track.x + track.w - tr_w, track.y, tr_w, track.h);
        cv.rounded_ink(tr_r, tr_w * 0.5, p.fg, (24.0 * ht) as u8);
    }

    let w = 4.2 + 2.8 * ht + 1.0 * pt;
    let thumb_r = Rect::new(track.x + track.w - w, thumb_y, w, thumb_h);
    let col = theme::blend(p.muted, p.accent, 0.35 * ht + 0.55 * pt);
    cv.rounded_ink(
        thumb_r,
        w * 0.5,
        col,
        (135.0 + 75.0 * ht + 45.0 * pt).min(255.0) as u8,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn draw_input(
    ui: &mut UiState,
    cv: &mut Canvas,
    p: Paint,
    field: EditField,
    r: Rect,
    current: &str,
    placeholder: &str,
    inp: InputState,
) {
    cv.register(r);
    let hov = r.contains(inp.mx, inp.my);
    if hov {
        ui.hover_input_this_frame = true;
    }
    let text_r = Rect::new(r.x + 10.0, r.y, (r.w - 20.0).max(16.0), r.h);

    // Handle mouse press on input immediately (place caret at exact clicked char, double-click word,
    // triple-click select-all, and begin smooth drag selection).
    if inp.pressed && hov {
        ui.input_hit_this_frame = true;
        let already = ui.active_edit.as_ref().is_some_and(|e| e.field == field);
        if !already {
            ui.commit_edit();
            let hit = cv.hit_test_text(Font::Regular, 13.0, current, inp.mx - text_r.x);
            ui.begin_edit_at(field, current.to_owned(), hit, inp.mx, inp.now);
        } else if let Some(ed) = &mut ui.active_edit {
            let local_x = (inp.mx - text_r.x) + ed.scroll_x;
            let hit = cv.hit_test_text(Font::Regular, 13.0, &ed.text, local_x);
            let rapid = ed
                .last_click_at
                .is_some_and(|t| inp.now.saturating_duration_since(t) <= Duration::from_millis(420))
                && (inp.mx - ed.last_click_x).abs() <= 8.0;
            ed.click_streak = if rapid {
                (ed.click_streak % 3) + 1
            } else {
                1
            };
            ed.last_click_at = Some(inp.now);
            ed.last_click_x = inp.mx;
            ed.caret_blink_at = inp.now;
            ui.caret_blink_visible = true;
            match ed.click_streak {
                2 => {
                    let (lo, hi) = word_bounds_at(&ed.text, hit);
                    ed.anchor = lo;
                    ed.cursor = hi;
                    ed.drag_selecting = false;
                }
                3 => {
                    ed.anchor = 0;
                    ed.cursor = ed.text.len();
                    ed.drag_selecting = false;
                }
                _ => {
                    ed.anchor = hit;
                    ed.cursor = hit;
                    ed.drag_selecting = true;
                }
            }
        }
    }

    // Update live drag selection while mouse button is held down (even if pointer leaves input bounds).
    if inp.down
        && let Some(ed) = ui.active_edit.as_mut().filter(|e| e.field == field && e.drag_selecting)
    {
        if inp.mx < text_r.x {
            ed.scroll_x = (ed.scroll_x - 6.0).max(0.0);
        } else if inp.mx > text_r.x + text_r.w {
            ed.scroll_x += 6.0;
        }
        let local_x = (inp.mx - text_r.x) + ed.scroll_x;
        ed.cursor = cv.hit_test_text(Font::Regular, 13.0, &ed.text, local_x);
        ed.caret_blink_at = inp.now;
        ui.caret_blink_visible = true;
    }

    let editing = ui.active_edit.as_ref().is_some_and(|e| e.field == field);
    let ht = anim_step(anim_key(0x1f01, r), if hov { 1.0 } else { 0.0 }, 22.0);
    let ft = anim_step(anim_key(0x1f02, r), if editing { 1.0 } else { 0.0 }, 26.0);
    let fill = theme::blend(theme::blend(p.raised, p.fg, 0.06 * ht), p.accent, 0.14 * ft);
    cv.rounded(r, 9.0, fill, 255);
    if p.solid || ft > 0.02 {
        cv.ring_alpha(
            r,
            9.0,
            1.0 + 0.65 * ft,
            theme::blend(p.edge, p.accent, ft),
            (180.0 + 75.0 * ft) as u8,
        );
    }
    if !p.solid {
        cv.push_glass(
            r,
            9.0,
            GlassCorner::Squircle,
            GlassKind::Input,
            2,
            fill,
            0.48,
            ht,
            0.0,
            ft,
            0.85 + 0.10 * ft,
        );
    }

    if editing {
        let ed = ui.active_edit.as_mut().unwrap();
        let caret_pos = clamp_char_boundary(&ed.text, ed.cursor);
        ed.cursor = caret_pos;
        ed.anchor = clamp_char_boundary(&ed.text, ed.anchor);

        let caret_adv = cv.measure(Font::Regular, 13.0, &ed.text[..caret_pos]);
        let total_w = cv.measure(Font::Regular, 13.0, &ed.text);
        if total_w <= text_r.w - 2.0 {
            ed.scroll_x = 0.0;
        } else {
            if caret_adv - ed.scroll_x > text_r.w - 3.0 {
                ed.scroll_x = caret_adv - (text_r.w - 3.0);
            }
            if caret_adv - ed.scroll_x < 2.0 {
                ed.scroll_x = (caret_adv - 2.0).max(0.0);
            }
            ed.scroll_x = ed.scroll_x.clamp(0.0, (total_w - text_r.w + 4.0).max(0.0));
        }

        // Visual selection highlight strictly inside the field
        let (sel_lo, sel_hi) = ed.selection();
        if sel_lo < sel_hi {
            let sx0 = (text_r.x + cv.measure(Font::Regular, 13.0, &ed.text[..sel_lo]) - ed.scroll_x)
                .clamp(text_r.x, text_r.x + text_r.w);
            let sx1 = (text_r.x + cv.measure(Font::Regular, 13.0, &ed.text[..sel_hi]) - ed.scroll_x)
                .clamp(text_r.x, text_r.x + text_r.w);
            if sx1 > sx0 + 0.5 {
                cv.rounded_ink(
                    Rect::new(sx0, r.y + 5.0, sx1 - sx0, r.h - 10.0),
                    4.0,
                    p.accent,
                    if p.dark { 112 } else { 88 },
                );
            }
        }

        let text_y = text_r.y + (text_r.h - 13.0) * 0.5 - 1.0;
        if ed.text.is_empty() {
            cv.text_in_clip(Font::Regular, 13.0, text_r.x, text_y, text_r, p.muted, placeholder);
        } else {
            cv.text_in_clip(
                Font::Regular,
                13.0,
                text_r.x - ed.scroll_x,
                text_y,
                text_r,
                p.fg,
                &ed.text,
            );
        }

        // Crisp vertical blinking caret at exact `ed.cursor` pixel offset
        if p.still || ui.caret_blink_visible || ed.drag_selecting {
            let cx = (text_r.x + caret_adv - ed.scroll_x).clamp(text_r.x, text_r.x + text_r.w - 1.8);
            cv.rounded_ink(Rect::new(cx, r.y + 6.0, 1.8, r.h - 12.0), 0.9, p.accent, 255);
        }
    } else if current.is_empty() {
        cv.text_clip(Font::Regular, 13.0, text_r, p.muted, placeholder, false);
    } else {
        cv.text_clip(Font::Regular, 13.0, text_r, p.fg, current, false);
    }
}

fn draw_brand_mark(cv: &mut Canvas, x: f32, y: f32, primary: u32, secondary: u32) {
    cv.ring_alpha(Rect::new(x, y, 20.0, 20.0), 6.0, 1.5, primary, 220);
    cv.rounded_ink(Rect::new(x + 3.5, y + 5.0, 7.5, 4.0), 2.0, primary, 255);
    cv.rounded_ink(Rect::new(x + 12.0, y + 5.0, 4.5, 4.0), 2.0, secondary, 255);
    cv.rounded_ink(Rect::new(x + 3.5, y + 11.0, 10.0, 4.0), 2.0, primary, 255);
    cv.rounded_ink(Rect::new(x + 14.5, y + 11.0, 2.0, 4.0), 1.0, secondary, 255);
}

fn draw_nav_icon(cv: &mut Canvas, page: Page, x: f32, y: f32, col: u32) {
    let poly = |cv: &mut Canvas, pts: &[(f32, f32)]| {
        let v: Vec<(f32, f32)> = pts.iter().map(|(a, b)| (x + a, y + b)).collect();
        cv.polyline(&v, 1.55, col, false);
    };
    match page {
        Page::Overview => {
            poly(cv, &[(2.0, 12.0), (5.5, 7.5), (9.0, 10.5), (14.5, 4.0)]);
            cv.dot(x + 14.5, y + 4.0, 2.0, col);
            poly(cv, &[(2.0, 15.0), (16.0, 15.0)]);
        }
        Page::Chats => {
            cv.ring(Rect::new(x + 1.5, y + 2.0, 14.5, 11.0), 3.0, 1.5, col);
            poly(cv, &[(5.0, 13.0), (4.0, 16.5), (8.5, 13.0)]);
            poly(cv, &[(5.0, 6.5), (12.5, 6.5)]);
            poly(cv, &[(5.0, 9.5), (10.0, 9.5)]);
        }
        Page::Activity => {
            poly(
                cv,
                &[
                    (1.0, 9.0),
                    (4.5, 9.0),
                    (7.0, 3.0),
                    (10.0, 15.0),
                    (12.5, 6.5),
                    (14.5, 9.0),
                    (17.0, 9.0),
                ],
            );
        }
        Page::Team => {
            cv.ring(Rect::new(x + 3.0, y + 2.5, 5.5, 5.5), 2.75, 1.45, col);
            cv.ring(Rect::new(x + 10.0, y + 3.5, 4.5, 4.5), 2.25, 1.4, col);
            poly(cv, &[(1.5, 15.0), (2.5, 11.5), (9.0, 11.5), (10.0, 15.0)]);
            poly(cv, &[(10.5, 11.8), (15.0, 11.8), (16.0, 15.0)]);
        }
        Page::Billing => {
            cv.ring(Rect::new(x + 1.5, y + 3.0, 15.0, 11.5), 2.8, 1.5, col);
            poly(cv, &[(1.5, 7.2), (16.5, 7.2)]);
            poly(cv, &[(4.5, 11.0), (8.5, 11.0)]);
        }
    }
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut c = idx.min(s.len());
    while c > 0 && !s.is_char_boundary(c) {
        c -= 1;
    }
    c
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let c = clamp_char_boundary(s, idx);
    s[..c].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let c = clamp_char_boundary(s, idx);
    s[c..].chars().next().map_or(s.len(), |ch| c + ch.len_utf8())
}

fn char_class(ch: char) -> u8 {
    if ch.is_whitespace() {
        0
    } else if ch.is_alphanumeric() || ch == '_' {
        1
    } else {
        2
    }
}

fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let mut c = clamp_char_boundary(s, idx);
    if c == 0 {
        return 0;
    }
    while c > 0 {
        let p = prev_char_boundary(s, c);
        if s[p..c].chars().next().is_some_and(char::is_whitespace) {
            c = p;
        } else {
            break;
        }
    }
    if c == 0 {
        return 0;
    }
    let p0 = prev_char_boundary(s, c);
    let cls = s[p0..c].chars().next().map_or(0, char_class);
    c = p0;
    while c > 0 {
        let p = prev_char_boundary(s, c);
        if s[p..c].chars().next().map_or(0, char_class) == cls {
            c = p;
        } else {
            break;
        }
    }
    c
}

fn next_word_boundary(s: &str, idx: usize) -> usize {
    let mut c = clamp_char_boundary(s, idx);
    if c >= s.len() {
        return s.len();
    }
    let first_cls = s[c..].chars().next().map_or(0, char_class);
    while c < s.len() {
        let Some(ch) = s[c..].chars().next() else {
            break;
        };
        if char_class(ch) != first_cls {
            break;
        }
        c += ch.len_utf8();
    }
    while c < s.len() {
        let Some(ch) = s[c..].chars().next() else {
            break;
        };
        if !ch.is_whitespace() {
            break;
        }
        c += ch.len_utf8();
    }
    c
}

fn word_bounds_at(s: &str, idx: usize) -> (usize, usize) {
    if s.is_empty() {
        return (0, 0);
    }
    let c = clamp_char_boundary(s, idx);
    let probe = if c < s.len() {
        c
    } else {
        prev_char_boundary(s, c)
    };
    let cls = s[probe..].chars().next().map_or(0, char_class);
    let mut lo = probe;
    while lo > 0 {
        let p = prev_char_boundary(s, lo);
        if s[p..lo].chars().next().map_or(0, char_class) == cls {
            lo = p;
        } else {
            break;
        }
    }
    let mut hi = probe;
    while hi < s.len() {
        let Some(ch) = s[hi..].chars().next() else {
            break;
        };
        if char_class(ch) != cls {
            break;
        }
        hi += ch.len_utf8();
    }
    (lo, hi)
}

pub fn scale_stop_labels() -> Vec<String> {
    UI_SCALE_STOPS.iter().map(|s| format!("{s}%")).collect()
}

pub fn sort_chats(
    chats: &[crate::local_logs::ChatSummary],
    sort: ChatSort,
    asc: bool,
) -> Vec<crate::local_logs::ChatSummary> {
    let mut out = chats.to_vec();
    out.sort_by(|a, b| {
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
            ChatSort::Share => a.share_pct.total_cmp(&b.share_pct),
        };
        if asc { ord } else { ord.reverse() }
    });
    out
}

pub fn group_tabs(snap: &DashboardSnapshot) -> [String; 2] {
    let gw = snap.bucket(crate::antigravity::BucketId::GeminiWeekly);
    let cw = snap.bucket(crate::antigravity::BucketId::ThirdPartyWeekly);
    [
        format!("Gemini · {:.0}% wk", gw.remaining_pct),
        format!("Claude/GPT · {:.0}% wk", cw.remaining_pct),
    ]
}

pub fn range_index(r: ChartRange) -> usize {
    ChartRange::ALL.iter().position(|&x| x == r).unwrap_or(0)
}

pub fn mode_index(m: ChartMode) -> usize {
    ChartMode::ALL.iter().position(|&x| x == m).unwrap_or(0)
}

pub fn group_index(g: ModelGroup) -> usize {
    match g {
        ModelGroup::Gemini => 0,
        ModelGroup::ThirdParty => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{LOGICAL_H, LOGICAL_W};

    fn idle_input() -> InputState {
        InputState {
            mx: -100.0,
            my: -100.0,
            pressed: false,
            down: false,
            clicked: false,
            wheel: 0.0,
            ctrl: false,
            now: Instant::now(),
        }
    }

    #[test]
    fn liquid_glass_pages_modals_and_contrast_render_cleanly() {
        let now_utc = 1_796_620_000i64;
        let snap = crate::tracker::demo_snapshot_with_team(now_utc);
        let mut cv = Canvas::new().expect("canvas init");

        // Verify WCAG foreground/background contrast across all 6 presets
        for idx in 0..6u8 {
            let mut t = Theme::default();
            t.index = idx;
            let [bg, panel, fg, accent] = t.palette();
            assert!(
                theme::ratio(fg, panel) >= 4.5,
                "Preset {idx} fg/panel contrast too low"
            );
            assert!(
                theme::ratio(fg, bg) >= 4.5,
                "Preset {idx} fg/bg contrast too low"
            );
            assert!(
                theme::ratio(theme::ink(accent), accent) >= 4.5,
                "Preset {idx} on-accent contrast too low"
            );
        }

        let render_dir = std::env::var_os("QUOTA_WATCH_RENDER_DIR").map(std::path::PathBuf::from);
        let scenarios: [(&str, u8, Page, Overlay, bool); 6] = [
            ("overview-dark", 0, Page::Overview, Overlay::None, false),
            ("team-dark", 0, Page::Team, Overlay::None, false),
            ("billing-dark", 0, Page::Billing, Overlay::None, false),
            ("chats-dark", 0, Page::Chats, Overlay::None, false),
            ("overview-light", 1, Page::Overview, Overlay::None, false),
            ("appearance-ocean", 4, Page::Overview, Overlay::Appearance, false),
        ];

        for (name, theme_idx, page, overlay, solid) in scenarios {
            let mut settings = Settings::default();
            settings.theme.index = theme_idx;
            settings.theme.reduce_transparency = solid;
            let mut sync_cfg = SyncConfig::default();
            sync_cfg.enabled = true;
            sync_cfg.member_name = "Nyades".into();
            sync_cfg.group_code = "QW-7F4K-9M2P-X8V3-R5Q1".into();

            let mut billing = BillingStore::default();
            billing.monthly_price = 20.0;
            billing.add_transfer(2026, 12, now_utc - 86400 * 2, 7.50, "Mid-month split");

            let mut ui = UiState::new(settings, sync_cfg, billing, now_utc, 0);
            ui.page = page;
            ui.lens_y = page.nav_y();
            ui.overlay = overlay;

            let scale = 1.0f32;
            let w = (LOGICAL_W * scale) as u32;
            let h = (LOGICAL_H * scale) as u32;
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(w, h, scale, bg);
            let act = ui.draw(&mut cv, &snap, idle_input(), !solid, now_utc);
            assert_eq!(act, UiAction::None);
            assert!(!cv.controls.is_empty(), "{name}: expected interactive controls");

            // Verify every registered control stays cleanly inside window bounds
            for r in &cv.controls {
                assert!(
                    r.x >= -2.0 && r.y >= -2.0 && r.x + r.w <= LOGICAL_W + 2.0 && r.y + r.h <= LOGICAL_H + 2.0,
                    "{name}: control out of bounds: {r:?}"
                );
            }

            if let Some(dir) = &render_dir {
                let out = dir.join(format!("{name}.png"));
                cv.save_png(&out, bg).expect("save_png");
            }
        }
    }

    #[test]
    fn modal_is_draggable_and_slider_drag_outside_window_never_dismisses_modal() {
        let now_utc = 1_796_700_000i64;
        let snap = DashboardSnapshot::disconnected("test");
        let mut cv = Canvas::new().expect("Canvas::new");
        let mut ui = UiState::new(
            Settings::default(),
            SyncConfig::default(),
            BillingStore::default(),
            now_utc,
            0,
        );
        ui.overlay = Overlay::Appearance;

        let make_inp = |mx: f32, my: f32, pressed: bool, down: bool, clicked: bool| InputState {
            mx,
            my,
            pressed,
            down,
            clicked,
            wheel: 0.0,
            ctrl: false,
            now: Instant::now(),
        };
        let draw_step = |ui: &mut UiState, cv: &mut Canvas, inp: InputState| {
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(LOGICAL_W as u32, LOGICAL_H as u32, 1.0, bg);
            let _ = ui.draw(cv, &snap, inp, true, now_utc);
        };

        // 1. Initial centered Appearance modal: (1160 - 760)/2 = 200, (700 - 520)/2 = 90
        draw_step(&mut ui, &mut cv, make_inp(300.0, 110.0, false, false, false));
        let r0 = ui.modal_rect.expect("modal_rect");
        assert!((r0.x - 200.0).abs() < 1.0 && (r0.y - 90.0).abs() < 1.0);

        // 2. Drag modal title bar right by +140px and down by +40px
        draw_step(&mut ui, &mut cv, make_inp(300.0, 110.0, true, true, false));
        draw_step(&mut ui, &mut cv, make_inp(440.0, 150.0, false, true, false));
        draw_step(&mut ui, &mut cv, make_inp(440.0, 150.0, false, false, true));
        assert_eq!(
            ui.overlay,
            Overlay::Appearance,
            "Releasing modal drag must keep modal open"
        );
        let r1 = ui.modal_rect.expect("moved modal_rect");
        assert!(
            (r1.x - (200.0 + 140.0)).abs() < 1.0,
            "Modal should move right by +140px: {r1:?}"
        );
        assert!(
            (r1.y - (90.0 + 40.0)).abs() < 1.0,
            "Modal should move down by +40px: {r1:?}"
        );

        // 3. Press Background blur slider inside modal, drag WAY outside window, and release outside
        let col_w = (r1.w - 44.0 - 28.0) * 0.5;
        let blur_slider_x = r1.x + 22.0 + col_w + 28.0 + 80.0;
        let blur_slider_y = r1.y + 64.0 + 20.0 + 40.0 + 41.0 + 24.0;
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(blur_slider_x, blur_slider_y, true, true, false),
        );
        assert_eq!(
            ui.drag_slider,
            Some("bg_blur"),
            "Should start dragging bg_blur slider"
        );
        // Move cursor way past right edge of entire Quota Watch window
        draw_step(&mut ui, &mut cv, make_inp(1500.0, -40.0, false, true, false));
        assert_eq!(
            ui.settings.theme.background_blur, 100,
            "Slider should clamp to 100% outside window"
        );
        // Release outside window -> modal MUST stay open!
        draw_step(&mut ui, &mut cv, make_inp(1500.0, -40.0, false, false, true));
        assert_eq!(
            ui.overlay,
            Overlay::Appearance,
            "Releasing slider outside modal/window must NEVER close the modal"
        );
        assert!(ui.drag_slider.is_none(), "drag_slider should reset after release");

        // 4. Click "Borders" element color chip (slot 6: col 0, row 3) -> opens floating Color Picker popover!
        let chip6_x = r1.x + 22.0 + 40.0;
        let chip6_y = r1.y + 64.0 + 138.0 + 3.0 * 42.0 + 17.0;
        draw_step(&mut ui, &mut cv, make_inp(chip6_x, chip6_y, true, true, false));
        draw_step(&mut ui, &mut cv, make_inp(chip6_x, chip6_y, false, false, true));
        assert_eq!(
            ui.color_popup,
            Some(6),
            "Clicking Borders element chip should open floating color popover for slot 6"
        );

        // Click outside popover -> closes ONLY color popover, keeping Appearance open!
        draw_step(&mut ui, &mut cv, make_inp(20.0, 300.0, true, true, false));
        draw_step(&mut ui, &mut cv, make_inp(20.0, 300.0, false, false, true));
        assert_eq!(
            ui.color_popup, None,
            "Outside click should close floating color popover first"
        );
        assert_eq!(
            ui.overlay,
            Overlay::Appearance,
            "Closing color popover must keep Appearance modal open"
        );

        // 5. Clean backdrop click (press outside + release outside) MUST dismiss the modal
        draw_step(&mut ui, &mut cv, make_inp(20.0, 300.0, true, true, false));
        draw_step(&mut ui, &mut cv, make_inp(20.0, 300.0, false, false, true));
        assert_eq!(ui.overlay, Overlay::None, "Clean outside click should dismiss modal");
    }

    #[test]
    fn activity_scrollbar_is_grabbable_and_draggable() {
        let now_utc = 1_796_700_000i64;
        let mut snap = crate::tracker::demo_snapshot_with_team(now_utc);
        // Ensure plenty of activity rows so the scrollbar is visible and draggable
        while snap.events.len() < 45 {
            let mut ev = snap.events[0].clone();
            ev.ts -= (snap.events.len() as i64) * 60;
            snap.events.push(ev);
        }
        let mut cv = Canvas::new().expect("Canvas::new");
        let mut ui = UiState::new(
            Settings::default(),
            SyncConfig::default(),
            BillingStore::default(),
            now_utc,
            0,
        );
        ui.page = Page::Activity;
        ui.lens_y = Page::Activity.nav_y();

        let make_inp = |mx: f32, my: f32, pressed: bool, down: bool, clicked: bool| InputState {
            mx,
            my,
            pressed,
            down,
            clicked,
            wheel: 0.0,
            ctrl: false,
            now: Instant::now(),
        };
        let draw_step = |ui: &mut UiState, cv: &mut Canvas, inp: InputState| {
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(LOGICAL_W as u32, LOGICAL_H as u32, 1.0, bg);
            let _ = ui.draw(cv, &snap, inp, true, now_utc);
        };

        // Activity card right edge is at lw - 24 = 1136; scrollbar track x is card.x + card.w - 14 = 1122
        let sb_x = LOGICAL_W - 24.0 - 11.0;
        let thumb_start_y = HEADER_H + 14.0 + 44.0 + 14.0 + 28.0 + 18.0;
        draw_step(&mut ui, &mut cv, make_inp(sb_x, thumb_start_y, false, false, false));
        assert_eq!(ui.activity_scroll, 0.0);

        // Grab thumb and drag downward by +180px
        draw_step(&mut ui, &mut cv, make_inp(sb_x, thumb_start_y, true, true, false));
        assert!(ui.scroll_drag.is_some(), "Scrollbar thumb must grab on press");
        draw_step(&mut ui, &mut cv, make_inp(sb_x, thumb_start_y + 180.0, false, true, false));
        assert!(
            ui.activity_scroll > 5.0,
            "Dragging scrollbar down should advance activity_scroll (got {})",
            ui.activity_scroll
        );
        draw_step(&mut ui, &mut cv, make_inp(sb_x, thumb_start_y + 180.0, false, false, true));
        assert!(ui.scroll_drag.is_none(), "scroll_drag should release on mouse up");
    }

    #[test]
    fn text_input_caret_click_drag_selection_and_keyboard_editing() {
        let now_utc = 1_796_700_000i64;
        let snap = crate::tracker::demo_snapshot_with_team(now_utc);
        let mut cv = Canvas::new().expect("Canvas::new");
        let mut sync_cfg = SyncConfig::default();
        sync_cfg.member_name = "Alex Mercer".into();
        let mut ui = UiState::new(
            Settings::default(),
            sync_cfg,
            BillingStore::default(),
            now_utc,
            0,
        );
        ui.page = Page::Team;
        ui.lens_y = Page::Team.nav_y();

        let t0 = Instant::now();
        let make_inp = |mx: f32, my: f32, pressed: bool, down: bool, clicked: bool, now: Instant| {
            InputState {
                mx,
                my,
                pressed,
                down,
                clicked,
                wheel: 0.0,
                ctrl: false,
                now,
            }
        };
        let draw_step = |ui: &mut UiState, cv: &mut Canvas, inp: InputState| {
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(LOGICAL_W as u32, LOGICAL_H as u32, 1.0, bg);
            let _ = ui.draw(cv, &snap, inp, true, now_utc);
        };

        // Display name input rect in Team Sync left card:
        // area.x = 252, lx = 270, text_r.x = 280; y = 78 + 46 + 18 + 32 + 18 = 192, h = 32
        let inp_text_x = RAIL_W + 24.0 + 18.0 + 10.0;
        let inp_y = HEADER_H + 14.0 + 46.0 + 18.0 + 32.0 + 18.0 + 16.0;

        // 1. Click right after "Alex" (~4 chars in): caret MUST land in the middle, NOT at the end!
        let w_alex = cv.measure(Font::Regular, 13.0, "Alex");
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_alex, inp_y, true, true, false, t0),
        );
        assert!(ui.last_hover_ibeam, "Hovering input must activate I-beam cursor");
        let ed = ui.active_edit.as_ref().expect("active_edit should focus on mouse-down");
        assert_eq!(ed.field, EditField::MemberName);
        assert_eq!(ed.cursor, 4, "Clicking after 'Alex' must place caret at byte 4");
        assert_eq!(ed.anchor, 4, "Single click must start with empty selection");

        // 2. Drag right across " Mer" to select a substring
        let w_alex_mer = cv.measure(Font::Regular, 13.0, "Alex Mer");
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_alex_mer, inp_y, false, true, false, t0),
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_alex_mer, inp_y, false, false, true, t0),
        );
        let ed = ui.active_edit.as_ref().expect("active_edit stays open after drag");
        assert_eq!(ed.selection(), (4, 8), "Dragging across ' Mer' must select bytes 4..8");
        assert!(!ed.drag_selecting, "drag_selecting must clear on release");

        // 3. Typing replaces ONLY the selection and keeps caret right after inserted text
        ui.on_char(' ', t0);
        ui.on_char('N', t0);
        let ed = ui.active_edit.as_ref().unwrap();
        assert_eq!(ed.text, "Alex Ncer");
        assert_eq!(ed.cursor, 6);

        // 4. Keyboard navigation: Shift+Right, Ctrl+Left, BackspaceWord, Home, Paste
        let _ = ui.on_key(Key::SelectRight, None, t0);
        let _ = ui.on_key(Key::SelectRight, None, t0);
        assert_eq!(ui.active_edit.as_ref().unwrap().selected_text(), "ce");
        let _ = ui.on_key(Key::Backspace, None, t0);
        assert_eq!(ui.active_edit.as_ref().unwrap().text, "Alex Nr");
        let _ = ui.on_key(Key::End, None, t0);
        let _ = ui.on_key(Key::BackspaceWord, None, t0);
        assert_eq!(ui.active_edit.as_ref().unwrap().text, "Alex ");
        let _ = ui.on_key(Key::Paste, Some("Nyades"), t0);
        assert_eq!(ui.active_edit.as_ref().unwrap().text, "Alex Nyades");

        // 5. Clicking again inside an ALREADY-editing input repositions the caret!
        let click2_t = t0 + Duration::from_millis(600);
        let w_al = cv.measure(Font::Regular, 13.0, "Al");
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_al, inp_y, true, true, false, click2_t),
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_al, inp_y, false, false, true, click2_t),
        );
        assert_eq!(
            ui.active_edit.as_ref().unwrap().cursor,
            2,
            "Clicking inside focused input must move caret to byte 2"
        );

        // 6. Double-click selects the clicked word ("Alex"); triple-click selects all!
        let dbl_t = click2_t + Duration::from_millis(120);
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_al, inp_y, true, true, false, dbl_t),
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_al, inp_y, false, false, true, dbl_t),
        );
        assert_eq!(ui.active_edit.as_ref().unwrap().selected_text(), "Alex");

        let tri_t = dbl_t + Duration::from_millis(120);
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_al, inp_y, true, true, false, tri_t),
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(inp_text_x + w_al, inp_y, false, false, true, tri_t),
        );
        assert_eq!(ui.active_edit.as_ref().unwrap().selected_text(), "Alex Nyades");

        // 7. Clicking outside the input commits the edited text, unfocuses it, and clears I-beam!
        draw_step(
            &mut ui,
            &mut cv,
            make_inp(700.0, 500.0, true, true, false, tri_t + Duration::from_millis(200)),
        );
        assert!(ui.active_edit.is_none(), "Outside click must commit & unfocus text field");
        assert!(!ui.last_hover_ibeam, "I-beam cursor must clear when hovering outside inputs");
        assert_eq!(ui.sync_cfg.member_name, "Alex Nyades");
    }

    #[test]
    fn liquid_glass_springs_glide_smoothly_and_settle_to_idle() {
        anim_reset_for_test();
        let now_utc = 1_796_700_000i64;
        let snap = crate::tracker::demo_snapshot_with_team(now_utc);
        let mut cv = Canvas::new().expect("Canvas::new");
        let mut settings = Settings::default();
        settings.theme.reduce_motion = false;
        let mut ui = UiState::new(
            settings,
            SyncConfig::default(),
            BillingStore::default(),
            now_utc,
            0,
        );
        let mut t = Instant::now();
        ui.lens_at = t;

        let make_inp = |mx: f32, my: f32, clicked: bool, now: Instant| InputState {
            mx,
            my,
            pressed: false,
            down: false,
            clicked,
            wheel: 0.0,
            ctrl: false,
            now,
        };
        let mut step_frame = |ui: &mut UiState, mx: f32, my: f32, clicked: bool, dt_ms: u64| {
            t += Duration::from_millis(dt_ms);
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(LOGICAL_W as u32, LOGICAL_H as u32, 1.0, bg);
            let _ = ui.draw(&mut cv, &snap, make_inp(mx, my, clicked, t), true, now_utc);
        };

        // Warm up at rest -> should be completely idle (0% CPU/GPU)
        step_frame(&mut ui, -100.0, -100.0, false, 16);
        assert!(!ui.wants_animation(), "Initial frame at rest must not animate");

        // 1. Click Claude/GPT in top segmented switcher -> glides smoothly and settles back to idle!
        let area_x = RAIL_W + 24.0;
        let area_y = HEADER_H + 14.0;
        step_frame(&mut ui, area_x + 250.0, area_y + 16.0, true, 16);
        assert_eq!(ui.settings.group, ModelGroup::ThirdParty);
        assert!(
            ui.wants_animation(),
            "Clicking model group switcher must trigger Liquid Glass spring animation"
        );
        let mut active_frames = 0usize;
        for _ in 0..90 {
            step_frame(&mut ui, -100.0, -100.0, false, 16);
            if ui.wants_animation() {
                active_frames += 1;
            }
        }
        assert!(
            (8..=75).contains(&active_frames),
            "Segmented + bottom pools springs should glide smoothly then settle (active_frames={active_frames})"
        );
        assert!(!ui.wants_animation(), "Springs must settle completely to idle");

        // 2. Click Activity in sidebar -> lens_y glides with subtle underdamped liquid overshoot then settles!
        let act_y = Page::Activity.nav_y();
        step_frame(&mut ui, 80.0, act_y, true, 16);
        assert_eq!(ui.page, Page::Activity);
        assert!(ui.wants_animation(), "Sidebar click must animate lens_y");
        let mut saw_mid = false;
        let mut max_y = ui.lens_y;
        for _ in 0..90 {
            step_frame(&mut ui, -100.0, -100.0, false, 16);
            if ui.lens_y > Page::Overview.nav_y() + 8.0 && ui.lens_y < act_y - 8.0 {
                saw_mid = true;
            }
            if ui.lens_y > max_y {
                max_y = ui.lens_y;
            }
        }
        assert!(saw_mid, "Sidebar pill must visibly glide across intermediate positions");
        assert!(
            max_y > act_y + 0.5,
            "Underdamped Liquid Glass spring should have subtle organic overshoot (max_y={max_y}, target={act_y})"
        );
        assert!(
            (ui.lens_y - act_y).abs() < 0.01 && !ui.wants_animation(),
            "Sidebar pill must settle cleanly to exact target & idle"
        );

        // 3. Reduce motion = true must snap instantaneously with zero extra animation frames!
        ui.settings.theme.reduce_motion = true;
        step_frame(&mut ui, 80.0, Page::Overview.nav_y(), true, 16);
        assert_eq!(ui.page, Page::Overview);
        assert!((ui.lens_y - Page::Overview.nav_y()).abs() < 0.01);
        assert!(
            !ui.wants_animation(),
            "reduce_motion=true must snap instantly without animating"
        );
    }
}
