use crate::antigravity::BucketId;
use crate::billing::WeeklyCycleRecord;
use crate::config::Settings;
use crate::runtime::Collector;
use crate::local_logs::{CacheMissEvent, ChatSummary, ContextSample};
use crate::tracker::{
    Actor, BucketSnapshot, DashboardSnapshot, DropEvent, TimelinePoint, TokenPricing, WeeklySlice,
};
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

fn encode_snapshot(snap: &DashboardSnapshot, startup_changed: bool) -> String {
    let mut s = String::with_capacity(2048);
    let safe_status = snap.status.replace(['\t', '\n', '\r'], " ");
    let safe_ver = snap.ls_version.replace(['\t', '\n', '\r'], " ");
    s.push_str(&format!(
        "H\t{}\t{}\t{}\t{}\t{}\t{}\n",
        u8::from(snap.connected),
        u8::from(startup_changed),
        snap.hub_port,
        snap.updated_at,
        safe_ver,
        safe_status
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
        let safe_title = c.title.replace(['\t', '\n', '\r'], " ");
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
            safe_title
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
        let safe_title = m.chat_title.replace(['\t', '\n', '\r'], " ");
        s.push_str(&format!(
            "M\t{}\t{}\t{}\t{}\n",
            m.ts, m.fresh_tokens, m.cache_tokens, safe_title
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
    /// Generation-checked poll: returns `Ok(None)` (4-byte zero reply) when nothing changed.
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

    pub fn refresh_now(&mut self) -> io::Result<()> {
        self.output.write_all(b"R")?;
        self.output.flush()
    }

    pub fn reset_stats(&mut self) -> io::Result<()> {
        self.output.write_all(b"X")?;
        self.output.flush()
    }
}

pub fn run_window_child() -> Result<(), String> {
    let session = || {
        let mut input = io::stdin().lock();
        let bytes = read_frame(&mut input)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid("Bad settings UTF-8"))?;
        let settings = Settings::parse(text);
        let mut client = WindowClient {
            input,
            output: io::stdout().lock(),
        };
        crate::window::run(settings, &mut client)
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
) -> io::Result<()> {
    write_frame(&mut output, saved.encode().as_bytes())?;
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
                    // 0-length frame signals unchanged state with zero serialization cost.
                    write_frame(&mut output, &[])?;
                }
            }
            b'A' => {
                let bytes = read_frame(&mut input)?;
                let text = std::str::from_utf8(&bytes).map_err(|_| invalid("Bad settings UTF-8"))?;
                collector.apply(Settings::parse(text));
            }
            b'R' => collector.refresh_now(),
            b'X' => collector.reset_stats(),
            _ => return Err(invalid("Unknown UI command")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_wire_round_trip() {
        let demo = crate::tracker::demo_snapshot(1_796_620_000);
        let encoded = encode_snapshot(&demo, true);
        let (decoded, flag) = decode_snapshot(&encoded).unwrap();
        assert!(flag);
        assert_eq!(decoded.connected, demo.connected);
        assert_eq!(decoded.status, demo.status);
        assert_eq!(decoded.hub_port, demo.hub_port);
        assert_eq!(decoded.timeline.len(), demo.timeline.len());
        assert_eq!(decoded.events.len(), demo.events.len());
        assert_eq!(decoded.weekly_slices[0].len(), demo.weekly_slices[0].len());
        assert_eq!(decoded.weekly_slices[1].len(), demo.weekly_slices[1].len());
        assert_eq!(decoded.chat_telemetry.chats.len(), demo.chat_telemetry.chats.len());
        assert_eq!(decoded.chat_telemetry.ctx_points.len(), demo.chat_telemetry.ctx_points.len());
        assert_eq!(decoded.chat_telemetry.miss_events.len(), demo.chat_telemetry.miss_events.len());
        assert_eq!(decoded.completed_cycles.len(), demo.completed_cycles.len());
        assert!((decoded.token_pricing[0].pct_per_1m_wk - demo.token_pricing[0].pct_per_1m_wk).abs() < 1e-4);
        for i in 0..4 {
            assert!((decoded.buckets[i].remaining_pct - demo.buckets[i].remaining_pct).abs() < 1e-3);
            assert!((decoded.buckets[i].family_pct - demo.buckets[i].family_pct).abs() < 1e-3);
            assert!((decoded.buckets[i].you_pct - demo.buckets[i].you_pct).abs() < 1e-3);
        }
    }
}
