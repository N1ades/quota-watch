//! Quota Watch Liquid Glass UI shell, floating sidebar rail, free-floating header bar,
//! keyboard/pointer model, and thin widget adapters powered by `liquid-glass-win`.

pub mod activity;
pub mod billing_view;
pub mod chats;
pub mod overlays;
pub mod overview;
pub mod team;

use crate::billing::{BillingPeriod, BillingScope, BillingStore};
use crate::canvas::{Canvas, Font, FrameUniforms, GlassCorner, GlassKind, Rect};
use crate::config::{ChartMode, ChartRange, ChatSort, ModelGroup, Settings};
use crate::native::{InputState, Key};
use crate::sync::SyncConfig;
use crate::theme;
use crate::tracker::DashboardSnapshot;
use liquid_glass_win::ui::{
    self as lg_ui, AppearanceState, ButtonStyle, EditKeyOutcome, ModalState, TextEditState,
    TextFilter, TextInputStyle, UiKit, integrate_spring,
};
use std::time::{Duration, Instant};

pub use crate::theme::Paint;
pub use liquid_glass_win::ui::{anim_key, stable_id};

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
    BillPrice,
    PayAmount,
    PayNote,
    MemberName,
    GroupCode,
    RelayUrl,
}

impl EditField {
    pub const fn id(self) -> u64 {
        match self {
            Self::BillPrice => 0xe001,
            Self::PayAmount => 0xe002,
            Self::PayNote => 0xe003,
            Self::MemberName => 0xe004,
            Self::GroupCode => 0xe005,
            Self::RelayUrl => 0xe006,
        }
    }

    pub const fn from_id(id: u64) -> Option<Self> {
        match id {
            0xe001 => Some(Self::BillPrice),
            0xe002 => Some(Self::PayAmount),
            0xe003 => Some(Self::PayNote),
            0xe004 => Some(Self::MemberName),
            0xe005 => Some(Self::GroupCode),
            0xe006 => Some(Self::RelayUrl),
            _ => None,
        }
    }

    pub const fn style(self) -> TextInputStyle {
        match self {
            Self::BillPrice | Self::PayAmount => TextInputStyle {
                font_size: 13.0,
                max_chars: 12,
                filter: TextFilter::Decimal,
                masked: false,
                invalid: false,
            },
            Self::PayNote => TextInputStyle {
                font_size: 13.0,
                max_chars: 32,
                filter: TextFilter::Any,
                masked: false,
                invalid: false,
            },
            Self::MemberName => TextInputStyle {
                font_size: 13.0,
                max_chars: 24,
                filter: TextFilter::Any,
                masked: false,
                invalid: false,
            },
            Self::GroupCode => TextInputStyle {
                font_size: 13.0,
                max_chars: 48,
                filter: TextFilter::Any,
                masked: false,
                invalid: false,
            },
            Self::RelayUrl => TextInputStyle {
                font_size: 13.0,
                max_chars: 128,
                filter: TextFilter::Any,
                masked: false,
                invalid: false,
            },
        }
    }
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
    pub kit: UiKit,
    pub appearance: AppearanceState,
    pub options_modal: ModalState,
    pub updates_modal: ModalState,
    pub active_edit: Option<TextEditState>,
    pub ime_preedit: Option<String>,
    pub confirm_reset_until: Option<Instant>,
    pub confirm_leave_until: Option<Instant>,
    pub lens_y: f32,
    pub lens_vel: f32,
    pub lens_at: Instant,
    pub animating: bool,
    pub header_controls: Vec<Rect>,
    pub modal_rect: Option<Rect>,
    pub last_hover_ibeam: bool,
    pub last_hover_hand: bool,
    pub activity_scroll: f32,
    pub chats_scroll: f32,
    pub offset_secs: i64,
    last_route: (Page, Overlay),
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
            kit: UiKit::new(),
            appearance: AppearanceState::default(),
            options_modal: ModalState::default(),
            updates_modal: ModalState::default(),
            active_edit: None,
            ime_preedit: None,
            confirm_reset_until: None,
            confirm_leave_until: None,
            lens_y: Page::Overview.nav_y(),
            lens_vel: 0.0,
            lens_at: Instant::now(),
            animating: false,
            header_controls: Vec::new(),
            modal_rect: None,
            last_hover_ibeam: false,
            last_hover_hand: false,
            activity_scroll: 0.0,
            chats_scroll: 0.0,
            offset_secs,
            last_route: (Page::Overview, Overlay::None),
        }
    }

    pub fn is_editing(&self) -> bool {
        self.active_edit.is_some() || self.appearance.hex_edit.is_some()
    }

    pub fn on_blur(&mut self) {
        self.kit.release_drags();
        self.appearance.modal.end_drag();
        self.options_modal.end_drag();
        self.updates_modal.end_drag();
        if let Some(ed) = self.active_edit.as_mut() {
            ed.drag_selecting = false;
        }
        if let Some(ed) = self.appearance.hex_edit.as_mut() {
            ed.drag_selecting = false;
        }
    }

    pub fn close_overlay(&mut self) {
        self.commit_edit();
        let _ = self.appearance.commit_hex(&mut self.settings.theme);
        self.appearance.reset_transient();
        self.options_modal.reset();
        self.updates_modal.reset();
        self.overlay = Overlay::None;
        self.modal_rect = None;
        self.kit.focus.clear();
    }

    pub fn set_notice(&mut self, msg: impl Into<String>, now: Instant) {
        self.kit.show_toast(msg, Duration::from_secs(5), now);
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let mut changed = self.kit.tick(
            now,
            self.active_edit
                .as_ref()
                .or(self.appearance.hex_edit.as_ref()),
            self.settings.theme.reduce_motion,
        );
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
        (self.lens_y - self.page.nav_y()).abs() > 0.15
            || self.lens_vel.abs() > 1.2
            || self.animating
            || self.kit.wants_animation(
                self.active_edit
                    .as_ref()
                    .or(self.appearance.hex_edit.as_ref()),
            )
            || self.appearance.modal.is_dragging()
            || self.options_modal.is_dragging()
            || self.updates_modal.is_dragging()
    }

    pub fn go(&mut self, page: Page) {
        if self.page != page {
            self.commit_edit();
            self.page = page;
            self.kit.focus.clear();
            self.activity_scroll = 0.0;
            self.chats_scroll = 0.0;
        }
    }

    pub fn commit_edit(&mut self) -> UiAction {
        let Some(ed) = self.active_edit.take() else {
            return UiAction::None;
        };
        let Some(field) = EditField::from_id(ed.id) else {
            return UiAction::None;
        };
        let t = ed.text.trim();
        match field {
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

    pub fn on_char(&mut self, ch: char, now: Instant) {
        if let Some(ed) = self.appearance.hex_edit.as_mut() {
            if ed.insert_char(ch, now) {
                self.kit.caret_blink_visible = true;
                let _ = self.appearance.sync_live_hex(&mut self.settings.theme);
            }
            return;
        }
        if let Some(ed) = self.active_edit.as_mut()
            && ed.insert_char(ch, now)
        {
            self.kit.caret_blink_visible = true;
        }
    }

    pub fn on_key(&mut self, key: Key, clipboard: Option<&str>, now: Instant) -> UiAction {
        if let Some(ed) = self.appearance.hex_edit.as_mut() {
            self.kit.caret_blink_visible = true;
            if key == Key::Paste {
                if let Some(clip) = clipboard {
                    let clean: String = clip.chars().filter(|&c| c != '\r' && c != '\n').collect();
                    ed.insert_str(&clean, now);
                } else {
                    let _ = ed.on_key(Key::Paste, now);
                }
                let _ = self.appearance.sync_live_hex(&mut self.settings.theme);
                return UiAction::None;
            }
            if matches!(key, Key::Tab | Key::BackTab) {
                let _ = self.appearance.commit_hex(&mut self.settings.theme);
                let _ = self.kit.focus.on_key(key, false);
                return UiAction::None;
            }
            match ed.on_key(key, now) {
                EditKeyOutcome::Commit => {
                    let _ = self.appearance.commit_hex(&mut self.settings.theme);
                }
                EditKeyOutcome::Cancel => {
                    let orig = ed.original.clone();
                    self.appearance.hex_edit = None;
                    let hex = orig.trim().trim_start_matches('#');
                    if hex.len() == 6
                        && let Ok(val) = u32::from_str_radix(hex, 16)
                    {
                        let slot = self.appearance.color_slot.min(theme::COLOR_SLOT_COUNT - 1);
                        self.settings.theme.set_color_slot(slot, val);
                        let (h, s, v) = theme::rgb_to_hsv(val);
                        self.appearance.picker_hsv = Some((slot, h, s, v));
                    }
                }
                EditKeyOutcome::Modified => {
                    let _ = self.appearance.sync_live_hex(&mut self.settings.theme);
                }
                EditKeyOutcome::Ignored => {}
            }
            return UiAction::None;
        }

        if let Some(ed) = self.active_edit.as_mut() {
            self.kit.caret_blink_visible = true;
            let field = EditField::from_id(ed.id);
            if key == Key::Paste {
                if let Some(clip) = clipboard {
                    let clean: String = clip.chars().filter(|&c| c != '\r' && c != '\n').collect();
                    ed.insert_str(&clean, now);
                } else {
                    let _ = ed.on_key(Key::Paste, now);
                }
                return UiAction::None;
            }
            if matches!(key, Key::Tab | Key::BackTab) {
                self.commit_edit();
                let _ = self.kit.focus.on_key(key, false);
                return UiAction::None;
            }
            match ed.on_key(key, now) {
                EditKeyOutcome::Cancel => {
                    self.active_edit = None;
                    return UiAction::None;
                }
                EditKeyOutcome::Commit => {
                    self.commit_edit();
                    if matches!(field, Some(EditField::PayAmount | EditField::PayNote)) {
                        self.try_add_transfer(crate::time_util::now_utc(), now);
                    } else if matches!(
                        field,
                        Some(EditField::MemberName | EditField::GroupCode | EditField::RelayUrl)
                    ) && self.sync_cfg.enabled
                    {
                        self.sync_dirty = false;
                        return UiAction::ApplySync;
                    }
                    return UiAction::None;
                }
                EditKeyOutcome::Modified | EditKeyOutcome::Ignored => return UiAction::None,
            }
        }

        match key {
            Key::Escape => {
                if self.overlay == Overlay::Appearance {
                    if self.appearance.handle_escape() {
                        self.overlay = Overlay::None;
                        self.modal_rect = None;
                        self.kit.focus.clear();
                    }
                    UiAction::None
                } else if self.overlay != Overlay::None {
                    self.close_overlay();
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
                self.go(Page::ALL[(idx + 1) % Page::ALL.len()]);
                UiAction::None
            }
            Key::PreviousPage if self.overlay == Overlay::None => {
                let idx = Page::ALL
                    .iter()
                    .position(|&p| p == self.page)
                    .unwrap_or(0);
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
            other => {
                let _ = self.kit.focus.on_key(other, false);
                UiAction::None
            }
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
                format!(
                    "Added {} transfer from Family.",
                    self.billing.currency.format(amt)
                ),
                now_inst,
            );
        } else {
            self.set_notice("Enter a valid transfer amount first.", now_inst);
        }
    }

    /// Renders a complete Quota Watch Liquid Glass frame and returns any triggered `UiAction`.
    pub fn draw(
        &mut self,
        cv: &mut Canvas,
        snap: &DashboardSnapshot,
        raw_inp: InputState,
        layered: bool,
        now_utc: i64,
    ) -> UiAction {
        let p = Paint::from_theme(self.settings.theme, cv.accessibility, layered);
        let inp = self.kit.begin_frame(raw_inp, p.still);
        let route_before = (self.page, self.overlay);

        if self.overlay == Overlay::None {
            self.appearance.reset_transient();
            self.options_modal.reset();
            self.updates_modal.reset();
        }

        let (wpx, hpx) = cv.size();
        let scale = cv.scale();
        let (lw, lh) = (wpx as f32 / scale, hpx as f32 / scale);

        let modal_open = self.overlay != Overlay::None;
        if !modal_open && inp.clicked {
            for page in Page::ALL {
                let cy = page.nav_y();
                let r = Rect::new(12.0, cy - 17.0, RAIL_W - 24.0, 34.0);
                if inp.clicked_in(r) {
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
        let _lens_moving = integrate_spring(
            &mut self.lens_y,
            &mut self.lens_vel,
            target_y,
            dt,
            300.0,
            23.5,
            0.15,
            p.still,
        );

        let skip_desktop_planes = cv.live_desktop && !p.solid;
        let need_content = !skip_desktop_planes;
        let need_surfaces = !skip_desktop_planes || modal_open;
        cv.begin_frame(
            wpx as u32,
            hpx as u32,
            scale,
            p.bg,
            need_content,
            need_surfaces,
        );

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

        cv.uniforms = FrameUniforms::from_theme_paint(
            wpx as u32,
            hpx as u32,
            scale,
            self.settings.theme,
            p,
            cv.window_active,
            (inp.mx, inp.my),
            RAIL_W,
            8.0,
            GlassCorner::Squircle,
        );

        // Pass 1: Underlay ambient light + chart wash
        if need_content {
            if !p.solid {
                cv.ambient_wash(140.0, 120.0, 360.0, p.accent, if p.dark { 22 } else { 14 });
                cv.ambient_wash(
                    lw - 180.0,
                    lh - 120.0,
                    420.0,
                    p.secondary,
                    if p.dark { 18 } else { 11 },
                );
                cv.ambient_wash(
                    lw * 0.55,
                    80.0,
                    300.0,
                    p.accent,
                    if p.dark { 12 } else { 8 },
                );
            }
            if self.page == Page::Overview {
                overview::draw_underlay(cv, p, self, snap, now_utc);
            }
        }

        // Pass 2: Split surface + crisp foreground semantic ink
        cv.begin_ink_layer(!p.solid);

        let bg_inp = if modal_open { inp.masked() } else { inp };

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
            let rail_hov = self.kit.anim.step(
                0x51de_ba01,
                if bg_inp.mx >= 0.0 && bg_inp.mx <= RAIL_W {
                    0.45
                } else {
                    0.0
                },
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

            let blob_in = blob_r.contains(bg_inp.mx, bg_inp.my);
            let blob_hov =
                self.kit
                    .anim
                    .step(0x51de_b10b, if blob_in { 1.0 } else { 0.0 }, 20.0);
            let blob_prs = self.kit.anim.step(
                0x51de_b10c,
                if blob_in && bg_inp.down { 1.0 } else { 0.0 },
                30.0,
            );
            let blob_tint = theme::blend(rail_tint, p.accent, if p.dark { 0.34 } else { 0.24 });
            cv.push_glass(
                blob_r.inflate(-blob_prs),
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
        let content_rect = Rect::new(
            RAIL_W + 24.0,
            HEADER_H + 14.0,
            lw - RAIL_W - 48.0,
            lh - HEADER_H - 28.0,
        );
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

        // ── Active Modal Overlay (Appearance / Options / Updates) ──
        self.modal_rect = None;
        if modal_open {
            let ov_act = overlays::draw(cv, p, self, snap, lw, lh, inp);
            if ov_act != UiAction::None {
                action = ov_act;
            }
        }

        // Clicking outside an active text field commits & unfocuses it immediately.
        if inp.pressed && !self.kit.input_hit && self.active_edit.is_some() {
            self.commit_edit();
        }
        if inp.pressed && !self.kit.input_hit && self.appearance.hex_edit.is_some() {
            let _ = self.appearance.commit_hex(&mut self.settings.theme);
        }

        // Release drags on mouse-up AFTER overlays/widgets processed release
        if !inp.down {
            self.kit.release_drags();
            self.appearance.modal.end_drag();
            self.options_modal.end_drag();
            self.updates_modal.end_drag();
            if let Some(ed) = self.active_edit.as_mut() {
                ed.drag_selecting = false;
            }
            if let Some(ed) = self.appearance.hex_edit.as_mut() {
                ed.drag_selecting = false;
            }
        }

        let route_after = (self.page, self.overlay);
        let route_changed = route_after != route_before;
        self.last_route = route_after;
        self.animating = self.kit.end_frame(cv, p, lw, lh, route_changed);

        self.last_hover_ibeam = self.kit.hover_input
            || self.active_edit.as_ref().is_some_and(|e| e.drag_selecting)
            || self
                .appearance
                .hex_edit
                .as_ref()
                .is_some_and(|e| e.drag_selecting);
        self.last_hover_hand =
            !self.last_hover_ibeam && cv.controls.iter().any(|r| r.contains(inp.mx, inp.my));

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

        draw_brand_mark(cv, 22.0, 21.0, p.accent, p.secondary);
        cv.text(Font::Semibold, 16.5, 50.0, 21.0, ink, "Quota Watch");

        cv.text(Font::Semibold, 11.5, 22.0, 68.0, muted, "MONITOR");
        cv.text(Font::Semibold, 11.5, 22.0, 218.0, muted, "SHARING");

        // Unified gliding Liquid Glass hover pill across inactive nav items (zero vertical bars)
        let mut hov_inactive_y = None;
        for page in Page::ALL {
            let cy = page.nav_y();
            let r = Rect::new(12.0, cy - 17.0, RAIL_W - 24.0, 34.0);
            if r.contains(inp.mx, inp.my) && self.page != page {
                hov_inactive_y = Some(cy);
                break;
            }
        }
        let prev_hov_vis = self.kit.anim.peek(0x51de_4001).unwrap_or(0.0);
        let hov_vis = self.kit.anim.step(
            0x51de_4001,
            if hov_inactive_y.is_some() { 1.0 } else { 0.0 },
            22.0,
        );
        let hov_pt = self.kit.anim.step(
            0x51de_4003,
            if hov_inactive_y.is_some() && inp.down {
                1.0
            } else {
                0.0
            },
            32.0,
        );
        let hov_target = hov_inactive_y
            .or_else(|| self.kit.anim.spring_peek(0x51de_4002))
            .unwrap_or(self.page.nav_y());
        let (hov_y, hov_vel) = self.kit.anim.spring_px(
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
            if inp.clicked_in(r) {
                self.go(page);
            }
        }

        // Compact single-row rail footer
        let sep_y = lh - 74.0;
        cv.fill_ink(Rect::new(18.0, sep_y, RAIL_W - 36.0, 1.0), ink, 34);

        let status_dot = if snap.connected { p.ok } else { p.warn };
        cv.dot(26.0, sep_y + 19.0, 3.6, status_dot);
        cv.text_clip(
            Font::Semibold,
            13.0,
            Rect::new(36.0, sep_y + 8.0, 92.0, 22.0),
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
            format!("{n} PC{} live", if n == 1 { "" } else { "s" })
        } else if snap.connected {
            snap.ls_version.clone()
        } else {
            "Offline".into()
        };
        cv.text_right(
            Font::Regular,
            11.5,
            RAIL_W - 18.0,
            sep_y + 12.0,
            muted,
            &sub,
        );

        let gh_r = Rect::new(16.0, lh - 36.0, 92.0, 26.0);
        cv.register(gh_r);
        let gh_hov = gh_r.contains(inp.mx, inp.my);
        let gh_ht = self
            .kit
            .anim
            .step(0x51de_f001, if gh_hov { 1.0 } else { 0.0 }, 22.0);
        let gh_pt = self.kit.anim.step(
            0x51de_f002,
            if gh_hov && inp.down { 1.0 } else { 0.0 },
            34.0,
        );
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
        if inp.clicked_in(gh_r) {
            act = UiAction::OpenGitHub;
        }

        let ver_r = Rect::new(112.0, lh - 36.0, 100.0, 26.0);
        cv.register(ver_r);
        let ver_hov = ver_r.contains(inp.mx, inp.my);
        let ver_ht = self
            .kit
            .anim
            .step(0x51de_f003, if ver_hov { 1.0 } else { 0.0 }, 22.0);
        let ver_pt = self.kit.anim.step(
            0x51de_f004,
            if ver_hov && inp.down { 1.0 } else { 0.0 },
            34.0,
        );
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
                cv.rounded_ink(
                    ver_draw,
                    8.0,
                    ink,
                    ((16.0 + 18.0 * ver_pt) * ver_ht) as u8,
                );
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
        if inp.clicked_in(ver_r) {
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

        cv.text(Font::Semibold, 22.0, RAIL_W + 24.0, 19.0, ink, self.page.title());
        cv.fill_ink(
            Rect::new(RAIL_W, HEADER_H, lw - RAIL_W, 1.0),
            ink,
            if p.solid { 36 } else { 24 },
        );

        let start_ctrl = cv.controls.len();

        let cap_tint = p.raised;
        let pill_r = Rect::new(pill_x, 14.0, pill_w, 36.0);
        cv.register(pill_r);
        let pill_hov = pill_r.contains(inp.mx, inp.my);
        let pill_ht = self
            .kit
            .anim
            .step(0xca01, if pill_hov { 1.0 } else { 0.0 }, 20.0);
        let pill_pt = self.kit.anim.step(
            0xca02,
            if pill_hov && inp.down { 1.0 } else { 0.0 },
            32.0,
        );
        if !p.solid {
            cv.push_glass(
                pill_r.inflate(-pill_pt),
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
            cv.rounded_ink(
                pill_r,
                18.0,
                ink,
                ((15.0 + 17.0 * pill_pt) * pill_ht) as u8,
            );
        }
        cv.text_clip(Font::Semibold, 13.0, pill_r, ink, pill_text, true);
        if inp.clicked_in(pill_r) {
            self.go(if snap.sync.enabled {
                Page::Team
            } else {
                Page::Overview
            });
        }

        // Floating toolbar capsule: Options | Appearance
        let toolbar_r = Rect::new(toolbar_x, 14.0, toolbar_w, 36.0);
        let tb_hov = toolbar_r.contains(inp.mx, inp.my);
        let tb_ht = self
            .kit
            .anim
            .step(0xca03, if tb_hov { 1.0 } else { 0.0 }, 18.0);
        let tb_pt = self.kit.anim.step(
            0xca04,
            if tb_hov && inp.down { 1.0 } else { 0.0 },
            30.0,
        );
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

        let tb_items = [
            (opt_r, "Options", Overlay::Options),
            (app_r, "Appearance", Overlay::Appearance),
        ];
        let hovered_half = tb_items
            .iter()
            .find(|(r, _, _)| r.contains(inp.mx, inp.my))
            .map(|(r, _, _)| *r);
        let prev_tb_vis = self.kit.anim.peek(0xca10).unwrap_or(0.0);
        let tb_vis = self.kit.anim.step(
            0xca10,
            if hovered_half.is_some() { 1.0 } else { 0.0 },
            22.0,
        );
        let tb_prs = self.kit.anim.step(
            0xca13,
            if hovered_half.is_some() && inp.down {
                1.0
            } else {
                0.0
            },
            32.0,
        );
        let snap_tb = hovered_half.is_some() && prev_tb_vis <= 0.02;
        let tgt_x = hovered_half
            .map(|r| r.x)
            .or_else(|| self.kit.anim.spring_peek(0xca11))
            .unwrap_or(opt_r.x);
        let tgt_w = hovered_half
            .map(|r| r.w)
            .or_else(|| self.kit.anim.spring_peek(0xca12))
            .unwrap_or(opt_r.w);
        let (hx, hvx) = self.kit.anim.spring_px(0xca11, tgt_x, 380.0, 27.0, snap_tb);
        let (hw, _) = self.kit.anim.spring_px(0xca12, tgt_w, 380.0, 27.0, snap_tb);
        if tb_vis > 0.01 {
            let stretch = (hvx.abs() * 0.008).min(8.0);
            let min_x = toolbar_x + 2.0;
            let max_r = toolbar_x + toolbar_w - 2.0;
            let x0 = (hx + 2.0 - stretch * 0.5).clamp(min_x, max_r - 24.0);
            let x1 = (hx + hw - 2.0 + stretch * 0.5).clamp(x0 + 24.0, max_r);
            let pill_draw = Rect::new(x0, 16.0, x1 - x0, 32.0).inflate(-0.8 * tb_prs);
            if p.solid {
                cv.rounded_ink(
                    pill_draw,
                    16.0,
                    ink,
                    ((16.0 + 18.0 * tb_prs) * tb_vis) as u8,
                );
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
            if inp.clicked_in(r) {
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
            let ht = self
                .kit
                .anim
                .step(0xca30 + i as u64, if hov { 1.0 } else { 0.0 }, 22.0);
            let pt = self.kit.anim.step(
                0xca40 + i as u64,
                if hov && inp.down { 1.0 } else { 0.0 },
                34.0,
            );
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
                        if is_close {
                            GlassKind::PrimaryBtn
                        } else {
                            GlassKind::Button
                        },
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
            if inp.clicked_in(r) {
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

// ── Thin Widget Adapters Delegating Directly to `liquid_glass_win::ui` ────────

pub fn draw_card(ui: &mut UiState, cv: &mut Canvas, p: Paint, r: Rect, inp: InputState) {
    lg_ui::draw_card(&mut ui.kit, cv, p, r, inp);
}

#[allow(clippy::too_many_arguments)]
pub fn draw_btn(
    ui: &mut UiState,
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    label: &str,
    primary: bool,
    danger: bool,
    inp: InputState,
) -> bool {
    let style = if danger {
        ButtonStyle::Danger
    } else if primary {
        ButtonStyle::Primary
    } else {
        ButtonStyle::Secondary
    };
    lg_ui::draw_btn(&mut ui.kit, cv, p, r, label, style, inp)
}

pub fn draw_toggle(
    ui: &mut UiState,
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    label: &str,
    on: bool,
    inp: InputState,
) -> bool {
    lg_ui::draw_toggle(&mut ui.kit, cv, p, r, label, on, inp)
}

pub fn draw_segment(
    ui: &mut UiState,
    cv: &mut Canvas,
    p: Paint,
    r: Rect,
    labels: &[&str],
    current: usize,
    inp: InputState,
) -> Option<usize> {
    lg_ui::draw_segment(&mut ui.kit, cv, p, r, labels, current, inp)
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
    lg_ui::draw_slider(
        &mut ui.kit,
        cv,
        p,
        stable_id(0x5100, id),
        r,
        label,
        value_text,
        value,
        min,
        max,
        inp,
    )
}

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
    lg_ui::draw_scrollbar(
        &mut ui.kit,
        cv,
        p,
        stable_id(0x5c00, id),
        track,
        scroll,
        visible_items,
        total_items,
        inp,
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
    if inp.pressed
        && r.contains(inp.mx, inp.my)
        && ui.active_edit.as_ref().is_some_and(|e| e.id != field.id())
    {
        ui.commit_edit();
    }
    let _ = lg_ui::draw_text_input(
        &mut ui.kit,
        &mut ui.active_edit,
        cv,
        p,
        field.id(),
        r,
        current,
        placeholder,
        field.style(),
        ui.ime_preedit.as_deref(),
        inp,
    );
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

/// Runs a headless non-activating D3D11 GPU Liquid Glass audit of Quota Watch pages, modals,
/// Reduce Transparency mode, idle 0-FPS stability, and tray popup preview.
#[cfg(test)]
fn run_gpu_audit(out_dir: Option<&std::path::Path>) -> Result<String, String> {
    use crate::native::{LOGICAL_H, LOGICAL_W};
    use liquid_glass_win::{AuditRunner, render_popup_preview_png};

    if let Some(dir) = out_dir {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut runner = AuditRunner::new("Nyades.QuotaWatch.Audit", LOGICAL_W, LOGICAL_H)
        .map_err(|e| e.to_string())?;
    let (wpx, hpx) = runner.size();
    let scale = runner.scale();
    let mut cv = Canvas::new().map_err(|e| e.to_string())?;

    let now_utc = 1_796_620_000i64;
    let snap = crate::tracker::demo_snapshot_with_team(now_utc);
    let mut sync_cfg = SyncConfig::default();
    sync_cfg.enabled = true;
    sync_cfg.member_name = "Nyades".into();
    sync_cfg.group_code = "QW-7F4K-9M2P-X8V3-R5Q1".into();
    let mut billing = BillingStore::default();
    billing.monthly_price = 20.0;
    billing.add_transfer(2026, 12, now_utc - 86_400 * 2, 7.50, "Mid-month split");

    let mut ui = UiState::new(Settings::default(), sync_cfg, billing, now_utc, 0);
    let mut t = Instant::now();
    let make_inp = |mx: f32, my: f32, now: Instant| InputState {
        mx,
        my,
        press_x: mx,
        press_y: my,
        pressed: false,
        down: false,
        clicked: false,
        right_clicked: false,
        wheel: 0.0,
        ctrl: false,
        shift: false,
        now,
    };

    let mut capture_case = |name: &str,
                            ui: &mut UiState,
                            theme_idx: u8,
                            solid: bool,
                            page: Page,
                            overlay: Overlay,
                            color_pop: Option<usize>,
                            hover: (f32, f32)|
     -> Result<(), String> {
        ui.settings.theme.apply_preset(theme_idx);
        ui.settings.theme.reduce_transparency = solid;
        ui.settings.theme.reduce_motion = true;
        ui.page = page;
        ui.lens_y = page.nav_y();
        ui.lens_vel = 0.0;
        ui.overlay = overlay;
        ui.appearance.reset_transient();
        ui.appearance.color_popup = color_pop;
        if let Some(slot) = color_pop {
            ui.appearance.color_slot = slot;
            let (h, s, v) = theme::rgb_to_hsv(ui.settings.theme.color_slot(slot));
            ui.appearance.picker_hsv = Some((slot, h, s, v));
        }
        t += Duration::from_millis(20);
        let [bg, _, _, _] = ui.settings.theme.palette();
        cv.set_viewport(wpx as u32, hpx as u32, scale);
        let _ = ui.draw(&mut cv, &snap, make_inp(hover.0, hover.1, t), !solid, now_utc);
        let rep = runner.capture(&cv, bg).map_err(|e| e.to_string())?;
        if !rep.premultiplied_valid {
            return Err(format!("{name}: invalid premultiplied BGRA pixel"));
        }
        if let Some(dir) = out_dir {
            rep.save_png(&dir.join(format!("{name}.png")), bg)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    };

    capture_case(
        "overview-dark-loupe",
        &mut ui,
        0,
        false,
        Page::Overview,
        Overlay::None,
        None,
        (680.0, 428.0),
    )?;
    capture_case(
        "overview-light",
        &mut ui,
        1,
        false,
        Page::Overview,
        Overlay::None,
        None,
        (-100.0, -100.0),
    )?;
    capture_case(
        "chats-dark",
        &mut ui,
        0,
        false,
        Page::Chats,
        Overlay::None,
        None,
        (-100.0, -100.0),
    )?;
    capture_case(
        "team-dark",
        &mut ui,
        0,
        false,
        Page::Team,
        Overlay::None,
        None,
        (-100.0, -100.0),
    )?;
    capture_case(
        "billing-dark",
        &mut ui,
        0,
        false,
        Page::Billing,
        Overlay::None,
        None,
        (-100.0, -100.0),
    )?;
    capture_case(
        "appearance-modal",
        &mut ui,
        0,
        false,
        Page::Overview,
        Overlay::Appearance,
        None,
        (-100.0, -100.0),
    )?;
    capture_case(
        "appearance-color-popover",
        &mut ui,
        0,
        false,
        Page::Overview,
        Overlay::Appearance,
        Some(7),
        (-100.0, -100.0),
    )?;
    capture_case(
        "reduce-transparency",
        &mut ui,
        0,
        true,
        Page::Overview,
        Overlay::None,
        None,
        (-100.0, -100.0),
    )?;

    // Idle 0/500 stability check with animations enabled and modal closed
    ui.settings.theme.apply_preset(0);
    ui.settings.theme.reduce_transparency = false;
    ui.settings.theme.reduce_motion = false;
    ui.overlay = Overlay::None;
    ui.page = Page::Overview;
    ui.lens_y = Page::Overview.nav_y();
    ui.lens_vel = 0.0;
    ui.kit.anim.reset();
    for _ in 0..10 {
        t += Duration::from_millis(16);
        cv.set_viewport(wpx as u32, hpx as u32, scale);
        let _ = ui.draw(&mut cv, &snap, make_inp(-100.0, -100.0, t), true, now_utc);
    }
    let mut idle_frames = 0usize;
    for _ in 0..500 {
        t += Duration::from_millis(16);
        cv.set_viewport(wpx as u32, hpx as u32, scale);
        let _ = ui.draw(&mut cv, &snap, make_inp(-100.0, -100.0, t), true, now_utc);
        if ui.wants_animation() {
            idle_frames += 1;
        }
    }
    if idle_frames != 0 {
        return Err(format!("Idle stability check failed: {idle_frames}/500 animated frames"));
    }

    if let Some(dir) = out_dir {
        let popup_spec =
            crate::popup::build_spec(crate::theme::Theme::default(), "94% · 88%", true);
        render_popup_preview_png(
            &dir.join("tray-popup.png"),
            &popup_spec,
            scale,
            Some(crate::popup::Action::Open as i32),
        )
        .map_err(|e| e.to_string())?;
    }

    Ok(format!(
        "quota-watch GPU audit ok · size={wpx}x{hpx} scale={scale:.2} idle_frames=0/500"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{LOGICAL_H, LOGICAL_W};
    use crate::theme::Theme;

    fn make_input(
        mx: f32,
        my: f32,
        pressed: bool,
        down: bool,
        clicked: bool,
        now: Instant,
    ) -> InputState {
        InputState {
            mx,
            my,
            press_x: mx,
            press_y: my,
            pressed,
            down,
            clicked,
            right_clicked: false,
            wheel: 0.0,
            ctrl: false,
            shift: false,
            now,
        }
    }

    fn idle_input() -> InputState {
        make_input(-100.0, -100.0, false, false, false, Instant::now())
    }

    #[test]
    fn liquid_glass_pages_modals_and_contrast_render_cleanly() {
        let now_utc = 1_796_620_000i64;
        let snap = crate::tracker::demo_snapshot_with_team(now_utc);
        let mut cv = Canvas::new().expect("canvas init");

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

            for r in &cv.controls {
                assert!(
                    r.x >= -2.0
                        && r.y >= -2.0
                        && r.x + r.w <= LOGICAL_W + 2.0
                        && r.y + r.h <= LOGICAL_H + 2.0,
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
        let mut settings = Settings::default();
        settings.theme.reduce_motion = true;
        let mut ui = UiState::new(
            settings,
            SyncConfig::default(),
            BillingStore::default(),
            now_utc,
            0,
        );
        ui.overlay = Overlay::Appearance;

        let t0 = Instant::now();
        let draw_step = |ui: &mut UiState, cv: &mut Canvas, inp: InputState| {
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(LOGICAL_W as u32, LOGICAL_H as u32, 1.0, bg);
            let _ = ui.draw(cv, &snap, inp, true, now_utc);
        };

        // 1. Initial centered Appearance modal: (1160 - 760)/2 = 200, (700 - 586)/2 = 57
        draw_step(&mut ui, &mut cv, make_input(300.0, 80.0, false, false, false, t0));
        let r0 = ui.modal_rect.expect("modal_rect");
        assert!((r0.x - 200.0).abs() < 1.0 && (r0.y - 57.0).abs() < 1.0, "r0={r0:?}");

        // 2. Drag modal title bar right by +140px and down by +40px
        draw_step(&mut ui, &mut cv, make_input(300.0, 80.0, true, true, false, t0));
        draw_step(&mut ui, &mut cv, make_input(440.0, 120.0, false, true, false, t0));
        draw_step(&mut ui, &mut cv, make_input(440.0, 120.0, false, false, true, t0));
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
            (r1.y - (57.0 + 40.0)).abs() < 1.0,
            "Modal should move down by +40px: {r1:?}"
        );

        // 3. Press Background blur slider inside modal, drag WAY outside window, and release outside
        let col_w = (r1.w - 44.0 - 28.0) * 0.5;
        let blur_slider_x = r1.x + 22.0 + col_w + 28.0 + 80.0;
        let blur_slider_y = r1.y + 62.0 + 48.0 + 22.0 + 38.0 + 42.0 + 17.0;
        draw_step(
            &mut ui,
            &mut cv,
            make_input(blur_slider_x, blur_slider_y, true, true, false, t0),
        );
        assert!(
            ui.kit.drag_slider.is_some(),
            "Should start dragging bg_blur slider"
        );
        draw_step(&mut ui, &mut cv, make_input(1500.0, -40.0, false, true, false, t0));
        assert_eq!(
            ui.settings.theme.background_blur, 100,
            "Slider should clamp to 100% outside window"
        );
        draw_step(&mut ui, &mut cv, make_input(1500.0, -40.0, false, false, true, t0));
        assert_eq!(
            ui.overlay,
            Overlay::Appearance,
            "Releasing slider outside modal/window must NEVER close the modal"
        );
        assert!(ui.kit.drag_slider.is_none(), "drag_slider should reset after release");

        // 4. Click "Borders" element color chip (slot 6: col 0, row 3) -> opens floating Color Popover
        let chip6_x = r1.x + 22.0 + 40.0;
        let chip6_y = r1.y + 62.0 + 138.0 + 3.0 * 42.0 + 17.0;
        draw_step(&mut ui, &mut cv, make_input(chip6_x, chip6_y, true, true, false, t0));
        draw_step(&mut ui, &mut cv, make_input(chip6_x, chip6_y, false, false, true, t0));
        assert_eq!(
            ui.appearance.color_popup,
            Some(6),
            "Clicking Borders element chip should open floating color popover for slot 6"
        );

        // Click outside popover -> closes ONLY color popover, keeping Appearance open
        draw_step(&mut ui, &mut cv, make_input(20.0, 300.0, true, true, false, t0));
        draw_step(&mut ui, &mut cv, make_input(20.0, 300.0, false, false, true, t0));
        assert_eq!(
            ui.appearance.color_popup, None,
            "Outside click should close floating color popover first"
        );
        assert_eq!(
            ui.overlay,
            Overlay::Appearance,
            "Closing color popover must keep Appearance modal open"
        );

        // 5. Clean backdrop click dismisses the modal
        draw_step(&mut ui, &mut cv, make_input(20.0, 300.0, true, true, false, t0));
        draw_step(&mut ui, &mut cv, make_input(20.0, 300.0, false, false, true, t0));
        assert_eq!(ui.overlay, Overlay::None, "Clean outside click should dismiss modal");
    }

    #[test]
    fn activity_scrollbar_is_grabbable_and_draggable() {
        let now_utc = 1_796_700_000i64;
        let mut snap = crate::tracker::demo_snapshot_with_team(now_utc);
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

        let t0 = Instant::now();
        let draw_step = |ui: &mut UiState, cv: &mut Canvas, inp: InputState| {
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(LOGICAL_W as u32, LOGICAL_H as u32, 1.0, bg);
            let _ = ui.draw(cv, &snap, inp, true, now_utc);
        };

        let sb_x = LOGICAL_W - 24.0 - 11.0;
        let thumb_start_y = HEADER_H + 14.0 + 44.0 + 14.0 + 28.0 + 18.0;
        draw_step(&mut ui, &mut cv, make_input(sb_x, thumb_start_y, false, false, false, t0));
        assert_eq!(ui.activity_scroll, 0.0);

        draw_step(&mut ui, &mut cv, make_input(sb_x, thumb_start_y, true, true, false, t0));
        assert!(ui.kit.scroll_drag.is_some(), "Scrollbar thumb must grab on press");
        draw_step(
            &mut ui,
            &mut cv,
            make_input(sb_x, thumb_start_y + 180.0, false, true, false, t0),
        );
        assert!(
            ui.activity_scroll > 5.0,
            "Dragging scrollbar down should advance activity_scroll (got {})",
            ui.activity_scroll
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_input(sb_x, thumb_start_y + 180.0, false, false, true, t0),
        );
        assert!(ui.kit.scroll_drag.is_none(), "scroll_drag should release on mouse up");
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
        let draw_step = |ui: &mut UiState, cv: &mut Canvas, inp: InputState| {
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(LOGICAL_W as u32, LOGICAL_H as u32, 1.0, bg);
            let _ = ui.draw(cv, &snap, inp, true, now_utc);
        };

        let inp_text_x = RAIL_W + 24.0 + 18.0 + 10.0;
        let inp_y = HEADER_H + 14.0 + 46.0 + 18.0 + 32.0 + 18.0 + 16.0;

        let w_alex = cv.measure(Font::Regular, 13.0, "Alex");
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_alex, inp_y, true, true, false, t0),
        );
        assert!(ui.last_hover_ibeam, "Hovering input must activate I-beam cursor");
        let ed = ui.active_edit.as_ref().expect("active_edit should focus on mouse-down");
        assert_eq!(EditField::from_id(ed.id), Some(EditField::MemberName));
        assert_eq!(ed.cursor, 4, "Clicking after 'Alex' must place caret at byte 4");
        assert_eq!(ed.anchor, 4, "Single click must start with empty selection");

        let w_alex_mer = cv.measure(Font::Regular, 13.0, "Alex Mer");
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_alex_mer, inp_y, false, true, false, t0),
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_alex_mer, inp_y, false, false, true, t0),
        );
        let ed = ui.active_edit.as_ref().expect("active_edit stays open after drag");
        assert_eq!(ed.selection(), (4, 8), "Dragging across ' Mer' must select bytes 4..8");
        assert!(!ed.drag_selecting, "drag_selecting must clear on release");

        ui.on_char(' ', t0);
        ui.on_char('N', t0);
        let ed = ui.active_edit.as_ref().unwrap();
        assert_eq!(ed.text, "Alex Ncer");
        assert_eq!(ed.cursor, 6);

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

        let click2_t = t0 + Duration::from_millis(600);
        let w_al = cv.measure(Font::Regular, 13.0, "Al");
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_al, inp_y, true, true, false, click2_t),
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_al, inp_y, false, false, true, click2_t),
        );
        assert_eq!(
            ui.active_edit.as_ref().unwrap().cursor,
            2,
            "Clicking inside focused input must move caret to byte 2"
        );

        let dbl_t = click2_t + Duration::from_millis(120);
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_al, inp_y, true, true, false, dbl_t),
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_al, inp_y, false, false, true, dbl_t),
        );
        assert_eq!(ui.active_edit.as_ref().unwrap().selected_text(), "Alex");

        let tri_t = dbl_t + Duration::from_millis(120);
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_al, inp_y, true, true, false, tri_t),
        );
        draw_step(
            &mut ui,
            &mut cv,
            make_input(inp_text_x + w_al, inp_y, false, false, true, tri_t),
        );
        assert_eq!(ui.active_edit.as_ref().unwrap().selected_text(), "Alex Nyades");

        draw_step(
            &mut ui,
            &mut cv,
            make_input(700.0, 500.0, true, true, false, tri_t + Duration::from_millis(200)),
        );
        assert!(ui.active_edit.is_none(), "Outside click must commit & unfocus text field");
        assert!(!ui.last_hover_ibeam, "I-beam cursor must clear when hovering outside inputs");
        assert_eq!(ui.sync_cfg.member_name, "Alex Nyades");
    }

    #[test]
    fn liquid_glass_springs_glide_smoothly_and_settle_to_idle() {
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

        let mut step_frame = |ui: &mut UiState, mx: f32, my: f32, clicked: bool, dt_ms: u64| {
            t += Duration::from_millis(dt_ms);
            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(LOGICAL_W as u32, LOGICAL_H as u32, 1.0, bg);
            let _ = ui.draw(
                &mut cv,
                &snap,
                make_input(mx, my, false, false, clicked, t),
                true,
                now_utc,
            );
        };

        step_frame(&mut ui, -100.0, -100.0, false, 16);
        assert!(!ui.wants_animation(), "Initial frame at rest must not animate");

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

        ui.settings.theme.reduce_motion = true;
        step_frame(&mut ui, 80.0, Page::Overview.nav_y(), true, 16);
        assert_eq!(ui.page, Page::Overview);
        assert!((ui.lens_y - Page::Overview.nav_y()).abs() < 0.01);
        assert!(
            !ui.wants_animation(),
            "reduce_motion=true must snap instantly without animating"
        );
    }

    #[test]
    fn gpu_audit_renders_all_pages_and_idle_zero_fps() {
        let out_dir = std::env::var_os("QUOTA_WATCH_GPU_AUDIT_DIR").map(std::path::PathBuf::from);
        let msg = run_gpu_audit(out_dir.as_deref()).expect("GPU audit");
        assert!(msg.contains("idle_frames=0/500"), "{msg}");
    }
}
