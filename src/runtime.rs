use crate::antigravity;
use crate::config::Settings;
use crate::local_logs::LocalLogTracker;
use crate::startup;
use crate::time_util;
use crate::tracker::{DashboardSnapshot, QuotaTracker};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

struct Shared {
    settings: Settings,
    tracker: QuotaTracker,
    generation: u64,
    tray_tip: String,
    wake_refresh: bool,
    wake_recompute: bool,
    reset_requested: bool,
    stop: bool,
}

pub struct Collector {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl Collector {
    pub fn start(settings: Settings, notify_tip: impl Fn() + Send + 'static) -> Self {
        let tracker = QuotaTracker::load();
        let tray_tip = tracker.tray_tip();
        let shared = Arc::new((
            Mutex::new(Shared {
                settings,
                tracker,
                generation: 1,
                tray_tip,
                wake_refresh: true,
                wake_recompute: false,
                reset_requested: false,
                stop: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = shared.clone();
        let worker = thread::Builder::new()
            .name("quota-collector".into())
            .stack_size(256 * 1024)
            .spawn(move || run_loop(worker_shared, notify_tip))
            .ok();
        Self { shared, worker }
    }

    /// Returns `Some((generation, snapshot))` only when `generation != since_gen` (or `force` is true).
    pub fn snapshot_if_changed(
        &self,
        since_gen: u64,
        force: bool,
    ) -> Option<(u64, DashboardSnapshot)> {
        let guard = self.shared.0.lock().unwrap();
        if !force && guard.generation == since_gen {
            return None;
        }
        Some((guard.generation, guard.tracker.snapshot()))
    }

    pub fn tray_tip(&self) -> String {
        self.shared.0.lock().unwrap().tray_tip.clone()
    }

    pub fn apply(&self, settings: Settings) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        let poll_changed = s.settings.poll_secs != settings.poll_secs;
        let view_changed = s.settings.range != settings.range || s.settings.group != settings.group;
        s.settings = settings;
        if view_changed {
            s.wake_recompute = true;
        }
        if poll_changed || view_changed {
            cv.notify_all();
        }
    }

    pub fn refresh_now(&self) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        s.wake_refresh = true;
        cv.notify_all();
    }

    pub fn reset_stats(&self) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        s.reset_requested = true;
        s.wake_refresh = true;
        cv.notify_all();
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            let mut s = lock.lock().unwrap();
            s.stop = true;
            cv.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn run_loop(shared: Arc<(Mutex<Shared>, Condvar)>, notify_tip: impl Fn()) {
    let mut local_logs = LocalLogTracker::new();
    let mut cached_hub: Option<antigravity::HubInfo> = None;
    let mut http_buf = Vec::with_capacity(4096);
    let mut title_buf = Vec::with_capacity(8192);
    let mut last_title_fetch: Option<Instant> = None;
    let mut trimmed_once = false;

    // Initial scan of local transcripts (fast zero-alloc streaming pass).
    local_logs.poll(time_util::now_utc());

    let mut next_poll = Instant::now();
    loop {
        let (settings, do_reset, recompute_only) = {
            let (lock, cv) = &*shared;
            let mut guard = lock.lock().unwrap();
            loop {
                if guard.stop {
                    return;
                }
                if guard.wake_refresh || guard.reset_requested {
                    guard.wake_refresh = false;
                    guard.wake_recompute = false;
                    let reset = std::mem::take(&mut guard.reset_requested);
                    break (guard.settings, reset, false);
                }
                if guard.wake_recompute {
                    guard.wake_recompute = false;
                    break (guard.settings, false, true);
                }
                let now = Instant::now();
                if now >= next_poll {
                    break (guard.settings, false, false);
                }
                // Sleep for the entire remaining poll interval in one kernel wait;
                // stop/apply/refresh_now/reset_stats wake us immediately via notify_all().
                let wait = next_poll.saturating_duration_since(now);
                let (g, _) = cv.wait_timeout(guard, wait).unwrap();
                guard = g;
            }
        };

        let now_utc = time_util::now_utc();
        if recompute_only {
            local_logs.poll(now_utc);
            let mut guard = shared.0.lock().unwrap();
            guard.tracker.refresh_telemetry(&local_logs, settings, now_utc);
            guard.generation = guard.generation.wrapping_add(1).max(1);
            continue;
        }
        let scan = local_logs.poll(now_utc);

        let poll_result = match &cached_hub {
            Some(hub) => match antigravity::fetch_quota_into(hub, &mut http_buf) {
                Ok(r) => Ok(r),
                Err(_) => {
                    cached_hub = None;
                    antigravity::discover_hub().and_then(|fresh| {
                        let r = antigravity::fetch_quota_into(&fresh, &mut http_buf)?;
                        cached_hub = Some(fresh);
                        Ok(r)
                    })
                }
            },
            None => antigravity::discover_hub().and_then(|fresh| {
                let r = antigravity::fetch_quota_into(&fresh, &mut http_buf)?;
                cached_hub = Some(fresh);
                Ok(r)
            }),
        };

        let wal_active = match &poll_result {
            Ok(res) => {
                let scan2 = local_logs.poll(res.fetched_at);
                let refresh_titles = last_title_fetch
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(60));
                if refresh_titles
                    && let Some(hub) = &cached_hub
                    && let Ok(titles) = antigravity::fetch_conversation_titles(hub, &mut title_buf)
                {
                    local_logs.merge_titles(&titles);
                    last_title_fetch = Some(Instant::now());
                }
                scan.wal_active_recently || scan2.wal_active_recently
            }
            Err(_) => false,
        };

        let tip_changed = {
            let (lock, _) = &*shared;
            let mut guard = lock.lock().unwrap();
            if do_reset {
                guard.tracker.reset_stats();
            }
            match poll_result {
                Ok(ref res) => {
                    guard
                        .tracker
                        .ingest_poll(res, &local_logs, wal_active, settings);
                }
                Err(err) => {
                    guard.tracker.set_disconnected(err);
                }
            }
            guard.generation = guard.generation.wrapping_add(1).max(1);
            let new_tip = guard.tracker.tray_tip();
            if new_tip != guard.tray_tip {
                guard.tray_tip = new_tip;
                true
            } else {
                false
            }
        };

        if tip_changed {
            notify_tip();
        }
        if !trimmed_once {
            trimmed_once = true;
            startup::trim_working_set();
        }
        next_poll = Instant::now() + Duration::from_secs(u64::from(settings.poll_secs.max(5)));
    }
}
