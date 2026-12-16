use crate::antigravity::BucketId;
use crate::billing::WeeklyCycleRecord;
use crate::config::Settings;
use crate::local_logs::{CacheMissEvent, ChatSummary, ContextSample};
use crate::runtime::Collector;
use crate::sync::{PeerBucketUsage, PeerDevice, SyncConfig};
use crate::tracker::{
    Actor, BucketSnapshot, DashboardSnapshot, DropEvent, TimelinePoint, TokenPricing, WeeklySlice,
};
use crate::updater::{Offer, UpdateStatus};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_PACKET: usize = 2 * 1024 * 1024;
static STARTUP_CHANGED: AtomicBool = AtomicBool::new(false);

pub fn startup_changed() {
    STARTUP_CHANGED.store(true, Ordering::Relaxed);
}

fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

fn write_frame(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    if data.len() > MAX_PACKET {
        return Err(invalid("IPC frame exceeds limit"));
    }
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)?;
    out.flush()
}

fn read_frame(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    input.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_PACKET {
        return Err(invalid("IPC frame length invalid"));
    }
    let mut data = vec![0u8; len];
    input.read_exact(&mut data)?;
    Ok(data)
}

fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

fn encode_snapshot(snap: &DashboardSnapshot, startup_changed: bool) -> String {
    let mut s = String::with_capacity(3072);
    s.push_str(&format!(
        "H\t{}\t{}\t{}\t{}\t{}\t{}\n",
        u8::from(snap.connected),
        u8::from(startup_changed),
        snap.hub_port,
        snap.updated_at,
        clean(&snap.ls_version),
        clean(&snap.status)
    ));
    for b in &snap.buckets {
        s.push_str(&format!(
            "B\t{}\t{}\t{:.5}\t{}\t{:.5}\t{:.5}\t{:.5}\t{}\t{}\t{}\t{}\t{:.5}\t{:.4}\n",
            b.bucket.index(),
            u8::from(b.available),
            b.remaining_pct,
            b.reset_ts.unwrap_or(0),
            b.you_pct,
            b.family_pct,
            b.prior_pct,
            b.local_turns,
            b.local_tokens,
            u8::from(b.calibrated),
            b.last_sample_ts,
            b.recent_burn_pct_per_hr,
            b.recent_burn_weight
        ));
    }
    for (g, slices) in snap.weekly_slices.iter().enumerate() {
        for sl in slices {
            s.push_str(&format!(
                "W\t{g}\t{}\t{}\t{:.4}\t{:.4}\n",
                sl.start_ts, sl.end_ts, sl.you_pct, sl.family_pct
            ));
        }
    }
    for (g, pr) in snap.token_pricing.iter().enumerate() {
        s.push_str(&format!(
            "K\t{g}\t{:.5}\t{:.5}\t{:.5}\n",
            pr.pct_per_1m_5h, pr.pct_per_1m_wk, pr.pct_per_1m_weighted_wk
        ));
    }
    let ct = &snap.chat_telemetry;
    s.push_str(&format!(
        "G\t{}\t{}\t{}\t{}\t{}\n",
        ct.total_fresh, ct.total_cache, ct.total_output, ct.total_misses, ct.active_misses_now
    ));
    for c in &ct.chats {
        s.push_str(&format!(
            "C\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.2}\t{}\t{}\t{}\n",
            c.id,
            c.first_ts,
            c.last_ts,
            c.turns,
            c.current_ctx,
            c.peak_ctx,
            c.fresh_tokens,
            c.cache_tokens,
            c.output_tokens,
            c.images,
            c.cache_misses,
            c.share_pct,
            c.active_misses,
            c.color_idx,
            clean(&c.title)
        ));
    }
    for pt in &ct.ctx_points {
        s.push_str(&format!(
            "X\t{}\t{}\t{}\t{}\t{}\n",
            pt.ts,
            pt.chat_idx,
            pt.ctx_tokens,
            pt.fresh_tokens,
            u8::from(pt.is_miss)
        ));
    }
    for m in &ct.miss_events {
        s.push_str(&format!(
            "M\t{}\t{}\t{}\t{}\n",
            m.ts,
            m.fresh_tokens,
            m.cache_tokens,
            clean(&m.chat_title)
        ));
    }
    for cyc in &snap.completed_cycles {
        s.push_str(&format!(
            "Y\t{}\t{}\t{}\t{}\t{:.5}\t{:.5}\t{:.5}\t{:.5}\n",
            cyc.bucket.index(),
            cyc.start_ts,
            cyc.end_ts,
            cyc.reset_ts,
            cyc.you_pct,
            cyc.family_pct,
            cyc.prior_pct,
            cyc.unused_pct,
        ));
    }
    // Sync state + peers
    s.push_str(&format!(
        "Z\t{}\t{}\t{}\t{}\n",
        u8::from(snap.sync.enabled),
        u8::from(snap.sync.ok),
        snap.sync.last_sync_ts,
        clean(&snap.sync.status)
    ));
    for (pi, peer) in snap.sync.peers.iter().enumerate() {
        s.push_str(&format!(
            "P\t{}\t{}\t{}\t{}\t{}\n",
            peer.device_id,
            peer.color_idx,
            peer.last_seen_ts,
            u8::from(peer.connected),
            clean(&peer.name)
        ));
        for (bi, pb) in peer.buckets.iter().enumerate() {
            s.push_str(&format!(
                "PB\t{pi}\t{bi}\t{}\t{:.4}\t{:.4}\t{}\t{}\t{:.4}\n",
                pb.reset_ts, pb.you_pct, pb.remaining_pct, pb.turns, pb.tokens, pb.burn_pct_per_hr
            ));
        }
    }
    // Updater status
    match &snap.update {
        UpdateStatus::Idle | UpdateStatus::Checking | UpdateStatus::UpToDate => {
            s.push_str(&format!("U\t{}\t\t\t0\t\t\n", snap.update.code()));
        }
        UpdateStatus::Available(o) => {
            s.push_str(&format!(
                "U\tavailable\t{}\t{}\t{}\t{}\t\n",
                clean(&o.version),
                clean(&o.tag),
                o.size,
                clean(&o.sha256)
            ));
        }
        UpdateStatus::Installing { version, detail } => {
            s.push_str(&format!(
                "U\tinstalling\t{}\t\t0\t\t{}\n",
                clean(version),
                clean(detail)
            ));
        }
        UpdateStatus::Restarting { version } => {
            s.push_str(&format!("U\trestarting\t{}\t\t0\t\t\n", clean(version)));
        }
        UpdateStatus::Error { message, offer } => {
            if let Some(o) = offer {
                s.push_str(&format!(
                    "U\terror\t{}\t{}\t{}\t{}\t{}\n",
                    clean(&o.version),
                    clean(&o.tag),
                    o.size,
                    clean(&o.sha256),
                    clean(message)
                ));
            } else {
                s.push_str(&format!("U\terror\t\t\t0\t\t{}\n", clean(message)));
            }
        }
    }
    let start_p = snap.timeline.len().saturating_sub(1200);
    for p in &snap.timeline[start_p..] {
        s.push_str(&format!(
            "T\t{}\t{}\t{:.4}\n",
            p.ts,
            p.bucket.index(),
            p.remaining_pct
        ));
    }
    let start_e = snap.events.len().saturating_sub(120);
    for e in &snap.events[start_e..] {
        s.push_str(&format!(
            "E\t{}\t{}\t{}\t{:.4}\t{:.4}\t{:.4}\t{:.4}\t{}\t{}\n",
            e.ts,
            e.bucket.index(),
            e.actor.key(),
            e.delta_pct,
            e.you_delta,
            e.family_delta,
            e.remaining_pct,
            e.local_turns,
            e.local_tokens
        ));
    }
    s
}

fn decode_snapshot(raw: &str) -> io::Result<(DashboardSnapshot, bool)> {
    let mut snap = DashboardSnapshot::disconnected("Waiting for Antigravity");
    let mut startup_flag = false;
    let mut saw_header = false;
    for line in raw.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        match p.first().copied() {
            Some("H") if p.len() >= 7 => {
                saw_header = true;
                snap.connected = p[1] == "1";
                startup_flag = p[2] == "1";
                snap.hub_port = p[3].parse().unwrap_or(0);
                snap.updated_at = p[4].parse().unwrap_or(0);
                snap.ls_version = p[5].to_owned();
                snap.status = p[6].to_owned();
            }
            Some("B") if p.len() >= 12 => {
                let Some(idx) = p[1].parse::<usize>().ok().filter(|&i| i < 4) else {
                    continue;
                };
                let bucket = BucketId::from_index(idx).unwrap();
                let reset_raw: i64 = p[4].parse().unwrap_or(0);
                snap.buckets[idx] = BucketSnapshot {
                    bucket,
                    available: p[2] == "1",
                    remaining_pct: p[3].parse().unwrap_or(100.0),
                    reset_ts: (reset_raw > 0).then_some(reset_raw),
                    you_pct: p[5].parse().unwrap_or(0.0),
                    family_pct: p[6].parse().unwrap_or(0.0),
                    prior_pct: p[7].parse().unwrap_or(0.0),
                    local_turns: p[8].parse().unwrap_or(0),
                    local_tokens: p[9].parse().unwrap_or(0),
                    calibrated: p[10] == "1",
                    last_sample_ts: p[11].parse().unwrap_or(0),
                    recent_burn_pct_per_hr: p.get(12).and_then(|v| v.parse().ok()).unwrap_or(0.0),
                    recent_burn_weight: p.get(13).and_then(|v| v.parse().ok()).unwrap_or(0.0),
                };
            }
            Some("W") if p.len() >= 6 => {
                if let (Some(g), Ok(start_ts), Ok(end_ts), Ok(you_pct), Ok(family_pct)) = (
                    p[1].parse::<usize>().ok().filter(|&i| i < 2),
                    p[2].parse::<i64>(),
                    p[3].parse::<i64>(),
                    p[4].parse::<f64>(),
                    p[5].parse::<f64>(),
                ) {
                    snap.weekly_slices[g].push(WeeklySlice {
                        start_ts,
                        end_ts,
                        you_pct: you_pct.max(0.0),
                        family_pct: family_pct.max(0.0),
                    });
                }
            }
            Some("K") if p.len() >= 5 => {
                if let (Some(g), Ok(p5), Ok(pw), Ok(pww)) = (
                    p[1].parse::<usize>().ok().filter(|&i| i < 2),
                    p[2].parse::<f64>(),
                    p[3].parse::<f64>(),
                    p[4].parse::<f64>(),
                ) {
                    snap.token_pricing[g] = TokenPricing {
                        pct_per_1m_5h: p5,
                        pct_per_1m_wk: pw,
                        pct_per_1m_weighted_wk: pww,
                    };
                }
            }
            Some("G") if p.len() >= 6 => {
                snap.chat_telemetry.total_fresh = p[1].parse().unwrap_or(0);
                snap.chat_telemetry.total_cache = p[2].parse().unwrap_or(0);
                snap.chat_telemetry.total_output = p[3].parse().unwrap_or(0);
                snap.chat_telemetry.total_misses = p[4].parse().unwrap_or(0);
                snap.chat_telemetry.active_misses_now = p[5].parse().unwrap_or(0);
            }
            Some("C") if p.len() >= 16 => {
                if let (
                    Ok(first_ts),
                    Ok(last_ts),
                    Ok(turns),
                    Ok(current_ctx),
                    Ok(peak_ctx),
                    Ok(fresh_tokens),
                    Ok(cache_tokens),
                    Ok(output_tokens),
                    Ok(images),
                    Ok(cache_misses),
                    Ok(share_pct),
                    Ok(active_misses),
                    Ok(color_idx),
                ) = (
                    p[2].parse::<i64>(),
                    p[3].parse::<i64>(),
                    p[4].parse::<u32>(),
                    p[5].parse::<u64>(),
                    p[6].parse::<u64>(),
                    p[7].parse::<u64>(),
                    p[8].parse::<u64>(),
                    p[9].parse::<u64>(),
                    p[10].parse::<u32>(),
                    p[11].parse::<u32>(),
                    p[12].parse::<f32>(),
                    p[13].parse::<u32>(),
                    p[14].parse::<i8>(),
                ) {
                    snap.chat_telemetry.chats.push(ChatSummary {
                        id: p[1].to_owned(),
                        title: p[15].to_owned(),
                        first_ts,
                        last_ts,
                        turns,
                        current_ctx,
                        peak_ctx,
                        fresh_tokens,
                        cache_tokens,
                        output_tokens,
                        images,
                        cache_misses,
                        active_misses,
                        color_idx,
                        share_pct,
                    });
                }
            }
            Some("X") if p.len() >= 6 => {
                if let (Ok(ts), Ok(chat_idx), Ok(ctx_tokens), Ok(fresh_tokens)) = (
                    p[1].parse::<i64>(),
                    p[2].parse::<u8>(),
                    p[3].parse::<u32>(),
                    p[4].parse::<u32>(),
                ) {
                    snap.chat_telemetry.ctx_points.push(ContextSample {
                        ts,
                        chat_idx,
                        ctx_tokens,
                        fresh_tokens,
                        is_miss: p[5] == "1",
                    });
                }
            }
            Some("M") if p.len() >= 5 => {
                if let (Ok(ts), Ok(fresh_tokens), Ok(cache_tokens)) = (
                    p[1].parse::<i64>(),
                    p[2].parse::<u32>(),
                    p[3].parse::<u32>(),
                ) {
                    snap.chat_telemetry.miss_events.push(CacheMissEvent {
                        ts,
                        chat_title: p[4].to_owned(),
                        fresh_tokens,
                        cache_tokens,
                    });
                }
            }
            Some("Y") if p.len() >= 9 => {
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
                    p[1].parse::<usize>().ok().and_then(BucketId::from_index),
                    p[2].parse::<i64>(),
                    p[3].parse::<i64>(),
                    p[4].parse::<i64>(),
                    p[5].parse::<f64>(),
                    p[6].parse::<f64>(),
                    p[7].parse::<f64>(),
                    p[8].parse::<f64>(),
                ) {
                    snap.completed_cycles.push(WeeklyCycleRecord {
                        bucket,
                        start_ts,
                        end_ts,
                        reset_ts,
                        you_pct,
                        family_pct,
                        prior_pct,
                        unused_pct,
                        closed: true,
                    });
                }
            }
            Some("Z") if p.len() >= 5 => {
                snap.sync.enabled = p[1] == "1";
                snap.sync.ok = p[2] == "1";
                snap.sync.last_sync_ts = p[3].parse().unwrap_or(0);
                snap.sync.status = p[4].to_owned();
            }
            Some("P") if p.len() >= 6 => {
                snap.sync.peers.push(PeerDevice {
                    device_id: p[1].to_owned(),
                    color_idx: p[2].parse().unwrap_or(0) % 6,
                    last_seen_ts: p[3].parse().unwrap_or(0),
                    connected: p[4] == "1",
                    name: p[5].to_owned(),
                    buckets: [PeerBucketUsage::default(); 4],
                    weekly_slices: [Vec::new(), Vec::new()],
                    completed_cycles: Vec::new(),
                });
            }
            Some("PB") if p.len() >= 9 => {
                if let (Ok(pi), Ok(bi)) = (p[1].parse::<usize>(), p[2].parse::<usize>())
                    && bi < 4
                    && let Some(peer) = snap.sync.peers.get_mut(pi)
                {
                    peer.buckets[bi] = PeerBucketUsage {
                        reset_ts: p[3].parse().unwrap_or(0),
                        you_pct: p[4].parse().unwrap_or(0.0),
                        remaining_pct: p[5].parse().unwrap_or(100.0),
                        turns: p[6].parse().unwrap_or(0),
                        tokens: p[7].parse().unwrap_or(0),
                        burn_pct_per_hr: p[8].parse().unwrap_or(0.0),
                    };
                }
            }
            Some("U") if p.len() >= 7 => {
                snap.update = match p[1] {
                    "checking" => UpdateStatus::Checking,
                    "uptodate" => UpdateStatus::UpToDate,
                    "available" => UpdateStatus::Available(Offer {
                        version: p[2].to_owned(),
                        tag: p[3].to_owned(),
                        size: p[4].parse().unwrap_or(0),
                        sha256: p[5].to_owned(),
                    }),
                    "installing" => UpdateStatus::Installing {
                        version: p[2].to_owned(),
                        detail: p[6].to_owned(),
                    },
                    "restarting" => UpdateStatus::Restarting {
                        version: p[2].to_owned(),
                    },
                    "error" => {
                        let offer = if !p[2].is_empty() && !p[5].is_empty() {
                            Some(Offer {
                                version: p[2].to_owned(),
                                tag: p[3].to_owned(),
                                size: p[4].parse().unwrap_or(0),
                                sha256: p[5].to_owned(),
                            })
                        } else {
                            None
                        };
                        UpdateStatus::Error {
                            message: p[6].to_owned(),
                            offer,
                        }
                    }
                    _ => UpdateStatus::Idle,
                };
            }
            Some("T") if p.len() >= 4 => {
                if let (Ok(ts), Some(bucket), Ok(rem)) = (
                    p[1].parse::<i64>(),
                    p[2].parse::<usize>().ok().and_then(BucketId::from_index),
                    p[3].parse::<f64>(),
                ) {
                    snap.timeline.push(TimelinePoint {
                        ts,
                        bucket,
                        remaining_pct: rem,
                    });
                }
            }
            Some("E") if p.len() >= 10 => {
                if let (
                    Ok(ts),
                    Some(bucket),
                    Some(actor),
                    Ok(delta),
                    Ok(yd),
                    Ok(fd),
                    Ok(rem),
                    Ok(turns),
                    Ok(tokens),
                ) = (
                    p[1].parse::<i64>(),
                    p[2].parse::<usize>().ok().and_then(BucketId::from_index),
                    Actor::from_key(p[3]),
                    p[4].parse::<f64>(),
                    p[5].parse::<f64>(),
                    p[6].parse::<f64>(),
                    p[7].parse::<f64>(),
                    p[8].parse::<u32>(),
                    p[9].parse::<u64>(),
                ) {
                    snap.events.push(DropEvent {
                        ts,
                        bucket,
                        actor,
                        delta_pct: delta,
                        you_delta: yd,
                        family_delta: fd,
                        remaining_pct: rem,
                        local_turns: turns,
                        local_tokens: tokens,
                    });
                }
            }
            _ => {}
        }
    }
    if !saw_header {
        return Err(invalid("Missing snapshot header"));
    }
    Ok((snap, startup_flag))
}

pub struct WindowClient<R, W> {
    input: R,
    output: W,
}

impl<R: Read, W: Write> WindowClient<R, W> {
    pub fn snapshot_if_changed(
        &mut self,
        since_gen: u64,
    ) -> io::Result<Option<(u64, DashboardSnapshot, bool)>> {
        let mut req = [0u8; 9];
        req[0] = b'S';
        req[1..9].copy_from_slice(&since_gen.to_le_bytes());
        self.output.write_all(&req)?;
        self.output.flush()?;
        let bytes = read_frame(&mut self.input)?;
        if bytes.is_empty() {
            return Ok(None);
        }
        if bytes.len() < 8 {
            return Err(invalid("Truncated snapshot generation"));
        }
        let rev = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let text = std::str::from_utf8(&bytes[8..]).map_err(|_| invalid("Bad snapshot UTF-8"))?;
        let (snap, flag) = decode_snapshot(text)?;
        Ok(Some((rev, snap, flag)))
    }

    pub fn apply(&mut self, settings: Settings) -> io::Result<()> {
        self.output.write_all(b"A")?;
        write_frame(&mut self.output, settings.encode().as_bytes())
    }

    pub fn apply_sync(&mut self, cfg: &SyncConfig) -> io::Result<()> {
        self.output.write_all(b"Y")?;
        write_frame(&mut self.output, cfg.encode().as_bytes())
    }

    pub fn leave_sync(&mut self) -> io::Result<()> {
        self.output.write_all(b"L")?;
        self.output.flush()
    }

    pub fn refresh_now(&mut self) -> io::Result<()> {
        self.output.write_all(b"R")?;
        self.output.flush()
    }

    pub fn reset_stats(&mut self) -> io::Result<()> {
        self.output.write_all(b"X")?;
        self.output.flush()
    }

    pub fn check_update(&mut self) -> io::Result<()> {
        self.output.write_all(b"U")?;
        self.output.flush()
    }

    pub fn install_update(&mut self, version: &str) -> io::Result<()> {
        self.output.write_all(b"I")?;
        write_frame(&mut self.output, version.as_bytes())
    }

    pub fn quit_app(&mut self) -> io::Result<()> {
        self.output.write_all(b"Q")?;
        self.output.flush()
    }
}

pub fn run_window_child() -> Result<(), String> {
    let session = || {
        let mut input = io::stdin().lock();
        let bytes = read_frame(&mut input)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid("Bad settings UTF-8"))?;
        let settings = Settings::parse(text);
        let sync_bytes = read_frame(&mut input)?;
        let sync_text = std::str::from_utf8(&sync_bytes).map_err(|_| invalid("Bad sync UTF-8"))?;
        let sync_cfg = SyncConfig::parse(sync_text);
        let mut client = WindowClient {
            input,
            output: io::stdout().lock(),
        };
        crate::window::run(settings, sync_cfg, &mut client)
    };
    match session() {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(())
        }
        result => result.map_err(|e| e.to_string()),
    }
}

pub fn serve_window(
    mut input: impl Read,
    mut output: impl Write,
    collector: &Collector,
    saved: Settings,
    on_quit: impl Fn(),
) -> io::Result<()> {
    write_frame(&mut output, saved.encode().as_bytes())?;
    write_frame(&mut output, collector.sync_config().encode().as_bytes())?;
    let mut cmd = [0u8; 1];
    loop {
        match input.read(&mut cmd) {
            Ok(0) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            res => {
                res?;
            }
        }
        match cmd[0] {
            b'S' => {
                let mut gen_buf = [0u8; 8];
                input.read_exact(&mut gen_buf)?;
                let since_gen = u64::from_le_bytes(gen_buf);
                let changed = STARTUP_CHANGED.swap(false, Ordering::Relaxed);
                if let Some((rev, snap)) = collector.snapshot_if_changed(since_gen, changed) {
                    let payload = encode_snapshot(&snap, changed);
                    let mut frame = Vec::with_capacity(8 + payload.len());
                    frame.extend_from_slice(&rev.to_le_bytes());
                    frame.extend_from_slice(payload.as_bytes());
                    write_frame(&mut output, &frame)?;
                } else {
                    write_frame(&mut output, &[])?;
                }
            }
            b'A' => {
                let bytes = read_frame(&mut input)?;
                let text = std::str::from_utf8(&bytes).map_err(|_| invalid("Bad settings UTF-8"))?;
                collector.apply(Settings::parse(text));
            }
            b'Y' => {
                let bytes = read_frame(&mut input)?;
                let text = std::str::from_utf8(&bytes).map_err(|_| invalid("Bad sync UTF-8"))?;
                collector.apply_sync(SyncConfig::parse(text));
            }
            b'L' => collector.leave_sync(),
            b'R' => collector.refresh_now(),
            b'X' => collector.reset_stats(),
            b'U' => collector.check_update(),
            b'I' => {
                let bytes = read_frame(&mut input)?;
                let ver = std::str::from_utf8(&bytes).map_err(|_| invalid("Bad version UTF-8"))?;
                collector.install_update(ver.to_owned());
            }
            b'Q' => {
                on_quit();
                return Ok(());
            }
            _ => return Err(invalid("Unknown UI command")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_wire_round_trip_with_sync_and_updates() {
        let mut demo = crate::tracker::demo_snapshot_with_team(1_796_620_000);
        demo.update = UpdateStatus::Available(Offer {
            version: "0.2.1".into(),
            tag: "v0.2.1".into(),
            size: 1_500_000,
            sha256: "a".repeat(64),
        });
        let encoded = encode_snapshot(&demo, true);
        let (decoded, flag) = decode_snapshot(&encoded).unwrap();
        assert!(flag);
        assert_eq!(decoded.connected, demo.connected);
        assert_eq!(decoded.sync.peers.len(), 2);
        assert_eq!(decoded.sync.peers[0].name, "Alex");
        assert_eq!(decoded.sync.peers[1].name, "Mina");
        assert!((decoded.sync.peers[0].buckets[1].you_pct - 11.8).abs() < 0.01);
        assert_eq!(decoded.update, demo.update);
    }
}
