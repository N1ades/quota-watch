use crate::billing::{self, BillingPeriod, BillingScope, BillingStore, Currency};
use crate::config::{
    ChartMode, ChartRange, ChatSort, ModelGroup, Settings, UI_SCALE_MAX, UI_SCALE_MIN,
    UI_SCALE_STOPS,
};
use crate::ids::*;
use crate::layout::{BoxRect, Layout, Page};
use crate::theme::Theme;
use crate::time_util;
use std::time::{Duration, Instant};

const COLOR_NAMES: [&str; 4] = ["Background", "Panel", "Text", "Accent"];

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = idx.min(s.len());
    s[..clamped]
        .char_indices()
        .next_back()
        .map_or(0, |(i, _)| i)
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = idx.min(s.len());
    s[clamped..]
        .chars()
        .next()
        .map_or(s.len(), |c| clamped + c.len_utf8())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    None,
    Save,
    Hide,
    ToggleStartup,
    RefreshNow,
    CopySummary,
    CopyBill,
    ResetStats,
    OpenFolder,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Startup {
    Checking,
    Unavailable,
    Enabled(bool),
}

impl Startup {
    pub fn label(self) -> &'static str {
        match self {
            Self::Checking => "Checking startup…",
            Self::Unavailable => "Startup unavailable · Retry",
            Self::Enabled(false) => "Start with Windows · Off",
            Self::Enabled(true) => "Start with Windows · On",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Enter,
    Escape,
    Space,
    Backspace,
    Delete,
    A,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Menu {
    Theme,
    Color(usize),
    Scale,
}

pub struct MenuRow {
    pub id: u16,
    pub rect: BoxRect,
    pub label: String,
    pub selected: bool,
    pub swatch: Option<u32>,
}

pub struct Edit {
    pub id: u16,
    pub text: String,
    pub cursor: usize,
    pub select_all: bool,
    original: String,
}

pub struct Widgets {
    pub settings: Settings,
    pub page: Page,
    pub billing: BillingStore,
    pub bill_scope: BillingScope,
    pub bill_year: i64,
    pub bill_month: u32,
    pub pay_amount_draft: String,
    pub pay_note_draft: String,
    pub billing_dirty: bool,
    pub transfer_del_hover: Option<u64>,
    pub startup: Startup,
    pub focus: Option<u16>,
    pub hover: Option<u16>,
    pub pressed: Option<u16>,
    pub notice: String,
    pub popup: Option<Menu>,
    pub menu_index: usize,
    pub color: u32,
    pub edit: Option<Edit>,
    pub chart_hover_x: Option<f32>,
    pub weekly_hover_x: Option<f32>,
    pub chat_sort_hover: Option<ChatSort>,
    pub confirm_reset_until: Option<Instant>,
    down: bool,
    view_top: f32,
    view_height: f32,
    offset_secs: i64,
}

pub fn is_text_field(id: u16) -> bool {
    matches!(id, HEX | BILL_PRICE_INPUT | BILL_PAY_AMOUNT | BILL_PAY_NOTE)
}

pub fn is_slider(id: u16) -> bool {
    matches!(id, POLL_SLIDER | GRACE_SLIDER | BILL_WEIGHT_SLIDER)
}

fn interactive(id: u16) -> bool {
    matches!(
        id,
        SAVE | HIDE
            | RESET_STATS
            | OPEN_DIR
            | STARTUP
            | THEME
            | SCALE_DOWN
            | SCALE_VALUE
            | SCALE_UP
            | POLL_SLIDER
            | GRACE_SLIDER
            | REFRESH
            | COPY
            | FAMILY_ONLY
            | POOLS_TABLE
            | CHATS_TABLE
            | BILL_PRICE_INPUT
            | BILL_DAY_DOWN
            | BILL_DAY_VALUE
            | BILL_DAY_UP
            | BILL_WEIGHT_SLIDER
            | BILL_MONTH_PREV
            | BILL_MONTH_LABEL
            | BILL_MONTH_NEXT
            | BILL_COPY
            | BILL_PAY_AMOUNT
            | BILL_PAY_NOTE
            | BILL_PAY_ADD
            | BILL_PAY_LIST
    ) || NAV_TAB.contains(&id)
        || GROUP_TAB.contains(&id)
        || RANGE_TAB.contains(&id)
        || CHART_MODE.contains(&id)
        || BILL_CURR.contains(&id)
        || BILL_SCOPE.contains(&id)
}

pub fn chat_column_at(r: BoxRect, x: f32, y: f32) -> Option<ChatSort> {
    if y < r.y as f32 || y > (r.y + 23) as f32 || x < r.x as f32 || x > (r.x + r.w) as f32 {
        return None;
    }
    let u = (x - r.x as f32) / (r.w as f32).max(1.);
    if r.w >= 680 {
        Some(if u < 0.27 {
            ChatSort::Chat
        } else if u < 0.35 {
            ChatSort::Ctx
        } else if u < 0.48 {
            ChatSort::Time
        } else if u < 0.55 {
            ChatSort::Steps
        } else if u < 0.64 {
            ChatSort::Fresh
        } else if u < 0.72 {
            ChatSort::Cache
        } else if u < 0.79 {
            ChatSort::Out
        } else if u < 0.85 {
            ChatSort::Img
        } else if u < 0.92 {
            ChatSort::Miss
        } else {
            ChatSort::Share
        })
    } else {
        Some(if u < 0.39 {
            ChatSort::Chat
        } else if u < 0.52 {
            ChatSort::Ctx
        } else if u < 0.66 {
            ChatSort::Fresh
        } else if u < 0.78 {
            ChatSort::Out
        } else if u < 0.89 {
            ChatSort::Miss
        } else {
            ChatSort::Share
        })
    }
}

fn rect(layout: &Layout, id: u16) -> Option<BoxRect> {
    layout.controls.iter().find(|(k, _)| *k == id).map(|p| p.1)
}

fn inside(r: BoxRect, x: f32, y: f32) -> bool {
    x >= r.x as f32 && y >= r.y as f32 && x < (r.x + r.w) as f32 && y < (r.y + r.h) as f32
}

fn fraction(x: f32, left: f32, right: f32) -> f32 {
    ((x - left) / (right - left).max(1.)).clamp(0., 1.)
}

fn step_index(index: usize, count: usize, reverse: bool) -> usize {
    (index + if reverse { count - 1 } else { 1 }) % count
}

impl Widgets {
    pub fn with_billing(
        settings: Settings,
        billing: BillingStore,
        now_utc: i64,
        offset_secs: i64,
    ) -> Self {
        let cur = BillingPeriod::for_ts(now_utc, billing.billing_day, offset_secs);
        Self {
            settings,
            page: Page::Dashboard,
            billing,
            bill_scope: BillingScope::ToDate,
            bill_year: cur.year,
            bill_month: cur.month,
            pay_amount_draft: String::new(),
            pay_note_draft: String::new(),
            billing_dirty: false,
            transfer_del_hover: None,
            startup: Startup::Checking,
            focus: None,
            hover: None,
            pressed: None,
            notice: String::new(),
            popup: None,
            menu_index: 0,
            color: 0,
            edit: None,
            chart_hover_x: None,
            weekly_hover_x: None,
            chat_sort_hover: None,
            confirm_reset_until: None,
            down: false,
            view_top: 0.,
            view_height: f32::MAX,
            offset_secs,
        }
    }

    pub fn month_transfers(&self) -> Vec<&billing::FamilyTransfer> {
        let mut list: Vec<&billing::FamilyTransfer> = self
            .billing
            .transfers
            .iter()
            .filter(|t| t.period_year == self.bill_year && t.period_month == self.bill_month)
            .collect();
        list.sort_by(|a, b| b.ts.cmp(&a.ts).then_with(|| b.id.cmp(&a.id)));
        list
    }

    pub fn transfer_delete_at(&self, r: BoxRect, x: f32, y: f32) -> Option<u64> {
        if x < (r.x + r.w - 30) as f32 || x > (r.x + r.w - 4) as f32 {
            return None;
        }
        let header_h = 22.;
        let row_h = 26.;
        let rel_y = y - r.y as f32 - header_h;
        if rel_y < 0. {
            return None;
        }
        let row_idx = (rel_y / row_h) as usize;
        let max_rows = ((r.h as f32 - header_h) / row_h).floor().max(0.) as usize;
        if row_idx >= max_rows {
            return None;
        }
        self.month_transfers().get(row_idx).map(|t| t.id)
    }

    pub fn set_view(&mut self, top: f32, height: f32) {
        self.view_top = top;
        self.view_height = height;
    }

    pub fn reset_armed(&self, now: Instant) -> bool {
        self.confirm_reset_until.is_some_and(|until| now < until)
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        if let Some(until) = self.confirm_reset_until
            && now >= until
        {
            self.confirm_reset_until = None;
            return true;
        }
        false
    }

    pub fn set_ui_scale(&mut self, next: u16) -> bool {
        let clamped = next.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
        if clamped == self.settings.ui_scale {
            return false;
        }
        self.settings.ui_scale = clamped;
        self.notice = if clamped == 100 {
            "UI scale reset to 100%.".into()
        } else {
            format!("UI scale set to {clamped}%.")
        };
        true
    }

    pub fn step_ui_scale(&mut self, delta: i32) -> bool {
        let next = crate::config::step_ui_scale(self.settings.ui_scale, delta);
        self.set_ui_scale(next)
    }

    pub fn popup_rows(&self, layout: &Layout) -> Vec<MenuRow> {
        let Some(menu) = self.popup else {
            return Vec::new();
        };
        if menu == Menu::Scale {
            let Some(anchor) = rect(layout, SCALE_VALUE) else {
                return Vec::new();
            };
            let margin = 6;
            let gap = 6;
            let step = 30;
            let rows = (UI_SCALE_STOPS.len() as i32 + 1) / 2;
            let total = rows * step + (rows - 1) * gap;
            let width = 160.min(layout.viewport_width - margin * 2);
            let center_x = anchor.x + anchor.w / 2;
            let x = (center_x - width / 2)
                .clamp(margin, (layout.viewport_width - margin - width).max(margin));
            let top = self.view_top.round() as i32 + margin;
            let bottom = (self.view_top + self.view_height)
                .min(layout.viewport_height as f32)
                .round() as i32
                - margin;
            let below = anchor.y + anchor.h + 4;
            let y = if below >= top && below + total <= bottom {
                below
            } else {
                (anchor.y - 4 - total).clamp(top, (bottom - total).max(top))
            };
            let tile = (width - gap) / 2;
            return UI_SCALE_STOPS
                .iter()
                .enumerate()
                .map(|(idx, &pct)| {
                    let i = idx as i32;
                    let col = i % 2;
                    let line = i / 2;
                    MenuRow {
                        id: 140 + idx as u16,
                        rect: BoxRect {
                            x: x + col * (tile + gap),
                            y: y + line * (step + gap),
                            w: tile,
                            h: step,
                        },
                        label: format!("{pct}%"),
                        selected: pct == self.settings.ui_scale,
                        swatch: None,
                    }
                })
                .collect();
        }
        let Some(anchor) = rect(layout, THEME) else {
            return Vec::new();
        };
        let count = match menu {
            Menu::Theme => 11,
            Menu::Color(_) => 6,
            Menu::Scale => unreachable!(),
        };
        let margin = 6;
        let grid = menu == Menu::Theme;
        let lines = if grid { 8 } else { count };
        let height = (self.view_height as i32 - 12).max(lines * 18);
        let gap = if grid && height >= lines * 28 { 6 } else { 0 };
        let section_gap = if grid && height >= 290 { 6 } else { 0 };
        let step =
            (if grid { 32 } else { 30 }).min((height - (lines - 1) * gap - section_gap) / lines);
        let total = lines * step + (lines - 1) * gap + section_gap;
        let width = 270.min(layout.viewport_width - margin * 2);
        let x = (anchor.x + anchor.w - width)
            .clamp(margin, (layout.viewport_width - margin - width).max(margin));
        let top = self.view_top.round() as i32 + margin;
        let bottom = (self.view_top + self.view_height)
            .min(layout.viewport_height as f32)
            .round() as i32
            - margin;
        let below = anchor.y + anchor.h + 4;
        let y = if below >= top && below + total <= bottom {
            below
        } else {
            (anchor.y - 4 - total).clamp(top, (bottom - total).max(top))
        };
        (0..count)
            .map(|i| {
                let (id, label, selected, swatch) = match menu {
                    Menu::Theme if i < 7 => {
                        let t = Theme {
                            index: i as u8,
                            ..self.settings.theme
                        };
                        (
                            100 + i as u16,
                            t.name().into(),
                            t.index == self.settings.theme.index,
                            None,
                        )
                    }
                    Menu::Theme => {
                        let n = (i - 7) as usize;
                        (
                            120 + n as u16,
                            COLOR_NAMES[n].into(),
                            false,
                            Some(self.settings.theme.palette()[n]),
                        )
                    }
                    Menu::Color(_) => match i {
                        0..=2 => {
                            let id = 130 + i as u16;
                            (id, ["Red", "Green", "Blue"][i as usize].into(), false, None)
                        }
                        3 => (HEX, format!("#{:06X}", self.color), false, Some(self.color)),
                        4 => (APPLY_COLOR, "Apply color".into(), false, Some(self.color)),
                        _ => (BACK, "Back".into(), false, None),
                    },
                    Menu::Scale => unreachable!(),
                };
                let double = grid && i < 6;
                let line = if double {
                    i / 2
                } else if grid {
                    i - 3
                } else {
                    i
                };
                let tile = (width - gap) / 2;
                MenuRow {
                    id,
                    rect: BoxRect {
                        x: x + if double { i % 2 * (tile + gap) } else { 0 },
                        y: y + line * (step + gap) + if grid && i >= 7 { section_gap } else { 0 },
                        w: if double { tile } else { width },
                        h: step,
                    },
                    label,
                    selected,
                    swatch,
                }
            })
            .collect()
    }

    fn begin_edit_hex(&mut self) {
        let original = format!("{:06X}", self.color);
        self.edit = Some(Edit {
            id: HEX,
            cursor: original.len(),
            text: original.clone(),
            original,
            select_all: true,
        });
    }

    fn begin_edit_field(&mut self, id: u16) {
        self.commit_active_edit(false);
        let (text, select_all) = match id {
            BILL_PRICE_INPUT => (format!("{:.2}", self.billing.monthly_price), true),
            BILL_PAY_AMOUNT => (self.pay_amount_draft.clone(), !self.pay_amount_draft.is_empty()),
            BILL_PAY_NOTE => (self.pay_note_draft.clone(), false),
            _ => return,
        };
        let cursor = text.len();
        self.edit = Some(Edit {
            id,
            original: text.clone(),
            text,
            cursor,
            select_all,
        });
        self.focus = Some(id);
    }

    fn apply_hex(&mut self) -> bool {
        let Some(e) = &self.edit else {
            return true;
        };
        let raw = e.text.trim().trim_start_matches('#');
        if raw.len() == 6
            && let Ok(v) = u32::from_str_radix(raw, 16)
        {
            self.color = v;
            self.edit = None;
            return true;
        }
        self.notice = "Enter a 6-digit hex color (e.g. 73CAFF).".into();
        false
    }

    /// Commits any open inline Billing edit (`BILL_PRICE_INPUT`, `BILL_PAY_AMOUNT`, `BILL_PAY_NOTE`).
    /// When `submit_transfer` is true (e.g. pressing Enter in transfer fields), logs the transfer.
    pub fn commit_active_edit(&mut self, submit_transfer: bool) {
        let Some(e) = self.edit.take() else {
            return;
        };
        match e.id {
            HEX => {
                let raw = e.text.trim().trim_start_matches('#');
                if raw.len() == 6
                    && let Ok(v) = u32::from_str_radix(raw, 16)
                {
                    self.color = v;
                }
            }
            BILL_PRICE_INPUT => {
                if let Some(v) = billing::parse_amount(&e.text) {
                    if (v - self.billing.monthly_price).abs() > 0.001 {
                        self.billing.monthly_price = v;
                        self.billing_dirty = true;
                        self.notice = format!(
                            "Monthly plan set to {}.",
                            self.billing.currency.format(v)
                        );
                    }
                } else {
                    self.notice = "Enter a valid monthly price (e.g. 20 or 1990).".into();
                }
            }
            BILL_PAY_AMOUNT => {
                self.pay_amount_draft = e.text.trim().to_owned();
                if submit_transfer {
                    self.try_add_transfer();
                }
            }
            BILL_PAY_NOTE => {
                self.pay_note_draft = e.text.trim().to_owned();
                if submit_transfer {
                    self.try_add_transfer();
                }
            }
            _ => {}
        }
    }

    fn try_add_transfer(&mut self) {
        let Some(amt) = billing::parse_amount(&self.pay_amount_draft).filter(|&v| v > 0.0) else {
            self.notice = "Enter transfer amount > 0 first (e.g. 10.00).".into();
            return;
        };
        let note = self.pay_note_draft.clone();
        self.billing.add_transfer(
            self.bill_year,
            self.bill_month,
            time_util::now_utc(),
            amt,
            &note,
        );
        self.pay_amount_draft.clear();
        self.pay_note_draft.clear();
        self.billing_dirty = true;
        self.notice = format!(
            "Logged Family transfer: {} for {}.",
            self.billing.currency.format(amt),
            time_util::format_month_label(self.bill_year, self.bill_month)
        );
    }

    fn cancel_edit(&mut self) {
        if let Some(e) = self.edit.take() {
            if e.id == HEX
                && let Ok(v) = u32::from_str_radix(&e.original, 16)
            {
                self.color = v;
            }
        }
    }

    fn update_slider(&mut self, id: u16, x: f32, r: BoxRect) {
        let frac = fraction(x, r.x as f32 + 6., (r.x + r.w - 6) as f32);
        match id {
            POLL_SLIDER => {
                // 5s .. 120s in 5s steps
                let steps = (frac * 23.).round() as u16;
                self.settings.poll_secs = 5 + steps * 5;
            }
            GRACE_SLIDER => {
                // 10s .. 120s in 5s steps
                let steps = (frac * 22.).round() as u16;
                self.settings.grace_secs = 10 + steps * 5;
            }
            BILL_WEIGHT_SLIDER => {
                // 0% .. 100% in 5% steps
                let steps = (frac * 20.).round() as u8;
                let next = (steps * 5).min(100);
                if next != self.billing.gemini_weight_pct {
                    self.billing.gemini_weight_pct = next;
                    self.billing_dirty = true;
                }
            }
            _ => {}
        }
    }

    fn update_rgb_slider(&mut self, id: u16, x: f32, r: BoxRect) {
        let start = r.x as f32 + 76.;
        let end = (r.x + r.w) as f32 - 36.;
        let v = (fraction(x, start, end) * 255.).round() as u32;
        let shift = 8 * (132 - id);
        self.color = (self.color & !(255 << shift)) | (v << shift);
        if let Some(e) = &mut self.edit
            && e.id == HEX
        {
            e.text = format!("{:06X}", self.color);
            e.cursor = e.text.len();
            e.select_all = false;
        }
    }

    fn activate_popup_row(&mut self, id: u16) {
        match (self.popup, id) {
            (Some(Menu::Scale), 140..=151) => {
                let idx = (id - 140) as usize;
                if let Some(&pct) = UI_SCALE_STOPS.get(idx) {
                    self.set_ui_scale(pct);
                }
                self.popup = None;
            }
            (Some(Menu::Theme), 100..=106) => {
                self.settings.theme.index = (id - 100) as u8;
                self.popup = None;
                self.notice = format!("Theme set to {}.", self.settings.theme.name());
            }
            (Some(Menu::Theme), 120..=123) => {
                let slot = (id - 120) as usize;
                self.color = self.settings.theme.palette()[slot];
                self.popup = Some(Menu::Color(slot));
                self.menu_index = 0;
                self.edit = None;
            }
            (Some(Menu::Color(_)), HEX) => {
                self.begin_edit_hex();
            }
            (Some(Menu::Color(slot)), APPLY_COLOR) => {
                if self.apply_hex() {
                    if self.settings.theme.index != 6 {
                        self.settings.theme.custom = self.settings.theme.palette();
                    }
                    self.settings.theme.custom[slot] = self.color;
                    self.settings.theme.index = 6;
                    self.popup = Some(Menu::Theme);
                    self.menu_index = 7 + slot;
                    self.notice = "Custom color updated.".into();
                }
            }
            (Some(Menu::Color(_)), BACK) => {
                self.cancel_edit();
                self.popup = Some(Menu::Theme);
                self.menu_index = 7;
            }
            _ => {}
        }
    }

    fn activate(&mut self, id: u16, now: Instant) -> Action {
        match id {
            SAVE => {
                self.commit_active_edit(false);
                Action::Save
            }
            HIDE => {
                self.commit_active_edit(false);
                Action::Hide
            }
            STARTUP => Action::ToggleStartup,
            REFRESH => {
                self.notice = "Refreshing from Antigravity…".into();
                Action::RefreshNow
            }
            COPY => Action::CopySummary,
            BILL_COPY => {
                self.commit_active_edit(false);
                Action::CopyBill
            }
            OPEN_DIR => Action::OpenFolder,
            id if NAV_TAB.contains(&id) => {
                self.commit_active_edit(false);
                self.popup = None;
                self.page = if id == NAV_TAB[0] {
                    Page::Dashboard
                } else {
                    Page::Billing
                };
                Action::None
            }
            BILL_PRICE_INPUT | BILL_PAY_AMOUNT | BILL_PAY_NOTE => {
                self.begin_edit_field(id);
                Action::None
            }
            id if BILL_SCOPE.contains(&id) => {
                self.bill_scope = if id == BILL_SCOPE[0] {
                    BillingScope::ToDate
                } else {
                    BillingScope::FullMonth
                };
                Action::None
            }
            id if BILL_CURR.contains(&id) => {
                let idx = BILL_CURR.iter().position(|&k| k == id).unwrap_or(0);
                let next = Currency::ALL[idx];
                if next != self.billing.currency {
                    self.billing.currency = next;
                    self.billing_dirty = true;
                    self.notice = format!("Billing currency set to {}.", next.key());
                }
                Action::None
            }
            BILL_DAY_DOWN => {
                let next = self.billing.billing_day.saturating_sub(1).max(1);
                if next != self.billing.billing_day {
                    self.billing.billing_day = next;
                    let cur = BillingPeriod::for_ts(
                        time_util::now_utc(),
                        self.billing.billing_day,
                        self.offset_secs,
                    );
                    self.bill_year = cur.year;
                    self.bill_month = cur.month;
                    self.billing_dirty = true;
                }
                Action::None
            }
            BILL_DAY_UP => {
                let next = (self.billing.billing_day + 1).min(28);
                if next != self.billing.billing_day {
                    self.billing.billing_day = next;
                    let cur = BillingPeriod::for_ts(
                        time_util::now_utc(),
                        self.billing.billing_day,
                        self.offset_secs,
                    );
                    self.bill_year = cur.year;
                    self.bill_month = cur.month;
                    self.billing_dirty = true;
                }
                Action::None
            }
            BILL_DAY_VALUE => {
                if self.billing.billing_day != 1 {
                    self.billing.billing_day = 1;
                    let cur = BillingPeriod::for_ts(
                        time_util::now_utc(),
                        self.billing.billing_day,
                        self.offset_secs,
                    );
                    self.bill_year = cur.year;
                    self.bill_month = cur.month;
                    self.billing_dirty = true;
                    self.notice = "Billing day reset to 1st of month.".into();
                }
                Action::None
            }
            BILL_MONTH_PREV => {
                let (y, m) = billing::shift_ym(self.bill_year, self.bill_month, -1);
                self.bill_year = y;
                self.bill_month = m;
                Action::None
            }
            BILL_MONTH_NEXT => {
                let (y, m) = billing::shift_ym(self.bill_year, self.bill_month, 1);
                self.bill_year = y;
                self.bill_month = m;
                Action::None
            }
            BILL_MONTH_LABEL => {
                let cur = BillingPeriod::for_ts(
                    time_util::now_utc(),
                    self.billing.billing_day,
                    self.offset_secs,
                );
                self.bill_year = cur.year;
                self.bill_month = cur.month;
                Action::None
            }
            BILL_PAY_ADD => {
                self.commit_active_edit(false);
                self.try_add_transfer();
                Action::None
            }
            RESET_STATS => {
                if self.reset_armed(now) {
                    self.confirm_reset_until = None;
                    self.notice = "Cleared saved history and reset counters.".into();
                    Action::ResetStats
                } else {
                    self.confirm_reset_until = Some(now + Duration::from_secs(4));
                    self.notice = "Click Reset stats again within 4s to confirm.".into();
                    Action::None
                }
            }
            THEME => {
                if matches!(self.popup, Some(Menu::Theme | Menu::Color(_))) {
                    self.popup = None;
                    self.cancel_edit();
                } else {
                    self.popup = Some(Menu::Theme);
                    self.menu_index = self.settings.theme.index as usize;
                }
                Action::None
            }
            SCALE_DOWN => {
                self.popup = None;
                self.step_ui_scale(-1);
                Action::None
            }
            SCALE_UP => {
                self.popup = None;
                self.step_ui_scale(1);
                Action::None
            }
            SCALE_VALUE => {
                if self.popup == Some(Menu::Scale) {
                    self.popup = None;
                } else {
                    self.cancel_edit();
                    self.popup = Some(Menu::Scale);
                    self.menu_index = UI_SCALE_STOPS
                        .iter()
                        .position(|&s| s == self.settings.ui_scale)
                        .unwrap_or(6);
                }
                Action::None
            }
            id if GROUP_TAB.contains(&id) => {
                self.settings.group = if id == GROUP_TAB[0] {
                    ModelGroup::Gemini
                } else {
                    ModelGroup::ThirdParty
                };
                Action::None
            }
            id if RANGE_TAB.contains(&id) => {
                let idx = RANGE_TAB.iter().position(|&k| k == id).unwrap_or(0);
                self.settings.range = ChartRange::ALL[idx];
                Action::None
            }
            id if CHART_MODE.contains(&id) => {
                let idx = CHART_MODE.iter().position(|&k| k == id).unwrap_or(0);
                self.settings.chart_mode = ChartMode::ALL[idx];
                Action::None
            }
            FAMILY_ONLY => {
                self.settings.family_only = !self.settings.family_only;
                Action::None
            }
            _ => Action::None,
        }
    }

    pub fn pointer_left(&mut self) {
        self.hover = None;
        self.chart_hover_x = None;
        self.weekly_hover_x = None;
        self.chat_sort_hover = None;
        self.transfer_del_hover = None;
    }

    pub fn pointer(&mut self, layout: &Layout, x: f32, y: f32, down: bool, now: Instant) -> Action {
        let just_pressed = down && !self.down;
        let just_released = !down && self.down;
        self.down = down;

        if let Some(menu) = self.popup {
            let rows = self.popup_rows(layout);
            let hit = rows.iter().find(|r| inside(r.rect, x, y));
            self.hover = hit.map(|r| r.id);
            if let Some(row) = hit {
                if let Some(idx) = rows.iter().position(|r| r.id == row.id) {
                    self.menu_index = idx;
                }
            }
            if down {
                if just_pressed {
                    if let Some(row) = hit {
                        self.pressed = Some(row.id);
                        if matches!(menu, Menu::Color(_)) && (130..=132).contains(&row.id) {
                            self.update_rgb_slider(row.id, x, row.rect);
                        }
                    } else if rect(layout, THEME).is_some_and(|r| inside(r, x, y)) {
                        self.popup = None;
                        self.cancel_edit();
                        self.pressed = None;
                    } else {
                        self.popup = None;
                        self.cancel_edit();
                        self.pressed = None;
                    }
                } else if let Some(pid) = self.pressed
                    && (130..=132).contains(&pid)
                    && let Some(row) = rows.iter().find(|r| r.id == pid)
                {
                    self.update_rgb_slider(pid, x, row.rect);
                }
                return Action::None;
            }
            if just_released {
                let pressed = self.pressed.take();
                if let Some(pid) = pressed
                    && hit.is_some_and(|r| r.id == pid)
                    && !(130..=132).contains(&pid)
                {
                    self.activate_popup_row(pid);
                }
            }
            return Action::None;
        }

        // Track timeline and weekly bar hover for interactive crosshair / 5h-slice readouts.
        self.chart_hover_x = rect(layout, CHART)
            .filter(|&r| inside(r, x, y))
            .map(|_| x);
        self.weekly_hover_x = rect(layout, GAUGE_WK)
            .filter(|&r| {
                x >= (r.x + 10) as f32
                    && x <= (r.x + r.w - 10) as f32
                    && y >= (r.y + 24) as f32
                    && y <= (r.y + 48) as f32
            })
            .map(|_| x);
        self.chat_sort_hover = rect(layout, CHATS_TABLE).and_then(|r| chat_column_at(r, x, y));
        self.transfer_del_hover =
            rect(layout, BILL_PAY_LIST).and_then(|r| self.transfer_delete_at(r, x, y));

        let hit = layout
            .controls
            .iter()
            .find(|&&(id, r)| interactive(id) && inside(r, x, y))
            .map(|&(id, r)| (id, r));
        self.hover = hit.map(|(id, _)| id);

        if just_pressed {
            // Auto-commit any active inline text edit if user clicks outside that field.
            if let Some(active_id) = self.edit.as_ref().map(|e| e.id)
                && hit.map(|(id, _)| id) != Some(active_id)
            {
                self.commit_active_edit(false);
            }
            self.focus = hit.map(|(id, _)| id);
            self.pressed = hit.map(|(id, _)| id);
            if let Some((id, r)) = hit {
                if is_slider(id) {
                    self.update_slider(id, x, r);
                } else if id == BILL_PRICE_INPUT || id == BILL_PAY_AMOUNT || id == BILL_PAY_NOTE {
                    if self.edit.as_ref().map(|e| e.id) != Some(id) {
                        self.begin_edit_field(id);
                    }
                } else if id == BILL_PAY_LIST
                    && let Some(del_id) = self.transfer_delete_at(r, x, y)
                {
                    if self.billing.remove_transfer(del_id) {
                        self.billing_dirty = true;
                        self.transfer_del_hover = None;
                        self.notice = "Removed Family transfer.".into();
                    }
                } else if id == POOLS_TABLE {
                    // Top two rows (after header) -> Gemini, bottom two -> Claude & GPT.
                    let rel_y = y - r.y as f32;
                    if rel_y >= 24. {
                        let row_idx = ((rel_y - 24.) / 22.) as usize;
                        self.settings.group = if row_idx < 2 {
                            ModelGroup::Gemini
                        } else {
                            ModelGroup::ThirdParty
                        };
                    }
                } else if id == CHATS_TABLE
                    && let Some(col) = chat_column_at(r, x, y)
                {
                    if self.settings.chat_sort == col {
                        self.settings.chat_sort_asc = !self.settings.chat_sort_asc;
                    } else {
                        self.settings.chat_sort = col;
                        self.settings.chat_sort_asc = col.default_asc();
                    }
                }
            }
            return Action::None;
        }

        if down {
            if let Some(pid) = self.pressed
                && is_slider(pid)
                && let Some(r) = rect(layout, pid)
            {
                self.update_slider(pid, x, r);
            }
            return Action::None;
        }

        if just_released {
            let pressed = self.pressed.take();
            if let Some(pid) = pressed
                && hit.is_some_and(|(id, _)| id == pid)
                && !is_slider(pid)
                && !is_text_field(pid)
                && pid != POOLS_TABLE
                && pid != CHATS_TABLE
                && pid != BILL_PAY_LIST
            {
                return self.activate(pid, now);
            }
        }
        Action::None
    }

    pub fn text(&mut self, ch: char) {
        let Some(e) = &mut self.edit else {
            return;
        };
        let (allowed, mapped, max_chars) = match e.id {
            HEX => (
                ch.is_ascii_hexdigit() || (ch == '#' && e.text.is_empty()),
                ch.to_ascii_uppercase(),
                7usize,
            ),
            BILL_PRICE_INPUT | BILL_PAY_AMOUNT => {
                let c = if ch == ',' { '.' } else { ch };
                let ok = c.is_ascii_digit()
                    || (c == '.' && (e.select_all || !e.text.contains('.')));
                (ok, c, 10usize)
            }
            BILL_PAY_NOTE => (!ch.is_control() && ch != '\t', ch, 32usize),
            _ => return,
        };
        if !allowed {
            return;
        }
        if e.select_all {
            e.text.clear();
            e.cursor = 0;
            e.select_all = false;
        }
        if e.text.chars().count() < max_chars {
            let pos = e.cursor.min(e.text.len());
            e.text.insert(pos, mapped);
            e.cursor = pos + mapped.len_utf8();
        }
    }

    pub fn paste(&mut self, text: &str) {
        let Some(e) = &mut self.edit else {
            return;
        };
        let cleaned: String = match e.id {
            HEX => text
                .trim()
                .trim_start_matches('#')
                .chars()
                .filter(|c| c.is_ascii_hexdigit())
                .take(6)
                .map(|c| c.to_ascii_uppercase())
                .collect(),
            BILL_PRICE_INPUT | BILL_PAY_AMOUNT => {
                let mut seen_dot = false;
                text.trim()
                    .replace(',', ".")
                    .chars()
                    .filter(|&c| {
                        if c.is_ascii_digit() {
                            true
                        } else if c == '.' && !seen_dot {
                            seen_dot = true;
                            true
                        } else {
                            false
                        }
                    })
                    .take(10)
                    .collect()
            }
            BILL_PAY_NOTE => text
                .trim()
                .chars()
                .filter(|c| !c.is_control() && *c != '\t')
                .take(32)
                .collect(),
            _ => return,
        };
        if !cleaned.is_empty() {
            e.text = cleaned;
            e.cursor = e.text.len();
            e.select_all = false;
        }
    }

    pub fn key(
        &mut self,
        layout: &Layout,
        key: Key,
        shift: bool,
        ctrl: bool,
        now: Instant,
    ) -> Action {
        if let Some(e) = &mut self.edit {
            let edit_id = e.id;
            match key {
                Key::Escape => {
                    self.cancel_edit();
                    return Action::None;
                }
                Key::Enter => {
                    if edit_id == HEX {
                        self.apply_hex();
                    } else {
                        self.commit_active_edit(true);
                    }
                    return Action::None;
                }
                Key::Tab if edit_id == BILL_PAY_AMOUNT && !shift => {
                    self.begin_edit_field(BILL_PAY_NOTE);
                    return Action::None;
                }
                Key::Tab if edit_id == BILL_PAY_NOTE && shift => {
                    self.begin_edit_field(BILL_PAY_AMOUNT);
                    return Action::None;
                }
                Key::A if ctrl => {
                    e.select_all = true;
                    return Action::None;
                }
                Key::Backspace => {
                    if e.select_all {
                        e.text.clear();
                        e.cursor = 0;
                        e.select_all = false;
                    } else if e.cursor > 0 {
                        let prev = prev_char_boundary(&e.text, e.cursor);
                        e.text.drain(prev..e.cursor);
                        e.cursor = prev;
                    }
                    return Action::None;
                }
                Key::Delete => {
                    if e.select_all {
                        e.text.clear();
                        e.cursor = 0;
                        e.select_all = false;
                    } else if e.cursor < e.text.len() {
                        let next = next_char_boundary(&e.text, e.cursor);
                        e.text.drain(e.cursor..next);
                    }
                    return Action::None;
                }
                Key::Left => {
                    e.select_all = false;
                    e.cursor = prev_char_boundary(&e.text, e.cursor);
                    return Action::None;
                }
                Key::Right => {
                    e.select_all = false;
                    e.cursor = next_char_boundary(&e.text, e.cursor);
                    return Action::None;
                }
                Key::Home => {
                    e.select_all = false;
                    e.cursor = 0;
                    return Action::None;
                }
                Key::End => {
                    e.select_all = false;
                    e.cursor = e.text.len();
                    return Action::None;
                }
                _ => return Action::None,
            }
        }

        if let Some(menu) = self.popup {
            let rows = self.popup_rows(layout);
            if rows.is_empty() {
                self.popup = None;
                return Action::None;
            }
            match key {
                Key::Escape => {
                    self.popup = None;
                    self.cancel_edit();
                }
                Key::Down | Key::Tab if !shift => {
                    self.menu_index = step_index(self.menu_index, rows.len(), false);
                }
                Key::Up | Key::Tab => {
                    self.menu_index = step_index(self.menu_index, rows.len(), true);
                }
                Key::Left | Key::Right if matches!(menu, Menu::Color(_)) => {
                    let id = rows[self.menu_index.min(rows.len() - 1)].id;
                    if (130..=132).contains(&id) {
                        let shift_bits = 8 * (132 - id);
                        let cur = ((self.color >> shift_bits) & 255) as i32;
                        let step = if key == Key::Right { 8 } else { -8 };
                        let next = (cur + step).clamp(0, 255) as u32;
                        self.color = (self.color & !(255 << shift_bits)) | (next << shift_bits);
                    }
                }
                Key::Enter | Key::Space => {
                    let id = rows[self.menu_index.min(rows.len() - 1)].id;
                    self.activate_popup_row(id);
                }
                _ => {}
            }
            return Action::None;
        }

        match key {
            Key::Tab => {
                let order: Vec<u16> = layout
                    .controls
                    .iter()
                    .filter(|&&(id, _)| interactive(id) && id != POOLS_TABLE && id != CHATS_TABLE)
                    .map(|&(id, _)| id)
                    .collect();
                if !order.is_empty() {
                    let next = match self.focus.and_then(|f| order.iter().position(|&id| id == f)) {
                        Some(i) => step_index(i, order.len(), shift),
                        None => 0,
                    };
                    self.focus = Some(order[next]);
                }
            }
            Key::Left | Key::Right => {
                if let Some(id) = self.focus {
                    let dir: i32 = if key == Key::Right { 5 } else { -5 };
                    match id {
                        POLL_SLIDER => {
                            self.settings.poll_secs =
                                (self.settings.poll_secs as i32 + dir).clamp(5, 120) as u16;
                        }
                        GRACE_SLIDER => {
                            self.settings.grace_secs =
                                (self.settings.grace_secs as i32 + dir).clamp(10, 120) as u16;
                        }
                        BILL_WEIGHT_SLIDER => {
                            let next = (self.billing.gemini_weight_pct as i32 + dir)
                                .clamp(0, 100) as u8;
                            if next != self.billing.gemini_weight_pct {
                                self.billing.gemini_weight_pct = next;
                                self.billing_dirty = true;
                            }
                        }
                        SCALE_VALUE | SCALE_DOWN | SCALE_UP => {
                            self.step_ui_scale(if key == Key::Right { 1 } else { -1 });
                        }
                        _ => {}
                    }
                }
            }
            Key::Enter | Key::Space => {
                if let Some(id) = self.focus {
                    return self.activate(id, now);
                }
            }
            Key::Escape => {
                self.focus = None;
            }
            _ => {}
        }
        Action::None
    }
}
