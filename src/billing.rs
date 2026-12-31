use crate::antigravity::BucketId;
use crate::config::data_dir;
use crate::time_util;
use crate::tracker::DashboardSnapshot;
use std::collections::BTreeSet;
use std::{fs, io, path::Path, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Currency {
    Usd = 0,
    Rub = 1,
    Eur = 2,
}

impl Currency {
    pub const ALL: [Self; 3] = [Self::Usd, Self::Rub, Self::Eur];

    pub fn key(self) -> &'static str {
        match self {
            Self::Usd => "USD",
            Self::Rub => "RUB",
            Self::Eur => "EUR",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "USD" | "$" => Some(Self::Usd),
            "RUB" | "₽" => Some(Self::Rub),
            "EUR" | "€" => Some(Self::Eur),
            _ => None,
        }
    }

    pub fn format(self, amount: f64) -> String {
        let sign = if amount < -0.004 { "-" } else { "" };
        let abs = amount.abs();
        match self {
            Self::Usd => format!("{sign}${abs:.2}"),
            Self::Eur => format!("{sign}€{abs:.2}"),
            Self::Rub => {
                if (abs - abs.round()).abs() < 0.005 && abs >= 100.0 {
                    format!("{sign}{:.0} ₽", abs.round())
                } else {
                    format!("{sign}{abs:.2} ₽")
                }
            }
        }
    }
}

/// Persisted snapshot of a weekly quota cycle (locked on reset, or live in-progress).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeeklyCycleRecord {
    pub bucket: BucketId,
    pub start_ts: i64,
    pub end_ts: i64,
    pub reset_ts: i64,
    pub you_pct: f64,
    pub family_pct: f64,
    pub prior_pct: f64,
    pub unused_pct: f64,
    pub closed: bool,
}

impl WeeklyCycleRecord {
    pub fn dedup_key(&self) -> (u8, i64) {
        // Group resets within 5 minutes as the same weekly cycle.
        (self.bucket.index() as u8, self.reset_ts / 300)
    }
}

/// One money transfer received from Family for a specific billing month.
#[derive(Clone, Debug, PartialEq)]
pub struct FamilyTransfer {
    pub id: u64,
    pub ts: i64,
    pub period_year: i64,
    pub period_month: u32,
    pub amount: f64,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BillingStore {
    pub monthly_price: f64,
    pub currency: Currency,
    pub billing_day: u8,
    pub gemini_weight_pct: u8,
    /// Share (`0..=100%`) of pre-tracking `Prior` quota assigned to Me (remainder goes to Family).
    pub prior_you_pct: u8,
    pub next_id: u64,
    pub transfers: Vec<FamilyTransfer>,
}

impl Default for BillingStore {
    fn default() -> Self {
        Self {
            monthly_price: 20.0,
            currency: Currency::Usd,
            billing_day: 1,
            gemini_weight_pct: 50,
            prior_you_pct: 50,
            next_id: 1,
            transfers: Vec::new(),
        }
    }
}

fn billing_path() -> io::Result<PathBuf> {
    data_dir().map(|d| d.join("billing.ini"))
}

pub fn parse_amount(raw: &str) -> Option<f64> {
    let cleaned: String = raw
        .trim()
        .replace(',', ".")
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let v = cleaned.parse::<f64>().ok()?;
    if v.is_finite() && (0.0..=1_000_000.0).contains(&v) {
        Some((v * 100.0).round() / 100.0)
    } else {
        None
    }
}

fn sanitize_note(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_control() || ch == '\t' {
            out.push(' ');
        } else {
            out.push(ch);
        }
        if out.chars().count() >= 32 {
            break;
        }
    }
    out.trim().to_owned()
}

impl BillingStore {
    pub fn load() -> Self {
        billing_path()
            .ok()
            .and_then(|p| fs::read_to_string(p).ok())
            .map_or_else(Self::default, |raw| Self::parse(&raw))
    }

    pub fn save(&self) -> io::Result<()> {
        let path = billing_path()?;
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, self.encode())?;
        fs::rename(&tmp, path)
    }

    pub fn parse(data: &str) -> Self {
        let mut s = Self::default();
        let mut max_id = 0u64;
        for line in data.lines() {
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "monthly_price" => {
                    if let Some(v) = parse_amount(val) {
                        s.monthly_price = v;
                    }
                }
                "currency" => {
                    if let Some(c) = Currency::from_key(val) {
                        s.currency = c;
                    }
                }
                "billing_day" => {
                    if let Ok(d) = val.trim().parse::<u8>() {
                        s.billing_day = d.clamp(1, 28);
                    }
                }
                "gemini_weight_pct" => {
                    if let Ok(w) = val.trim().parse::<u8>() {
                        s.gemini_weight_pct = w.min(100);
                    }
                }
                "prior_you_pct" => {
                    if let Ok(w) = val.trim().parse::<u8>() {
                        s.prior_you_pct = w.min(100);
                    }
                }
                "next_id" => {
                    if let Ok(id) = val.trim().parse::<u64>() {
                        s.next_id = id.max(1);
                    }
                }
                "transfer" => {
                    let p: Vec<&str> = val.split('\t').collect();
                    if p.len() >= 5
                        && let (Ok(id), Ok(ts), Ok(year), Ok(month), Ok(amount)) = (
                            p[0].parse::<u64>(),
                            p[1].parse::<i64>(),
                            p[2].parse::<i64>(),
                            p[3].parse::<u32>(),
                            p[4].parse::<f64>(),
                        )
                        && (1..=12).contains(&month)
                        && amount.is_finite()
                        && amount > 0.0
                    {
                        let note = p.get(5).map_or_else(String::new, |n| sanitize_note(n));
                        max_id = max_id.max(id);
                        s.transfers.push(FamilyTransfer {
                            id,
                            ts,
                            period_year: year,
                            period_month: month,
                            amount,
                            note,
                        });
                    }
                }
                _ => {}
            }
        }
        s.next_id = s.next_id.max(max_id + 1);
        s
    }

    pub fn encode(&self) -> String {
        let mut out = format!(
            "monthly_price={:.2}\ncurrency={}\nbilling_day={}\ngemini_weight_pct={}\nprior_you_pct={}\nnext_id={}\n",
            self.monthly_price,
            self.currency.key(),
            self.billing_day.clamp(1, 28),
            self.gemini_weight_pct.min(100),
            self.prior_you_pct.min(100),
            self.next_id.max(1),
        );
        for t in &self.transfers {
            let note = sanitize_note(&t.note);
            out.push_str(&format!(
                "transfer={}\t{}\t{}\t{}\t{:.2}\t{note}\n",
                t.id, t.ts, t.period_year, t.period_month, t.amount
            ));
        }
        out
    }

    pub fn add_transfer(
        &mut self,
        period_year: i64,
        period_month: u32,
        ts: i64,
        amount: f64,
        note: &str,
    ) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.transfers.push(FamilyTransfer {
            id,
            ts,
            period_year,
            period_month,
            amount: (amount * 100.0).round() / 100.0,
            note: sanitize_note(note),
        });
        id
    }

    pub fn remove_transfer(&mut self, id: u64) -> bool {
        let before = self.transfers.len();
        self.transfers.retain(|t| t.id != id);
        self.transfers.len() != before
    }

    pub fn prior_you_frac(&self) -> f64 {
        self.prior_you_pct.min(100) as f64 / 100.0
    }

    pub fn pool_weight(&self, bucket: BucketId) -> f64 {
        let g = self.gemini_weight_pct.min(100) as f64 / 100.0;
        match bucket {
            BucketId::GeminiWeekly => g,
            BucketId::ThirdPartyWeekly => 1.0 - g,
            _ => 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BillingPeriod {
    pub year: i64,
    pub month: u32,
    pub start_ts: i64,
    pub end_ts: i64,
}

impl BillingPeriod {
    pub fn duration_secs(self) -> i64 {
        (self.end_ts - self.start_ts).max(86400)
    }

    pub fn from_ym(year: i64, month: u32, billing_day: u8, offset_secs: i64) -> Self {
        let day = billing_day.clamp(1, 28) as i64;
        let (next_y, next_m) = shift_ym(year, month, 1);
        let start_days = time_util::days_from_civil(year, month as i64, day);
        let end_days = time_util::days_from_civil(next_y, next_m as i64, day);
        Self {
            year,
            month,
            start_ts: start_days * 86400 - offset_secs,
            end_ts: end_days * 86400 - offset_secs,
        }
    }

    pub fn for_ts(ts_utc: i64, billing_day: u8, offset_secs: i64) -> Self {
        let local = ts_utc + offset_secs;
        let (y, m, d) = time_util::civil_from_days(local.div_euclid(86400));
        let bday = billing_day.clamp(1, 28) as u32;
        let (py, pm) = if d >= bday {
            (y, m)
        } else {
            shift_ym(y, m, -1)
        };
        Self::from_ym(py, pm, billing_day, offset_secs)
    }
}

pub fn shift_ym(year: i64, month: u32, delta_months: i32) -> (i64, u32) {
    let total = year * 12 + (month as i64 - 1) + delta_months as i64;
    let y = total.div_euclid(12);
    let m = (total.rem_euclid(12) + 1) as u32;
    (y, m)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BillingScope {
    #[default]
    ToDate,
    FullMonth,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CycleBillingRow {
    pub bucket: BucketId,
    pub start_ts: i64,
    pub end_ts: i64,
    pub closed: bool,
    pub you_pct: f64,
    pub family_pct: f64,
    pub prior_pct: f64,
    pub unused_pct: f64,
    pub overlap_days: f64,
    pub cycle_cost: f64,
    pub you_cost: f64,
    pub you_prior_cost: f64,
    pub family_usage_cost: f64,
    pub family_prior_cost: f64,
    pub half_unused_cost: f64,
    pub family_cost: f64,
    /// Accrued up to `now` (excludes future days that have not occurred yet).
    pub elapsed_days: f64,
    pub to_date_cost: f64,
    pub to_date_you_cost: f64,
    pub to_date_half_unused_cost: f64,
    pub to_date_family_cost: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonthBillingSummary {
    pub period: BillingPeriod,
    pub now_utc: i64,
    pub elapsed_end_ts: i64,
    pub monthly_price: f64,
    pub rows: Vec<CycleBillingRow>,
    pub closed_count: usize,
    pub live_count: usize,
    // Full-month totals (tracked + remaining/untracked days split 50/50)
    pub tracked_cost: f64,
    pub untracked_cost: f64,
    pub you_usage_cost: f64,
    pub you_prior_cost: f64,
    pub family_usage_cost: f64,
    pub family_prior_cost: f64,
    pub half_unused_cost: f64,
    pub you_total: f64,
    pub family_total: f64,
    // To-date totals (strictly excluding future days after `now_utc`)
    pub elapsed_plan_cost: f64,
    pub to_date_total_cost: f64,
    pub to_date_past_untracked_cost: f64,
    pub to_date_half_unused_cost: f64,
    pub to_date_you_total: f64,
    pub to_date_family_total: f64,
    pub future_excluded_cost: f64,
    // Transfers & balances
    pub family_paid_month: f64,
    pub month_balance_full: f64,
    pub month_balance_to_date: f64,
    pub all_time_family_paid: f64,
    pub all_time_balance_full: f64,
    pub all_time_balance_to_date: f64,
}

/// Combines archived completed weekly cycles with the currently active live weekly buckets.
pub fn collect_cycles(snap: &DashboardSnapshot, now_utc: i64) -> Vec<WeeklyCycleRecord> {
    let mut out = Vec::with_capacity(snap.completed_cycles.len() + 2);
    let mut seen: BTreeSet<(u8, i64)> = BTreeSet::new();
    for c in &snap.completed_cycles {
        // Never treat a cycle whose resetTime is still in the future as locked/closed.
        if c.reset_ts > now_utc + 3600 {
            continue;
        }
        if seen.insert(c.dedup_key()) {
            out.push(*c);
        }
    }
    for bucket in [BucketId::GeminiWeekly, BucketId::ThirdPartyWeekly] {
        let b = snap.buckets[bucket.index()];
        if !b.available {
            continue;
        }
        let Some(reset_ts) = b.reset_ts else {
            continue;
        };
        let rec = WeeklyCycleRecord {
            bucket,
            start_ts: reset_ts - bucket.window_secs(),
            end_ts: reset_ts,
            reset_ts,
            you_pct: b.you_pct.clamp(0.0, 100.0),
            family_pct: b.family_pct.clamp(0.0, 100.0),
            prior_pct: b.prior_pct.clamp(0.0, 100.0),
            unused_pct: b.remaining_pct.clamp(0.0, 100.0),
            closed: false,
        };
        if seen.insert(rec.dedup_key()) {
            out.push(rec);
        }
    }
    out
}

struct PeriodCalc {
    rows: Vec<CycleBillingRow>,
    closed_count: usize,
    live_count: usize,
    max_pool_days: f64,
    tracked_cost: f64,
    untracked_cost: f64,
    you_usage_cost: f64,
    you_prior_cost: f64,
    family_usage_cost: f64,
    family_prior_cost: f64,
    half_unused_cost: f64,
    you_total: f64,
    family_total: f64,
    elapsed_end_ts: i64,
    elapsed_plan_cost: f64,
    to_date_total_cost: f64,
    to_date_past_untracked_cost: f64,
    to_date_half_unused_cost: f64,
    to_date_you_total: f64,
    to_date_family_total: f64,
    future_excluded_cost: f64,
}

fn compute_single_period(
    store: &BillingStore,
    cycles: &[WeeklyCycleRecord],
    period: BillingPeriod,
    now_utc: i64,
) -> PeriodCalc {
    let period_secs = period.duration_secs() as f64;
    let elapsed_end_ts = now_utc.clamp(period.start_ts, period.end_ts);
    let elapsed_secs = (elapsed_end_ts - period.start_ts).max(0) as f64;
    let elapsed_plan_cost = store.monthly_price * (elapsed_secs / period_secs);

    let mut rows = Vec::new();
    let mut closed_count = 0usize;
    let mut live_count = 0usize;
    let mut pool_covered_secs = [0.0f64; 2];
    let mut pool_covered_elapsed_secs = [0.0f64; 2];

    for c in cycles {
        let weight = store.pool_weight(c.bucket);
        if weight <= 0.0 {
            continue;
        }
        let overlap_start = c.start_ts.max(period.start_ts);
        let overlap_end = c.end_ts.min(period.end_ts);
        if overlap_end <= overlap_start {
            continue;
        }
        let pool_idx = if c.bucket == BucketId::GeminiWeekly { 0 } else { 1 };
        let raw_overlap = (overlap_end - overlap_start) as f64;
        // Clamp cumulative pool coverage to period length so slight reset drift never exceeds 100%.
        let avail_secs = (period_secs - pool_covered_secs[pool_idx]).max(0.0);
        let overlap_secs = raw_overlap.min(avail_secs);
        if overlap_secs <= 0.0 {
            continue;
        }
        pool_covered_secs[pool_idx] += overlap_secs;

        let el_start = c.start_ts.max(period.start_ts);
        let el_end = c.end_ts.min(elapsed_end_ts);
        let raw_el_overlap = (el_end - el_start).max(0) as f64;
        let avail_el_secs = (elapsed_secs - pool_covered_elapsed_secs[pool_idx]).max(0.0);
        let el_overlap_secs = raw_el_overlap.min(avail_el_secs).min(overlap_secs);
        pool_covered_elapsed_secs[pool_idx] += el_overlap_secs;

        let pool_monthly = store.monthly_price * weight;
        let cycle_cost = pool_monthly * (overlap_secs / period_secs);
        let total_pct = (c.you_pct + c.family_pct + c.prior_pct + c.unused_pct).max(0.0001);
        let norm = 100.0 / total_pct;
        let y_pct = c.you_pct * norm;
        let f_pct = c.family_pct * norm;
        let p_pct = c.prior_pct * norm;
        let u_pct = c.unused_pct * norm;
        let prior_you_f = store.prior_you_frac();

        // Full-month cycle split:
        // - You pay Your usage + prior_you_pct of Prior + 50% of Unused before reset
        // - Family pays Family usage + (1 - prior_you_pct) of Prior + 50% of Unused before reset
        let you_usage = cycle_cost * (y_pct / 100.0);
        let fam_usage = cycle_cost * (f_pct / 100.0);
        let prior_total_cost = cycle_cost * (p_pct / 100.0);
        let you_prior = prior_total_cost * prior_you_f;
        let fam_prior = prior_total_cost * (1.0 - prior_you_f);
        let half_unused = cycle_cost * (u_pct / 200.0);
        let you_cost = you_usage + you_prior + half_unused;
        let family_cost = fam_usage + fam_prior + half_unused;

        // To-date cycle split (excludes future unelapsed days of active live weeks)
        let (to_date_you_cost, to_date_half_unused_cost, to_date_family_cost) =
            if c.closed || elapsed_end_ts >= overlap_end {
                (you_cost, half_unused, family_cost)
            } else if el_overlap_secs <= 0.0 {
                (0.0, 0.0, 0.0)
            } else {
                // Quota already consumed (You + Family + Prior) is owed immediately; only the
                // elapsed portion beyond what was already consumed counts as elapsed unused (50/50).
                let el_frac = (el_overlap_secs / overlap_secs).clamp(0.0, 1.0);
                let used_frac = ((y_pct + f_pct + p_pct) / 100.0).clamp(0.0, 1.0);
                let elapsed_unused_frac = (el_frac - used_frac).max(0.0);
                let td_half = cycle_cost * (elapsed_unused_frac * 0.5);
                (you_usage + you_prior + td_half, td_half, fam_usage + fam_prior + td_half)
            };
        let to_date_cost = to_date_you_cost + to_date_family_cost;

        if c.closed {
            closed_count += 1;
        } else {
            live_count += 1;
        }
        rows.push(CycleBillingRow {
            bucket: c.bucket,
            start_ts: c.start_ts,
            end_ts: c.end_ts,
            closed: c.closed,
            you_pct: y_pct,
            family_pct: f_pct,
            prior_pct: p_pct,
            unused_pct: u_pct,
            overlap_days: overlap_secs / 86400.0,
            cycle_cost,
            you_cost,
            you_prior_cost: you_prior,
            family_usage_cost: fam_usage,
            family_prior_cost: fam_prior,
            half_unused_cost: half_unused,
            family_cost,
            elapsed_days: el_overlap_secs / 86400.0,
            to_date_cost,
            to_date_you_cost,
            to_date_half_unused_cost,
            to_date_family_cost,
        });
    }

    rows.sort_by(|a, b| {
        b.end_ts
            .cmp(&a.end_ts)
            .then_with(|| a.bucket.index().cmp(&b.bucket.index()))
    });

    // Full-month aggregates
    let tracked_cost: f64 = rows.iter().map(|r| r.cycle_cost).sum();
    let untracked_cost = (store.monthly_price - tracked_cost).max(0.0);
    let you_usage_cost: f64 = rows
        .iter()
        .map(|r| r.you_cost - r.you_prior_cost - r.half_unused_cost)
        .sum();
    let you_prior_cost: f64 = rows.iter().map(|r| r.you_prior_cost).sum();
    let family_usage_cost: f64 = rows.iter().map(|r| r.family_usage_cost).sum();
    let family_prior_cost: f64 = rows.iter().map(|r| r.family_prior_cost).sum();
    let half_unused_cost: f64 = rows.iter().map(|r| r.half_unused_cost).sum();
    let you_total = you_usage_cost + you_prior_cost + half_unused_cost + untracked_cost * 0.5;
    let family_total =
        family_usage_cost + family_prior_cost + half_unused_cost + untracked_cost * 0.5;

    // To-date aggregates (strictly past untracked time per pool + elapsed/consumed live cycles)
    let gem_w = store.pool_weight(BucketId::GeminiWeekly);
    let tp_w = store.pool_weight(BucketId::ThirdPartyWeekly);
    let past_untracked_gem =
        store.monthly_price * gem_w * ((elapsed_secs - pool_covered_elapsed_secs[0]).max(0.0) / period_secs);
    let past_untracked_tp =
        store.monthly_price * tp_w * ((elapsed_secs - pool_covered_elapsed_secs[1]).max(0.0) / period_secs);
    let to_date_past_untracked_cost = (past_untracked_gem + past_untracked_tp).max(0.0);

    let to_date_half_unused_cost: f64 = rows.iter().map(|r| r.to_date_half_unused_cost).sum();
    let to_date_you_cycles: f64 = rows.iter().map(|r| r.to_date_you_cost).sum();
    let to_date_fam_cycles: f64 = rows.iter().map(|r| r.to_date_family_cost).sum();
    let to_date_you_total = to_date_you_cycles + to_date_past_untracked_cost * 0.5;
    let to_date_family_total = to_date_fam_cycles + to_date_past_untracked_cost * 0.5;
    let to_date_total_cost = to_date_you_total + to_date_family_total;
    let future_excluded_cost = (store.monthly_price - to_date_total_cost).max(0.0);
    let max_pool_days = pool_covered_secs[0].max(pool_covered_secs[1]) / 86400.0;

    PeriodCalc {
        rows,
        closed_count,
        live_count,
        max_pool_days,
        tracked_cost,
        untracked_cost,
        you_usage_cost,
        you_prior_cost,
        family_usage_cost,
        family_prior_cost,
        half_unused_cost,
        you_total,
        family_total,
        elapsed_end_ts,
        elapsed_plan_cost,
        to_date_total_cost,
        to_date_past_untracked_cost,
        to_date_half_unused_cost,
        to_date_you_total,
        to_date_family_total,
        future_excluded_cost,
    }
}

pub fn compute_month_summary(
    store: &BillingStore,
    snap: &DashboardSnapshot,
    year: i64,
    month: u32,
    now_utc: i64,
    offset_secs: i64,
) -> MonthBillingSummary {
    let cycles = collect_cycles(snap, now_utc);
    let period = BillingPeriod::from_ym(year, month, store.billing_day, offset_secs);
    let calc = compute_single_period(store, &cycles, period, now_utc);

    let family_paid_month: f64 = store
        .transfers
        .iter()
        .filter(|t| t.period_year == year && t.period_month == month)
        .map(|t| t.amount)
        .sum();
    let month_balance_full = calc.family_total - family_paid_month;
    let month_balance_to_date = calc.to_date_family_total - family_paid_month;

    // Collect every distinct billing month touched by either tracked cycles or transfers.
    let mut months: BTreeSet<(i64, u32)> = BTreeSet::new();
    months.insert((year, month));
    for t in &store.transfers {
        months.insert((t.period_year, t.period_month));
    }
    for c in &cycles {
        let p_start = BillingPeriod::for_ts(c.start_ts, store.billing_day, offset_secs);
        let p_end = BillingPeriod::for_ts(c.end_ts - 1, store.billing_day, offset_secs);
        months.insert((p_start.year, p_start.month));
        months.insert((p_end.year, p_end.month));
    }

    let mut all_time_due_full = 0.0;
    let mut all_time_due_to_date = 0.0;
    for &(my, mm) in &months {
        let p = BillingPeriod::from_ym(my, mm, store.billing_day, offset_secs);
        let mc = compute_single_period(store, &cycles, p, now_utc);
        let has_transfer = store
            .transfers
            .iter()
            .any(|t| t.period_year == my && t.period_month == mm);
        let is_selected = my == year && mm == month;
        // Avoid inventing a full untracked past/future month just because a single week
        // straddled a month boundary by a couple of days with zero transfers.
        if is_selected || has_transfer || mc.max_pool_days >= 10.0 || mc.tracked_cost >= store.monthly_price * 0.35 {
            all_time_due_full += mc.family_total;
            if p.start_ts < now_utc || has_transfer {
                all_time_due_to_date += mc.to_date_family_total;
            }
        }
    }
    let all_time_family_paid: f64 = store.transfers.iter().map(|t| t.amount).sum();

    MonthBillingSummary {
        period,
        now_utc,
        elapsed_end_ts: calc.elapsed_end_ts,
        monthly_price: store.monthly_price,
        rows: calc.rows,
        closed_count: calc.closed_count,
        live_count: calc.live_count,
        tracked_cost: calc.tracked_cost,
        untracked_cost: calc.untracked_cost,
        you_usage_cost: calc.you_usage_cost,
        you_prior_cost: calc.you_prior_cost,
        family_usage_cost: calc.family_usage_cost,
        family_prior_cost: calc.family_prior_cost,
        half_unused_cost: calc.half_unused_cost,
        you_total: calc.you_total,
        family_total: calc.family_total,
        elapsed_plan_cost: calc.elapsed_plan_cost,
        to_date_total_cost: calc.to_date_total_cost,
        to_date_past_untracked_cost: calc.to_date_past_untracked_cost,
        to_date_half_unused_cost: calc.to_date_half_unused_cost,
        to_date_you_total: calc.to_date_you_total,
        to_date_family_total: calc.to_date_family_total,
        future_excluded_cost: calc.future_excluded_cost,
        family_paid_month,
        month_balance_full,
        month_balance_to_date,
        all_time_family_paid,
        all_time_balance_full: all_time_due_full - all_time_family_paid,
        all_time_balance_to_date: all_time_due_to_date - all_time_family_paid,
    }
}

impl MonthBillingSummary {
    pub fn format_receipt(&self, store: &BillingStore, scope: BillingScope, offset_secs: i64) -> String {
        let cur = store.currency;
        let label = time_util::format_month_label(self.period.year, self.period.month);
        let p_start = time_util::format_date_short(self.period.start_ts, offset_secs);
        let p_end = time_util::format_date_short(self.period.end_ts, offset_secs);
        let el_end = time_util::format_date_short(self.elapsed_end_ts, offset_secs);
        let mut out = format!(
            "Antigravity Subscription Split — {label} ({p_start}–{p_end})\n\
             Plan: {} / mo (Gemini {}% · Claude/GPT {}% · Prior Me {}% / Fam {}%)\n\
             \n\
             To date ({p_start}–{el_end}, future days excluded):\n\
             - You so far:    {}\n\
             - Family so far: {} (usage {} + prior {} + ½ unused {} + ½ past {})\n\
             - Transferred:   {}\n",
            cur.format(self.monthly_price),
            store.gemini_weight_pct,
            100u8.saturating_sub(store.gemini_weight_pct),
            store.prior_you_pct,
            100u8.saturating_sub(store.prior_you_pct),
            cur.format(self.to_date_you_total),
            cur.format(self.to_date_family_total),
            cur.format(self.family_usage_cost),
            cur.format(self.family_prior_cost),
            cur.format(self.to_date_half_unused_cost),
            cur.format(self.to_date_past_untracked_cost * 0.5),
            cur.format(self.family_paid_month),
        );
        let bal = match scope {
            BillingScope::ToDate => self.month_balance_to_date,
            BillingScope::FullMonth => self.month_balance_full,
        };
        let bal_tag = match scope {
            BillingScope::ToDate => "Due so far",
            BillingScope::FullMonth => "Full month balance",
        };
        if bal > 0.005 {
            out.push_str(&format!("- {bal_tag}: Family owes {}\n", cur.format(bal)));
        } else if bal < -0.005 {
            out.push_str(&format!("- {bal_tag}: Family credit {}\n", cur.format(-bal)));
        } else {
            out.push_str(&format!("- {bal_tag}: Settled\n"));
        }
        out.push_str(&format!(
            "\nFull month ({p_start}–{p_end}): You {} · Family {}\n",
            cur.format(self.you_total),
            cur.format(self.family_total),
        ));
        if !self.rows.is_empty() {
            out.push_str("\nWeekly cycles:\n");
            for r in &self.rows {
                let s = time_util::format_date_short(r.start_ts, offset_secs);
                let e = time_util::format_date_short(r.end_ts, offset_secs);
                let tag = if r.closed { "locked" } else { "live" };
                let fam_amt = match scope {
                    BillingScope::ToDate => r.to_date_family_cost,
                    BillingScope::FullMonth => r.family_cost,
                };
                let prior_you = store.prior_you_frac();
                let eff_you = r.you_pct + r.prior_pct * prior_you;
                let eff_fam = r.family_pct + r.prior_pct * (1.0 - prior_you);
                out.push_str(&format!(
                    "- {:<7} {s}–{e} [{tag}] You {:4.1}% | Fam {:4.1}% | Unused {:4.1}% -> Fam {}\n",
                    r.bucket.short_label(),
                    eff_you,
                    eff_fam,
                    r.unused_pct,
                    cur.format(fam_amt),
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unused_split_50_50_conserves_exact_monthly_price() {
        let mut store = BillingStore {
            monthly_price: 20.0,
            currency: Currency::Usd,
            billing_day: 1,
            gemini_weight_pct: 50,
            ..BillingStore::default()
        };
        let dec1 = time_util::parse_iso_utc("2026-12-01T00:00:00Z").unwrap();
        let jan1 = time_util::parse_iso_utc("2027-01-01T00:00:00Z").unwrap();
        let mut snap = DashboardSnapshot::disconnected("ok");
        // Full 7-day Gemini week: You 60%, Family 20%, Unused 20% -> You share 70%, Family share 30%.
        snap.completed_cycles.push(WeeklyCycleRecord {
            bucket: BucketId::GeminiWeekly,
            start_ts: dec1,
            end_ts: dec1 + 7 * 86400,
            reset_ts: dec1 + 7 * 86400,
            you_pct: 60.0,
            family_pct: 20.0,
            prior_pct: 0.0,
            unused_pct: 20.0,
            closed: true,
        });
        // Full 7-day 3P week: You 0%, Family 0%, Unused 100% -> 50/50 split!
        snap.completed_cycles.push(WeeklyCycleRecord {
            bucket: BucketId::ThirdPartyWeekly,
            start_ts: dec1,
            end_ts: dec1 + 7 * 86400,
            reset_ts: dec1 + 7 * 86400,
            you_pct: 0.0,
            family_pct: 0.0,
            prior_pct: 0.0,
            unused_pct: 100.0,
            closed: true,
        });

        store.add_transfer(2026, 12, dec1 + 3 * 86400, 5.0, "SBP");
        let summary = compute_month_summary(&store, &snap, 2026, 12, jan1, 0);

        // Exact conservation at month end: ToDate == FullMonth == $20.00
        assert!((summary.you_total + summary.family_total - 20.0).abs() < 1e-6);
        assert!((summary.to_date_you_total - summary.you_total).abs() < 1e-6);
        assert!((summary.to_date_family_total - summary.family_total).abs() < 1e-6);
        assert!(summary.future_excluded_cost.abs() < 1e-6);

        let gem_row = summary
            .rows
            .iter()
            .find(|r| r.bucket == BucketId::GeminiWeekly)
            .unwrap();
        let expected_week_cost = 10.0 * (7.0 / 31.0);
        assert!((gem_row.cycle_cost - expected_week_cost).abs() < 1e-5);
        assert!((gem_row.family_cost - expected_week_cost * 0.30).abs() < 1e-5);
        assert!((gem_row.you_cost - expected_week_cost * 0.70).abs() < 1e-5);

        let tp_row = summary
            .rows
            .iter()
            .find(|r| r.bucket == BucketId::ThirdPartyWeekly)
            .unwrap();
        assert!((tp_row.family_cost - tp_row.you_cost).abs() < 1e-6);

        assert!((summary.family_paid_month - 5.0).abs() < 1e-6);
        assert!((summary.month_balance_full - (summary.family_total - 5.0)).abs() < 1e-6);
    }

    #[test]
    fn to_date_excludes_future_days_and_future_unused_live_week() {
        let store = BillingStore {
            monthly_price: 200.0,
            currency: Currency::Usd,
            billing_day: 1,
            gemini_weight_pct: 50,
            ..BillingStore::default()
        };
        let dec1 = time_util::parse_iso_utc("2026-12-01T00:00:00Z").unwrap();
        let dec8 = dec1 + 7 * 86400; // Exactly 7 days into 31-day December ($45.16 elapsed)
        let mut snap = DashboardSnapshot::disconnected("ok");
        // Live 3P week Dec 07..Dec 14 (1 day elapsed = 14.29% of week), You already burned 25%, Family 0%:
        snap.buckets[BucketId::ThirdPartyWeekly.index()] = crate::tracker::BucketSnapshot {
            bucket: BucketId::ThirdPartyWeekly,
            available: true,
            remaining_pct: 75.0,
            reset_ts: Some(dec1 + 13 * 86400),
            you_pct: 25.0,
            family_pct: 0.0,
            prior_pct: 0.0,
            local_turns: 10,
            local_tokens: 100_000,
            calibrated: false,
            last_sample_ts: dec8,
            recent_burn_pct_per_hr: 0.0,
            recent_burn_weight: 0.0,
        };

        let s = compute_month_summary(&store, &snap, 2026, 12, dec8, 0);
        let tp_row = s
            .rows
            .iter()
            .find(|r| r.bucket == BucketId::ThirdPartyWeekly)
            .unwrap();
        // Since You already burned 25% (> 14.3% elapsed) and Family burned 0%, Family owes $0.00 so far on that live week!
        assert!(tp_row.to_date_family_cost.abs() < 1e-6);
        assert!((tp_row.to_date_you_cost - (100.0 * 7.0 / 31.0 * 0.25)).abs() < 1e-4);
        // Future 24 days (Dec 08..Jan 01) must be excluded from to_date_total_cost!
        assert!(s.to_date_total_cost < 55.0);
        assert!(s.future_excluded_cost > 145.0);
        // Future month (Jan 2027) while today is Dec 08 must show $0.00 due so far!
        let jan = compute_month_summary(&store, &snap, 2027, 1, dec8, 0);
        assert!(jan.to_date_family_total.abs() < 1e-6);
        assert!(jan.to_date_you_total.abs() < 1e-6);
    }

    #[test]
    fn billing_store_round_trips_transfers_and_settings() {
        let mut store = BillingStore {
            monthly_price: 1990.5,
            currency: Currency::Rub,
            billing_day: 13,
            gemini_weight_pct: 70,
            prior_you_pct: 85,
            ..BillingStore::default()
        };
        store.add_transfer(2026, 12, 1_796_900_000, 950.0, "Bank transfer");
        let encoded = store.encode();
        let decoded = BillingStore::parse(&encoded);
        assert_eq!(decoded, store);
    }

    #[test]
    fn prior_split_allocates_prior_independently_of_unused_50_50() {
        let dec1 = time_util::parse_iso_utc("2026-12-01T00:00:00Z").unwrap();
        let jan1 = time_util::parse_iso_utc("2027-01-01T00:00:00Z").unwrap();
        let mut snap = DashboardSnapshot::disconnected("ok");
        // Cycle: You 40%, Family 10%, Prior 30%, Unused 20%
        snap.completed_cycles.push(WeeklyCycleRecord {
            bucket: BucketId::GeminiWeekly,
            start_ts: dec1,
            end_ts: dec1 + 7 * 86400,
            reset_ts: dec1 + 7 * 86400,
            you_pct: 40.0,
            family_pct: 10.0,
            prior_pct: 30.0,
            unused_pct: 20.0,
            closed: true,
        });
        let week_cost = 100.0 * (7.0 / 31.0);

        // Prior 100% Me / 0% Fam -> Family pays only 10% usage + 10% (half of 20% unused) = 20%
        let store_me = BillingStore {
            monthly_price: 200.0,
            gemini_weight_pct: 50,
            prior_you_pct: 100,
            ..BillingStore::default()
        };
        let s_me = compute_month_summary(&store_me, &snap, 2026, 12, jan1, 0);
        let r_me = &s_me.rows[0];
        assert!((r_me.family_cost - week_cost * 0.20).abs() < 1e-4);
        assert!((r_me.you_cost - week_cost * 0.80).abs() < 1e-4);
        assert!((s_me.you_total + s_me.family_total - 200.0).abs() < 1e-6);

        // Prior 0% Me / 100% Fam -> Family pays 10% usage + 30% prior + 10% unused = 50%
        let store_fam = BillingStore {
            monthly_price: 200.0,
            gemini_weight_pct: 50,
            prior_you_pct: 0,
            ..BillingStore::default()
        };
        let s_fam = compute_month_summary(&store_fam, &snap, 2026, 12, jan1, 0);
        let r_fam = &s_fam.rows[0];
        assert!((r_fam.family_cost - week_cost * 0.50).abs() < 1e-4);
        assert!((r_fam.you_cost - week_cost * 0.50).abs() < 1e-4);
        assert!((s_fam.you_total + s_fam.family_total - 200.0).abs() < 1e-6);
    }
}
