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
use std::time::{Duration, Instant};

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
    pub raised: u32,
    pub fg: u32,
    pub muted: u32,
    pub line: u32,
    pub edge: u32,
    pub accent: u32,
    pub family: u32,
    pub ok: u32,
    pub warn: u32,
    pub err: u32,
    pub dark: bool,
    pub solid: bool,
    pub still: bool,
}

impl Paint {
    pub fn from_theme(theme: Theme, acc: Accessibility, layered: bool) -> Self {
        let [bg, panel, fg, accent] = theme.palette();
        let dark = theme::is_dark(bg);
        let solid = theme.reduce_transparency || acc.solid || acc.high_contrast || !layered;
        let still = theme.reduce_motion || acc.still || acc.high_contrast;
        let raised = if dark {
            theme::blend(panel, fg, 0.085)
        } else {
            theme::blend(panel, bg, 0.45)
        };
        let muted = if !solid && dark {
            theme::blend(fg, panel, 0.24)
        } else {
            theme::blend(fg, panel, if dark { 0.34 } else { 0.38 })
        };
        let line = theme::blend(panel, fg, if dark { 0.14 } else { 0.12 });
        let edge = theme::blend(panel, fg, if dark { 0.28 } else { 0.24 });
        // Semantic colors are never hue-shifted (Nyades Pulse & Apple HIG rule).
        let (ok, warn, err) = if dark {
            (0x4a_de80, 0xfb_bf24, 0xf8_7171)
        } else {
            (0x16_a34a, 0xd9_7706, 0xdc_2626)
        };
        Self {
            bg,
            panel,
            raised,
            fg,
            muted,
            line,
            edge,
            accent,
            family: theme.family_accent(),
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
    pub cursor: usize,
    pub select_all: bool,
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
    pub picker_hsv: Option<(usize, f32, f32, f32)>,
    pub appearance_undo: Option<Theme>,
    pub notice: String,
    pub notice_until: Option<Instant>,
    pub confirm_reset_until: Option<Instant>,
    pub confirm_leave_until: Option<Instant>,
    pub lens_y: f32,
    pub lens_at: Instant,
    pub focus_idx: Option<usize>,
    pub by_keyboard: bool,
    pub header_controls: Vec<Rect>,
    pub modal_drag: Option<Rect>,
    pub last_hover_ibeam: bool,
    pub last_hover_hand: bool,
    pub activity_scroll: f32,
    pub chats_scroll: f32,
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
            picker_hsv: None,
            appearance_undo: None,
            notice: String::new(),
            notice_until: None,
            confirm_reset_until: None,
            confirm_leave_until: None,
            lens_y: Page::Overview.nav_y(),
            lens_at: Instant::now(),
            focus_idx: None,
            by_keyboard: false,
            header_controls: Vec::new(),
            modal_drag: None,
            last_hover_ibeam: false,
            last_hover_hand: false,
            activity_scroll: 0.0,
            chats_scroll: 0.0,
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
        changed
    }

    pub fn wants_animation(&self) -> bool {
        (self.lens_y - self.page.nav_y()).abs() > 0.35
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

    pub fn begin_edit(&mut self, field: EditField, initial: String) {
        let len = initial.len();
        self.active_edit = Some(ActiveEdit {
            field,
            text: initial,
            cursor: len,
            select_all: true,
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
                    let slot = self.color_slot.min(3);
                    self.settings.theme.custom[slot] = val;
                    self.settings.theme.index = 6;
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

    pub fn on_char(&mut self, ch: char) {
        let Some(ed) = &mut self.active_edit else {
            return;
        };
        if ch.is_control() {
            return;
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
            return;
        }
        if ed.select_all {
            ed.text.clear();
            ed.cursor = 0;
            ed.select_all = false;
        }
        if ed.text.chars().count() < max_len {
            let pos = ed.cursor.min(ed.text.len());
            ed.text.insert(pos, ch);
            ed.cursor = pos + ch.len_utf8();
        }
    }

    pub fn on_key(&mut self, key: Key, clipboard: Option<&str>, now: Instant) -> UiAction {
        if let Some(ed) = &mut self.active_edit {
            match key {
                Key::Escape => {
                    self.active_edit = None;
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
                    if ed.select_all {
                        ed.text.clear();
                        ed.cursor = 0;
                        ed.select_all = false;
                    } else if ed.cursor > 0 {
                        let prev = prev_char_boundary(&ed.text, ed.cursor);
                        ed.text.drain(prev..ed.cursor);
                        ed.cursor = prev;
                    }
                    return UiAction::None;
                }
                Key::Delete => {
                    if ed.select_all {
                        ed.text.clear();
                        ed.cursor = 0;
                        ed.select_all = false;
                    } else if ed.cursor < ed.text.len() {
                        let next = next_char_boundary(&ed.text, ed.cursor);
                        ed.text.drain(ed.cursor..next);
                    }
                    return UiAction::None;
                }
                Key::Left => {
                    ed.select_all = false;
                    ed.cursor = prev_char_boundary(&ed.text, ed.cursor);
                    return UiAction::None;
                }
                Key::Right => {
                    ed.select_all = false;
                    ed.cursor = next_char_boundary(&ed.text, ed.cursor);
                    return UiAction::None;
                }
                Key::Home => {
                    ed.select_all = false;
                    ed.cursor = 0;
                    return UiAction::None;
                }
                Key::End => {
                    ed.select_all = false;
                    ed.cursor = ed.text.len();
                    return UiAction::None;
                }
                Key::SelectAll => {
                    ed.select_all = true;
                    ed.cursor = ed.text.len();
                    return UiAction::None;
                }
                Key::Paste => {
                    if let Some(clip) = clipboard {
                        for ch in clip.chars().take(64) {
                            self.on_char(ch);
                        }
                    }
                    return UiAction::None;
                }
                Key::Copy => {
                    let _ = arboard::Clipboard::new()
                        .and_then(|mut c| c.set_text(ed.text.clone()));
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
                if self.overlay != Overlay::None {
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
        if !inp.down {
            self.drag_slider = None;
        }
        let p = Paint::from_theme(self.settings.theme, cv.accessibility, layered);
        let (wpx, hpx) = cv.size();
        let scale = cv.scale();
        let (lw, lh) = (wpx as f32 / scale, hpx as f32 / scale);

        // Animate sidebar selection pill smoothly (snaps instantly with Reduce Motion / keyboard).
        let target_y = self.page.nav_y();
        let dt = inp
            .now
            .saturating_duration_since(self.lens_at)
            .as_secs_f32();
        self.lens_at = inp.now;
        if p.still || self.by_keyboard || (self.lens_y - target_y).abs() < 0.35 {
            self.lens_y = target_y;
        } else {
            self.lens_y += (target_y - self.lens_y) * (1.0 - (-34.0 * dt.clamp(0.002, 0.032)).exp());
        }

        // Fill base underlay & set shader uniforms.
        cv.begin(wpx as u32, hpx as u32, scale, p.bg);
        let ch = |n: u32| ((p.accent >> n) & 255) as f32 / 255.0;
        let bg_ch = |n: u32| ((p.bg >> n) & 255) as f32 / 255.0;
        let over_chrome = cv.window_active
            && !p.still
            && self.overlay == Overlay::None
            && (inp.mx < RAIL_W || inp.my < HEADER_H);
        let toolbar_w = 186.0;
        let toolbar_x = lw - 102.0 - toolbar_w;
        let pill_w = 196.0;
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
            ch(16),
            ch(8),
            ch(0),
            f32::from(self.settings.theme.background_blur) / 100.0,
            0.0,
            0.0,
            0.0,
            0.0,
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
            bg_ch(16),
            bg_ch(8),
            bg_ch(0),
        ];

        // Pass 1: Underlay ambient light + chart wash (gives curved glass bevels internal luminance
        // to refract alongside the real Windows 11 HostBackdropBrush desktop).
        if !p.solid {
            cv.ambient_wash(140.0, 120.0, 360.0, p.accent, if p.dark { 22 } else { 14 });
            cv.ambient_wash(lw - 180.0, lh - 120.0, 420.0, p.family, if p.dark { 18 } else { 11 });
            cv.ambient_wash(lw * 0.55, 80.0, 300.0, p.accent, if p.dark { 12 } else { 8 });
        }
        if self.page == Page::Overview {
            overview::draw_underlay(cv, p, self, snap, now_utc);
        }

        // Switch to split surface + crisp semantic ink pass.
        cv.begin_ink_layer(!p.solid);

        // Register primary architectural Liquid Glass chrome (floating sidebar rail + active liquid pill).
        let modal_open = self.overlay != Overlay::None;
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

        if p.solid {
            let rail_bg = if p.dark {
                theme::blend(p.bg, p.fg, 0.05)
            } else {
                theme::blend(p.bg, 0x000000, 0.03)
            };
            cv.rounded(Rect::new(-16.0, 0.0, RAIL_W + 16.0, lh), 18.0, rail_bg, 255);
            cv.rounded(
                Rect::new(12.0, self.lens_y - 17.0, RAIL_W - 24.0, 34.0),
                10.0,
                theme::blend(rail_bg, p.accent, if p.dark { 0.22 } else { 0.16 }),
                255,
            );
            cv.rounded(
                Rect::new(toolbar_x, 14.0, toolbar_w, 36.0),
                18.0,
                p.panel,
                255,
            );
            cv.ring_alpha(
                Rect::new(toolbar_x, 14.0, toolbar_w, 36.0),
                18.0,
                1.0,
                p.line,
                255,
            );
            cv.rounded(Rect::new(pill_x, 14.0, pill_w, 36.0), 18.0, p.panel, 255);
            cv.ring_alpha(
                Rect::new(pill_x, 14.0, pill_w, 36.0),
                18.0,
                1.0,
                p.line,
                255,
            );
        } else {
            let rail_tint = if p.dark {
                theme::blend(p.bg, p.panel, 0.65)
            } else {
                0xf5_f7fc
            };
            let rail_r = Rect::new(-14.0, 0.0, RAIL_W + 14.0, lh);
            let rail_hov = if bg_inp.mx >= 0.0 && bg_inp.mx <= RAIL_W { 0.45 } else { 0.0 };
            cv.push_glass(
                rail_r,
                20.0,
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

            let blob_r = Rect::new(12.0, self.lens_y - 17.0, RAIL_W - 24.0, 34.0);
            let blob_hov = if blob_r.contains(bg_inp.mx, bg_inp.my) { 1.0 } else { 0.0 };
            let blob_tint = theme::blend(rail_tint, p.accent, if p.dark { 0.34 } else { 0.24 });
            cv.push_glass(
                blob_r,
                11.0,
                GlassCorner::Capsule,
                GlassKind::ActiveBlob,
                1,
                blob_tint,
                0.56,
                blob_hov,
                if blob_hov > 0.5 && bg_inp.down { 1.0 } else { 0.0 },
                1.0,
                1.0,
            );
            // Subtle accent pip beside active nav item so selection remains visible even at 0% opacity.
            cv.line(
                10.0,
                self.lens_y - 7.0,
                10.0,
                self.lens_y + 7.0,
                2.8,
                p.accent,
            );
        }

        let mut action = UiAction::None;

        // ── Sidebar Rail ──
        let rail_act = self.draw_sidebar(cv, p, snap, lh, bg_inp, now_utc);
        if rail_act != UiAction::None {
            action = rail_act;
        }

        // ── Top Free-Floating Header Bar ──
        let hdr_act = self.draw_header(cv, p, snap, lw, toolbar_x, toolbar_w, pill_x, pill_w, bg_inp, now_utc);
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
        self.modal_drag = None;
        if modal_open {
            let ov_act = overlays::draw(cv, p, self, snap, lw, lh, inp);
            if ov_act != UiAction::None {
                action = ov_act;
            }
        }

        // Update hover cursor hints.
        self.last_hover_hand = cv.controls.iter().any(|r| r.contains(inp.mx, inp.my));
        self.last_hover_ibeam = self.active_edit.is_some();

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

        for page in Page::ALL {
            let cy = page.nav_y();
            let r = Rect::new(12.0, cy - 17.0, RAIL_W - 24.0, 34.0);
            cv.register(r);
            let hover = r.contains(inp.mx, inp.my);
            let active = self.page == page;
            if hover && !active {
                if p.solid {
                    cv.rounded(r, 10.0, ink, if inp.down { 32 } else { 15 });
                } else {
                    cv.push_glass(
                        r,
                        10.0,
                        GlassCorner::Squircle,
                        GlassKind::Button,
                        1,
                        p.raised,
                        0.32,
                        1.0,
                        if inp.down { 1.0 } else { 0.0 },
                        0.0,
                        0.85,
                    );
                }
            }
            let icon_col = if active {
                theme::blend(p.accent, ink, 0.22)
            } else {
                theme::blend(muted, ink, 0.25)
            };
            draw_nav_icon(cv, page, 24.0, cy - 8.5, icon_col);
            cv.text_clip(
                if active { Font::Semibold } else { Font::Regular },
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

        // Quiet bottom rail footer (Nyades Pulse exact structure)
        let sep_y = lh - 96.0;
        cv.fill_ink(Rect::new(18.0, sep_y, RAIL_W - 36.0, 1.0), ink, 34);

        let status_dot = if snap.connected { p.ok } else { p.warn };
        cv.dot(28.0, sep_y + 22.0, 3.8, status_dot);
        cv.text_clip(
            Font::Semibold,
            13.5,
            Rect::new(40.0, sep_y + 10.0, RAIL_W - 54.0, 22.0),
            ink,
            if snap.connected {
                "Antigravity"
            } else {
                "Waiting…"
            },
            false,
        );
        let sub = if snap.sync.enabled && snap.sync.ok {
            let n = snap.sync.online_peers(now_utc) + 1;
            format!("Live · {n} PC{} synced", if n == 1 { "" } else { "s" })
        } else if snap.connected {
            format!("Live · {}", snap.ls_version)
        } else {
            "Offline".into()
        };
        cv.text_clip(
            Font::Regular,
            12.0,
            Rect::new(40.0, sep_y + 30.0, RAIL_W - 54.0, 20.0),
            muted,
            &sub,
            false,
        );

        // GitHub link + Version / Update pill
        let gh_r = Rect::new(16.0, lh - 36.0, 92.0, 26.0);
        cv.register(gh_r);
        let gh_hov = gh_r.contains(inp.mx, inp.my);
        if gh_hov {
            cv.rounded_ink(gh_r, 8.0, ink, if inp.down { 32 } else { 16 });
        }
        cv.text_clip(
            if gh_hov { Font::Semibold } else { Font::Regular },
            12.0,
            gh_r,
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
        let has_update = snap.update.available().is_some();
        if has_update {
            cv.rounded_ink(ver_r, 8.0, p.accent, if ver_hov { 62 } else { 36 });
        } else if ver_hov {
            cv.rounded_ink(ver_r, 8.0, ink, if inp.down { 32 } else { 16 });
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
        inp: InputState,
        now_utc: i64,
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

        // Context status pill (shows live weekly % or synced PCs)
        let cap_tint = if p.dark {
            theme::blend(p.panel, p.fg, 0.04)
        } else {
            0xf6_f8fd
        };
        let pill_r = Rect::new(pill_x, 14.0, pill_w, 36.0);
        cv.register(pill_r);
        let pill_hov = pill_r.contains(inp.mx, inp.my);
        if !p.solid {
            cv.push_glass(
                pill_r,
                18.0,
                GlassCorner::Capsule,
                GlassKind::Capsule,
                1,
                cap_tint,
                0.38,
                if pill_hov { 1.0 } else { 0.0 },
                if pill_hov && inp.down { 1.0 } else { 0.0 },
                0.0,
                1.0,
            );
        } else if pill_hov {
            cv.rounded_ink(pill_r, 18.0, ink, if inp.down { 32 } else { 15 });
        }
        let gwk = snap.bucket(crate::antigravity::BucketId::GeminiWeekly);
        let cwk = snap.bucket(crate::antigravity::BucketId::ThirdPartyWeekly);
        let pill_text = if snap.sync.enabled && snap.sync.ok && !snap.sync.peers.is_empty() {
            let n = snap.sync.online_peers(now_utc) + 1;
            format!("Team · {n} online  ›")
        } else if snap.connected {
            format!(
                "Gem {:.0}% · 3P {:.0}%  ›",
                gwk.remaining_pct, cwk.remaining_pct
            )
        } else {
            "Antigravity offline  ›".into()
        };
        cv.text_clip(Font::Semibold, 13.0, pill_r, ink, &pill_text, true);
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
        if !p.solid {
            cv.push_glass(
                toolbar_r,
                18.0,
                GlassCorner::Capsule,
                GlassKind::Capsule,
                1,
                cap_tint,
                0.40,
                if tb_hov { 1.0 } else { 0.0 },
                if tb_hov && inp.down { 1.0 } else { 0.0 },
                0.0,
                1.0,
            );
        }
        let opt_w = 82.0;
        let opt_r = Rect::new(toolbar_x, 14.0, opt_w, 36.0);
        let app_r = Rect::new(toolbar_x + opt_w, 14.0, toolbar_w - opt_w, 36.0);
        cv.fill_ink(Rect::new(toolbar_x + opt_w, 22.0, 1.0, 20.0), ink, 36);

        for (r, label, target) in [
            (opt_r, "Options", Overlay::Options),
            (app_r, "Appearance", Overlay::Appearance),
        ] {
            cv.register(r);
            let hov = r.contains(inp.mx, inp.my);
            if hov && p.solid {
                cv.rounded_ink(r, 18.0, ink, if inp.down { 34 } else { 16 });
            } else if hov {
                cv.push_glass(
                    r.inflate(-2.0),
                    16.0,
                    GlassCorner::Capsule,
                    GlassKind::ActiveBlob,
                    2,
                    theme::blend(cap_tint, p.accent, 0.25),
                    0.42,
                    1.0,
                    if inp.down { 1.0 } else { 0.0 },
                    0.6,
                    0.8,
                );
            }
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
        for (r, is_close) in [(min_r, false), (close_r, true)] {
            cv.register(r);
            let hov = r.contains(inp.mx, inp.my);
            if hov {
                if p.solid {
                    cv.rounded_ink(
                        r,
                        12.0,
                        if is_close { p.err } else { ink },
                        if is_close {
                            if inp.down { 220 } else { 185 }
                        } else if inp.down {
                            36
                        } else {
                            20
                        },
                    );
                } else {
                    cv.push_glass(
                        r,
                        12.0,
                        GlassCorner::Squircle,
                        if is_close { GlassKind::PrimaryBtn } else { GlassKind::Button },
                        2,
                        if is_close { p.err } else { cap_tint },
                        if is_close { 0.90 } else { 0.45 },
                        1.0,
                        if inp.down { 1.0 } else { 0.0 },
                        if is_close { 1.0 } else { 0.0 },
                        0.8,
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
                    UiAction::Hide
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

// ── Shared Liquid Glass Widgets (Apple HIG 2026 / Nyades Pulse) ────────────────

pub fn draw_card(cv: &mut Canvas, p: Paint, r: Rect) {
    let bg = if p.dark {
        theme::blend(p.panel, p.fg, 0.025)
    } else {
        p.panel
    };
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
            0.0,
            0.0,
            0.0,
            1.0,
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
    let fill = if danger {
        if hover {
            theme::blend(p.err, p.fg, 0.12)
        } else {
            p.err
        }
    } else if primary {
        if hover {
            theme::blend(p.accent, p.fg, 0.14)
        } else {
            p.accent
        }
    } else if hover {
        theme::blend(p.raised, p.fg, 0.09)
    } else {
        p.raised
    };
    let part = if hover && inp.down && !p.still {
        r.inflate(-0.7)
    } else {
        r
    };
    let rad = (part.h * 0.45).min(16.0);
    if p.solid {
        if primary || danger {
            cv.rounded_ink(part, rad, fill, 255);
        } else {
            cv.rounded(part, rad, fill, 255);
            cv.ring_alpha(part, rad, 1.0, p.edge, if hover { 220 } else { 140 });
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
            if hover { 1.0 } else { 0.0 },
            if hover && inp.down { 1.0 } else { 0.0 },
            if primary || danger { 1.0 } else { 0.0 },
            0.9,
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
    let sw_w = 38.0;
    let sw_h = 21.0;
    let sw = Rect::new(r.x + r.w - sw_w, r.y + (r.h - sw_h) * 0.5, sw_w, sw_h);
    let base = if on {
        p.accent
    } else if hover {
        theme::blend(p.panel, p.fg, 0.45)
    } else {
        theme::blend(p.panel, p.fg, 0.34)
    };
    cv.text_clip(
        Font::Semibold,
        13.5,
        Rect::new(r.x, r.y, (r.w - sw_w - 8.0).max(20.0), r.h),
        if on || hover { p.fg } else { p.muted },
        label,
        false,
    );
    if p.solid {
        cv.rounded_ink(sw, sw_h * 0.5, base, 255);
    } else {
        cv.push_glass(
            sw,
            sw_h * 0.5,
            GlassCorner::Capsule,
            if on { GlassKind::PrimaryBtn } else { GlassKind::Toggle },
            2,
            base,
            if on { 0.85 } else { 0.52 },
            if hover { 1.0 } else { 0.0 },
            if hover && inp.down { 1.0 } else { 0.0 },
            if on { 1.0 } else { 0.0 },
            0.75,
        );
    }
    let kx = if on {
        sw.x + sw.w - sw_h * 0.5
    } else {
        sw.x + sw_h * 0.5
    };
    let ky = sw.y + sw_h * 0.5;
    cv.dot(kx, ky, 8.2, 0xffffff);
    hover && inp.clicked
}

pub fn draw_segment(
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    labels: &[&str],
    current: usize,
    inp: InputState,
) -> Option<usize> {
    let count = labels.len().max(1) as f32;
    let track = theme::blend(p.panel, p.fg, if p.dark { 0.11 } else { 0.08 });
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
            if r.contains(inp.mx, inp.my) { 0.5 } else { 0.0 },
            0.0,
            0.0,
            0.85,
        );
    }
    let pad = 3.0;
    let cell_w = (r.w - pad * 2.0) / count;
    let mut picked = None;
    for (i, &lbl) in labels.iter().enumerate() {
        let item = Rect::new(r.x + pad + cell_w * i as f32, r.y + pad, cell_w, r.h - pad * 2.0);
        cv.register(item);
        let hov = item.contains(inp.mx, inp.my);
        let active = i == current;
        let fill = if active {
            if p.dark {
                theme::blend(p.panel, p.fg, 0.22)
            } else {
                0xffffff
            }
        } else if hov {
            theme::blend(track, p.fg, 0.08)
        } else {
            track
        };
        if active || hov {
            if p.solid {
                cv.rounded_ink(item, 7.5, fill, 255);
            } else {
                cv.push_glass(
                    item,
                    7.5,
                    GlassCorner::Squircle,
                    if active { GlassKind::ActiveBlob } else { GlassKind::Button },
                    2,
                    if active {
                        theme::blend(fill, p.accent, if p.dark { 0.20 } else { 0.10 })
                    } else {
                        fill
                    },
                    if active { 0.62 } else { 0.34 },
                    if hov { 1.0 } else { 0.0 },
                    if hov && inp.down { 1.0 } else { 0.0 },
                    if active { 1.0 } else { 0.0 },
                    0.8,
                );
            }
            if active {
                cv.rounded_ink(
                    Rect::new(
                        item.x + item.w * 0.34,
                        item.y + item.h - 2.4,
                        item.w * 0.32,
                        1.8,
                    ),
                    0.9,
                    theme::legible(p.accent, &[fill]),
                    255,
                );
            }
        }
        let col = theme::legible(p.fg, &[fill]);
        cv.text_clip(
            if active { Font::Semibold } else { Font::Regular },
            if r.h <= 28.0 { 12.0 } else { 13.0 },
            item,
            col,
            lbl,
            true,
        );
        if hov && inp.clicked {
            picked = Some(i);
        }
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
    let kr = if hov || ui.drag_slider == Some(id) { 7.4 } else { 6.2 };
    cv.dot(kx, ky, kr, 0xffffff);
    cv.ring(
        Rect::new(kx - kr, ky - kr, kr * 2.0, kr * 2.0),
        kr,
        1.4,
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
    let editing = ui.active_edit.as_ref().is_some_and(|e| e.field == field);
    let fill = if editing {
        theme::blend(p.raised, p.accent, 0.12)
    } else if hov {
        theme::blend(p.raised, p.fg, 0.05)
    } else {
        p.raised
    };
    cv.rounded(r, 9.0, fill, 255);
    if p.solid || editing {
        cv.ring_alpha(
            r,
            9.0,
            if editing { 1.6 } else { 1.0 },
            if editing { p.accent } else { p.edge },
            if editing { 255 } else { 180 },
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
            if hov { 1.0 } else { 0.0 },
            0.0,
            if editing { 1.0 } else { 0.0 },
            0.85,
        );
    }
    let shown = if let Some(ed) = ui.active_edit.as_ref().filter(|e| e.field == field) {
        ed.text.as_str()
    } else {
        current
    };
    let text_r = Rect::new(r.x + 10.0, r.y, (r.w - 20.0).max(16.0), r.h);
    if shown.is_empty() && !editing {
        cv.text_clip(Font::Regular, 13.0, text_r, p.muted, placeholder, false);
    } else {
        let display = if editing {
            format!("{shown}|")
        } else {
            shown.to_owned()
        };
        cv.text_clip(Font::Regular, 13.0, text_r, p.fg, &display, false);
    }
    if hov && inp.clicked && !editing {
        ui.commit_edit();
        ui.begin_edit(field, current.to_owned());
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

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let c = idx.min(s.len());
    s[..c].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let c = idx.min(s.len());
    s[c..].chars().next().map_or(s.len(), |ch| c + ch.len_utf8())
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
}
