use crate::antigravity::{BucketId, PollResult, QuotaSample};
use crate::billing::WeeklyCycleRecord;
use crate::config::{ModelGroup, Settings, data_dir};
use crate::local_logs::{ChatTelemetry, LocalLogTracker};
use crate::time_util;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const MIN_DROP_PCT: f64 = 0.0005;
const MIN_DISPLAY_DROP_PCT: f64 = 0.02;
const HEARTBEAT_SECS: i64 = 300;
const RETAIN_TIMELINE_SECS: i64 = 7 * 24 * 3600 + 3600;
const MAX_EVENTS_IN_MEM: usize = 160;
const MAX_POINTS_PER_BUCKET: usize = 600;
const MERGE_WINDOW_SECS: i64 = 90;
const PENDING_DEFER_SECS: i64 = 15;
/// Antigravity's `RetrieveUserQuotaSummary` caches/batches updates for up to ~5 minutes.
/// When online, never look further back than 7 minutes for a local turn so old turns
/// from a prior cache cycle cannot mask a later Family drop.
const ONLINE_MAX_CACHE_LAG_SECS: i64 = 420;
/// Gap longer than 15 minutes between live polls means Quota Watch / this PC was offline.
const OFFLINE_GAP_SECS: i64 = 900;
/// Upward quota bounces within the same `resetTime` up to this size are server-side
/// cache/replica jitter (empirically up to ~1.9% on Gemini) that always snap back to the
/// monotonic floor. Ignore them so they never eat `Prior` or create phantom drops.
const SAME_CYCLE_JITTER_MAX_PCT: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor {
    You,
    Family,
    Mixed,
    Prior,
    Reset,
}

impl Actor {
    pub fn key(self) -> &'static str {
        match self {
            Self::You => "you",
            Self::Family => "family",
            Self::Mixed => "mixed",
            Self::Prior => "prior",
            Self::Reset => "reset",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "you" => Some(Self::You),
            "family" => Some(Self::Family),
            "mixed" => Some(Self::Mixed),
            "prior" => Some(Self::Prior),
            "reset" => Some(Self::Reset),
            _ => None,
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::You => "YOU",
            Self::Family => "FAM",
            Self::Mixed => "MIX",
            Self::Prior => "PRE",
            Self::Reset => "RST",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForecastVerdict {
    Idle,
    Exhausted,
    Safe,
    Tight,
    Short,
}

impl ForecastVerdict {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Exhausted => "OUT",
            Self::Safe => "OK",
            Self::Tight => "TIGHT",
            Self::Short => "SHORT",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BucketForecast {
    pub verdict: ForecastVerdict,
    pub burn_pct_per_hr: f64,
    pub projected_at_reset_pct: f64,
    pub runway_secs: Option<i64>,
    pub short_by_secs: i64,
    pub budget_pct_per_hr: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BucketSnapshot {
    pub bucket: BucketId,
    pub available: bool,
    pub remaining_pct: f64,
    pub reset_ts: Option<i64>,
    pub you_pct: f64,
    pub family_pct: f64,
    pub prior_pct: f64,
    pub local_turns: u32,
    pub local_tokens: u64,
    pub calibrated: bool,
    pub last_sample_ts: i64,
    /// Recent observed burn rate (% per hour) from tracked live drops (`< 0` if not enough span).
    pub recent_burn_pct_per_hr: f64,
    /// Blend weight `[0.0..0.5]` for `recent_burn_pct_per_hr` vs cycle-average burn rate.
    pub recent_burn_weight: f64,
}

impl BucketSnapshot {
    pub fn empty(bucket: BucketId) -> Self {
        Self {
            bucket,
            available: false,
            remaining_pct: 100.0,
            reset_ts: None,
            you_pct: 0.0,
            family_pct: 0.0,
            prior_pct: 0.0,
            local_turns: 0,
            local_tokens: 0,
            calibrated: false,
            last_sample_ts: 0,
            recent_burn_pct_per_hr: 0.0,
            recent_burn_weight: 0.0,
        }
    }

    pub fn total_used(self) -> f64 {
        (100.0 - self.remaining_pct).clamp(0.0, 100.0)
    }

    /// Computes whether this bucket's remaining quota will last until the next reset.
    pub fn forecast(self, now: i64) -> BucketForecast {
        if !self.available || self.remaining_pct >= 99.95 {
            return BucketForecast {
                verdict: ForecastVerdict::Idle,
                burn_pct_per_hr: 0.0,
                projected_at_reset_pct: self.remaining_pct.clamp(0.0, 100.0),
                runway_secs: None,
                short_by_secs: 0,
                budget_pct_per_hr: 0.0,
            };
        }
        let Some(reset_ts) = self.reset_ts else {
            return BucketForecast {
                verdict: ForecastVerdict::Idle,
                burn_pct_per_hr: 0.0,
                projected_at_reset_pct: self.remaining_pct.clamp(0.0, 100.0),
                runway_secs: None,
                short_by_secs: 0,
                budget_pct_per_hr: 0.0,
            };
        };

        let time_to_reset = (reset_ts - now).max(0);
        let hours_to_reset = time_to_reset as f64 / 3600.0;
        let budget_pct_per_hr = if hours_to_reset > 0.01 {
            self.remaining_pct / hours_to_reset
        } else {
            0.0
        };

        if self.remaining_pct <= 0.05 {
            return BucketForecast {
                verdict: ForecastVerdict::Exhausted,
                burn_pct_per_hr: 0.0,
                projected_at_reset_pct: 0.0,
                runway_secs: Some(0),
                short_by_secs: time_to_reset,
                budget_pct_per_hr: 0.0,
            };
        }
        if time_to_reset == 0 {
            return BucketForecast {
                verdict: ForecastVerdict::Safe,
                burn_pct_per_hr: 0.0,
                projected_at_reset_pct: self.remaining_pct,
                runway_secs: None,
                short_by_secs: 0,
                budget_pct_per_hr: 0.0,
            };
        }

        let window = self.bucket.window_secs();
        let cycle_start = reset_ts - window;
        // Damp very early cycles (first 20m of 5h / first 6h of 7d) to avoid noisy extrapolation.
        let min_elapsed = if self.bucket.is_weekly() {
            6 * 3600
        } else {
            20 * 60
        };
        let elapsed = (now - cycle_start).clamp(min_elapsed, window);
        let cycle_rate = self.total_used() / (elapsed as f64 / 3600.0);

        let w = self.recent_burn_weight.clamp(0.0, 0.5);
        let burn_rate = if w > 0.0 && self.recent_burn_pct_per_hr >= 0.0 {
            (1.0 - w) * cycle_rate + w * self.recent_burn_pct_per_hr
        } else {
            cycle_rate
        };

        if burn_rate <= 0.001 {
            return BucketForecast {
                verdict: ForecastVerdict::Safe,
                burn_pct_per_hr: 0.0,
                projected_at_reset_pct: self.remaining_pct,
                runway_secs: None,
                short_by_secs: 0,
                budget_pct_per_hr,
            };
        }

        let projected_burn = burn_rate * hours_to_reset;
        let projected_at_reset_pct = (self.remaining_pct - projected_burn).max(0.0);
        let runway_secs = ((self.remaining_pct / burn_rate) * 3600.0).round() as i64;
        let short_by_secs = (time_to_reset - runway_secs).max(0);
        let verdict = if runway_secs < time_to_reset {
            ForecastVerdict::Short
        } else if projected_at_reset_pct < 15.0 {
            ForecastVerdict::Tight
        } else {
            ForecastVerdict::Safe
        };

        BucketForecast {
            verdict,
            burn_pct_per_hr: burn_rate,
            projected_at_reset_pct,
            runway_secs: Some(runway_secs),
            short_by_secs,
            budget_pct_per_hr,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelinePoint {
    pub ts: i64,
    pub bucket: BucketId,
    pub remaining_pct: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropEvent {
    pub ts: i64,
    pub bucket: BucketId,
    pub actor: Actor,
    pub delta_pct: f64,
    pub you_delta: f64,
    pub family_delta: f64,
    pub remaining_pct: f64,
    pub local_turns: u32,
    pub local_tokens: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeeklySlice {
    pub start_ts: i64,
    pub end_ts: i64,
    pub you_pct: f64,
    pub family_pct: f64,
}

impl WeeklySlice {
    pub fn total(self) -> f64 {
        self.you_pct + self.family_pct
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TokenPricing {
    pub pct_per_1m_5h: f64,
    pub pct_per_1m_wk: f64,
    pub pct_per_1m_weighted_wk: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DashboardSnapshot {
    pub connected: bool,
    pub status: String,
    pub hub_port: u16,
    pub ls_version: String,
    pub updated_at: i64,
    pub buckets: [BucketSnapshot; 4],
    pub weekly_slices: [Vec<WeeklySlice>; 2],
    pub token_pricing: [TokenPricing; 2],
    pub chat_telemetry: ChatTelemetry,
    pub completed_cycles: Vec<WeeklyCycleRecord>,
    pub timeline: Vec<TimelinePoint>,
    pub events: Vec<DropEvent>,
    pub sync: crate::sync::SyncSnapshot,
    pub update: crate::updater::UpdateStatus,
}

impl DashboardSnapshot {
    pub fn disconnected(status: impl Into<String>) -> Self {
        Self {
            connected: false,
            status: status.into(),
            hub_port: 0,
            ls_version: String::new(),
            updated_at: 0,
            buckets: BucketId::ALL.map(BucketSnapshot::empty),
            weekly_slices: [Vec::new(), Vec::new()],
            token_pricing: [TokenPricing::default(); 2],
            chat_telemetry: ChatTelemetry::default(),
            completed_cycles: Vec::new(),
            timeline: Vec::new(),
            events: Vec::new(),
            sync: crate::sync::SyncSnapshot::default(),
            update: crate::updater::UpdateStatus::default(),
        }
    }

    pub fn bucket(&self, id: BucketId) -> &BucketSnapshot {
        &self.buckets[id.index()]
    }

    /// Returns true when two snapshots would render identically (ignoring wall-clock `updated_at`
    /// and sub-minute `sync.last_sync_ts` drift) so idle background polls never trigger redraws.
    pub fn same_visible_state(&self, other: &Self) -> bool {
        self.connected == other.connected
            && self.status == other.status
            && self.hub_port == other.hub_port
            && self.ls_version == other.ls_version
            && self.buckets == other.buckets
            && self.weekly_slices == other.weekly_slices
            && self.token_pricing == other.token_pricing
            && self.chat_telemetry == other.chat_telemetry
            && self.completed_cycles == other.completed_cycles
            && self.timeline == other.timeline
            && self.events == other.events
            && self.update == other.update
            && self.sync.enabled == other.sync.enabled
            && self.sync.ok == other.sync.ok
            && self.sync.status == other.sync.status
            && self.sync.peers == other.sync.peers
    }

    pub fn pricing_for(&self, group: ModelGroup) -> TokenPricing {
        self.token_pricing[group as usize]
    }

    pub fn slices_for(&self, bucket: BucketId) -> &[WeeklySlice] {
        match bucket {
            BucketId::GeminiWeekly => &self.weekly_slices[0],
            BucketId::ThirdPartyWeekly => &self.weekly_slices[1],
            _ => &[],
        }
    }

    pub fn format_summary(&self, now: i64, offset_secs: i64) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Antigravity Quota Watch ({})\n",
            time_util::format_local_short(now, now, offset_secs)
        ));
        for b in &self.buckets {
            if !b.available {
                continue;
            }
            let reset = b
                .reset_ts
                .map_or_else(|| "full".into(), |r| time_util::format_countdown(r, now));
            let prior = if b.prior_pct >= 0.05 {
                format!(" | Prior {:.1}%", b.prior_pct)
            } else {
                String::new()
            };
            let fc = b.forecast(now);
            let fc_str = match fc.verdict {
                ForecastVerdict::Idle => "idle".into(),
                ForecastVerdict::Exhausted => "exhausted".into(),
                ForecastVerdict::Safe => format!("OK (~{:.0}% left)", fc.projected_at_reset_pct),
                ForecastVerdict::Tight => {
                    format!("TIGHT (~{:.0}% left)", fc.projected_at_reset_pct)
                }
                ForecastVerdict::Short => format!(
                    "SHORT (out in {})",
                    time_util::format_countdown(now + fc.runway_secs.unwrap_or(0), now)
                ),
            };
            out.push_str(&format!(
                "- {:<14} {:5.1}% left | You {:4.1}% | Family {:4.1}%{} | reset {} | {}\n",
                b.bucket.table_label(),
                b.remaining_pct,
                b.you_pct,
                b.family_pct,
                prior,
                reset,
                fc_str
            ));
        }
        out
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingDrop {
    span_start: i64,
    observed_at: i64,
    offline: bool,
    delta_pct: f64,
    remaining_pct: f64,
    reset_ts: Option<i64>,
}

#[derive(Clone, Debug)]
struct BucketTrack {
    snap: BucketSnapshot,
    /// Monotonic low-water mark of `remaining_pct` in the current cycle (same `resetTime`).
    /// Prevents server-side upward jitter (`+0.1%..+1.9%` bounces) from erasing `Prior`
    /// and double-counting the snap-back as phantom `Family`/`You` spend.
    min_rem_pct: f64,
    /// Timestamp when `remaining_pct` last actually changed (distinct from unchanged cached polls).
    last_change_ts: i64,
    /// Earliest observed timestamp in the current cycle for recent burn-rate span calculation.
    tracked_since_ts: i64,
    /// Compact `(ts, delta_pct)` log of live drops in the current cycle (max 24h retained).
    burn_log: Vec<(i64, f64)>,
    last_timeline_ts: i64,
    last_timeline_rem: f64,
    pending: Option<PendingDrop>,
}

impl BucketTrack {
    fn new(bucket: BucketId) -> Self {
        Self {
            snap: BucketSnapshot::empty(bucket),
            min_rem_pct: 100.0,
            last_change_ts: 0,
            tracked_since_ts: 0,
            burn_log: Vec::new(),
            last_timeline_ts: 0,
            last_timeline_rem: -1.0,
            pending: None,
        }
    }

    fn refresh_recent_burn(&mut self, now: i64) {
        let (lookback, min_span, max_weight) = if self.snap.bucket.is_weekly() {
            (24 * 3600_i64, 2 * 3600_i64, 0.45_f64)
        } else {
            (90 * 60_i64, 20 * 60_i64, 0.50_f64)
        };
        let keep_since = now - lookback - 300;
        if self.burn_log.len() > 64 {
            self.burn_log.retain(|&(ts, _)| ts >= keep_since);
        }
        if self.tracked_since_ts <= 0 || now <= self.tracked_since_ts {
            self.snap.recent_burn_pct_per_hr = 0.0;
            self.snap.recent_burn_weight = 0.0;
            return;
        }
        let observed_span = (now - self.tracked_since_ts).min(lookback);
        if observed_span < min_span {
            self.snap.recent_burn_pct_per_hr = 0.0;
            self.snap.recent_burn_weight = 0.0;
            return;
        }
        let cutoff = now - observed_span;
        let sum: f64 = self
            .burn_log
            .iter()
            .filter(|&&(ts, _)| ts >= cutoff)
            .map(|&(_, d)| d)
            .sum();
        self.snap.recent_burn_pct_per_hr = sum / (observed_span as f64 / 3600.0);
        self.snap.recent_burn_weight =
            max_weight * (observed_span as f64 / lookback as f64).clamp(0.0, 1.0);
    }
}

pub struct QuotaTracker {
    history_path: Option<PathBuf>,
    cycles_path: Option<PathBuf>,
    tracks: [BucketTrack; 4],
    weekly_slices: [Vec<WeeklySlice>; 2],
    slice_window_reset: [Option<i64>; 2],
    slice_boundary_closed: [bool; 2],
    token_pricing: [TokenPricing; 2],
    chat_telemetry: ChatTelemetry,
    completed_cycles: Vec<WeeklyCycleRecord>,
    timeline: Vec<TimelinePoint>,
    events: Vec<DropEvent>,
    connected: bool,
    status: String,
    hub_port: u16,
    ls_version: String,
    updated_at: i64,
    pending_writes: Vec<String>,
}

impl QuotaTracker {
    pub fn load() -> Self {
        let path = data_dir().ok().map(|d| d.join("history.tsv"));
        Self::load_from(path)
    }

    pub fn load_from(history_path: Option<PathBuf>) -> Self {
        let cycles_path = history_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|d| d.join("weekly_cycles.tsv"));
        let mut tracker = Self {
            history_path: history_path.clone(),
            cycles_path: cycles_path.clone(),
            tracks: BucketId::ALL.map(BucketTrack::new),
            weekly_slices: [Vec::new(), Vec::new()],
            slice_window_reset: [None, None],
            slice_boundary_closed: [false, false],
            token_pricing: [TokenPricing::default(); 2],
            chat_telemetry: ChatTelemetry::default(),
            completed_cycles: Vec::new(),
            timeline: Vec::new(),
            events: Vec::new(),
            connected: false,
            status: "Waiting for Antigravity".into(),
            hub_port: 0,
            ls_version: String::new(),
            updated_at: 0,
            pending_writes: Vec::new(),
        };
        let now = time_util::now_utc();
        if let Some(cpath) = &cycles_path
            && let Ok(raw) = fs::read_to_string(cpath)
        {
            tracker.load_completed_cycles(&raw, now);
        }
        let before_cycles = tracker.completed_cycles.clone();
        if let Some(path) = history_path
            && let Ok(text) = fs::read_to_string(&path)
        {
            tracker.replay_history(&text, now);
        }
        // Drop any prematurely archived cycle whose resetTime is still in the future.
        tracker
            .completed_cycles
            .retain(|c| c.reset_ts <= now + 3600);
        if tracker.completed_cycles != before_cycles {
            tracker.save_completed_cycles();
        }
        tracker
    }

    fn load_completed_cycles(&mut self, text: &str, now: i64) {
        for line in text.lines() {
            let p: Vec<&str> = line.split('\t').collect();
            if p.len() < 8 {
                continue;
            }
            if let (
                Some(bucket),
                Ok(start_ts),
                Ok(end_ts),
                Ok(reset_ts),
                Ok(you_pct),
                Ok(family_pct),
                Ok(prior_pct),
                Ok(unused_pct),
            ) = (
                BucketId::from_key(p[0]),
                p[1].parse::<i64>(),
                p[2].parse::<i64>(),
                p[3].parse::<i64>(),
                p[4].parse::<f64>(),
                p[5].parse::<f64>(),
                p[6].parse::<f64>(),
                p[7].parse::<f64>(),
            ) && bucket.is_weekly()
                && reset_ts <= now + 3600
            {
                self.upsert_completed_cycle(WeeklyCycleRecord {
                    bucket,
                    start_ts,
                    end_ts,
                    reset_ts,
                    you_pct: you_pct.clamp(0.0, 100.0),
                    family_pct: family_pct.clamp(0.0, 100.0),
                    prior_pct: prior_pct.clamp(0.0, 100.0),
                    unused_pct: unused_pct.clamp(0.0, 100.0),
                    closed: true,
                });
            }
        }
    }

    fn upsert_completed_cycle(&mut self, rec: WeeklyCycleRecord) {
        let key = rec.dedup_key();
        if let Some(slot) = self
            .completed_cycles
            .iter_mut()
            .find(|c| c.dedup_key() == key)
        {
            *slot = rec;
        } else {
            self.completed_cycles.push(rec);
        }
    }

    fn save_completed_cycles(&self) {
        let Some(path) = &self.cycles_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut out = String::new();
        for c in &self.completed_cycles {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{:.5}\t{:.5}\t{:.5}\t{:.5}\n",
                c.bucket.key(),
                c.start_ts,
                c.end_ts,
                c.reset_ts,
                c.you_pct,
                c.family_pct,
                c.prior_pct,
                c.unused_pct,
            ));
        }
        let tmp = path.with_extension("tmp");
        if fs::write(&tmp, out).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }

    fn archive_weekly_cycle(&mut self, bucket: BucketId, ts: i64, persist: bool) {
        if !bucket.is_weekly() {
            return;
        }
        let tr = &self.tracks[bucket.index()];
        if !tr.snap.available {
            return;
        }
        // Ignore empty idle gaps that had no active reset_ts, and never lock a cycle
        // whose resetTime has not actually arrived yet (transient server glitch).
        let Some(reset_ts) = tr.snap.reset_ts else {
            return;
        };
        if ts < reset_ts - 3600 {
            return;
        }
        let rec = WeeklyCycleRecord {
            bucket,
            start_ts: reset_ts - bucket.window_secs(),
            end_ts: reset_ts,
            reset_ts,
            you_pct: tr.snap.you_pct.clamp(0.0, 100.0),
            family_pct: tr.snap.family_pct.clamp(0.0, 100.0),
            prior_pct: tr.snap.prior_pct.clamp(0.0, 100.0),
            unused_pct: tr.min_rem_pct.clamp(0.0, 100.0),
            closed: true,
        };
        self.upsert_completed_cycle(rec);
        if persist {
            self.save_completed_cycles();
        }
    }

    fn weekly_group_idx(bucket: BucketId) -> usize {
        match bucket.group() {
            crate::config::ModelGroup::Gemini => 0,
            crate::config::ModelGroup::ThirdParty => 1,
        }
    }

    fn paired_5h_bucket(bucket: BucketId) -> BucketId {
        match bucket.group() {
            crate::config::ModelGroup::Gemini => BucketId::Gemini5h,
            crate::config::ModelGroup::ThirdParty => BucketId::ThirdParty5h,
        }
    }

    fn on_5h_reset(&mut self, bucket: BucketId, ts: i64, new_reset_ts: Option<i64>) {
        let g = Self::weekly_group_idx(bucket);
        if let Some(last) = self.weekly_slices[g].last_mut() {
            last.end_ts = last.end_ts.max(ts);
        }
        self.slice_boundary_closed[g] = true;
        self.slice_window_reset[g] = new_reset_ts;
    }

    fn on_weekly_reset(&mut self, bucket: BucketId) {
        let g = Self::weekly_group_idx(bucket);
        self.weekly_slices[g].clear();
        self.slice_boundary_closed[g] = false;
        self.slice_window_reset[g] = None;
    }

    fn add_weekly_slice_spend(&mut self, bucket: BucketId, ts: i64, you_d: f64, fam_d: f64) {
        if !bucket.is_weekly() || (you_d <= 0.0 && fam_d <= 0.0) {
            return;
        }
        let g = Self::weekly_group_idx(bucket);
        let five_h_reset = self.tracks[Self::paired_5h_bucket(bucket).index()]
            .snap
            .reset_ts;
        let reset_jumped = match (self.slice_window_reset[g], five_h_reset) {
            (Some(old_r), Some(new_r)) => new_r > old_r + 600,
            _ => false,
        };
        let span_expired = self.weekly_slices[g]
            .last()
            .is_some_and(|last| ts - last.start_ts >= 5 * 3600);
        let open_new = self.weekly_slices[g].is_empty()
            || self.slice_boundary_closed[g]
            || reset_jumped
            || span_expired;
        if open_new {
            self.weekly_slices[g].push(WeeklySlice {
                start_ts: ts,
                end_ts: ts,
                you_pct: you_d.max(0.0),
                family_pct: fam_d.max(0.0),
            });
            self.slice_boundary_closed[g] = false;
            self.slice_window_reset[g] = five_h_reset;
            if self.weekly_slices[g].len() > 40 {
                let extra = self.weekly_slices[g].len() - 40;
                self.weekly_slices[g].drain(..extra);
            }
        } else if let Some(last) = self.weekly_slices[g].last_mut() {
            last.you_pct += you_d.max(0.0);
            last.family_pct += fam_d.max(0.0);
            last.end_ts = last.end_ts.max(ts);
            if self.slice_window_reset[g].is_none() {
                self.slice_window_reset[g] = five_h_reset;
            }
        }
    }

    fn sync_weekly_slices(&mut self, bucket: BucketId) {
        if !bucket.is_weekly() {
            return;
        }
        let g = Self::weekly_group_idx(bucket);
        let snap = self.tracks[bucket.index()].snap;
        let target_you = snap.you_pct.max(0.0);
        let target_fam = snap.family_pct.max(0.0);
        if target_you + target_fam <= 0.0001 {
            self.weekly_slices[g].clear();
            return;
        }
        let sum_you: f64 = self.weekly_slices[g].iter().map(|s| s.you_pct).sum();
        let sum_fam: f64 = self.weekly_slices[g].iter().map(|s| s.family_pct).sum();
        if sum_you > 0.0001 && (sum_you - target_you).abs() > 0.01 {
            let k = target_you / sum_you;
            for s in &mut self.weekly_slices[g] {
                s.you_pct *= k;
            }
        }
        if sum_fam > 0.0001 && (sum_fam - target_fam).abs() > 0.01 {
            let k = target_fam / sum_fam;
            for s in &mut self.weekly_slices[g] {
                s.family_pct *= k;
            }
        }
    }

    fn replay_history(&mut self, text: &str, now: i64) {
        let cutoff = now - RETAIN_TIMELINE_SECS;
        for line in text.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 5 {
                continue;
            }
            match parts[0] {
                "P" => {
                    let (Ok(ts), Some(bucket), Ok(rem), Ok(reset_raw)) = (
                        parts[1].parse::<i64>(),
                        BucketId::from_key(parts[2]),
                        parts[3].parse::<f64>(),
                        parts[4].parse::<i64>(),
                    ) else {
                        continue;
                    };
                    let rem = rem.clamp(0.0, 100.0);
                    let reset_ts = (reset_raw > 0).then_some(reset_raw);
                    let tr = &mut self.tracks[bucket.index()];
                    let same_cycle = !tr.snap.available
                        || match (tr.snap.reset_ts, reset_ts) {
                            (Some(old_r), Some(new_r)) => {
                                new_r <= old_r + 120 || ts < old_r - 3600
                            }
                            _ => true,
                        };
                    // Ignore transient premature 100% / future-resetTime backend glitches
                    // (e.g. server briefly returning 100%, now+7d days before old_r arrives).
                    let premature_glitch = tr.snap.available
                        && matches!(
                            (tr.snap.reset_ts, reset_ts),
                            (Some(old_r), Some(new_r)) if new_r > old_r + 120 && ts < old_r - 3600
                        );
                    if premature_glitch {
                        continue;
                    }
                    // Clamp transient same-cycle upward jitter to the monotonic floor so
                    // old jitter points do not draw fake upward spikes or raise `remaining_pct`.
                    let is_small_bounce = same_cycle
                        && tr.snap.available
                        && rem > tr.min_rem_pct + MIN_DROP_PCT
                        && rem - tr.min_rem_pct <= SAME_CYCLE_JITTER_MAX_PCT;
                    let eff_rem = if is_small_bounce { tr.min_rem_pct } else { rem };

                    if ts >= tr.snap.last_sample_ts {
                        if !tr.snap.available {
                            tr.snap.available = true;
                            tr.snap.remaining_pct = eff_rem;
                            tr.snap.reset_ts = reset_ts;
                            tr.snap.last_sample_ts = ts;
                            if tr.tracked_since_ts == 0 {
                                tr.tracked_since_ts = ts;
                            }
                            if tr.last_change_ts == 0 {
                                tr.last_change_ts = ts;
                            }
                            tr.last_timeline_ts = ts;
                            tr.last_timeline_rem = eff_rem;
                        } else if !is_small_bounce {
                            let big_recovery = same_cycle
                                && rem > tr.min_rem_pct + SAME_CYCLE_JITTER_MAX_PCT;
                            if big_recovery {
                                let recovered = rem - tr.min_rem_pct;
                                Self::apply_genuine_recovery(&mut tr.snap, recovered, rem);
                                tr.min_rem_pct = rem;
                                tr.last_change_ts = ts;
                            } else {
                                let changed =
                                    (eff_rem - tr.snap.remaining_pct).abs() >= MIN_DROP_PCT;
                                tr.snap.remaining_pct = eff_rem.min(tr.min_rem_pct);
                                if changed || tr.last_change_ts == 0 {
                                    tr.last_change_ts = ts;
                                }
                            }
                            if reset_ts.is_some() {
                                tr.snap.reset_ts = reset_ts;
                            }
                            tr.snap.last_sample_ts = ts;
                            tr.last_timeline_ts = ts;
                            tr.last_timeline_rem = tr.snap.remaining_pct;
                        } else {
                            if reset_ts.is_some() {
                                tr.snap.reset_ts = reset_ts;
                            }
                            tr.snap.last_sample_ts = ts;
                            tr.last_timeline_ts = ts;
                            tr.last_timeline_rem = eff_rem;
                        }
                    }
                    if ts >= cutoff {
                        self.timeline.push(TimelinePoint {
                            ts,
                            bucket,
                            remaining_pct: eff_rem,
                        });
                    }
                }
                "E" if parts.len() >= 12 => {
                    let (
                        Ok(ts),
                        Some(bucket),
                        Some(actor),
                        Ok(_raw_delta),
                        Ok(you_total),
                        Ok(fam_total),
                        Ok(_prior_total),
                        Ok(rem),
                        Ok(reset_raw),
                        Ok(turns),
                        Ok(tokens),
                    ) = (
                        parts[1].parse::<i64>(),
                        BucketId::from_key(parts[2]),
                        Actor::from_key(parts[3]),
                        parts[4].parse::<f64>(),
                        parts[5].parse::<f64>(),
                        parts[6].parse::<f64>(),
                        parts[7].parse::<f64>(),
                        parts[8].parse::<f64>(),
                        parts[9].parse::<i64>(),
                        parts[10].parse::<u32>(),
                        parts[11].parse::<u64>(),
                    )
                    else {
                        continue;
                    };
                    let rem = rem.clamp(0.0, 100.0);
                    let reset_ts = (reset_raw > 0).then_some(reset_raw);
                    let tr = &mut self.tracks[bucket.index()];

                    if actor == Actor::Reset {
                        // Self-heal premature backend glitch resets logged days before old resetTime.
                        if let Some(old_r) = tr.snap.reset_ts
                            && ts < old_r - 3600
                        {
                            continue;
                        }
                        self.archive_weekly_cycle(bucket, ts, false);
                        let tr = &mut self.tracks[bucket.index()];
                        tr.snap.available = true;
                        tr.snap.remaining_pct = rem;
                        tr.snap.reset_ts = reset_ts;
                        tr.snap.you_pct = 0.0;
                        tr.snap.family_pct = 0.0;
                        tr.snap.prior_pct = 0.0;
                        tr.min_rem_pct = 100.0;
                        tr.snap.last_sample_ts = ts;
                        tr.last_change_ts = ts;
                        tr.tracked_since_ts = ts;
                        tr.burn_log.clear();
                        if bucket.is_weekly() {
                            self.on_weekly_reset(bucket);
                        } else {
                            self.on_5h_reset(bucket, ts, reset_ts);
                        }
                        if ts >= cutoff {
                            self.push_event(DropEvent {
                                ts,
                                bucket,
                                actor,
                                delta_pct: 0.0,
                                you_delta: 0.0,
                                family_delta: 0.0,
                                remaining_pct: rem,
                                local_turns: turns,
                                local_tokens: tokens,
                            });
                        }
                        continue;
                    }

                    // Handle implicit cycle advance if a reset event was ever missing.
                    let cycle_advanced = matches!(
                        (tr.snap.reset_ts, reset_ts),
                        (Some(old_r), Some(new_r)) if new_r > old_r + 120 && ts >= old_r - 3600
                    );
                    if cycle_advanced {
                        self.archive_weekly_cycle(bucket, ts, false);
                        let tr = &mut self.tracks[bucket.index()];
                        tr.snap.you_pct = 0.0;
                        tr.snap.family_pct = 0.0;
                        tr.snap.prior_pct = 0.0;
                        tr.min_rem_pct = 100.0;
                        tr.tracked_since_ts = ts;
                        tr.burn_log.clear();
                        if bucket.is_weekly() {
                            self.on_weekly_reset(bucket);
                        } else {
                            self.on_5h_reset(bucket, ts, reset_ts);
                        }
                    }

                    let tr = &mut self.tracks[bucket.index()];
                    // Reconstruct strictly from net drops below the monotonic low-water mark:
                    // self-heals historical logs that previously logged snap-backs from server jitter.
                    let real_delta = tr.min_rem_pct - rem;
                    if real_delta < MIN_DROP_PCT {
                        tr.snap.last_sample_ts = tr.snap.last_sample_ts.max(ts);
                        if reset_ts.is_some() {
                            tr.snap.reset_ts = reset_ts;
                        }
                        continue;
                    }

                    tr.min_rem_pct = rem;
                    tr.snap.available = true;
                    tr.snap.remaining_pct = rem;
                    if reset_ts.is_some() {
                        tr.snap.reset_ts = reset_ts;
                    }
                    tr.snap.last_sample_ts = tr.snap.last_sample_ts.max(ts);
                    tr.last_change_ts = ts;
                    if tr.tracked_since_ts == 0 {
                        tr.tracked_since_ts = ts;
                    }

                    let (you_d, fam_d) = match actor {
                        Actor::You => {
                            tr.snap.you_pct = (tr.snap.you_pct + real_delta).min(100.0);
                            (real_delta, 0.0)
                        }
                        Actor::Family => {
                            tr.snap.family_pct = (tr.snap.family_pct + real_delta).min(100.0);
                            (0.0, real_delta)
                        }
                        Actor::Prior => {
                            tr.snap.prior_pct = (tr.snap.prior_pct + real_delta).min(100.0);
                            (0.0, 0.0)
                        }
                        Actor::Mixed => {
                            let denom = (you_total + fam_total).max(0.0);
                            let y_share = if denom > 0.0001 {
                                (you_total / denom).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            let yd = real_delta * y_share;
                            let fd = real_delta - yd;
                            tr.snap.you_pct = (tr.snap.you_pct + yd).min(100.0);
                            tr.snap.family_pct = (tr.snap.family_pct + fd).min(100.0);
                            (yd, fd)
                        }
                        Actor::Reset => (0.0, 0.0),
                    };
                    let total_used = (100.0 - rem).clamp(0.0, 100.0);
                    Self::clamp_totals(&mut tr.snap, total_used);

                    if !matches!(actor, Actor::Prior) && ts >= now - 25 * 3600 {
                        tr.burn_log.push((ts, real_delta));
                    }
                    if bucket.is_weekly() && !matches!(actor, Actor::Prior) {
                        self.add_weekly_slice_spend(bucket, ts, you_d, fam_d);
                    }
                    if ts >= cutoff && real_delta >= MIN_DISPLAY_DROP_PCT {
                        self.push_event(DropEvent {
                            ts,
                            bucket,
                            actor,
                            delta_pct: real_delta,
                            you_delta: you_d,
                            family_delta: fam_d,
                            remaining_pct: rem,
                            local_turns: turns,
                            local_tokens: tokens,
                        });
                    }
                }
                _ => {}
            }
        }
        for tr in &mut self.tracks {
            tr.refresh_recent_burn(now);
        }
        self.sync_weekly_slices(BucketId::GeminiWeekly);
        self.sync_weekly_slices(BucketId::ThirdPartyWeekly);
        self.trim_memory(now);
    }

    pub fn set_disconnected(&mut self, reason: impl Into<String>) {
        self.connected = false;
        self.status = reason.into();
    }

    pub fn reset_stats(&mut self) {
        self.tracks = BucketId::ALL.map(BucketTrack::new);
        self.weekly_slices = [Vec::new(), Vec::new()];
        self.slice_window_reset = [None, None];
        self.slice_boundary_closed = [false, false];
        self.timeline.clear();
        self.events.clear();
        self.pending_writes.clear();
        if let Some(path) = &self.history_path {
            let _ = fs::remove_file(path);
        }
    }

    pub fn ingest_poll(
        &mut self,
        poll: &PollResult,
        local_logs: &LocalLogTracker,
        wal_active_recently: bool,
        settings: Settings,
    ) {
        let now = poll.fetched_at;
        self.connected = true;
        self.hub_port = poll.hub_port;
        self.ls_version = poll.ls_version.clone();
        self.updated_at = now;
        self.status = if poll.ls_version.is_empty() {
            "Connected · Antigravity".into()
        } else {
            format!("Connected · Antigravity {}", poll.ls_version)
        };

        let grace = settings.grace_secs as i64;
        for bucket in BucketId::ALL {
            let Some(sample) = poll.buckets[bucket.index()] else {
                continue;
            };
            self.ingest_bucket(bucket, sample, now, local_logs, wal_active_recently, grace);
        }

        // Refresh window stats ("This PC: N turns · Xk tok") for every bucket.
        for bucket in BucketId::ALL {
            let tr = &mut self.tracks[bucket.index()];
            let cycle_start = tr
                .snap
                .reset_ts
                .map(|r| r - bucket.window_secs())
                .unwrap_or(now - bucket.window_secs());
            let (turns, tokens) = local_logs.window_stats(bucket.group(), cycle_start);
            tr.snap.local_turns = turns;
            tr.snap.local_tokens = tokens;
            tr.refresh_recent_burn(now);
        }

        for tr in &mut self.tracks {
            tr.refresh_recent_burn(now);
        }
        self.refresh_telemetry(local_logs, settings, now);
        self.trim_memory(now);
        self.flush_writes();
    }

    /// Recomputes per-chat telemetry, cache-miss alerts, and empirical token pricing from local logs.
    pub fn refresh_telemetry(
        &mut self,
        local_logs: &LocalLogTracker,
        settings: Settings,
        now: i64,
    ) {
        let since_ts = now - settings.range.seconds();
        self.chat_telemetry = local_logs.chat_telemetry(since_ts, now);

        for group in [ModelGroup::Gemini, ModelGroup::ThirdParty] {
            let [b5, bwk] = BucketId::for_group(group);
            let tr5 = &self.tracks[b5.index()];
            let trw = &self.tracks[bwk.index()];

            let cycle_start_5h = tr5
                .snap
                .reset_ts
                .map(|r| r - b5.window_secs())
                .unwrap_or(now - b5.window_secs());
            let (_, tok5, _) = local_logs.window_token_breakdown(group, cycle_start_5h);
            let pct_per_1m_5h = if tr5.snap.you_pct >= 0.2 && tok5 >= 500_000 {
                tr5.snap.you_pct / (tok5 as f64 / 1_000_000.0)
            } else {
                0.0
            };

            let wk_since = if trw.tracked_since_ts > 0 {
                trw.tracked_since_ts
            } else {
                trw.snap
                    .reset_ts
                    .map(|r| r - bwk.window_secs())
                    .unwrap_or(now - bwk.window_secs())
            };
            let (_, tokw, weighted_w) = local_logs.window_token_breakdown(group, wk_since);
            let pct_per_1m_wk = if trw.snap.you_pct >= 0.2 && tokw >= 500_000 {
                trw.snap.you_pct / (tokw as f64 / 1_000_000.0)
            } else {
                0.0
            };
            let pct_per_1m_weighted_wk = if trw.snap.you_pct >= 0.2 && weighted_w >= 200_000.0 {
                trw.snap.you_pct / (weighted_w / 1_000_000.0)
            } else {
                0.0
            };

            self.token_pricing[group as usize] = TokenPricing {
                pct_per_1m_5h,
                pct_per_1m_wk,
                pct_per_1m_weighted_wk,
            };
        }
    }

    fn ingest_bucket(
        &mut self,
        bucket: BucketId,
        sample: QuotaSample,
        now: i64,
        local_logs: &LocalLogTracker,
        wal_active_recently: bool,
        grace: i64,
    ) {
        let idx = bucket.index();
        let prev_available = self.tracks[idx].snap.available;
        let prev_rem = self.tracks[idx].snap.remaining_pct;
        let prev_reset = self.tracks[idx].snap.reset_ts;
        let prev_poll_ts = self.tracks[idx].snap.last_sample_ts;
        let prev_change_ts = self.tracks[idx].last_change_ts;

        // First-ever sample for this bucket (no persisted state).
        if !prev_available {
            self.initialize_bucket(bucket, sample, now, local_logs);
            return;
        }

        // Resolve any previously deferred drop if its grace elapsed or a local turn flushed.
        if let Some(pending) = self.tracks[idx].pending {
            let (turns, _, _) =
                local_logs.turns_overlapping(bucket.group(), pending.span_start, now + 5);
            if turns > 0 || now - pending.observed_at >= PENDING_DEFER_SECS {
                self.tracks[idx].pending = None;
                self.commit_drop(
                    bucket,
                    pending.span_start,
                    pending.observed_at,
                    now,
                    pending.offline,
                    pending.delta_pct,
                    pending.remaining_pct,
                    pending.reset_ts,
                    local_logs,
                );
            }
        }

        // Guard against transient Google backend glitches that briefly return 100% + `now + 7d`
        // days BEFORE `prev_reset` has actually elapsed: ignore the sample instead of wiping stats
        // or locking an in-progress cycle prematurely.
        let premature_reset_glitch = matches!(
            (prev_reset, sample.reset_ts),
            (Some(old_r), Some(new_r)) if new_r > old_r + 120 && now < old_r - 3600
        );
        if premature_reset_glitch {
            self.tracks[idx].snap.last_sample_ts = now;
            return;
        }

        // True cycle reset ONLY when resetTime advances AFTER the previous cycle's resetTime
        // actually arrived (1h clock grace), or a passed reset clears back to 100%, or a massive
        // jump happens when resetTime was absent.
        let reset_advanced = match (prev_reset, sample.reset_ts) {
            (Some(old_r), Some(new_r)) => new_r > old_r + 120 && now >= old_r - 3600,
            (Some(old_r), None) => now >= old_r - 60 && sample.remaining_pct >= 99.5,
            (None, _) => sample.remaining_pct > prev_rem + 20.0 && sample.remaining_pct >= 90.0,
        };

        if reset_advanced {
            self.archive_weekly_cycle(bucket, now, true);
            self.tracks[idx].pending = None;
            let tr = &mut self.tracks[idx];
            tr.snap.remaining_pct = sample.remaining_pct;
            tr.snap.reset_ts = sample.reset_ts;
            tr.snap.last_sample_ts = now;
            tr.snap.you_pct = 0.0;
            tr.snap.family_pct = 0.0;
            tr.snap.prior_pct = 0.0;
            tr.min_rem_pct = sample.remaining_pct;
            tr.last_change_ts = now;
            tr.tracked_since_ts = now;
            tr.burn_log.clear();
            if bucket.is_weekly() {
                self.on_weekly_reset(bucket);
            } else {
                self.on_5h_reset(bucket, now, sample.reset_ts);
            }
            self.record_event(
                now,
                bucket,
                Actor::Reset,
                0.0,
                0.0,
                0.0,
                sample.remaining_pct,
                sample.reset_ts,
                0,
                0,
            );
            self.record_timeline_point(now, bucket, sample.remaining_pct, sample.reset_ts, true);

            // If quota was already spent in the fresh cycle (between cycle start and this poll),
            // check all local turns since the new cycle actually began (`new_reset - window`).
            let already = (100.0 - sample.remaining_pct).max(0.0);
            if already >= MIN_DROP_PCT {
                let new_cycle_start = sample
                    .reset_ts
                    .map(|r| r - bucket.window_secs())
                    .unwrap_or(prev_reset.unwrap_or(now - 300));
                let span_start = (new_cycle_start - grace).max(now - bucket.window_secs());
                let offline = prev_poll_ts > 0 && now - prev_poll_ts > OFFLINE_GAP_SECS;
                self.commit_drop(
                    bucket,
                    span_start,
                    now,
                    now,
                    offline,
                    already,
                    sample.remaining_pct,
                    sample.reset_ts,
                    local_logs,
                );
            }
            return;
        }

        let floor_rem = self.tracks[idx].min_rem_pct;
        // Upward jump within the SAME cycle (`resetTime` unchanged):
        // Small bounces (<= 5%) are backend replica/cache jitter that always snap back to `min_rem_pct`.
        // Ignore them so they never erase `Prior` or create phantom drops on snap-back.
        // Only genuinely large mid-cycle quota refunds (> 5%) adjust totals.
        if sample.remaining_pct > floor_rem + MIN_DROP_PCT {
            let jump = sample.remaining_pct - floor_rem;
            let tr = &mut self.tracks[idx];
            if sample.reset_ts.is_some() {
                tr.snap.reset_ts = sample.reset_ts;
            }
            tr.snap.last_sample_ts = now;
            let reset_ts = tr.snap.reset_ts;

            if jump <= SAME_CYCLE_JITTER_MAX_PCT {
                tr.snap.remaining_pct = floor_rem;
                self.record_timeline_point(now, bucket, floor_rem, reset_ts, false);
                return;
            }

            Self::apply_genuine_recovery(&mut tr.snap, jump, sample.remaining_pct);
            tr.min_rem_pct = sample.remaining_pct;
            tr.last_change_ts = now;
            self.sync_weekly_slices(bucket);
            self.record_timeline_point(now, bucket, sample.remaining_pct, reset_ts, true);
            return;
        }

        // Update poll timestamp (keep `last_change_ts` untouched if quota did not drop below floor).
        if sample.reset_ts.is_some() {
            self.tracks[idx].snap.reset_ts = sample.reset_ts;
        }
        self.tracks[idx].snap.last_sample_ts = now;

        let delta = floor_rem - sample.remaining_pct;
        if delta >= MIN_DROP_PCT {
            self.tracks[idx].min_rem_pct = sample.remaining_pct;
            self.tracks[idx].snap.remaining_pct = sample.remaining_pct;
            let offline = prev_poll_ts > 0 && now - prev_poll_ts > OFFLINE_GAP_SECS;
            // Use `last_change_ts` (when the cached server quota last changed) rather than
            // `prev_poll_ts` (10s ago), because Antigravity batches quota refreshes ~every 5 min.
            // While online, cap lookback at 7 minutes so turns from earlier cycles cannot mask new Family drops.
            let base_start = if prev_change_ts > 0 {
                prev_change_ts - grace
            } else {
                now - ONLINE_MAX_CACHE_LAG_SECS
            };
            let span_start = if offline {
                base_start
            } else {
                base_start.max(now - ONLINE_MAX_CACHE_LAG_SECS)
            };

            self.tracks[idx].last_change_ts = now;

            let (turns_now, _, _) =
                local_logs.turns_overlapping(bucket.group(), span_start, now + 5);

            // If this PC is actively writing a conversation WAL right now and no transcript line
            // has flushed yet, defer classification briefly so slow thinking turns aren't blamed on Family.
            if turns_now == 0 && wal_active_recently && !offline {
                if let Some(p) = &mut self.tracks[idx].pending {
                    p.delta_pct += delta;
                    p.remaining_pct = sample.remaining_pct;
                    p.reset_ts = self.tracks[idx].snap.reset_ts;
                } else {
                    self.tracks[idx].pending = Some(PendingDrop {
                        span_start,
                        observed_at: now,
                        offline,
                        delta_pct: delta,
                        remaining_pct: sample.remaining_pct,
                        reset_ts: self.tracks[idx].snap.reset_ts,
                    });
                }
            } else {
                let (eff_start, eff_delta, eff_offline) =
                    if let Some(p) = self.tracks[idx].pending.take() {
                        (p.span_start.min(span_start), p.delta_pct + delta, p.offline || offline)
                    } else {
                        (span_start, delta, offline)
                    };
                self.commit_drop(
                    bucket,
                    eff_start,
                    now,
                    now,
                    eff_offline,
                    eff_delta,
                    sample.remaining_pct,
                    self.tracks[idx].snap.reset_ts,
                    local_logs,
                );
            }
            self.record_timeline_point(
                now,
                bucket,
                sample.remaining_pct,
                self.tracks[idx].snap.reset_ts,
                true,
            );
        } else {
            self.tracks[idx].snap.remaining_pct = floor_rem;
            self.record_timeline_point(
                now,
                bucket,
                floor_rem,
                self.tracks[idx].snap.reset_ts,
                false,
            );
        }
    }

    fn initialize_bucket(
        &mut self,
        bucket: BucketId,
        sample: QuotaSample,
        now: i64,
        local_logs: &LocalLogTracker,
    ) {
        let idx = bucket.index();
        let already_used = (100.0 - sample.remaining_pct).clamp(0.0, 100.0);
        let cycle_start = sample
            .reset_ts
            .map(|r| r - bucket.window_secs())
            .unwrap_or(now - bucket.window_secs());
        let (local_turns, local_tokens) = local_logs.window_stats(bucket.group(), cycle_start);

        let tr = &mut self.tracks[idx];
        tr.snap.available = true;
        tr.snap.remaining_pct = sample.remaining_pct;
        tr.min_rem_pct = sample.remaining_pct;
        tr.snap.reset_ts = sample.reset_ts;
        tr.snap.last_sample_ts = now;
        tr.last_change_ts = now;
        tr.tracked_since_ts = now;
        tr.snap.local_turns = local_turns;
        tr.snap.local_tokens = local_tokens;

        if already_used >= 0.01 {
            if local_turns == 0 {
                tr.snap.family_pct = already_used;
                if bucket.is_weekly() {
                    self.add_weekly_slice_spend(bucket, now, 0.0, already_used);
                }
                self.record_event(
                    now,
                    bucket,
                    Actor::Family,
                    already_used,
                    0.0,
                    already_used,
                    sample.remaining_pct,
                    sample.reset_ts,
                    0,
                    0,
                );
            } else {
                tr.snap.prior_pct = already_used;
                self.record_event(
                    now,
                    bucket,
                    Actor::Prior,
                    already_used,
                    0.0,
                    0.0,
                    sample.remaining_pct,
                    sample.reset_ts,
                    local_turns,
                    local_tokens,
                );
            }
        }
        self.record_timeline_point(now, bucket, sample.remaining_pct, sample.reset_ts, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_drop(
        &mut self,
        bucket: BucketId,
        span_start: i64,
        event_ts: i64,
        check_end: i64,
        offline: bool,
        delta: f64,
        remaining_pct: f64,
        reset_ts: Option<i64>,
        local_logs: &LocalLogTracker,
    ) {
        let idx = bucket.index();
        let (turns, tokens, _) =
            local_logs.turns_overlapping(bucket.group(), span_start, check_end + 5);

        // Clean, deterministic attribution:
        // - Zero local turns in the cache window (online or overnight offline) => 100% Family.
        // - Offline gap (>15 min without live polling) where this PC also had turns => Prior (untracked overlap).
        // - Live online window where this PC ran turns => You (avoids false Family flags across
        //   models with 10x-30x different quota-per-token costs like Hydrogen vs Neon XHigh).
        let (actor, you_delta, family_delta, prior_delta) = if turns == 0 {
            (Actor::Family, 0.0, delta, 0.0)
        } else if offline {
            (Actor::Prior, 0.0, 0.0, delta)
        } else {
            (Actor::You, delta, 0.0, 0.0)
        };

        let tr = &mut self.tracks[idx];
        tr.snap.you_pct = (tr.snap.you_pct + you_delta).min(100.0);
        tr.snap.family_pct = (tr.snap.family_pct + family_delta).min(100.0);
        tr.snap.prior_pct = (tr.snap.prior_pct + prior_delta).min(100.0);
        if actor != Actor::Prior && delta > 0.0 {
            tr.burn_log.push((event_ts, delta));
        }
        let total_used = (100.0 - remaining_pct).clamp(0.0, 100.0);
        Self::clamp_totals(&mut tr.snap, total_used);
        if bucket.is_weekly() && (you_delta > 0.0 || family_delta > 0.0) {
            self.add_weekly_slice_spend(bucket, event_ts, you_delta, family_delta);
            self.sync_weekly_slices(bucket);
        }

        self.record_event(
            event_ts,
            bucket,
            actor,
            delta,
            you_delta,
            family_delta,
            remaining_pct,
            reset_ts,
            turns,
            tokens,
        );
    }

    fn apply_genuine_recovery(snap: &mut BucketSnapshot, recovered: f64, new_rem: f64) {
        snap.remaining_pct = new_rem;
        let from_prior = snap.prior_pct.min(recovered);
        snap.prior_pct -= from_prior;
        let rem_rec = (recovered - from_prior).max(0.0);
        if rem_rec > 0.0 {
            let live_sum = snap.you_pct + snap.family_pct;
            if live_sum > 0.0 {
                let keep = ((live_sum - rem_rec) / live_sum).clamp(0.0, 1.0);
                snap.you_pct *= keep;
                snap.family_pct *= keep;
            }
        }
        let total_used = (100.0 - new_rem).clamp(0.0, 100.0);
        Self::clamp_totals(snap, total_used);
    }

    fn clamp_totals(snap: &mut BucketSnapshot, total_used: f64) {
        let sum = snap.you_pct + snap.family_pct + snap.prior_pct;
        if sum > total_used + 0.01 && sum > 0.0 {
            let scale = total_used / sum;
            snap.you_pct *= scale;
            snap.family_pct *= scale;
            snap.prior_pct *= scale;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_event(
        &mut self,
        ts: i64,
        bucket: BucketId,
        actor: Actor,
        delta: f64,
        you_delta: f64,
        family_delta: f64,
        remaining_pct: f64,
        reset_ts: Option<i64>,
        turns: u32,
        tokens: u64,
    ) {
        let tr = &self.tracks[bucket.index()];
        let reset_val = reset_ts.unwrap_or(0);
        self.pending_writes.push(format!(
            "E\t{ts}\t{}\t{}\t{delta:.5}\t{:.5}\t{:.5}\t{:.5}\t{remaining_pct:.5}\t{reset_val}\t{turns}\t{tokens}\n",
            bucket.key(),
            actor.key(),
            tr.snap.you_pct,
            tr.snap.family_pct,
            tr.snap.prior_pct,
        ));
        if actor == Actor::Reset || delta >= MIN_DISPLAY_DROP_PCT {
            self.push_event(DropEvent {
                ts,
                bucket,
                actor,
                delta_pct: delta,
                you_delta,
                family_delta,
                remaining_pct,
                local_turns: turns,
                local_tokens: tokens,
            });
        }
    }

    fn push_event(&mut self, event: DropEvent) {
        if event.actor != Actor::Reset
            && let Some(last) = self.events.last_mut()
            && last.bucket == event.bucket
            && last.actor == event.actor
            && (event.ts - last.ts).abs() <= MERGE_WINDOW_SECS
        {
            last.ts = event.ts;
            last.delta_pct += event.delta_pct;
            last.you_delta += event.you_delta;
            last.family_delta += event.family_delta;
            last.remaining_pct = event.remaining_pct;
            last.local_turns = last.local_turns.saturating_add(event.local_turns);
            last.local_tokens = last.local_tokens.saturating_add(event.local_tokens);
            return;
        }
        self.events.push(event);
        if self.events.len() > MAX_EVENTS_IN_MEM {
            let drain = self.events.len() - MAX_EVENTS_IN_MEM;
            self.events.drain(..drain);
        }
    }

    fn record_timeline_point(
        &mut self,
        ts: i64,
        bucket: BucketId,
        remaining_pct: f64,
        reset_ts: Option<i64>,
        force: bool,
    ) {
        let tr = &mut self.tracks[bucket.index()];
        let changed = (remaining_pct - tr.last_timeline_rem).abs() >= 0.01;
        let stale = ts - tr.last_timeline_ts >= HEARTBEAT_SECS;
        if !force && !changed && !stale {
            return;
        }
        tr.last_timeline_ts = ts;
        tr.last_timeline_rem = remaining_pct;
        self.timeline.push(TimelinePoint {
            ts,
            bucket,
            remaining_pct,
        });
        let reset_val = reset_ts.unwrap_or(0);
        self.pending_writes.push(format!(
            "P\t{ts}\t{}\t{remaining_pct:.5}\t{reset_val}\n",
            bucket.key()
        ));
    }

    fn trim_memory(&mut self, now: i64) {
        let cutoff = now - RETAIN_TIMELINE_SECS;
        if self.timeline.len() > MAX_POINTS_PER_BUCKET * 4 {
            self.timeline.retain(|p| p.ts >= cutoff);
        }
        if self.events.len() > MAX_EVENTS_IN_MEM {
            let drop_n = self.events.len() - MAX_EVENTS_IN_MEM;
            self.events.drain(..drop_n);
        }
    }

    fn flush_writes(&mut self) {
        if self.pending_writes.is_empty() {
            return;
        }
        let Some(path) = &self.history_path else {
            self.pending_writes.clear();
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            for line in &self.pending_writes {
                let _ = file.write_all(line.as_bytes());
            }
            let _ = file.flush();
        }
        self.pending_writes.clear();
        maybe_compact_history(path, time_util::now_utc());
    }

    pub fn snapshot(&self) -> DashboardSnapshot {
        DashboardSnapshot {
            connected: self.connected,
            status: self.status.clone(),
            hub_port: self.hub_port,
            ls_version: self.ls_version.clone(),
            updated_at: self.updated_at,
            buckets: [
                self.tracks[0].snap,
                self.tracks[1].snap,
                self.tracks[2].snap,
                self.tracks[3].snap,
            ],
            weekly_slices: self.weekly_slices.clone(),
            token_pricing: self.token_pricing,
            chat_telemetry: self.chat_telemetry.clone(),
            completed_cycles: self.completed_cycles.clone(),
            timeline: self.timeline.clone(),
            events: self.events.clone(),
            sync: crate::sync::SyncSnapshot::default(),
            update: crate::updater::UpdateStatus::default(),
        }
    }

    pub fn tray_tip(&self) -> String {
        if !self.connected {
            return format!("Quota Watch — {}", self.status);
        }
        let now = self.updated_at.max(time_util::now_utc());
        let g5 = self.tracks[BucketId::Gemini5h.index()].snap;
        let gw = self.tracks[BucketId::GeminiWeekly.index()].snap;
        let cw = self.tracks[BucketId::ThirdPartyWeekly.index()].snap;
        let mut parts = Vec::new();
        if g5.available {
            let fc = g5.forecast(now);
            let tag = match fc.verdict {
                ForecastVerdict::Short => format!(
                    " (out {})",
                    time_util::format_countdown(now + fc.runway_secs.unwrap_or(0), now)
                ),
                ForecastVerdict::Tight => " (tight)".into(),
                _ => String::new(),
            };
            parts.push(format!("5h {:.0}%{tag}", g5.remaining_pct));
        }
        if gw.available {
            let fc = gw.forecast(now);
            let tag = match fc.verdict {
                ForecastVerdict::Short => format!(
                    " · out {}",
                    time_util::format_countdown(now + fc.runway_secs.unwrap_or(0), now)
                ),
                _ => format!(" · Fam {:.0}%", gw.family_pct),
            };
            parts.push(format!("Wk {:.0}%{tag}", gw.remaining_pct));
        }
        if cw.available && cw.family_pct >= 0.5 {
            parts.push(format!("3P Fam {:.0}%", cw.family_pct));
        }
        if self.chat_telemetry.active_misses_now >= 2 {
            parts.push(format!("!{} cache misses", self.chat_telemetry.active_misses_now));
        }
        if parts.is_empty() {
            "Quota Watch — Connected".into()
        } else {
            format!("Quota Watch — {}", parts.join(" · "))
        }
    }
}

fn maybe_compact_history(path: &Path, now: i64) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < 4 * 1024 * 1024 {
        return;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let cutoff = now - RETAIN_TIMELINE_SECS;
    let kept: String = text
        .lines()
        .filter(|line| {
            line.split('\t')
                .nth(1)
                .and_then(|s| s.parse::<i64>().ok())
                .is_some_and(|ts| ts >= cutoff)
        })
        .map(|l| format!("{l}\n"))
        .collect();
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, kept).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

#[cfg(test)]
pub fn demo_snapshot(now: i64) -> DashboardSnapshot {
    let mut g5 = BucketSnapshot::empty(BucketId::Gemini5h);
    g5.available = true;
    g5.remaining_pct = 74.2;
    g5.reset_ts = Some(now + 2 * 3600 + 18 * 60);
    g5.you_pct = 9.4;
    g5.family_pct = 16.4;
    g5.local_turns = 14;
    g5.local_tokens = 382_000;
    g5.last_sample_ts = now - 4;

    let mut gw = BucketSnapshot::empty(BucketId::GeminiWeekly);
    gw.available = true;
    gw.remaining_pct = 62.8;
    gw.reset_ts = Some(now + 5 * 86400 + 19 * 3600);
    gw.you_pct = 11.2;
    gw.family_pct = 18.5;
    gw.prior_pct = 7.5;
    gw.local_turns = 86;
    gw.local_tokens = 2_840_000;
    gw.last_sample_ts = now - 4;

    let mut c5 = BucketSnapshot::empty(BucketId::ThirdParty5h);
    c5.available = true;
    c5.remaining_pct = 100.0;
    c5.last_sample_ts = now - 4;

    let mut cw = BucketSnapshot::empty(BucketId::ThirdPartyWeekly);
    cw.available = true;
    cw.remaining_pct = 63.3;
    cw.reset_ts = Some(now + 4 * 86400 + 23 * 3600);
    cw.family_pct = 36.7;
    cw.local_turns = 0;
    cw.local_tokens = 0;
    cw.last_sample_ts = now - 4;

    let timeline = vec![
        TimelinePoint { ts: now - 16000, bucket: BucketId::Gemini5h, remaining_pct: 100.0 },
        TimelinePoint { ts: now - 13000, bucket: BucketId::Gemini5h, remaining_pct: 95.1 },
        TimelinePoint { ts: now - 9500, bucket: BucketId::Gemini5h, remaining_pct: 86.2 },
        TimelinePoint { ts: now - 5400, bucket: BucketId::Gemini5h, remaining_pct: 81.7 },
        TimelinePoint { ts: now - 1800, bucket: BucketId::Gemini5h, remaining_pct: 74.2 },
        TimelinePoint { ts: now - 16000, bucket: BucketId::GeminiWeekly, remaining_pct: 71.0 },
        TimelinePoint { ts: now - 9500, bucket: BucketId::GeminiWeekly, remaining_pct: 66.4 },
        TimelinePoint { ts: now - 1800, bucket: BucketId::GeminiWeekly, remaining_pct: 62.8 },
    ];
    let events = vec![
        DropEvent {
            ts: now - 13000,
            bucket: BucketId::Gemini5h,
            actor: Actor::You,
            delta_pct: 4.9,
            you_delta: 4.9,
            family_delta: 0.0,
            remaining_pct: 95.1,
            local_turns: 6,
            local_tokens: 164_000,
        },
        DropEvent {
            ts: now - 9500,
            bucket: BucketId::Gemini5h,
            actor: Actor::Family,
            delta_pct: 8.9,
            you_delta: 0.0,
            family_delta: 8.9,
            remaining_pct: 86.2,
            local_turns: 0,
            local_tokens: 0,
        },
        DropEvent {
            ts: now - 5400,
            bucket: BucketId::Gemini5h,
            actor: Actor::You,
            delta_pct: 4.5,
            you_delta: 4.5,
            family_delta: 0.0,
            remaining_pct: 81.7,
            local_turns: 8,
            local_tokens: 218_000,
        },
        DropEvent {
            ts: now - 1800,
            bucket: BucketId::Gemini5h,
            actor: Actor::Family,
            delta_pct: 7.5,
            you_delta: 0.0,
            family_delta: 7.5,
            remaining_pct: 74.2,
            local_turns: 0,
            local_tokens: 0,
        },
    ];
    let weekly_slices = [
        vec![
            WeeklySlice {
                start_ts: now - 16 * 3600,
                end_ts: now - 11 * 3600,
                you_pct: 3.1,
                family_pct: 5.2,
            },
            WeeklySlice {
                start_ts: now - 11 * 3600,
                end_ts: now - 6 * 3600,
                you_pct: 4.4,
                family_pct: 6.1,
            },
            WeeklySlice {
                start_ts: now - 6 * 3600,
                end_ts: now - 3 * 3600,
                you_pct: 2.3,
                family_pct: 4.9,
            },
            WeeklySlice {
                start_ts: now - 3 * 3600,
                end_ts: now - 4,
                you_pct: 1.4,
                family_pct: 2.3,
            },
        ],
        vec![WeeklySlice {
            start_ts: now - 20 * 3600,
            end_ts: now - 15 * 3600,
            you_pct: 0.0,
            family_pct: 36.7,
        }],
    ];
    let chat_telemetry = crate::local_logs::ChatTelemetry {
        chats: vec![
            crate::local_logs::ChatSummary {
                id: "10000001".into(),
                title: "Shader lighting pipeline".into(),
                first_ts: now - 14000,
                last_ts: now - 120,
                turns: 396,
                current_ctx: 486_000,
                peak_ctx: 509_000,
                fresh_tokens: 34_700_000,
                cache_tokens: 69_900_000,
                output_tokens: 655_000,
                images: 118,
                cache_misses: 159,
                active_misses: 4,
                color_idx: 0,
                share_pct: 54.5,
            },
            crate::local_logs::ChatSummary {
                id: "10000002".into(),
                title: "API gateway rate limiter".into(),
                first_ts: now - 13800,
                last_ts: now - 15,
                turns: 439,
                current_ctx: 242_000,
                peak_ctx: 516_000,
                fresh_tokens: 4_800_000,
                cache_tokens: 113_700_000,
                output_tokens: 797_000,
                images: 89,
                cache_misses: 15,
                active_misses: 0,
                color_idx: 1,
                share_pct: 24.4,
            },
            crate::local_logs::ChatSummary {
                id: "10000003".into(),
                title: "Desktop Liquid Glass UI".into(),
                first_ts: now - 6200,
                last_ts: now - 90,
                turns: 188,
                current_ctx: 174_000,
                peak_ctx: 220_000,
                fresh_tokens: 4_200_000,
                cache_tokens: 55_000_000,
                output_tokens: 244_000,
                images: 21,
                cache_misses: 4,
                active_misses: 0,
                color_idx: 2,
                share_pct: 13.3,
            },
            crate::local_logs::ChatSummary {
                id: "10000004".into(),
                title: "Quota Watch telemetry".into(),
                first_ts: now - 9000,
                last_ts: now - 4,
                turns: 42,
                current_ctx: 92_000,
                peak_ctx: 110_000,
                fresh_tokens: 1_400_000,
                cache_tokens: 7_600_000,
                output_tokens: 30_000,
                images: 7,
                cache_misses: 0,
                active_misses: 0,
                color_idx: 3,
                share_pct: 7.8,
            },
        ],
        ctx_points: vec![
            crate::local_logs::ContextSample { ts: now - 14000, chat_idx: 0, ctx_tokens: 80_000, fresh_tokens: 12_000, is_miss: false },
            crate::local_logs::ContextSample { ts: now - 10500, chat_idx: 0, ctx_tokens: 280_000, fresh_tokens: 262_000, is_miss: true },
            crate::local_logs::ContextSample { ts: now - 7000, chat_idx: 0, ctx_tokens: 495_000, fresh_tokens: 477_000, is_miss: true },
            crate::local_logs::ContextSample { ts: now - 5200, chat_idx: 0, ctx_tokens: 55_000, fresh_tokens: 37_000, is_miss: false },
            crate::local_logs::ContextSample { ts: now - 120, chat_idx: 0, ctx_tokens: 486_000, fresh_tokens: 468_000, is_miss: true },
            crate::local_logs::ContextSample { ts: now - 13800, chat_idx: 1, ctx_tokens: 60_000, fresh_tokens: 6_000, is_miss: false },
            crate::local_logs::ContextSample { ts: now - 8000, chat_idx: 1, ctx_tokens: 185_000, fresh_tokens: 3_000, is_miss: false },
            crate::local_logs::ContextSample { ts: now - 15, chat_idx: 1, ctx_tokens: 242_000, fresh_tokens: 2_200, is_miss: false },
            crate::local_logs::ContextSample { ts: now - 6200, chat_idx: 2, ctx_tokens: 48_000, fresh_tokens: 4_000, is_miss: false },
            crate::local_logs::ContextSample { ts: now - 90, chat_idx: 2, ctx_tokens: 174_000, fresh_tokens: 3_200, is_miss: false },
        ],
        miss_events: vec![
            crate::local_logs::CacheMissEvent { ts: now - 10500, chat_title: "Shader lighting pipeline".into(), fresh_tokens: 262_000, cache_tokens: 17_900 },
            crate::local_logs::CacheMissEvent { ts: now - 7000, chat_title: "Shader lighting pipeline".into(), fresh_tokens: 477_000, cache_tokens: 17_900 },
            crate::local_logs::CacheMissEvent { ts: now - 120, chat_title: "Shader lighting pipeline".into(), fresh_tokens: 468_000, cache_tokens: 17_900 },
        ],
        total_fresh: 45_100_000,
        total_cache: 246_200_000,
        total_output: 1_726_000,
        total_misses: 178,
        active_misses_now: 4,
    };
    DashboardSnapshot {
        connected: true,
        status: "Connected · Antigravity 2.38.0".into(),
        hub_port: 58162,
        ls_version: "2.38.0".into(),
        updated_at: now - 4,
        buckets: [g5, gw, c5, cw],
        weekly_slices,
        token_pricing: [
            TokenPricing {
                pct_per_1m_5h: 0.140,
                pct_per_1m_wk: 0.042,
                pct_per_1m_weighted_wk: 0.210,
            },
            TokenPricing::default(),
        ],
        chat_telemetry,
        completed_cycles: vec![
            WeeklyCycleRecord {
                bucket: BucketId::GeminiWeekly,
                start_ts: now - 9 * 86400,
                end_ts: now - 2 * 86400,
                reset_ts: now - 2 * 86400,
                you_pct: 48.0,
                family_pct: 22.0,
                prior_pct: 0.0,
                unused_pct: 30.0,
                closed: true,
            },
            WeeklyCycleRecord {
                bucket: BucketId::ThirdPartyWeekly,
                start_ts: now - 10 * 86400,
                end_ts: now - 3 * 86400,
                reset_ts: now - 3 * 86400,
                you_pct: 32.5,
                family_pct: 30.7,
                prior_pct: 0.0,
                unused_pct: 36.8,
                closed: true,
            },
        ],
        timeline,
        events,
        sync: crate::sync::SyncSnapshot::default(),
        update: crate::updater::UpdateStatus::UpToDate,
    }
}

#[cfg(test)]
pub fn demo_snapshot_with_team(now: i64) -> DashboardSnapshot {
    let mut snap = demo_snapshot(now);
    let g5_rst = snap.buckets[0].reset_ts.unwrap_or(now + 7200);
    let gw_rst = snap.buckets[1].reset_ts.unwrap_or(now + 5 * 86400);
    let cw_rst = snap.buckets[3].reset_ts.unwrap_or(now + 4 * 86400);
    snap.sync = crate::sync::SyncSnapshot {
        enabled: true,
        ok: true,
        last_sync_ts: now - 4,
        status: "Synced · 3 PCs · E2E encrypted".into(),
        peers: vec![
            crate::sync::PeerDevice {
                device_id: "11111111111111111111111111111111".into(),
                name: "Alex".into(),
                color_idx: 1,
                last_seen_ts: now - 12,
                connected: true,
                buckets: [
                    crate::sync::PeerBucketUsage {
                        reset_ts: g5_rst,
                        you_pct: 10.2,
                        remaining_pct: 74.2,
                        turns: 22,
                        tokens: 610_000,
                        burn_pct_per_hr: 3.1,
                    },
                    crate::sync::PeerBucketUsage {
                        reset_ts: gw_rst,
                        you_pct: 11.8,
                        remaining_pct: 62.8,
                        turns: 104,
                        tokens: 3_420_000,
                        burn_pct_per_hr: 0.48,
                    },
                    crate::sync::PeerBucketUsage::default(),
                    crate::sync::PeerBucketUsage {
                        reset_ts: cw_rst,
                        you_pct: 22.4,
                        remaining_pct: 63.3,
                        turns: 78,
                        tokens: 2_150_000,
                        burn_pct_per_hr: 0.55,
                    },
                ],
                weekly_slices: [Vec::new(), Vec::new()],
                completed_cycles: Vec::new(),
            },
            crate::sync::PeerDevice {
                device_id: "22222222222222222222222222222222".into(),
                name: "Mina".into(),
                color_idx: 2,
                last_seen_ts: now - 42,
                connected: true,
                buckets: [
                    crate::sync::PeerBucketUsage {
                        reset_ts: g5_rst,
                        you_pct: 6.2,
                        remaining_pct: 74.2,
                        turns: 11,
                        tokens: 295_000,
                        burn_pct_per_hr: 1.9,
                    },
                    crate::sync::PeerBucketUsage {
                        reset_ts: gw_rst,
                        you_pct: 6.7,
                        remaining_pct: 62.8,
                        turns: 64,
                        tokens: 1_890_000,
                        burn_pct_per_hr: 0.27,
                    },
                    crate::sync::PeerBucketUsage::default(),
                    crate::sync::PeerBucketUsage {
                        reset_ts: cw_rst,
                        you_pct: 14.3,
                        remaining_pct: 63.3,
                        turns: 45,
                        tokens: 1_240_000,
                        burn_pct_per_hr: 0.31,
                    },
                ],
                weekly_slices: [Vec::new(), Vec::new()],
                completed_cycles: Vec::new(),
            },
        ],
    };
    snap
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn make_poll(ts: i64, g5: f64, gw: f64, cw: f64, reset_5h: i64, reset_wk: i64) -> PollResult {
        PollResult {
            hub_port: 58162,
            ls_version: "2.38.0".into(),
            fetched_at: ts,
            buckets: [
                Some(QuotaSample {
                    bucket: BucketId::Gemini5h,
                    remaining_pct: g5,
                    reset_ts: Some(reset_5h),
                }),
                Some(QuotaSample {
                    bucket: BucketId::GeminiWeekly,
                    remaining_pct: gw,
                    reset_ts: Some(reset_wk),
                }),
                Some(QuotaSample {
                    bucket: BucketId::ThirdParty5h,
                    remaining_pct: 100.0,
                    reset_ts: None,
                }),
                Some(QuotaSample {
                    bucket: BucketId::ThirdPartyWeekly,
                    remaining_pct: cw,
                    reset_ts: Some(reset_wk),
                }),
            ],
        }
    }

    #[test]
    fn handles_5min_cache_lag_rolling_recovery_and_true_family_drops() {
        let dir = std::env::temp_dir().join(format!("qw-track-v2-{}", std::process::id()));
        let brain = dir
            .join("brain")
            .join("conv1")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&brain).unwrap();
        let transcript = brain.join("transcript.jsonl");
        let history = dir.join("history.tsv");

        // Use real UTC timestamp 2026-12-07T05:00:00Z = 1796619600
        let t0 = time_util::parse_iso_utc("2026-12-07T05:00:00Z").unwrap();
        let reset_5h = t0 + 900; // 05:15:00Z
        let reset_wk = t0 + 500_000;

        // Pre-seed 1 local Gemini turn BEFORE t0 so Gemini starts with Prior, while 3P has 0 local turns -> Family.
        fs::write(
            &transcript,
            "{\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":5000,\"cache_read_tokens\":0,\"output_tokens\":200,\"created_at\":\"2026-12-07T04:50:00Z\"}\n",
        )
        .unwrap();

        let mut logs = LocalLogTracker::with_root(Some(dir.clone()));
        logs.poll(t0);
        let mut tracker = QuotaTracker::load_from(Some(history.clone()));
        let settings = Settings::default();
        tracker.ingest_poll(
            &make_poll(t0, 88.0, 66.0, 63.3, reset_5h, reset_wk),
            &logs,
            false,
            settings,
        );
        let s0 = tracker.snapshot();
        assert!((s0.buckets[BucketId::GeminiWeekly.index()].prior_pct - 34.0).abs() < 0.01);
        assert!((s0.buckets[BucketId::ThirdPartyWeekly.index()].family_pct - 36.7).abs() < 0.01);

        // 1) Transient server jitter (+0.65% with SAME reset_wk) MUST NOT trigger a reset,
        //    eat Prior, or turn a snap-back into a phantom drop!
        let t_rec = t0 + 60;
        logs.poll(t_rec);
        tracker.ingest_poll(
            &make_poll(t_rec, 88.0, 66.65, 63.3, reset_5h, reset_wk),
            &logs,
            false,
            settings,
        );
        let s_rec = tracker.snapshot();
        assert_eq!(s_rec.buckets[BucketId::GeminiWeekly.index()].you_pct, 0.0);
        assert!((s_rec.buckets[BucketId::GeminiWeekly.index()].prior_pct - 34.0).abs() < 0.01);
        assert!((s_rec.buckets[BucketId::GeminiWeekly.index()].remaining_pct - 66.0).abs() < 0.01);

        // 2) Antigravity 5-minute cache lag: user runs a turn at 05:02:00Z, server stays cached
        //    on unchanged 10s polls until 05:05:30Z, then drops -2.0% on 5h and -0.5% below floor on weekly.
        //    Must attribute 100% to YOU (and only 0.5% on weekly, not 1.15% from the 66.65 jitter!).
        let t_turn = t0 + 120; // 05:02:00Z
        let mut f = OpenOptions::new().append(true).open(&transcript).unwrap();
        writeln!(
            f,
            "{{\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":25000,\"cache_read_tokens\":0,\"output_tokens\":900,\"created_at\":\"2026-12-07T05:02:00Z\"}}"
        )
        .unwrap();
        drop(f);
        logs.poll(t_turn);
        // Unchanged cached polls every 30s until 05:05:20Z
        for step in [150, 210, 270, 320] {
            tracker.ingest_poll(
                &make_poll(t0 + step, 88.0, 66.65, 63.3, reset_5h, reset_wk),
                &logs,
                false,
                settings,
            );
        }
        // Flush lands at 05:05:30Z (3.5 minutes after the turn!): weekly drops to 65.50 (0.50 below floor 66.0)
        let t_flush = t0 + 330;
        logs.poll(t_flush);
        tracker.ingest_poll(
            &make_poll(t_flush, 86.0, 65.5, 63.3, reset_5h, reset_wk),
            &logs,
            false,
            settings,
        );
        let s_you = tracker.snapshot();
        assert!((s_you.buckets[BucketId::Gemini5h.index()].you_pct - 2.0).abs() < 0.01);
        assert_eq!(s_you.buckets[BucketId::Gemini5h.index()].family_pct, 0.0);
        assert!((s_you.buckets[BucketId::GeminiWeekly.index()].you_pct - 0.5).abs() < 0.01);
        assert!((s_you.buckets[BucketId::GeminiWeekly.index()].prior_pct - 34.0).abs() < 0.01);

        // 3) True 5-hour reset at 05:15:00Z with user turn at 05:16:00Z and first poll at 05:19:00Z:
        //    remaining is 98.9% -> 1.1% must go 100% to YOU, not Family!
        let mut f = OpenOptions::new().append(true).open(&transcript).unwrap();
        writeln!(
            f,
            "{{\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":18000,\"cache_read_tokens\":0,\"output_tokens\":700,\"created_at\":\"2026-12-07T05:16:00Z\"}}"
        )
        .unwrap();
        drop(f);
        let t_rst = reset_5h + 240; // 05:19:00Z
        logs.poll(t_rst);
        tracker.ingest_poll(
            &make_poll(t_rst, 98.9, 65.225, 63.3, reset_5h + 18000, reset_wk),
            &logs,
            false,
            settings,
        );
        let s_rst = tracker.snapshot();
        assert!((s_rst.buckets[BucketId::Gemini5h.index()].you_pct - 1.1).abs() < 0.01);
        assert_eq!(s_rst.buckets[BucketId::Gemini5h.index()].family_pct, 0.0);

        // 4) User stops working; 10 minutes later (05:29:00Z) Family spends 4.5% -> 100% Family!
        let t_fam = t_rst + 600;
        logs.poll(t_fam);
        tracker.ingest_poll(
            &make_poll(t_fam, 94.4, 64.1, 63.3, reset_5h + 18000, reset_wk),
            &logs,
            false,
            settings,
        );
        let s_fam = tracker.snapshot();
        assert!((s_fam.buckets[BucketId::Gemini5h.index()].you_pct - 1.1).abs() < 0.01);
        assert!((s_fam.buckets[BucketId::Gemini5h.index()].family_pct - 4.5).abs() < 0.01);
        assert_eq!(s_fam.weekly_slices[0].len(), 2);
        assert!((s_fam.weekly_slices[0][0].you_pct - 0.5).abs() < 0.02);
        assert!((s_fam.weekly_slices[0][1].you_pct - 0.275).abs() < 0.02);
        assert!((s_fam.weekly_slices[0][1].family_pct - 1.125).abs() < 0.02);

        // 5) Reload from persisted history.tsv and verify totals & 5h weekly slices survive restart.
        let reloaded = QuotaTracker::load_from(Some(history));
        let sr = reloaded.snapshot();
        assert!((sr.buckets[BucketId::Gemini5h.index()].you_pct - 1.1).abs() < 0.01);
        assert!((sr.buckets[BucketId::Gemini5h.index()].family_pct - 4.5).abs() < 0.01);
        assert!((sr.buckets[BucketId::GeminiWeekly.index()].prior_pct - 34.0).abs() < 0.02);
        assert!((sr.buckets[BucketId::GeminiWeekly.index()].you_pct - 0.775).abs() < 0.02);
        assert!((sr.buckets[BucketId::GeminiWeekly.index()].family_pct - 1.125).abs() < 0.02);
        assert_eq!(sr.weekly_slices[0].len(), 2);
        assert!((sr.weekly_slices[0][0].you_pct - 0.5).abs() < 0.02);
        assert!((sr.weekly_slices[0][1].family_pct - 1.125).abs() < 0.02);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_heals_legacy_history_with_jitter_bounces() {
        let now = 1_796_873_300i64;
        // Exact legacy sequence where server bounced 19.58077 -> 20.19571 -> 19.58077 -> 20.13946 -> 19.58077 -> 19.93140 -> 19.43426
        let legacy = "\
E\t1796621790\tgemini-weekly\tprior\t35.98588\t0.00000\t0.00000\t35.98588\t64.01412\t1797132840\t100\t5000000\n\
P\t1796621790\tgemini-weekly\t64.01412\t1797132840\n\
E\t1796700000\tgemini-weekly\tyou\t34.43335\t34.43335\t0.00000\t35.98588\t29.58077\t1797132840\t50\t2000000\n\
E\t1796870000\tgemini-weekly\tfamily\t10.00000\t34.43335\t10.00000\t35.98588\t19.58077\t1797132840\t0\t0\n\
P\t1796871665\tgemini-weekly\t20.19571\t1797132840\n\
E\t1796871976\tgemini-weekly\tfamily\t0.61494\t52.53684\t27.88239\t0.00000\t19.58077\t1797132840\t0\t0\n\
P\t1796872287\tgemini-weekly\t20.13946\t1797132840\n\
E\t1796872599\tgemini-weekly\tfamily\t0.55869\t52.17185\t28.24738\t0.00000\t19.58077\t1797132840\t0\t0\n\
P\t1796872911\tgemini-weekly\t19.93140\t1797132840\n\
E\t1796873223\tgemini-weekly\tfamily\t0.49715\t51.94438\t28.62136\t0.00000\t19.43426\t1797132840\t0\t0\n\
P\t1796873223\tgemini-weekly\t19.43426\t1797132840\n";

        let mut tracker = QuotaTracker::load_from(None);
        tracker.replay_history(legacy, now);
        let snap = tracker.snapshot();
        let gw = snap.buckets[BucketId::GeminiWeekly.index()];

        assert!((gw.prior_pct - 35.98588).abs() < 0.01, "prior={}", gw.prior_pct);
        assert!((gw.you_pct - 34.43335).abs() < 0.01, "you={}", gw.you_pct);
        assert!((gw.family_pct - 10.14651).abs() < 0.01, "fam={}", gw.family_pct);
        assert!((gw.remaining_pct - 19.43426).abs() < 0.01, "rem={}", gw.remaining_pct);
        // Fake bounce-backs at 19.58077 must not appear in Recent drops; final drop must be 0.14651%, not 0.49715%.
        let wk_drops: Vec<_> = snap
            .events
            .iter()
            .filter(|e| e.bucket == BucketId::GeminiWeekly && e.actor == Actor::Family)
            .collect();
        assert_eq!(wk_drops.len(), 2);
        assert!((wk_drops[1].delta_pct - 0.14651).abs() < 0.01);
        // Upward jitter timeline points must be clamped to monotonic floor (never > 19.58077 after reaching it).
        assert!(snap
            .timeline
            .iter()
            .filter(|p| p.ts >= 1_796_871_665)
            .all(|p| p.remaining_pct <= 19.581));
    }

    #[test]
    fn ignores_premature_backend_reset_glitch_both_live_and_on_replay() {
        // Real glitch sequence from Dec 14 23:11:54: active cycle resets on Dec 20 06:34 (1797737640),
        // server briefly returned 100% + Dec 21 23:11 (1797883904) 5.5 days early, then snapped back.
        let now = 1_797_370_000i64; // Dec 15
        let legacy = "\
E\t1797150000\tgemini-weekly\tfamily\t5.83000\t0.00000\t5.83000\t0.00000\t94.17000\t1797737640\t0\t0\n\
E\t1797278804\tgemini-weekly\tyou\t4.02000\t4.02000\t5.83000\t0.00000\t90.15000\t1797737640\t10\t500000\n\
E\t1797279114\tgemini-weekly\treset\t0.00000\t0.00000\t0.00000\t0.00000\t100.00000\t1797883904\t0\t0\n\
P\t1797279114\tgemini-weekly\t100.00000\t1797883904\n\
E\t1797279426\tgemini-weekly\tyou\t9.63000\t9.63000\t0.00000\t0.00000\t90.37000\t1797737640\t5\t200000\n\
E\t1797280855\tgemini-weekly\tyou\t0.20000\t9.83000\t0.00000\t0.00000\t89.95000\t1797737640\t3\t100000\n";

        let mut tracker = QuotaTracker::load_from(None);
        tracker.replay_history(legacy, now);
        let snap = tracker.snapshot();
        let gw = snap.buckets[BucketId::GeminiWeekly.index()];

        // Must NOT have archived the future-dated Dec 20 cycle as locked!
        assert!(snap.completed_cycles.is_empty());
        // Must preserve Family 5.83% and credit You only 4.02% + 0.20% = 4.22% (not stolen 9.83%!).
        assert!((gw.family_pct - 5.83).abs() < 0.01, "fam={}", gw.family_pct);
        assert!((gw.you_pct - 4.22).abs() < 0.01, "you={}", gw.you_pct);
        assert!((gw.remaining_pct - 89.95).abs() < 0.01, "rem={}", gw.remaining_pct);

        // Live poll repeating the same premature 100% / Dec 21 glitch must also be ignored.
        let logs = LocalLogTracker::with_root(None);
        tracker.ingest_poll(
            &make_poll(now, 100.0, 100.0, 79.5, now + 18000, 1_797_883_904),
            &logs,
            false,
            Settings::default(),
        );
        let snap2 = tracker.snapshot();
        let gw2 = snap2.buckets[BucketId::GeminiWeekly.index()];
        assert!(snap2.completed_cycles.is_empty());
        assert!((gw2.family_pct - 5.83).abs() < 0.01);
        assert!((gw2.you_pct - 4.22).abs() < 0.01);
    }

    #[test]
    fn computes_runway_forecast_verdicts_with_early_cycle_damping() {
        let now = 1_796_672_400i64;

        // 1) Idle / full bucket
        let mut idle = BucketSnapshot::empty(BucketId::ThirdParty5h);
        idle.available = true;
        idle.remaining_pct = 100.0;
        assert_eq!(idle.forecast(now).verdict, ForecastVerdict::Idle);

        // 2) Exhausted bucket
        let mut out = BucketSnapshot::empty(BucketId::Gemini5h);
        out.available = true;
        out.remaining_pct = 0.0;
        out.reset_ts = Some(now + 3600);
        assert_eq!(out.forecast(now).verdict, ForecastVerdict::Exhausted);

        // 3) Safe 5h bucket (79.5% left, 37m to reset)
        let mut g5 = BucketSnapshot::empty(BucketId::Gemini5h);
        g5.available = true;
        g5.remaining_pct = 79.5;
        g5.reset_ts = Some(now + 37 * 60);
        let fc5 = g5.forecast(now);
        assert_eq!(fc5.verdict, ForecastVerdict::Safe);
        assert!(fc5.projected_at_reset_pct > 70.0);

        // 4) Short weekly bucket (53% left after 40h, 5d 8h remaining to reset -> runs out early!)
        let mut gw = BucketSnapshot::empty(BucketId::GeminiWeekly);
        gw.available = true;
        gw.remaining_pct = 53.0;
        gw.reset_ts = Some(now + 128 * 3600); // 7d - 40h = 128h left
        let fcw = gw.forecast(now);
        assert_eq!(fcw.verdict, ForecastVerdict::Short);
        assert!(fcw.runway_secs.unwrap() < 128 * 3600);
        assert!(fcw.short_by_secs > 48 * 3600);
        assert!(fcw.budget_pct_per_hr > 0.3 && fcw.budget_pct_per_hr < 0.5);

        // 5) Early-cycle damping: 2 minutes into fresh 5h window with 1.5% spent must NOT panic as Short
        let mut fresh = BucketSnapshot::empty(BucketId::Gemini5h);
        fresh.available = true;
        fresh.remaining_pct = 98.5;
        fresh.reset_ts = Some(now + 5 * 3600 - 120);
        assert_eq!(fresh.forecast(now).verdict, ForecastVerdict::Safe);

        // 6) Tight bucket (~8% projected left at reset)
        let mut tight = BucketSnapshot::empty(BucketId::Gemini5h);
        tight.available = true;
        tight.remaining_pct = 46.0;
        tight.reset_ts = Some(now + 2 * 3600); // 3h elapsed, 54% used -> 18%/h -> 36% over 2h -> 10% left
        let fct = tight.forecast(now);
        assert_eq!(fct.verdict, ForecastVerdict::Tight);
        assert!((fct.projected_at_reset_pct - 10.0).abs() < 0.5);
    }
}
