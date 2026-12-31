use crate::antigravity::{antigravity_root, file_mtime_utc};
use crate::config::ModelGroup;
use crate::time_util;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Lookback horizon for initial startup scan (8 days covers a full 7d weekly window).
const INITIAL_LOOKBACK_SECS: i64 = 8 * 24 * 3600;
/// Retain fine-grained individual turns for 20 minutes to cover Antigravity's ~5 min quota cache.
const RECENT_TURN_RETAIN_SECS: i64 = 20 * 60;
/// Retain hourly rollups for 8 days (max ~384 tiny entries total).
const HOURLY_RETAIN_SECS: i64 = 8 * 24 * 3600;

const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;
const WAIT_OBJECT_0: u32 = 0;
const FILE_NOTIFY_CHANGE_FILE_NAME: u32 = 0x0000_0001;
const FILE_NOTIFY_CHANGE_DIR_NAME: u32 = 0x0000_0002;
const FILE_NOTIFY_CHANGE_SIZE: u32 = 0x0000_0008;
const FILE_NOTIFY_CHANGE_LAST_WRITE: u32 = 0x0000_0010;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn FindFirstChangeNotificationW(
        path: *const u16,
        watch_subtree: i32,
        filter: u32,
    ) -> *mut c_void;
    fn FindNextChangeNotification(handle: *mut c_void) -> i32;
    fn FindCloseChangeNotification(handle: *mut c_void) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, ms: u32) -> u32;
}

/// Lightweight Win32 directory change handle so idle polls make zero `read_dir`/`stat` syscalls.
struct DirWatcher {
    handle: *mut c_void,
}

// Safety: Win32 change notification handles are kernel wait handles not bound to one thread.
unsafe impl Send for DirWatcher {}

impl DirWatcher {
    fn new(path: &Path, subtree: bool) -> Option<Self> {
        let wide: Vec<u16> = path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE;
        let handle = unsafe { FindFirstChangeNotificationW(wide.as_ptr(), i32::from(subtree), filter) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self { handle })
        }
    }

    /// Returns `true` if any change occurred since the last check (and re-arms the handle).
    fn poll_changed(&self) -> bool {
        let mut changed = false;
        // Drain coalesced notifications so we do not re-trigger on the next poll.
        for _ in 0..8 {
            if unsafe { WaitForSingleObject(self.handle, 0) } == WAIT_OBJECT_0 {
                changed = true;
                if unsafe { FindNextChangeNotification(self.handle) } == 0 {
                    break;
                }
            } else {
                break;
            }
        }
        changed
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        unsafe {
            FindCloseChangeNotification(self.handle);
        }
    }
}

/// Minimum fresh uncached input tokens on a non-initial turn to flag a prefix cache miss.
const CACHE_MISS_MIN_FRESH: u64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalTurn {
    pub created_ts: i64,
    pub observed_ts: i64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub weighted_tokens: f32,
    pub group: ModelGroup,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatSummary {
    pub id: String,
    pub title: String,
    pub first_ts: i64,
    pub last_ts: i64,
    pub turns: u32,
    pub current_ctx: u64,
    pub peak_ctx: u64,
    pub fresh_tokens: u64,
    pub cache_tokens: u64,
    pub output_tokens: u64,
    pub images: u32,
    pub cache_misses: u32,
    /// Post-compact recent misses (within last 10 min) while chat has not yet recovered.
    pub active_misses: u32,
    /// Index (`0..3`) matching the Context chart line color, or `-1` if outside top 4.
    pub color_idx: i8,
    pub share_pct: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextSample {
    pub ts: i64,
    pub chat_idx: u8,
    pub ctx_tokens: u32,
    pub fresh_tokens: u32,
    pub is_miss: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CacheMissEvent {
    pub ts: i64,
    pub chat_title: String,
    pub fresh_tokens: u32,
    pub cache_tokens: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatTelemetry {
    pub chats: Vec<ChatSummary>,
    pub ctx_points: Vec<ContextSample>,
    pub miss_events: Vec<CacheMissEvent>,
    pub total_fresh: u64,
    pub total_cache: u64,
    pub total_output: u64,
    pub total_misses: u32,
    /// Ongoing unrecovered post-compact misses within the last 10 minutes across all chats.
    pub active_misses_now: u32,
}

#[derive(Clone, Copy, Debug)]
struct ChatTurn {
    ts: i64,
    fresh: u32,
    cache: u32,
    output: u32,
    imgs: u16,
    miss: bool,
    group: u8,
}

#[derive(Clone, Debug, Default)]
struct ChatLog {
    title: String,
    last_ctx: u64,
    last_compact_ts: i64,
    pending_imgs: u16,
    turns: Vec<ChatTurn>,
}

#[derive(Clone, Copy, Debug, Default)]
struct HourRollup {
    hour_ts: i64,
    group_idx: u8,
    turns: u32,
    tokens: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct FileCursor {
    offset: u64,
    mtime: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LocalScanDelta {
    pub wal_active_recently: bool,
}

pub struct LocalLogTracker {
    root: Option<PathBuf>,
    brain_watch: Option<DirWatcher>,
    conv_watch: Option<DirWatcher>,
    cursors: HashMap<PathBuf, FileCursor>,
    /// Fine-grained recent turns (last ~20 min) for exact drop attribution.
    recent_turns: Vec<LocalTurn>,
    /// Compact 1-hour rollups over the last 8 days for O(1) window totals.
    hourly: Vec<HourRollup>,
    /// Per-conversation compact telemetry (titles, context, cache misses, images) over 8 days.
    chats: HashMap<String, ChatLog>,
    /// Real Antigravity sidebar conversation titles fetched from `ConversationService`.
    api_titles: HashMap<String, String>,
    last_wal_mtime: i64,
    initialized: bool,
}

impl LocalLogTracker {
    pub fn new() -> Self {
        Self::with_root(antigravity_root())
    }

    pub fn with_root(root: Option<PathBuf>) -> Self {
        let brain_watch = root
            .as_ref()
            .and_then(|r| DirWatcher::new(&r.join("brain"), true));
        let conv_watch = root
            .as_ref()
            .and_then(|r| DirWatcher::new(&r.join("conversations"), false));
        Self {
            root,
            brain_watch,
            conv_watch,
            cursors: HashMap::new(),
            recent_turns: Vec::new(),
            hourly: Vec::new(),
            chats: HashMap::new(),
            api_titles: HashMap::new(),
            last_wal_mtime: 0,
            initialized: false,
        }
    }

    fn record_turn(&mut self, conv_id: &str, turn: LocalTurn, now: i64) {
        let hour_ts = turn.created_ts.div_euclid(3600) * 3600;
        let g = turn.group as u8;
        if let Some(slot) = self
            .hourly
            .iter_mut()
            .find(|h| h.hour_ts == hour_ts && h.group_idx == g)
        {
            slot.turns = slot.turns.saturating_add(1);
            slot.tokens = slot.tokens.saturating_add(turn.total_tokens);
        } else {
            self.hourly.push(HourRollup {
                hour_ts,
                group_idx: g,
                turns: 1,
                tokens: turn.total_tokens,
            });
        }
        if turn.observed_ts >= now - RECENT_TURN_RETAIN_SECS {
            self.recent_turns.push(turn);
        }

        let chat = self.chats.entry(conv_id.to_owned()).or_default();
        let ctx = turn.input_tokens.saturating_add(turn.cache_read_tokens);
        // Detect an unannounced context compaction (>40% drop from >=100k context).
        let compacted_now = chat.last_ctx >= 100_000 && ctx.saturating_mul(10) < chat.last_ctx.saturating_mul(6);
        if compacted_now {
            chat.last_compact_ts = chat.last_compact_ts.max(turn.created_ts);
            chat.last_ctx = 0;
        }
        // Flag a prefix cache miss when >= 30k fresh tokens hit on an established (non-freshly-compacted)
        // chat with < 75% cache hit rate.
        let is_miss = turn.input_tokens >= CACHE_MISS_MIN_FRESH
            && chat.last_ctx >= CACHE_MISS_MIN_FRESH
            && turn.cache_read_tokens.saturating_mul(4) < ctx.saturating_mul(3);
        chat.last_ctx = ctx;
        let imgs = std::mem::take(&mut chat.pending_imgs);
        chat.turns.push(ChatTurn {
            ts: turn.created_ts,
            fresh: turn.input_tokens.min(u32::MAX as u64) as u32,
            cache: turn.cache_read_tokens.min(u32::MAX as u64) as u32,
            output: turn.output_tokens.min(u32::MAX as u64) as u32,
            imgs,
            miss: is_miss,
            group: g,
        });
    }

    pub fn poll(&mut self, now: i64) -> LocalScanDelta {
        let Some(root) = self.root.clone() else {
            return LocalScanDelta::default();
        };
        let initial = !self.initialized;
        self.initialized = true;
        let cutoff = now - INITIAL_LOOKBACK_SECS;

        // Retry attaching watchers if folders did not exist at startup.
        if !initial {
            if self.brain_watch.is_none() {
                self.brain_watch = DirWatcher::new(&root.join("brain"), true);
            }
            if self.conv_watch.is_none() {
                self.conv_watch = DirWatcher::new(&root.join("conversations"), false);
            }
        }

        let conv_changed = initial
            || self
                .conv_watch
                .as_ref()
                .is_none_or(DirWatcher::poll_changed);
        if conv_changed {
            let conv_dir = root.join("conversations");
            if let Ok(entries) = fs::read_dir(&conv_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(".db-wal"))
                        && let Some(mtime) = file_mtime_utc(&path)
                        && mtime > self.last_wal_mtime
                    {
                        self.last_wal_mtime = mtime;
                    }
                }
            }
        }
        let wal_active_recently = self.last_wal_mtime > 0 && now - self.last_wal_mtime <= 12;

        let brain_changed = initial
            || self
                .brain_watch
                .as_ref()
                .is_none_or(DirWatcher::poll_changed);
        if brain_changed {
            let brain_dir = root.join("brain");
            // Reuse a single line buffer across all transcript files during this scan.
            let mut line_buf = Vec::with_capacity(4096);
            if let Ok(entries) = fs::read_dir(&brain_dir) {
                for entry in entries.flatten() {
                    let dir = entry.path();
                    if !dir.is_dir() {
                        continue;
                    }
                    let log_path = dir
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    let Ok(meta) = fs::metadata(&log_path) else {
                        continue;
                    };
                    let len = meta.len();
                    let mtime = file_mtime_utc(&log_path).unwrap_or(0);
                    if initial && mtime < cutoff {
                        self.cursors.insert(
                            log_path,
                            FileCursor {
                                offset: len,
                                mtime,
                            },
                        );
                        continue;
                    }
                    let prev = self.cursors.get(&log_path).copied().unwrap_or_default();
                    if prev.offset == len && prev.mtime == mtime {
                        continue;
                    }
                    let start_offset = if len < prev.offset { 0 } else { prev.offset };
                    let conv_id = dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("chat")
                        .to_owned();
                    let need_title = self
                        .chats
                        .get(&conv_id)
                        .is_none_or(|c| c.title.is_empty());
                    if let Ok(new_offset) = scan_transcript_file(
                        &log_path,
                        start_offset,
                        initial,
                        now,
                        cutoff,
                        need_title,
                        &mut line_buf,
                        |ev| match ev {
                            TranscriptEvent::Title(title) => {
                                let chat = self.chats.entry(conv_id.clone()).or_default();
                                if chat.title.is_empty() {
                                    chat.title = title;
                                }
                            }
                            TranscriptEvent::Image => {
                                let chat = self.chats.entry(conv_id.clone()).or_default();
                                chat.pending_imgs = chat.pending_imgs.saturating_add(1);
                            }
                            TranscriptEvent::Checkpoint(ts) => {
                                let chat = self.chats.entry(conv_id.clone()).or_default();
                                chat.last_compact_ts = chat.last_compact_ts.max(ts);
                                chat.last_ctx = 0;
                            }
                            TranscriptEvent::Turn(turn) => {
                                self.record_turn(&conv_id, turn, now);
                            }
                        },
                    ) {
                        self.cursors.insert(
                            log_path,
                            FileCursor {
                                offset: new_offset,
                                mtime,
                            },
                        );
                    }
                }
            }
        }

        // Keep memory footprint tightly bounded.
        let recent_cut = now - RECENT_TURN_RETAIN_SECS;
        self.recent_turns.retain(|t| t.observed_ts >= recent_cut);
        let hour_cut = (now - HOURLY_RETAIN_SECS).div_euclid(3600) * 3600;
        self.hourly.retain(|h| h.hour_ts >= hour_cut);
        for chat in self.chats.values_mut() {
            if chat.turns.len() > 256 {
                chat.turns.retain(|t| t.ts >= cutoff);
            }
        }
        self.chats.retain(|_, c| !c.turns.is_empty());
        if initial {
            self.cursors.shrink_to_fit();
            self.recent_turns.shrink_to_fit();
            self.hourly.shrink_to_fit();
            self.chats.shrink_to_fit();
        }

        LocalScanDelta {
            wal_active_recently,
        }
    }

    /// Merges real sidebar conversation titles fetched from Antigravity's local API.
    pub fn merge_titles(&mut self, titles: &HashMap<String, String>) {
        for (id, title) in titles {
            if title.is_empty() {
                continue;
            }
            self.api_titles.insert(id.clone(), title.clone());
            if let Some(chat) = self.chats.get_mut(id) {
                chat.title = title.clone();
            }
        }
    }

    /// Returns `(turn_count, total_tokens)` logged on this PC for `group` since `since_ts`.
    pub fn window_stats(&self, group: ModelGroup, since_ts: i64) -> (u32, u64) {
        let g = group as u8;
        let since_hour = since_ts.div_euclid(3600) * 3600;
        let mut count = 0u32;
        let mut tokens = 0u64;
        for h in &self.hourly {
            if h.group_idx == g && h.hour_ts >= since_hour {
                count = count.saturating_add(h.turns);
                tokens = tokens.saturating_add(h.tokens);
            }
        }
        (count, tokens)
    }

    /// Returns `(turn_count, total_tokens, weighted_tokens)` logged on this PC for `group` since `since_ts`.
    pub fn window_token_breakdown(&self, group: ModelGroup, since_ts: i64) -> (u32, u64, f64) {
        let g = group as u8;
        let mut count = 0u32;
        let mut total = 0u64;
        let mut weighted = 0.0_f64;
        for chat in self.chats.values() {
            for t in &chat.turns {
                if t.group == g && t.ts >= since_ts {
                    count = count.saturating_add(1);
                    total = total
                        .saturating_add(t.fresh as u64)
                        .saturating_add(t.cache as u64)
                        .saturating_add(t.output as u64);
                    weighted += t.fresh as f64 + 0.1 * t.cache as f64 + 5.0 * t.output as f64;
                }
            }
        }
        (count, total, weighted)
    }

    /// Aggregates per-chat stats, context curves, and cache-miss events over `[since_ts, now]`.
    pub fn chat_telemetry(&self, since_ts: i64, now: i64) -> ChatTelemetry {
        struct Acc<'a> {
            id: &'a str,
            chat: &'a ChatLog,
            first_ts: i64,
            last_ts: i64,
            turns: u32,
            current_ctx: u64,
            peak_ctx: u64,
            fresh: u64,
            cache: u64,
            output: u64,
            imgs: u32,
            misses: u32,
            active_misses: u32,
            weighted: f64,
        }

        let mut list: Vec<Acc<'_>> = Vec::new();
        let mut out = ChatTelemetry::default();
        let active_cut = now - 600; // last 10 minutes

        for (id, chat) in &self.chats {
            let mut acc = Acc {
                id: id.as_str(),
                chat,
                first_ts: i64::MAX,
                last_ts: 0,
                turns: 0,
                current_ctx: 0,
                peak_ctx: 0,
                fresh: 0,
                cache: 0,
                output: 0,
                imgs: 0,
                misses: 0,
                active_misses: 0,
                weighted: 0.0,
            };
            // Check whether the chat has already recovered (last 3 turns post-compact all clean hits).
            let post_compact_since = active_cut.max(chat.last_compact_ts);
            let mut recent_post_misses = 0u32;
            let mut tail_clean = 0u32;
            for t in &chat.turns {
                if t.ts < since_ts {
                    continue;
                }
                acc.turns += 1;
                acc.first_ts = acc.first_ts.min(t.ts);
                if t.ts >= acc.last_ts {
                    acc.last_ts = t.ts;
                    acc.current_ctx = t.fresh as u64 + t.cache as u64;
                }
                let ctx = t.fresh as u64 + t.cache as u64;
                acc.peak_ctx = acc.peak_ctx.max(ctx);
                acc.fresh += t.fresh as u64;
                acc.cache += t.cache as u64;
                acc.output += t.output as u64;
                acc.imgs += t.imgs as u32;
                if t.miss {
                    acc.misses += 1;
                    out.total_misses += 1;
                    if t.ts > post_compact_since {
                        recent_post_misses += 1;
                        tail_clean = 0;
                    }
                    out.miss_events.push(CacheMissEvent {
                        ts: t.ts,
                        chat_title: display_chat_title(id, &chat.title),
                        fresh_tokens: t.fresh,
                        cache_tokens: t.cache,
                    });
                } else if t.ts > chat.last_compact_ts {
                    tail_clean += 1;
                }
                acc.weighted += t.fresh as f64 + 0.1 * t.cache as f64 + 5.0 * t.output as f64;
            }
            // Clear the live alert automatically after /compact or once 3 consecutive clean turns land.
            if recent_post_misses > 0 && tail_clean < 3 {
                acc.active_misses = recent_post_misses;
                out.active_misses_now += recent_post_misses;
            }
            if acc.turns > 0 {
                out.total_fresh += acc.fresh;
                out.total_cache += acc.cache;
                out.total_output += acc.output;
                list.push(acc);
            }
        }

        let total_weighted: f64 = list.iter().map(|a| a.weighted).sum();
        list.sort_by(|a, b| {
            b.weighted
                .partial_cmp(&a.weighted)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        for (idx, a) in list.iter().take(16).enumerate() {
            let share_pct = if total_weighted > 0.0 {
                (a.weighted / total_weighted * 100.0) as f32
            } else {
                0.0
            };
            let title = self
                .api_titles
                .get(a.id)
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| display_chat_title(a.id, &a.chat.title));
            out.chats.push(ChatSummary {
                id: a.id.chars().take(8).collect(),
                title,
                first_ts: a.first_ts,
                last_ts: a.last_ts,
                turns: a.turns,
                current_ctx: a.current_ctx,
                peak_ctx: a.peak_ctx,
                fresh_tokens: a.fresh,
                cache_tokens: a.cache,
                output_tokens: a.output,
                images: a.imgs,
                cache_misses: a.misses,
                active_misses: a.active_misses,
                color_idx: if idx < 4 { idx as i8 } else { -1 },
                share_pct,
            });

            // Build downsampled context curve for top 4 chats (preserving every cache miss & latest).
            if idx < 4 {
                let win_turns: Vec<&ChatTurn> = a
                    .chat
                    .turns
                    .iter()
                    .filter(|t| t.ts >= since_ts)
                    .collect();
                let stride = (win_turns.len() / 56).max(1);
                for (ti, t) in win_turns.iter().enumerate() {
                    if ti % stride == 0 || ti + 1 == win_turns.len() || t.miss {
                        out.ctx_points.push(ContextSample {
                            ts: t.ts,
                            chat_idx: idx as u8,
                            ctx_tokens: t.fresh.saturating_add(t.cache),
                            fresh_tokens: t.fresh,
                            is_miss: t.miss,
                        });
                    }
                }
            }
        }

        out.miss_events.sort_by_key(|e| e.ts);
        if out.miss_events.len() > 40 {
            let drop_n = out.miss_events.len() - 40;
            out.miss_events.drain(..drop_n);
        }
        out
    }

    /// Returns `(turns, total_tokens, weighted_tokens)` for local turns overlapping `[start_ts, end_ts]`.
    pub fn turns_overlapping(
        &self,
        group: ModelGroup,
        start_ts: i64,
        end_ts: i64,
    ) -> (u32, u64, f64) {
        let mut count = 0u32;
        let mut tokens = 0u64;
        let mut weighted = 0.0;
        for t in &self.recent_turns {
            if t.group != group {
                continue;
            }
            let lo = t.created_ts.min(t.observed_ts);
            let hi = t.created_ts.max(t.observed_ts);
            if hi >= start_ts && lo <= end_ts {
                count = count.saturating_add(1);
                tokens = tokens.saturating_add(t.total_tokens);
                weighted += t.weighted_tokens as f64;
            }
        }
        // If checking an offline span older than `RECENT_TURN_RETAIN_SECS` (e.g. PC was asleep),
        // also check hourly rollups overlapping that span so offline local turns are never missed.
        if count == 0 && end_ts - start_ts > RECENT_TURN_RETAIN_SECS / 2 {
            let g = group as u8;
            let start_h = start_ts.div_euclid(3600) * 3600;
            let end_h = end_ts.div_euclid(3600) * 3600;
            for h in &self.hourly {
                if h.group_idx == g && h.hour_ts >= start_h && h.hour_ts <= end_h {
                    count = count.saturating_add(h.turns);
                    tokens = tokens.saturating_add(h.tokens);
                    weighted += h.tokens as f64;
                }
            }
        }
        (count, tokens, weighted)
    }
}

pub fn classify_model(model: &str) -> ModelGroup {
    let lower = model.to_ascii_lowercase();
    if lower.contains("claude")
        || lower.contains("sonnet")
        || lower.contains("opus")
        || lower.contains("haiku")
        || lower.contains("gpt")
        || lower.contains("anthropic")
        || lower.contains("openai")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
    {
        ModelGroup::ThirdParty
    } else {
        ModelGroup::Gemini
    }
}

enum TranscriptEvent {
    Title(String),
    Image,
    Checkpoint(i64),
    Turn(LocalTurn),
}

fn extract_checkpoint_ts(line: &[u8], fallback_now: i64) -> Option<i64> {
    if !contains_subslice(line, b"\"CHECKPOINT\"") {
        return None;
    }
    let text = std::str::from_utf8(line).ok()?;
    if let Some(pos) = text.find("\"created_at\":\"") {
        let rest = &text[pos + "\"created_at\":\"".len()..];
        if let Some(end) = rest.find('"')
            && let Some(ts) = time_util::parse_iso_utc(&rest[..end])
        {
            return Some(ts);
        }
    }
    Some(fallback_now)
}

fn display_chat_title(id: &str, raw: &str) -> String {
    if !raw.is_empty() {
        return raw.to_owned();
    }
    let short: String = id.chars().take(8).collect();
    format!("Chat {short}")
}

fn extract_user_title(line: &[u8]) -> Option<String> {
    if !contains_subslice(line, b"USER_INPUT") || !contains_subslice(line, b"<USER_REQUEST>") {
        return None;
    }
    let text = std::str::from_utf8(line).ok()?;
    let start_tag = text.find("<USER_REQUEST>")? + "<USER_REQUEST>".len();
    let rest = &text[start_tag..];
    let end_idx = rest
        .find("</USER_REQUEST>")
        .or_else(|| rest.find('"'))
        .unwrap_or(rest.len());
    let slice = &rest[..end_idx];
    // Unescape common JSON escapes (`\n`, `\"`, `\\`) into a single clean display line.
    let mut out = String::with_capacity(48);
    let mut chars = slice.chars().take(240).peekable();
    let mut prev_space = true;
    while let Some(ch) = chars.next() {
        let mapped = if ch == '\\' {
            match chars.next() {
                Some('n' | 'r' | 't') => ' ',
                Some('"') => '"',
                Some('\\') => '\\',
                Some(other) => other,
                None => break,
            }
        } else if ch.is_control() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' || mapped == '«' || mapped == '»' {
            if mapped == ' ' && !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        prev_space = false;
        out.push(mapped);
        if out.chars().count() >= 34 {
            break;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_transcript_file(
    path: &Path,
    start_offset: u64,
    initial: bool,
    now: i64,
    cutoff: i64,
    mut need_title: bool,
    buf: &mut Vec<u8>,
    mut on_event: impl FnMut(TranscriptEvent),
) -> std::io::Result<u64> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start_offset))?;
    let mut reader = BufReader::with_capacity(32 * 1024, file);
    let mut pos = start_offset;
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', buf)?;
        if n == 0 {
            break;
        }
        if buf.last() != Some(&b'\n') {
            // Partial line currently being written — retry on next notification.
            break;
        }
        pos += n as u64;
        if need_title && let Some(title) = extract_user_title(buf) {
            need_title = false;
            on_event(TranscriptEvent::Title(title));
            continue;
        }
        if let Some(cp_ts) = extract_checkpoint_ts(buf, now) {
            on_event(TranscriptEvent::Checkpoint(cp_ts));
            continue;
        }
        if let Some(turn) = parse_transcript_line_bytes(buf, initial, now) {
            if !initial || turn.created_ts >= cutoff {
                on_event(TranscriptEvent::Turn(turn));
            }
        } else if contains_subslice(buf, b"image/png")
            || contains_subslice(buf, b"image/jpeg")
            || contains_subslice(buf, b"image/webp")
        {
            on_event(TranscriptEvent::Image);
        }
    }
    // Never keep a giant 200KB tool-output line buffer pinned in memory.
    if buf.capacity() > 64 * 1024 {
        *buf = Vec::with_capacity(4096);
    }
    Ok(pos)
}

/// Zero-allocation streaming top-level JSON extractor for `transcript.jsonl` lines.
/// Skips huge `thinking`/`content` strings in place without building a DOM or copying them.
pub fn parse_transcript_line_bytes(line: &[u8], initial: bool, now: i64) -> Option<LocalTurn> {
    // Ultra-fast prefilter: skip lines without `"model"` before scanning.
    if !contains_subslice(line, b"\"model\"") || !contains_subslice(line, b"tokens") {
        return None;
    }

    let mut p = 0usize;
    skip_ws(line, &mut p);
    if line.get(p) != Some(&b'{') {
        return None;
    }
    p += 1;

    let mut model_slice: Option<&[u8]> = None;
    let mut created_slice: Option<&[u8]> = None;
    let mut input_tokens = 0u64;
    let mut cache_read_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut found_fields = 0u8;

    loop {
        skip_ws(line, &mut p);
        match line.get(p) {
            Some(&b'}') | None => break,
            Some(&b',') => {
                p += 1;
                continue;
            }
            Some(&b'"') => {}
            _ => return None,
        }
        let key = scan_json_string_slice(line, &mut p)?;
        skip_ws(line, &mut p);
        if line.get(p) != Some(&b':') {
            return None;
        }
        p += 1;
        skip_ws(line, &mut p);

        match key {
            b"model" => {
                if line.get(p) == Some(&b'"') {
                    model_slice = scan_json_string_slice(line, &mut p);
                    found_fields |= 1;
                } else {
                    skip_json_value(line, &mut p)?;
                }
            }
            b"created_at" => {
                if line.get(p) == Some(&b'"') {
                    created_slice = scan_json_string_slice(line, &mut p);
                    found_fields |= 2;
                } else {
                    skip_json_value(line, &mut p)?;
                }
            }
            b"input_tokens" => {
                input_tokens = scan_u64(line, &mut p).unwrap_or(0);
                found_fields |= 4;
            }
            b"cache_read_tokens" => {
                cache_read_tokens = scan_u64(line, &mut p).unwrap_or(0);
                found_fields |= 8;
            }
            b"output_tokens" => {
                output_tokens = scan_u64(line, &mut p).unwrap_or(0);
                found_fields |= 16;
            }
            _ => {
                skip_json_value(line, &mut p)?;
            }
        }
        // Early exit once all 5 fields are found — skips reading huge trailing `thinking`/`content`!
        if found_fields == 31 {
            break;
        }
    }

    let model = std::str::from_utf8(model_slice?).ok()?;
    if model.is_empty() {
        return None;
    }
    let total_tokens = input_tokens
        .saturating_add(cache_read_tokens)
        .saturating_add(output_tokens);
    if total_tokens == 0 {
        return None;
    }
    let created_ts = created_slice
        .and_then(|s| std::str::from_utf8(s).ok())
        .and_then(time_util::parse_iso_utc)
        .unwrap_or(now);
    let observed_ts = if initial {
        created_ts
    } else {
        now.max(created_ts)
    };
    let weighted_tokens = (input_tokens as f64
        + 0.1 * cache_read_tokens as f64
        + 5.0 * output_tokens as f64) as f32;
    Some(LocalTurn {
        created_ts,
        observed_ts,
        input_tokens,
        cache_read_tokens,
        output_tokens,
        total_tokens,
        weighted_tokens,
        group: classify_model(model),
    })
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len();
    let mut i = 0;
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}

fn skip_ws(b: &[u8], p: &mut usize) {
    while *p < b.len() && matches!(b[*p], b' ' | b'\n' | b'\r' | b'\t') {
        *p += 1;
    }
}

fn scan_json_string_slice<'a>(b: &'a [u8], p: &mut usize) -> Option<&'a [u8]> {
    if b.get(*p) != Some(&b'"') {
        return None;
    }
    *p += 1;
    let start = *p;
    while *p < b.len() {
        let ch = b[*p];
        if ch == b'"' {
            let slice = &b[start..*p];
            *p += 1;
            return Some(slice);
        }
        if ch == b'\\' {
            *p += 2;
        } else {
            *p += 1;
        }
    }
    None
}

fn scan_u64(b: &[u8], p: &mut usize) -> Option<u64> {
    if b.get(*p) == Some(&b'"') {
        let s = scan_json_string_slice(b, p)?;
        return std::str::from_utf8(s).ok()?.parse().ok();
    }
    let start = *p;
    while *p < b.len() && b[*p].is_ascii_digit() {
        *p += 1;
    }
    if *p == start {
        skip_json_value(b, p)?;
        return None;
    }
    let val = std::str::from_utf8(&b[start..*p]).ok()?.parse().ok();
    // Skip any trailing decimal/exponent if present.
    while *p < b.len() && matches!(b[*p], b'.' | b'e' | b'E' | b'+' | b'-' | b'0'..=b'9') {
        *p += 1;
    }
    val
}

fn skip_json_value(b: &[u8], p: &mut usize) -> Option<()> {
    skip_ws(b, p);
    match b.get(*p)? {
        b'"' => {
            scan_json_string_slice(b, p)?;
            Some(())
        }
        b'{' | b'[' => {
            let mut depth = 0u32;
            while *p < b.len() {
                match b[*p] {
                    b'"' => {
                        scan_json_string_slice(b, p)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        *p += 1;
                        if depth == 0 {
                            return Some(());
                        }
                        continue;
                    }
                    _ => {}
                }
                *p += 1;
            }
            None
        }
        _ => {
            while *p < b.len() && !matches!(b[*p], b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t')
            {
                *p += 1;
            }
            Some(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_parser_extracts_fields_without_full_ast_and_skips_nested_noise() {
        assert_eq!(classify_model("gemini-4-neon-xhigh"), ModelGroup::Gemini);
        assert_eq!(classify_model("claude-opus-5-5-high"), ModelGroup::ThirdParty);
        assert_eq!(classify_model("gpt-5"), ModelGroup::ThirdParty);

        let line = br#"{"step_index":1,"nested":{"model":"fake-claude","input_tokens":999999},"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-07T03:54:21Z","model":"gemini-4-neon-xhigh","input_tokens":17858,"cache_read_tokens":500,"output_tokens":483,"thinking":"giant \"escaped\" text with \"model\":\"claude\""}"#;
        let t = parse_transcript_line_bytes(line, false, 1_796_615_700).unwrap();
        assert_eq!(t.group, ModelGroup::Gemini);
        assert_eq!(t.total_tokens, 18841);
        assert!((t.weighted_tokens - (17858.0 + 50.0 + 2415.0)).abs() < 1.0);

        let title_line = r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"<USER_REQUEST>\nПример UTF-8 запроса\n</USER_REQUEST>"}"#.as_bytes();
        assert_eq!(
            extract_user_title(title_line).as_deref(),
            Some("Пример UTF-8 запроса")
        );

        let long_utf8 = format!(
            "{{\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\n{}\\n</USER_REQUEST>\"}}",
            "文字".repeat(120)
        );
        let extracted = extract_user_title(long_utf8.as_bytes()).unwrap();
        assert_eq!(extracted.chars().count(), 34);

        let ignored = br#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"hello"}"#;
        assert!(parse_transcript_line_bytes(ignored, false, 1_796_615_700).is_none());
    }
}
