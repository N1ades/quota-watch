//! Zero-knowledge end-to-end encrypted multi-PC peer usage sync.
//!
//! Group members share a single Group Code (e.g. `QW-XXXX-XXXX-XXXX-XXXX`).
//! HKDF-SHA256 derives three domain-separated keys locally:
//! - `room_id` (32 hex) for routing on the relay
//! - `auth_token` (64 hex) sent as `Authorization: Bearer` (server stores only SHA-256)
//! - `enc_key` (32 bytes) for AES-256-GCM payload encryption (never leaves the device)
//!
//! Only quota usage summaries are uploaded — never chat titles, prompts, or emails.

use crate::antigravity::BucketId;
use crate::billing::WeeklyCycleRecord;
use crate::config::data_dir;
use crate::crypto;
use crate::http_win;
use crate::json::Value;
use crate::tracker::{DashboardSnapshot, WeeklySlice};
use std::{fs, io, path::PathBuf};

pub const DEFAULT_RELAY_URL: &str = "https://quota.nyades.dev";
pub const PEER_PALETTE_DARK: [u32; 6] = [
    0x6cb8ff, // sky blue
    0xff9f5a, // warm amber
    0xb9a2ff, // soft violet
    0x5eead4, // mint teal
    0xf48fb1, // rose pink
    0xfde047, // sun yellow
];
pub const PEER_PALETTE_LIGHT: [u32; 6] = [
    0x1d6fd6, // cobalt
    0xd9683f, // terracotta
    0x7c4dff, // royal violet
    0x0d9488, // deep teal
    0xd81b60, // berry rose
    0xb45309, // ochre
];

/// Persisted in `%LOCALAPPDATA%\Quota Watch\sync.ini`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncConfig {
    pub enabled: bool,
    pub server_url: String,
    pub device_id: String,
    pub member_name: String,
    pub color_idx: u8,
    pub group_code: String,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            server_url: DEFAULT_RELAY_URL.to_owned(),
            device_id: generate_device_id(),
            member_name: default_member_name(),
            color_idx: 0,
            group_code: String::new(),
        }
    }
}

fn default_member_name() -> String {
    let raw = std::env::var("USERNAME")
        .ok()
        .filter(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("user"))
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "My PC".into());
    sanitize_name(&raw)
}

pub fn sanitize_name(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_control() || ch == '\t' {
            out.push(' ');
        } else {
            out.push(ch);
        }
        if out.chars().count() >= 24 {
            break;
        }
    }
    let trimmed = out.trim().to_owned();
    if trimmed.is_empty() {
        "Member".into()
    } else {
        trimmed
    }
}

pub fn generate_device_id() -> String {
    let mut bytes = [0u8; 16];
    if crypto::random_bytes(&mut bytes).is_err() {
        let now = crate::time_util::now_utc().to_le_bytes();
        bytes[..8].copy_from_slice(&now);
        bytes[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    }
    crypto::hex_encode_lower(&bytes)
}

pub fn generate_group_code() -> String {
    const ALPH: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rnd = [0u8; 16];
    let _ = crypto::random_bytes(&mut rnd);
    let mut out = String::from("QW");
    for (i, &b) in rnd.iter().enumerate() {
        if i % 4 == 0 {
            out.push('-');
        }
        out.push(ALPH[(b as usize) % ALPH.len()] as char);
    }
    out
}

pub fn normalize_group_secret(code: &str) -> String {
    code.trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(char::to_uppercase)
        .collect()
}

pub struct DerivedKeys {
    pub room_id: String,
    pub auth_token: String,
    pub enc_key: [u8; 32],
}

pub fn derive_keys(group_code: &str) -> Result<DerivedKeys, String> {
    let secret = normalize_group_secret(group_code);
    if secret.len() < 8 {
        return Err("Group code must be at least 8 characters".into());
    }
    let salt = b"quota-watch-sync-v1";
    let room_bytes = crypto::hkdf_sha256(secret.as_bytes(), salt, b"room-id", 16)?;
    let auth_bytes = crypto::hkdf_sha256(secret.as_bytes(), salt, b"auth-token", 32)?;
    let enc_bytes = crypto::hkdf_sha256(secret.as_bytes(), salt, b"aes-256-gcm-key", 32)?;
    let mut enc_key = [0u8; 32];
    enc_key.copy_from_slice(&enc_bytes);
    Ok(DerivedKeys {
        room_id: crypto::hex_encode_lower(&room_bytes),
        auth_token: crypto::hex_encode_lower(&auth_bytes),
        enc_key,
    })
}

fn sync_path() -> io::Result<PathBuf> {
    data_dir().map(|d| d.join("sync.ini"))
}

impl SyncConfig {
    pub fn load() -> Self {
        let loaded = sync_path()
            .ok()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|raw| Self::parse(&raw));
        match loaded {
            Some(mut cfg) => {
                if cfg.device_id.len() != 32 {
                    cfg.device_id = generate_device_id();
                    let _ = cfg.save();
                }
                cfg
            }
            None => {
                let cfg = Self::default();
                let _ = cfg.save();
                cfg
            }
        }
    }

    pub fn parse(data: &str) -> Self {
        let mut cfg = Self::default();
        for line in data.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let val = v.trim();
            match k.trim() {
                "enabled" => cfg.enabled = val == "true" || val == "1",
                "server_url" => {
                    if !val.is_empty() && val.len() <= 200 {
                        cfg.server_url = val.to_owned();
                    }
                }
                "device_id" => {
                    if val.len() == 32 && val.bytes().all(|b| b.is_ascii_hexdigit()) {
                        cfg.device_id = val.to_ascii_lowercase();
                    }
                }
                "member_name" => {
                    if !val.is_empty() {
                        cfg.member_name = sanitize_name(val);
                    }
                }
                "color_idx" => {
                    if let Ok(c) = val.parse::<u8>() {
                        cfg.color_idx = c % 6;
                    }
                }
                "group_code" => {
                    cfg.group_code = val.chars().filter(|c| !c.is_control()).take(64).collect();
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn encode(&self) -> String {
        format!(
            "enabled={}\nserver_url={}\ndevice_id={}\nmember_name={}\ncolor_idx={}\ngroup_code={}\n",
            self.enabled,
            self.server_url.trim(),
            self.device_id,
            sanitize_name(&self.member_name),
            self.color_idx % 6,
            self.group_code.trim(),
        )
    }

    pub fn save(&self) -> io::Result<()> {
        let dest = sync_path()?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = dest.with_extension("tmp");
        fs::write(&tmp, self.encode())?;
        fs::rename(tmp, dest)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PeerBucketUsage {
    pub reset_ts: i64,
    pub you_pct: f64,
    pub remaining_pct: f64,
    pub turns: u32,
    pub tokens: u64,
    pub burn_pct_per_hr: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PeerDevice {
    pub device_id: String,
    pub name: String,
    pub color_idx: u8,
    pub last_seen_ts: i64,
    pub connected: bool,
    pub buckets: [PeerBucketUsage; 4],
    pub weekly_slices: [Vec<WeeklySlice>; 2],
    pub completed_cycles: Vec<WeeklyCycleRecord>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncSnapshot {
    pub enabled: bool,
    pub ok: bool,
    pub last_sync_ts: i64,
    pub status: String,
    pub peers: Vec<PeerDevice>,
}

impl SyncSnapshot {
    pub fn online_peers(&self, now_utc: i64) -> usize {
        self.peers
            .iter()
            .filter(|p| now_utc.saturating_sub(p.last_seen_ts) <= 180)
            .count()
    }
}

/// Aggregated per-member breakdown for one quota bucket, reconciled so
/// `you_pct + sum(peers) + other_pct + prior_pct == total_used`.
#[derive(Clone, Debug, PartialEq)]
pub struct MemberShare {
    pub name: String,
    pub color_idx: u8,
    pub is_self: bool,
    pub is_other: bool,
    pub online: bool,
    pub last_seen_ts: i64,
    pub pct: f64,
    pub burn_pct_per_hr: f64,
    pub tokens: u64,
    pub turns: u32,
}

pub fn peer_color(color_idx: u8, dark: bool) -> u32 {
    let idx = (color_idx as usize) % 6;
    if dark {
        PEER_PALETTE_DARK[idx]
    } else {
        PEER_PALETTE_LIGHT[idx]
    }
}

fn resets_match(a: Option<i64>, b: i64) -> bool {
    match a {
        Some(ra) if ra > 0 && b > 0 => (ra - b).abs() <= 600,
        _ => false,
    }
}

/// Computes reconciled member usage for `bucket` combining local tracking + synced peers.
/// Merges devices that share the same member name (case-insensitive) and conserves total usage.
pub fn reconcile_bucket(
    snap: &DashboardSnapshot,
    bucket: BucketId,
    self_name: &str,
    self_color: u8,
    now_utc: i64,
) -> Vec<MemberShare> {
    let b = snap.bucket(bucket);
    let total_used = b.total_used();
    let prior = b.prior_pct.clamp(0.0, total_used);
    let live_budget = (total_used - prior).max(0.0);

    // Group remote peers by lowercase display name (skipping devices from older cycles).
    let mut grouped: Vec<MemberShare> = Vec::new();
    let mut self_extra_pct = 0.0f64;
    let mut self_extra_burn = 0.0f64;
    let mut self_extra_tokens = 0u64;
    let mut self_extra_turns = 0u32;
    let self_lower = self_name.to_ascii_lowercase();

    for peer in &snap.sync.peers {
        let pb = peer.buckets[bucket.index()];
        let online = now_utc.saturating_sub(peer.last_seen_ts) <= 180;
        let same_cycle = resets_match(b.reset_ts, pb.reset_ts);
        let pct = if same_cycle {
            pb.you_pct.clamp(0.0, 100.0)
        } else {
            0.0
        };
        let burn = if same_cycle {
            pb.burn_pct_per_hr.max(0.0)
        } else {
            0.0
        };
        let tokens = if same_cycle { pb.tokens } else { 0 };
        let turns = if same_cycle { pb.turns } else { 0 };

        if peer.name.to_ascii_lowercase() == self_lower {
            self_extra_pct += pct;
            self_extra_burn += burn;
            self_extra_tokens = self_extra_tokens.saturating_add(tokens);
            self_extra_turns = self_extra_turns.saturating_add(turns);
            continue;
        }
        if let Some(existing) = grouped
            .iter_mut()
            .find(|m| m.name.eq_ignore_ascii_case(&peer.name))
        {
            existing.pct += pct;
            existing.burn_pct_per_hr += burn;
            existing.tokens = existing.tokens.saturating_add(tokens);
            existing.turns = existing.turns.saturating_add(turns);
            existing.online |= online;
            existing.last_seen_ts = existing.last_seen_ts.max(peer.last_seen_ts);
        } else {
            grouped.push(MemberShare {
                name: peer.name.clone(),
                color_idx: peer.color_idx,
                is_self: false,
                is_other: false,
                online,
                last_seen_ts: peer.last_seen_ts,
                pct,
                burn_pct_per_hr: burn,
                tokens,
                turns,
            });
        }
    }

    let raw_you = (b.you_pct.max(0.0) + self_extra_pct).min(100.0);
    let raw_peers: f64 = grouped.iter().map(|m| m.pct).sum();
    let raw_claimed = raw_you + raw_peers;

    // If two PCs both prompted during the same 5-minute server cache window, both may
    // have locally claimed the same drop. Scale claims proportionally to conserve live_budget.
    let scale = if raw_claimed > live_budget + 0.01 && raw_claimed > 0.001 {
        live_budget / raw_claimed
    } else {
        1.0
    };

    let you_pct = raw_you * scale;
    let mut peers_sum = 0.0;
    for m in &mut grouped {
        m.pct *= scale;
        peers_sum += m.pct;
    }

    let self_forecast = b.forecast(now_utc);
    let self_burn = if b.you_pct > 0.01 && total_used > 0.01 {
        self_forecast.burn_pct_per_hr * (b.you_pct / total_used).clamp(0.0, 1.0) + self_extra_burn
    } else {
        self_extra_burn
    };

    let mut out = Vec::with_capacity(grouped.len() + 2);
    out.push(MemberShare {
        name: sanitize_name(self_name),
        color_idx: self_color,
        is_self: true,
        is_other: false,
        online: snap.connected,
        last_seen_ts: snap.updated_at.max(now_utc),
        pct: you_pct,
        burn_pct_per_hr: self_burn,
        tokens: b.local_tokens.saturating_add(self_extra_tokens),
        turns: b.local_turns.saturating_add(self_extra_turns),
    });

    grouped.sort_by(|a, b| {
        b.pct
            .total_cmp(&a.pct)
            .then_with(|| a.name.cmp(&b.name))
    });
    out.extend(grouped);

    let other_pct = (live_budget - you_pct - peers_sum).max(0.0);
    if other_pct >= 0.05 || (snap.sync.peers.is_empty() && b.family_pct >= 0.05) {
        let display_other = if snap.sync.peers.is_empty() {
            b.family_pct.max(0.0)
        } else {
            other_pct
        };
        if display_other >= 0.05 {
            out.push(MemberShare {
                name: if snap.sync.peers.is_empty() {
                    "Family".into()
                } else {
                    "Other / unsynced".into()
                },
                color_idx: 1,
                is_self: false,
                is_other: true,
                online: false,
                last_seen_ts: 0,
                pct: display_other,
                burn_pct_per_hr: 0.0,
                tokens: 0,
                turns: 0,
            });
        }
    }

    out
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Builds the plaintext JSON payload for this device (contains ONLY usage numbers & display name).
pub fn encode_device_payload(cfg: &SyncConfig, snap: &DashboardSnapshot, now_utc: i64) -> String {
    let mut s = String::with_capacity(1024);
    s.push_str(&format!(
        r#"{{"v":1,"name":"{}","color":{},"ts":{},"connected":{},"buckets":["#,
        json_escape(&sanitize_name(&cfg.member_name)),
        cfg.color_idx % 6,
        now_utc,
        snap.connected
    ));
    for (i, b) in snap.buckets.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let fc = b.forecast(now_utc);
        let burn = if b.total_used() > 0.01 {
            fc.burn_pct_per_hr * (b.you_pct / b.total_used()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        s.push_str(&format!(
            r#"{{"id":{},"rst":{},"you":{:.4},"rem":{:.4},"turns":{},"tok":{},"burn":{:.4}}}"#,
            b.bucket.index(),
            b.reset_ts.unwrap_or(0),
            b.you_pct.clamp(0.0, 100.0),
            b.remaining_pct.clamp(0.0, 100.0),
            b.local_turns,
            b.local_tokens,
            burn.max(0.0),
        ));
    }
    s.push_str(r#"],"slices":["#);
    let mut first_sl = true;
    for (g, slices) in snap.weekly_slices.iter().enumerate() {
        for sl in slices.iter().rev().take(34) {
            if sl.you_pct < 0.01 {
                continue;
            }
            if !first_sl {
                s.push(',');
            }
            first_sl = false;
            s.push_str(&format!(
                "[{g},{},{},{:.3}]",
                sl.start_ts, sl.end_ts, sl.you_pct
            ));
        }
    }
    s.push_str(r#"],"cycles":["#);
    for (i, c) in snap.completed_cycles.iter().rev().take(12).enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(
            "[{},{},{},{},{:.3}]",
            c.bucket.index(),
            c.start_ts,
            c.end_ts,
            c.reset_ts,
            c.you_pct
        ));
    }
    s.push_str("]}");
    s
}

pub fn decode_device_payload(
    device_id: String,
    updated_at: i64,
    raw: &[u8],
) -> Option<PeerDevice> {
    let text = std::str::from_utf8(raw).ok()?;
    let v = Value::parse(text).ok()?;
    let name = sanitize_name(v.get("name")?.as_str()?);
    let color_idx = (v.get("color").and_then(Value::as_f64).unwrap_or(0.0) as u8) % 6;
    let connected = v.get("connected").and_then(Value::as_bool).unwrap_or(false);
    let client_ts = v.get("ts").and_then(Value::as_f64).unwrap_or(0.0) as i64;
    let last_seen_ts = updated_at.max(client_ts);
    let mut buckets = [PeerBucketUsage::default(); 4];
    if let Some(arr) = v.get("buckets").and_then(Value::as_array) {
        for item in arr {
            let idx = item.get("id").and_then(Value::as_f64).unwrap_or(-1.0) as usize;
            if idx >= 4 {
                continue;
            }
            buckets[idx] = PeerBucketUsage {
                reset_ts: item.get("rst").and_then(Value::as_f64).unwrap_or(0.0) as i64,
                you_pct: item
                    .get("you")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, 100.0),
                remaining_pct: item
                    .get("rem")
                    .and_then(Value::as_f64)
                    .unwrap_or(100.0)
                    .clamp(0.0, 100.0),
                turns: item.get("turns").and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u32,
                tokens: item.get("tok").and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64,
                burn_pct_per_hr: item
                    .get("burn")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .max(0.0),
            };
        }
    }
    let mut weekly_slices: [Vec<WeeklySlice>; 2] = [Vec::new(), Vec::new()];
    if let Some(arr) = v.get("slices").and_then(Value::as_array) {
        for row in arr {
            if let Some(a) = row.as_array()
                && a.len() >= 4
            {
                let g = a[0].as_f64().unwrap_or(9.0) as usize;
                if g < 2 {
                    weekly_slices[g].push(WeeklySlice {
                        start_ts: a[1].as_f64().unwrap_or(0.0) as i64,
                        end_ts: a[2].as_f64().unwrap_or(0.0) as i64,
                        you_pct: a[3].as_f64().unwrap_or(0.0).clamp(0.0, 100.0),
                        family_pct: 0.0,
                    });
                }
            }
        }
    }
    let mut completed_cycles = Vec::new();
    if let Some(arr) = v.get("cycles").and_then(Value::as_array) {
        for row in arr {
            if let Some(a) = row.as_array()
                && a.len() >= 5
                && let Some(bucket) = BucketId::from_index(a[0].as_f64().unwrap_or(9.0) as usize)
            {
                completed_cycles.push(WeeklyCycleRecord {
                    bucket,
                    start_ts: a[1].as_f64().unwrap_or(0.0) as i64,
                    end_ts: a[2].as_f64().unwrap_or(0.0) as i64,
                    reset_ts: a[3].as_f64().unwrap_or(0.0) as i64,
                    you_pct: a[4].as_f64().unwrap_or(0.0).clamp(0.0, 100.0),
                    family_pct: 0.0,
                    prior_pct: 0.0,
                    unused_pct: 0.0,
                    closed: true,
                });
            }
        }
    }
    Some(PeerDevice {
        device_id,
        name,
        color_idx,
        last_seen_ts,
        connected,
        buckets,
        weekly_slices,
        completed_cycles,
    })
}

/// Pushes this device's encrypted usage snapshot to the relay and decrypts all other peers in the room.
pub fn sync_now(cfg: &SyncConfig, snap: &DashboardSnapshot, now_utc: i64) -> Result<SyncSnapshot, String> {
    if !cfg.enabled {
        return Ok(SyncSnapshot {
            enabled: false,
            ok: false,
            last_sync_ts: 0,
            status: "Team sync is off".into(),
            peers: Vec::new(),
        });
    }
    let keys = derive_keys(&cfg.group_code)?;
    let (https, host, port, prefix) = http_win::parse_base_url(&cfg.server_url)?;
    let plain = encode_device_payload(cfg, snap, now_utc);
    let mut nonce = [0u8; 12];
    crypto::random_bytes(&mut nonce)?;
    let aad = format!("qw-v1:{}:{}", keys.room_id, cfg.device_id);
    let ct = crypto::aes_gcm_encrypt(&keys.enc_key, &nonce, plain.as_bytes(), aad.as_bytes())?;
    let body = format!(
        r#"{{"device_id":"{}","nonce":"{}","ciphertext":"{}","client_ts":{now_utc}}}"#,
        cfg.device_id,
        crypto::hex_encode_lower(&nonce),
        crypto::b64_encode(&ct)
    );
    let path = format!("{prefix}/v1/rooms/{}/sync", keys.room_id);
    let headers = format!(
        "Content-Type: application/json\r\nAuthorization: Bearer {}\r\n",
        keys.auth_token
    );
    let resp = http_win::request(
        "Quota Watch sync",
        "POST",
        https,
        &host,
        port,
        &path,
        &headers,
        body.as_bytes(),
        512 * 1024,
        10_000,
    )?;
    if resp.status == 403 {
        return Err("Group code mismatch on relay (403)".into());
    }
    if resp.status == 429 {
        return Err("Relay rate limit reached (429)".into());
    }
    if resp.status != 200 {
        return Err(format!("Relay HTTP {}", resp.status));
    }
    let text = std::str::from_utf8(&resp.body).map_err(|_| "Invalid relay UTF-8")?;
    let parsed = Value::parse(text).map_err(|_| "Invalid relay JSON")?;
    let server_ts = parsed
        .get("server_ts")
        .and_then(Value::as_f64)
        .unwrap_or(now_utc as f64) as i64;
    let mut peers = Vec::new();
    if let Some(arr) = parsed.get("devices").and_then(Value::as_array) {
        for item in arr {
            let Some(dev_id) = item.get("device_id").and_then(Value::as_str) else {
                continue;
            };
            if dev_id == cfg.device_id {
                continue;
            }
            let updated_at = item.get("updated_at").and_then(Value::as_f64).unwrap_or(0.0) as i64;
            let Some(nonce_hex) = item.get("nonce").and_then(Value::as_str) else {
                continue;
            };
            let Some(ct_b64) = item.get("ciphertext").and_then(Value::as_str) else {
                continue;
            };
            let Some(p_nonce) = crypto::hex_decode(nonce_hex).filter(|n| n.len() == 12) else {
                continue;
            };
            let Some(p_ct) = crypto::b64_decode(ct_b64) else {
                continue;
            };
            let peer_aad = format!("qw-v1:{}:{dev_id}", keys.room_id);
            if let Ok(pt) =
                crypto::aes_gcm_decrypt(&keys.enc_key, &p_nonce, &p_ct, peer_aad.as_bytes())
                && let Some(peer) = decode_device_payload(dev_id.to_owned(), updated_at, &pt)
            {
                peers.push(peer);
            }
        }
    }
    let total_pcs = peers.len() + 1;
    let status = format!("Synced · {total_pcs} PC{} · E2E encrypted", if total_pcs == 1 { "" } else { "s" });
    Ok(SyncSnapshot {
        enabled: true,
        ok: true,
        last_sync_ts: server_ts,
        status,
        peers,
    })
}

/// Removes this device cleanly from the relay room (used when leaving a group).
pub fn leave_room(cfg: &SyncConfig) -> Result<(), String> {
    if cfg.group_code.trim().len() < 8 {
        return Ok(());
    }
    let keys = derive_keys(&cfg.group_code)?;
    let (https, host, port, prefix) = http_win::parse_base_url(&cfg.server_url)?;
    let path = format!("{prefix}/v1/rooms/{}/devices/{}", keys.room_id, cfg.device_id);
    let headers = format!("Authorization: Bearer {}\r\n", keys.auth_token);
    let _ = http_win::request(
        "Quota Watch sync",
        "DELETE",
        https,
        &host,
        port,
        &path,
        &headers,
        &[],
        16 * 1024,
        8_000,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_encryption_and_reconciliation_conserve_quota() {
        let code = generate_group_code();
        assert!(code.starts_with("QW-"));
        let k1 = derive_keys(&code).unwrap();
        let k2 = derive_keys(&code.to_lowercase().replace('-', " ")).unwrap();
        assert_eq!(k1.room_id, k2.room_id);
        assert_eq!(k1.auth_token, k2.auth_token);
        assert_eq!(k1.enc_key, k2.enc_key);

        let now = 1_796_800_000i64;
        let mut snap = crate::tracker::demo_snapshot(now);
        let cfg = SyncConfig {
            enabled: true,
            member_name: "Alice".into(),
            color_idx: 2,
            group_code: code.clone(),
            ..SyncConfig::default()
        };
        let encoded = encode_device_payload(&cfg, &snap, now);
        let peer = decode_device_payload("b".repeat(32), now, encoded.as_bytes()).unwrap();
        assert_eq!(peer.name, "Alice");
        assert_eq!(peer.color_idx, 2);
        assert!((peer.buckets[1].you_pct - snap.buckets[1].you_pct).abs() < 0.01);

        // Add Alice as a peer on Gemini Weekly and verify conservation: You + Alice + Other + Prior == total_used.
        snap.sync.enabled = true;
        snap.sync.ok = true;
        snap.sync.peers.push(peer);
        let shares = reconcile_bucket(&snap, BucketId::GeminiWeekly, "You", 0, now);
        let b = snap.bucket(BucketId::GeminiWeekly);
        let sum: f64 = shares.iter().map(|s| s.pct).sum();
        assert!(
            ((sum + b.prior_pct) - b.total_used()).abs() < 0.1,
            "sum={sum}, prior={}, used={}",
            b.prior_pct,
            b.total_used()
        );
    }

    #[test]
    fn live_relay_two_pc_e2e_round_trip() {
        if std::env::var_os("QUOTA_WATCH_LIVE_SYNC_TEST").is_none() {
            return;
        }
        let code = generate_group_code();
        let now = crate::time_util::now_utc();
        let snap_a = crate::tracker::demo_snapshot(now);
        let mut snap_b = crate::tracker::demo_snapshot(now);
        snap_b.buckets[BucketId::GeminiWeekly.index()].you_pct = 14.4;
        snap_b.buckets[BucketId::Gemini5h.index()].you_pct = 6.8;

        let cfg_a = SyncConfig {
            enabled: true,
            server_url: DEFAULT_RELAY_URL.to_owned(),
            device_id: generate_device_id(),
            member_name: "TestPC-A".into(),
            color_idx: 0,
            group_code: code.clone(),
        };
        let cfg_b = SyncConfig {
            enabled: true,
            server_url: DEFAULT_RELAY_URL.to_owned(),
            device_id: generate_device_id(),
            member_name: "TestPC-B".into(),
            color_idx: 3,
            group_code: code,
        };

        let res_a1 = sync_now(&cfg_a, &snap_a, now).expect("PC-A initial sync");
        assert!(res_a1.ok);
        let res_b = sync_now(&cfg_b, &snap_b, now).expect("PC-B sync");
        assert!(res_b.ok);
        assert_eq!(res_b.peers.len(), 1);
        assert_eq!(res_b.peers[0].name, "TestPC-A");

        let res_a2 = sync_now(&cfg_a, &snap_a, now).expect("PC-A second sync");
        assert!(res_a2.ok);
        assert_eq!(res_a2.peers.len(), 1);
        assert_eq!(res_a2.peers[0].name, "TestPC-B");
        assert!((res_a2.peers[0].buckets[1].you_pct - 14.4).abs() < 0.05);

        leave_room(&cfg_a).expect("leave A");
        leave_room(&cfg_b).expect("leave B");
    }
}
