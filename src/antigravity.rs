use crate::config::ModelGroup;
use crate::json::Json;
use crate::startup;
use crate::time_util;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BucketId {
    Gemini5h = 0,
    GeminiWeekly = 1,
    ThirdParty5h = 2,
    ThirdPartyWeekly = 3,
}

impl BucketId {
    pub const ALL: [Self; 4] = [
        Self::Gemini5h,
        Self::GeminiWeekly,
        Self::ThirdParty5h,
        Self::ThirdPartyWeekly,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Option<Self> {
        Self::ALL.get(i).copied()
    }

    pub fn group(self) -> ModelGroup {
        match self {
            Self::Gemini5h | Self::GeminiWeekly => ModelGroup::Gemini,
            Self::ThirdParty5h | Self::ThirdPartyWeekly => ModelGroup::ThirdParty,
        }
    }

    pub fn is_weekly(self) -> bool {
        matches!(self, Self::GeminiWeekly | Self::ThirdPartyWeekly)
    }

    pub fn window_secs(self) -> i64 {
        if self.is_weekly() {
            7 * 24 * 3600
        } else {
            5 * 3600
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Gemini5h => "gemini-5h",
            Self::GeminiWeekly => "gemini-weekly",
            Self::ThirdParty5h => "3p-5h",
            Self::ThirdPartyWeekly => "3p-weekly",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "gemini-5h" => Some(Self::Gemini5h),
            "gemini-weekly" => Some(Self::GeminiWeekly),
            "3p-5h" => Some(Self::ThirdParty5h),
            "3p-weekly" => Some(Self::ThirdPartyWeekly),
            _ => None,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Gemini5h => "Gem 5h",
            Self::GeminiWeekly => "Gem Wk",
            Self::ThirdParty5h => "3P 5h",
            Self::ThirdPartyWeekly => "3P Wk",
        }
    }

    pub fn is_gemini(self) -> bool {
        matches!(self, Self::Gemini5h | Self::GeminiWeekly)
    }

    pub fn label(self) -> &'static str {
        self.table_label()
    }

    pub fn table_label(self) -> &'static str {
        match self {
            Self::Gemini5h => "Gemini 5h",
            Self::GeminiWeekly => "Gemini Weekly",
            Self::ThirdParty5h => "Claude/GPT 5h",
            Self::ThirdPartyWeekly => "Claude/GPT Wk",
        }
    }

    pub fn for_group(group: ModelGroup) -> [Self; 2] {
        match group {
            ModelGroup::Gemini => [Self::Gemini5h, Self::GeminiWeekly],
            ModelGroup::ThirdParty => [Self::ThirdParty5h, Self::ThirdPartyWeekly],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubInfo {
    pub pid: u32,
    pub http_port: u16,
    pub ls_version: String,
    pub csrf_token: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuotaSample {
    pub bucket: BucketId,
    /// Remaining percentage in `[0.0, 100.0]`.
    pub remaining_pct: f64,
    pub reset_ts: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct PollResult {
    pub hub_port: u16,
    pub ls_version: String,
    pub buckets: [Option<QuotaSample>; 4],
    pub fetched_at: i64,
}

pub fn antigravity_root() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".gemini").join("antigravity"))
}

pub fn discover_hub() -> Result<HubInfo, String> {
    if let Some(root) = antigravity_root() {
        let daemon_dir = root.join("daemon");
        if let Ok(hub) = discover_hub_in(&daemon_dir, startup::pid_alive) {
            return Ok(hub);
        }
    }
    // Fallback when launched inside an Antigravity environment with explicit env vars.
    if let (Ok(addr), Ok(token)) = (
        std::env::var("ANTIGRAVITY_LS_ADDRESS"),
        std::env::var("ANTIGRAVITY_CSRF_TOKEN"),
    ) {
        let port = addr
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse::<u16>().ok())
            .filter(|&p| p > 0);
        if let Some(http_port) = port
            && !token.is_empty()
        {
            return Ok(HubInfo {
                pid: 0,
                http_port,
                ls_version: "env".into(),
                csrf_token: token,
            });
        }
    }
    Err("Waiting for Antigravity".into())
}

pub fn discover_hub_in(
    daemon_dir: &Path,
    is_alive: impl Fn(u32) -> bool,
) -> Result<HubInfo, String> {
    let entries = fs::read_dir(daemon_dir).map_err(|_| "Waiting for Antigravity".to_string())?;
    let mut candidates: Vec<(u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !(name.starts_with("hub_") || name.starts_with("ls_")) || !name.ends_with(".json") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        candidates.push((mtime, path));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in candidates {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = Json::parse(&raw) else {
            continue;
        };
        let pid = doc.get("pid").and_then(Json::as_u64).unwrap_or(0) as u32;
        let http_port = doc.get("httpPort").and_then(Json::as_u64).unwrap_or(0) as u16;
        let csrf_token = doc
            .get("csrfToken")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_owned();
        if http_port == 0 || csrf_token.is_empty() {
            continue;
        }
        if pid != 0 && !is_alive(pid) {
            continue;
        }
        let ls_version = doc
            .get("lsVersion")
            .and_then(Json::as_str)
            .unwrap_or("unknown")
            .to_owned();
        return Ok(HubInfo {
            pid,
            http_port,
            ls_version,
            csrf_token,
        });
    }
    Err("Waiting for Antigravity".into())
}

pub fn fetch_quota_into(hub: &HubInfo, scratch: &mut Vec<u8>) -> Result<PollResult, String> {
    let body = http_post_localhost(
        hub.http_port,
        "/exa.language_server_pb.LanguageServerService/RetrieveUserQuotaSummary",
        &hub.csrf_token,
        "{}",
        scratch,
    )?;
    let buckets = parse_quota_summary(&body)?;
    Ok(PollResult {
        hub_port: hub.http_port,
        ls_version: hub.ls_version.clone(),
        buckets,
        fetched_at: time_util::now_utc(),
    })
}

#[cfg(any(test, not(test)))]
pub fn fetch_quota(hub: &HubInfo) -> Result<PollResult, String> {
    let mut buf = Vec::with_capacity(4096);
    fetch_quota_into(hub, &mut buf)
}

/// Fetches real Antigravity sidebar titles (`annotations.title`, falling back to `state.summary`)
/// from the local `ConversationService/ListConversations` endpoint.
pub fn fetch_conversation_titles(
    hub: &HubInfo,
    scratch: &mut Vec<u8>,
) -> Result<HashMap<String, String>, String> {
    let body = http_post_localhost(
        hub.http_port,
        "/product.v1.ConversationService/ListConversations",
        &hub.csrf_token,
        "{\"pageSize\":100,\"includeArchived\":true}",
        scratch,
    )?;
    let titles = parse_conversation_titles(&body);
    if !titles.is_empty() {
        return Ok(titles);
    }
    // Fallback for older servers that only expose `GetAllCascadeTrajectories`.
    let body2 = http_post_localhost(
        hub.http_port,
        "/exa.language_server_pb.LanguageServerService/GetAllCascadeTrajectories",
        &hub.csrf_token,
        "{}",
        scratch,
    )?;
    Ok(parse_trajectory_titles(&body2))
}

fn clean_title(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    for ch in raw.chars() {
        let c = if ch.is_control() { ' ' } else { ch };
        if c.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            continue;
        }
        prev_ws = false;
        out.push(c);
        if out.chars().count() >= 56 {
            break;
        }
    }
    out.trim().to_owned()
}

pub fn parse_conversation_titles(raw_json: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(root) = Json::parse(raw_json) else {
        return out;
    };
    let Some(list) = root.get("conversations").and_then(Json::as_array) else {
        return out;
    };
    for conv in list {
        let Some(id) = conv.get("id").and_then(Json::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let ann_title = conv
            .get("annotations")
            .and_then(|a| a.get("title"))
            .and_then(Json::as_str)
            .map(clean_title)
            .filter(|s| !s.is_empty());
        let summary = conv
            .get("state")
            .and_then(|s| s.get("summary"))
            .and_then(Json::as_str)
            .map(clean_title)
            .filter(|s| !s.is_empty());
        if let Some(title) = ann_title.or(summary) {
            out.insert(id.to_owned(), title);
        }
    }
    out
}

fn parse_trajectory_titles(raw_json: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(Json::Object(root)) = Json::parse(raw_json) else {
        return out;
    };
    let Some((_, Json::Object(map))) = root.iter().find(|(k, _)| k == "trajectorySummaries") else {
        return out;
    };
    for (id, val) in map {
        if let Some(s) = val.get("summary").and_then(Json::as_str) {
            let cleaned = clean_title(s);
            if !cleaned.is_empty() {
                out.insert(id.clone(), cleaned);
            }
        }
    }
    out
}

fn http_post_localhost(
    port: u16,
    path: &str,
    csrf_token: &str,
    body: &str,
    raw: &mut Vec<u8>,
) -> Result<String, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|_| format!("Cannot connect to Antigravity on :{port}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\n\
         Connect-Protocol-Version: 1\r\n\
         X-Codeium-Csrf-Token: {csrf_token}\r\n\
         x-antigravity-csrf-token: {csrf_token}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("Send failed: {e}"))?;
    raw.clear();
    let _ = stream.read_to_end(raw);
    if raw.capacity() > 64 * 1024 {
        raw.shrink_to_fit();
    }
    parse_http_response(raw)
}

fn parse_http_response(raw: &[u8]) -> Result<String, String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("Incomplete HTTP reply")?;
    let head = std::str::from_utf8(&raw[..sep]).map_err(|_| "Bad HTTP headers")?;
    let status_line = head.lines().next().unwrap_or("");
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_bytes = &raw[sep + 4..];
    let chunked = head.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let decoded = if chunked {
        decode_chunked(body_bytes)?
    } else {
        body_bytes.to_vec()
    };
    let text = String::from_utf8(decoded).map_err(|_| "Non-UTF8 HTTP body")?;
    if status_code != 200 {
        return Err(format!("Antigravity returned HTTP {status_code}"));
    }
    Ok(text)
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_str = std::str::from_utf8(&data[..pos])
            .map_err(|_| "Bad chunk size")?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_str, 16).map_err(|_| "Bad hex chunk size")?;
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            return Err("Truncated chunk".into());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}

pub fn parse_quota_summary(raw_json: &str) -> Result<[Option<QuotaSample>; 4], String> {
    let root = Json::parse(raw_json)?;
    let response = root.get("response").unwrap_or(&root);
    let groups = response
        .get("groups")
        .and_then(Json::as_array)
        .ok_or("Missing quota groups")?;
    let mut out: [Option<QuotaSample>; 4] = [None; 4];
    for group in groups {
        let group_name = group
            .get("displayName")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let default_group = if group_name.contains("claude") || group_name.contains("gpt") {
            ModelGroup::ThirdParty
        } else {
            ModelGroup::Gemini
        };
        let Some(buckets) = group.get("buckets").and_then(Json::as_array) else {
            continue;
        };
        for b in buckets {
            let id_str = b.get("bucketId").and_then(Json::as_str).unwrap_or("");
            let window = b.get("window").and_then(Json::as_str).unwrap_or("");
            let bucket = BucketId::from_key(id_str).or_else(|| {
                let weekly = window.eq_ignore_ascii_case("weekly") || id_str.contains("week");
                Some(match (default_group, weekly) {
                    (ModelGroup::Gemini, false) => BucketId::Gemini5h,
                    (ModelGroup::Gemini, true) => BucketId::GeminiWeekly,
                    (ModelGroup::ThirdParty, false) => BucketId::ThirdParty5h,
                    (ModelGroup::ThirdParty, true) => BucketId::ThirdPartyWeekly,
                })
            });
            let Some(bucket) = bucket else {
                continue;
            };
            // Proto3 JSON omits 0.0 float fields when a bucket is fully exhausted.
            let remaining_fraction = b
                .get("remainingFraction")
                .and_then(Json::as_f64)
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let reset_ts = b
                .get("resetTime")
                .and_then(Json::as_str)
                .and_then(time_util::parse_iso_utc);
            out[bucket.index()] = Some(QuotaSample {
                bucket,
                remaining_pct: remaining_fraction * 100.0,
                reset_ts,
            });
        }
    }
    if out.iter().all(Option::is_none) {
        return Err("No quota buckets returned".into());
    }
    Ok(out)
}

pub fn file_mtime_utc(path: &Path) -> Option<i64> {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_antigravity_quota_summary_and_exhausted_bucket() {
        let payload = r#"{
          "response": {
            "groups": [
              {
                "displayName": "Gemini Models",
                "buckets": [
                  {"bucketId": "gemini-weekly", "window": "weekly", "remainingFraction": 0.6766765, "resetTime": "2026-12-13T03:34:00Z"},
                  {"bucketId": "gemini-5h", "window": "5h", "remainingFraction": 0.91424227, "resetTime": "2026-12-07T05:16:19Z"}
                ]
              },
              {
                "displayName": "Claude and GPT models",
                "buckets": [
                  {"bucketId": "3p-weekly", "window": "weekly", "resetTime": "2026-12-12T05:28:34Z"},
                  {"bucketId": "3p-5h", "window": "5h", "remainingFraction": 1}
                ]
              }
            ]
          }
        }"#;
        let parsed = parse_quota_summary(payload).unwrap();
        let g5 = parsed[BucketId::Gemini5h.index()].unwrap();
        let gw = parsed[BucketId::GeminiWeekly.index()].unwrap();
        let c5 = parsed[BucketId::ThirdParty5h.index()].unwrap();
        let cw = parsed[BucketId::ThirdPartyWeekly.index()].unwrap();
        assert!((g5.remaining_pct - 91.424227).abs() < 1e-4);
        assert!((gw.remaining_pct - 67.66765).abs() < 1e-4);
        assert!((c5.remaining_pct - 100.0).abs() < 1e-4);
        assert_eq!(c5.reset_ts, None);
        assert!((cw.remaining_pct - 0.0).abs() < 1e-6);
        assert!(cw.reset_ts.is_some());
    }

    #[test]
    fn decodes_chunked_http_response() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"a\":\r\n2\r\n1}\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(raw).unwrap(), "{\"a\":1}");
    }

    #[test]
    fn parses_real_conversation_titles_with_summary_fallback() {
        let payload = r#"{
          "conversations": [
            {"id":"2c88379e-745f","annotations":{"title":"Shader Refactor"},"state":{"summary":""}},
            {"id":"a0b46dd2-bd1b","annotations":{"title":"Проверка UTF-8 заголовка"},"state":{"summary":"fallback"}},
            {"id":"11112222-3333","annotations":{},"state":{"summary":"Auto summary title"}}
          ]
        }"#;
        let map = parse_conversation_titles(payload);
        assert_eq!(map.get("2c88379e-745f").map(String::as_str), Some("Shader Refactor"));
        assert_eq!(
            map.get("a0b46dd2-bd1b").map(String::as_str),
            Some("Проверка UTF-8 заголовка")
        );
        assert_eq!(
            map.get("11112222-3333").map(String::as_str),
            Some("Auto summary title")
        );
    }
}
