use crate::antigravity;
use crate::config::Settings;
use crate::local_logs::LocalLogTracker;
use crate::startup;
use crate::sync::{self, SyncConfig, SyncSnapshot};
use crate::time_util;
use crate::tracker::{DashboardSnapshot, QuotaTracker};
use crate::updater::UpdateService;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

struct Shared {
    settings: Settings,
    sync_cfg: SyncConfig,
    sync_snap: SyncSnapshot,
    tracker: QuotaTracker,
    generation: u64,
    tray_tip: String,
    wake_refresh: bool,
    wake_recompute: bool,
    wake_sync: bool,
    leave_sync: bool,
    reset_requested: bool,
    stop: bool,
}

pub struct Collector {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    updater: Arc<UpdateService>,
    worker: Option<JoinHandle<()>>,
}

impl Collector {
    pub fn start(
        settings: Settings,
        notify_tip: impl Fn() + Send + Sync + 'static,
        notify_restart: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let tracker = QuotaTracker::load();
        let sync_cfg = SyncConfig::load();
        let sync_snap = SyncSnapshot {
            enabled: sync_cfg.enabled,
            ok: false,
            last_sync_ts: 0,
            status: if sync_cfg.enabled {
                "Connecting to relay…".into()
            } else {
                "Team sync is off".into()
            },
            peers: Vec::new(),
        };
        let tray_tip = tracker.tray_tip();
        let shared = Arc::new((
            Mutex::new(Shared {
                settings,
                sync_cfg,
                sync_snap,
                tracker,
                generation: 1,
                tray_tip,
                wake_refresh: true,
                wake_recompute: false,
                wake_sync: true,
                leave_sync: false,
                reset_requested: false,
                stop: false,
            }),
            Condvar::new(),
        ));
        let bump = shared.clone();
        let notify = Arc::new(notify_tip);
        let notify_u = Arc::clone(&notify);
        let updater = UpdateService::start(
            move || {
                if let Ok(mut g) = bump.0.lock() {
                    g.generation = g.generation.wrapping_add(1).max(1);
                }
                notify_u();
            },
            notify_restart,
        );
        let worker_shared = shared.clone();
        let worker = thread::Builder::new()
            .name("quota-collector".into())
            .stack_size(384 * 1024)
            .spawn(move || run_loop(worker_shared, move || notify()))
            .ok();
        Self {
            shared,
            updater,
            worker,
        }
    }

    pub fn snapshot_if_changed(
        &self,
        since_gen: u64,
        force: bool,
    ) -> Option<(u64, DashboardSnapshot)> {
        let guard = self.shared.0.lock().unwrap();
        if !force && guard.generation == since_gen {
            return None;
        }
        let mut snap = guard.tracker.snapshot();
        snap.sync = guard.sync_snap.clone();
        snap.update = self.updater.status();
        Some((guard.generation, snap))
    }

    pub fn tray_tip(&self) -> String {
        self.shared.0.lock().unwrap().tray_tip.clone()
    }

    pub fn tray_badge(&self) -> String {
        let g = self.shared.0.lock().unwrap();
        let snap = g.tracker.snapshot();
        if snap.connected {
            let gw = snap.bucket(crate::antigravity::BucketId::GeminiWeekly);
            let cw = snap.bucket(crate::antigravity::BucketId::ThirdPartyWeekly);
            format!("{:.0}% · {:.0}%", gw.remaining_pct, cw.remaining_pct)
        } else {
            "Offline".into()
        }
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

    pub fn apply_sync(&self, cfg: SyncConfig) {
        let _ = cfg.save();
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        s.sync_cfg = cfg.clone();
        if !cfg.enabled {
            s.sync_snap = SyncSnapshot {
                enabled: false,
                ok: false,
                last_sync_ts: 0,
                status: "Team sync is off".into(),
                peers: Vec::new(),
            };
        } else {
            s.sync_snap.enabled = true;
            s.sync_snap.status = "Syncing…".into();
        }
        s.wake_sync = true;
        s.generation = s.generation.wrapping_add(1).max(1);
        cv.notify_all();
    }

    pub fn leave_sync(&self) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        s.leave_sync = true;
        s.wake_sync = true;
        cv.notify_all();
    }

    pub fn refresh_now(&self) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        s.wake_refresh = true;
        s.wake_sync = true;
        cv.notify_all();
    }

    pub fn reset_stats(&self) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        s.reset_requested = true;
        s.wake_refresh = true;
        cv.notify_all();
    }

    pub fn check_update(&self) {
        self.updater.check_now();
    }

    pub fn install_update(&self, version: String) {
        self.updater.install(version);
    }

    pub fn sync_config(&self) -> SyncConfig {
        self.shared.0.lock().unwrap().sync_cfg.clone()
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.updater.shutdown();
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
    let mut last_sync_attempt: Option<Instant> = None;
    let mut trimmed_once = false;

    local_logs.poll(time_util::now_utc());

    let mut next_poll = Instant::now();
    loop {
        let (settings, sync_cfg, do_reset, recompute_only, force_sync, do_leave) = {
            let (lock, cv) = &*shared;
            let mut guard = lock.lock().unwrap();
            loop {
                if guard.stop {
                    return;
                }
                if guard.leave_sync {
                    guard.leave_sync = false;
                    guard.wake_sync = false;
                    break (
                        guard.settings,
                        guard.sync_cfg.clone(),
                        false,
                        false,
                        false,
                        true,
                    );
                }
                if guard.wake_refresh || guard.reset_requested {
                    guard.wake_refresh = false;
                    guard.wake_recompute = false;
                    let fs = std::mem::take(&mut guard.wake_sync);
                    let reset = std::mem::take(&mut guard.reset_requested);
                    break (guard.settings, guard.sync_cfg.clone(), reset, false, fs, false);
                }
                if guard.wake_sync {
                    guard.wake_sync = false;
                    break (
                        guard.settings,
                        guard.sync_cfg.clone(),
                        false,
                        true,
                        true,
                        false,
                    );
                }
                if guard.wake_recompute {
                    guard.wake_recompute = false;
                    break (
                        guard.settings,
                        guard.sync_cfg.clone(),
                        false,
                        true,
                        false,
                        false,
                    );
                }
                let now = Instant::now();
                if now >= next_poll {
                    break (
                        guard.settings,
                        guard.sync_cfg.clone(),
                        false,
                        false,
                        false,
                        false,
                    );
                }
                let wait = next_poll.saturating_duration_since(now);
                let (g, _) = cv.wait_timeout(guard, wait).unwrap();
                guard = g;
            }
        };

        let now_utc = time_util::now_utc();
        if do_leave {
            let _ = sync::leave_room(&sync_cfg);
            let mut next_cfg = sync_cfg;
            next_cfg.enabled = false;
            next_cfg.group_code.clear();
            let _ = next_cfg.save();
            let mut guard = shared.0.lock().unwrap();
            guard.sync_cfg = next_cfg;
            guard.sync_snap = SyncSnapshot {
                enabled: false,
                ok: false,
                last_sync_ts: 0,
                status: "Left sync group".into(),
                peers: Vec::new(),
            };
            guard.generation = guard.generation.wrapping_add(1).max(1);
            continue;
        }

        if recompute_only && !force_sync {
            local_logs.poll(now_utc);
            let mut guard = shared.0.lock().unwrap();
            guard
                .tracker
                .refresh_telemetry(&local_logs, settings, now_utc);
            guard.generation = guard.generation.wrapping_add(1).max(1);
            continue;
        }

        let mut tip_changed = false;
        if !recompute_only {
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
                    let refresh_titles =
                        last_title_fetch.is_none_or(|t| t.elapsed() >= Duration::from_secs(60));
                    if refresh_titles
                        && let Some(hub) = &cached_hub
                        && let Ok(titles) =
                            antigravity::fetch_conversation_titles(hub, &mut title_buf)
                    {
                        local_logs.merge_titles(&titles);
                        last_title_fetch = Some(Instant::now());
                    }
                    scan.wal_active_recently || scan2.wal_active_recently
                }
                Err(_) => false,
            };

            let (lock, _) = &*shared;
            let mut guard = lock.lock().unwrap();
            let prev_snap = (!do_reset).then(|| guard.tracker.snapshot());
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
            let visible_changed = prev_snap
                .as_ref()
                .is_none_or(|prev| !prev.same_visible_state(&guard.tracker.snapshot()));
            if visible_changed {
                guard.generation = guard.generation.wrapping_add(1).max(1);
            }
            let new_tip = guard.tracker.tray_tip();
            if new_tip != guard.tray_tip {
                guard.tray_tip = new_tip;
                tip_changed = true;
            }
        }

        // Peer sync (runs in background every >=15s when enabled, or immediately on user action).
        let due_sync = sync_cfg.enabled
            && (force_sync
                || last_sync_attempt.is_none_or(|t| t.elapsed() >= Duration::from_secs(15)));
        if due_sync {
            last_sync_attempt = Some(Instant::now());
            let snap_for_sync = {
                let guard = shared.0.lock().unwrap();
                guard.tracker.snapshot()
            };
            let result = sync::sync_now(&sync_cfg, &snap_for_sync, time_util::now_utc());
            let mut guard = shared.0.lock().unwrap();
            let sync_changed = match result {
                Ok(next_sync) => {
                    let changed = guard.sync_snap.enabled != next_sync.enabled
                        || guard.sync_snap.ok != next_sync.ok
                        || guard.sync_snap.status != next_sync.status
                        || guard.sync_snap.peers != next_sync.peers
                        || (guard.sync_snap.last_sync_ts == 0 && next_sync.last_sync_ts > 0);
                    guard.sync_snap = next_sync;
                    changed
                }
                Err(err) => {
                    let changed = !guard.sync_snap.enabled
                        || guard.sync_snap.ok
                        || guard.sync_snap.status != err;
                    guard.sync_snap.enabled = true;
                    guard.sync_snap.ok = false;
                    guard.sync_snap.status = err;
                    changed
                }
            };
            if sync_changed {
                guard.generation = guard.generation.wrapping_add(1).max(1);
            }
        }

        if tip_changed {
            notify_tip();
        }
        if !trimmed_once {
            trimmed_once = true;
            startup::trim_working_set();
        }
        if !recompute_only {
            next_poll = Instant::now() + Duration::from_secs(u64::from(settings.poll_secs.max(5)));
        }
    }
}
