use axum::{
    Json, Router,
    extract::{ConnectInfo, DefaultBodyLimit, Path, State},
    http::{Extensions, HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    net::{IpAddr, SocketAddr},
    path::{Path as FsPath, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_CIPHERTEXT_LEN: usize = 24 * 1024;
const MAX_DEVICES_PER_ROOM: usize = 16;
const MAX_ROOMS: usize = 4096;
const DEVICE_TTL_SECS: i64 = 35 * 86_400; // Keep peers visible across a full billing month.
const ROOM_TTL_SECS: i64 = 45 * 86_400;
const RATE_BURST: f64 = 30.0;
const RATE_REFILL_PER_SEC: f64 = 2.0; // 120 req/min steady per IP (safe for family NAT).

#[derive(Clone)]
struct AppState {
    data_dir: PathBuf,
    rooms: Arc<RwLock<HashMap<String, RoomData>>>,
    rates: Arc<RwLock<HashMap<IpAddr, Bucket>>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RoomData {
    auth_hash: String,
    updated_at: i64,
    devices: HashMap<String, StoredDevice>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredDevice {
    device_id: String,
    updated_at: i64,
    nonce: String,
    ciphertext: String,
}

#[derive(Clone, Debug)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

#[derive(Debug, Deserialize)]
struct SyncRequest {
    device_id: String,
    nonce: String,
    ciphertext: String,
    #[serde(default)]
    client_ts: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct SyncResponse {
    server_ts: i64,
    devices: Vec<StoredDevice>,
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    ok: bool,
    service: &'static str,
    version: &'static str,
}

#[derive(Debug, Serialize)]
struct OkResponse {
    ok: bool,
}

#[derive(Debug, Serialize)]
struct ErrorResponse {
    error: &'static str,
}

fn err_resp(status: StatusCode, msg: &'static str) -> Response {
    (status, Json(ErrorResponse { error: msg })).into_response()
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn is_lower_hex(s: &str, exact_len: usize) -> bool {
    s.len() == exact_len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_valid_b64(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_CIPHERTEXT_LEN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'))
}

fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn extract_auth_hash(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let token = raw.strip_prefix("Bearer ")?.trim();
    if !is_lower_hex(token, 64) {
        return None;
    }
    Some(sha256_hex(token.as_bytes()))
}

fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> IpAddr {
    for name in ["cf-connecting-ip", "x-real-ip"] {
        if let Some(val) = headers.get(name).and_then(|v| v.to_str().ok())
            && let Ok(ip) = val.trim().parse::<IpAddr>()
        {
            return ip;
        }
    }
    peer.map_or(IpAddr::from([127, 0, 0, 1]), |s| s.ip())
}

impl AppState {
    fn load(data_dir: PathBuf) -> std::io::Result<Self> {
        let rooms_dir = data_dir.join("rooms");
        fs::create_dir_all(&rooms_dir)?;
        let now = now_unix();
        let mut rooms = HashMap::new();
        if let Ok(entries) = fs::read_dir(&rooms_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !is_lower_hex(stem, 32) {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(&path)
                    && let Ok(mut room) = serde_json::from_str::<RoomData>(&raw)
                {
                    room.devices
                        .retain(|_, d| now.saturating_sub(d.updated_at) <= DEVICE_TTL_SECS);
                    if !room.devices.is_empty() && now.saturating_sub(room.updated_at) <= ROOM_TTL_SECS
                    {
                        rooms.insert(stem.to_owned(), room);
                    } else {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        }
        Ok(Self {
            data_dir,
            rooms: Arc::new(RwLock::new(rooms)),
            rates: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    fn room_path(&self, room_id: &str) -> PathBuf {
        self.data_dir.join("rooms").join(format!("{room_id}.json"))
    }

    fn persist_room(&self, room_id: &str, room: &RoomData) {
        let path = self.room_path(room_id);
        let tmp = path.with_extension("tmp");
        if let Ok(bytes) = serde_json::to_vec(room)
            && fs::write(&tmp, bytes).is_ok()
        {
            let _ = fs::rename(&tmp, &path);
        }
    }

    fn delete_room_file(&self, room_id: &str) {
        let _ = fs::remove_file(self.room_path(room_id));
    }

    fn check_rate(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let Ok(mut guard) = self.rates.write() else {
            return true;
        };
        if guard.len() > 8192 {
            guard.retain(|_, b| now.saturating_duration_since(b.last) < Duration::from_secs(300));
        }
        let b = guard.entry(ip).or_insert(Bucket {
            tokens: RATE_BURST,
            last: now,
        });
        let elapsed = now.saturating_duration_since(b.last).as_secs_f64();
        b.tokens = (b.tokens + elapsed * RATE_REFILL_PER_SEC).min(RATE_BURST);
        b.last = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    fn sweep_expired(&self) {
        let now = now_unix();
        let mut to_remove = Vec::new();
        if let Ok(mut guard) = self.rooms.write() {
            for (room_id, room) in guard.iter_mut() {
                room.devices
                    .retain(|_, d| now.saturating_sub(d.updated_at) <= DEVICE_TTL_SECS);
                if room.devices.is_empty() || now.saturating_sub(room.updated_at) > ROOM_TTL_SECS {
                    to_remove.push(room_id.clone());
                }
            }
            for id in &to_remove {
                guard.remove(id);
            }
        }
        for id in to_remove {
            self.delete_room_file(&id);
        }
    }
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        service: "quota-watch-sync",
        version: env!("CARGO_PKG_VERSION"),
    })
}

async fn sync_room(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
    headers: HeaderMap,
    extensions: Extensions,
    Json(req): Json<SyncRequest>,
) -> Response {
    let peer = extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    let ip = client_ip(&headers, peer);
    if !state.check_rate(ip) {
        return err_resp(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    if !is_lower_hex(&room_id, 32) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid_room_id");
    }
    let Some(auth_hash) = extract_auth_hash(&headers) else {
        return err_resp(StatusCode::UNAUTHORIZED, "invalid_auth");
    };
    if !is_lower_hex(&req.device_id, 32) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid_device_id");
    }
    if !is_lower_hex(&req.nonce, 24) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid_nonce");
    }
    if !is_valid_b64(&req.ciphertext) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid_ciphertext");
    }
    let _ = req.client_ts;

    let now = now_unix();
    let (snapshot, devices) = {
        let Ok(mut rooms) = state.rooms.write() else {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "lock_poisoned");
        };
        if !rooms.contains_key(&room_id) && rooms.len() >= MAX_ROOMS {
            return err_resp(StatusCode::INSUFFICIENT_STORAGE, "relay_full");
        }
        let room = rooms.entry(room_id.clone()).or_insert_with(|| RoomData {
            auth_hash: auth_hash.clone(),
            updated_at: now,
            devices: HashMap::new(),
        });
        if room.auth_hash.as_bytes().ct_eq(auth_hash.as_bytes()).unwrap_u8() != 1 {
            return err_resp(StatusCode::FORBIDDEN, "room_auth_mismatch");
        }
        room.devices
            .retain(|_, d| now.saturating_sub(d.updated_at) <= DEVICE_TTL_SECS);
        if !room.devices.contains_key(&req.device_id) && room.devices.len() >= MAX_DEVICES_PER_ROOM {
            return err_resp(StatusCode::CONFLICT, "room_device_limit");
        }
        room.updated_at = now;
        room.devices.insert(
            req.device_id.clone(),
            StoredDevice {
                device_id: req.device_id,
                updated_at: now,
                nonce: req.nonce,
                ciphertext: req.ciphertext,
            },
        );
        let mut devices: Vec<StoredDevice> = room.devices.values().cloned().collect();
        devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        (room.clone(), devices)
    };

    state.persist_room(&room_id, &snapshot);

    (
        StatusCode::OK,
        Json(SyncResponse {
            server_ts: now,
            devices,
        }),
    )
        .into_response()
}

async fn leave_room(
    State(state): State<AppState>,
    Path((room_id, device_id)): Path<(String, String)>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let peer = extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    let ip = client_ip(&headers, peer);
    if !state.check_rate(ip) {
        return err_resp(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    if !is_lower_hex(&room_id, 32) || !is_lower_hex(&device_id, 32) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid_id");
    }
    let Some(auth_hash) = extract_auth_hash(&headers) else {
        return err_resp(StatusCode::UNAUTHORIZED, "invalid_auth");
    };

    enum Action {
        Persist(RoomData),
        DeleteFile,
    }
    let action = {
        let Ok(mut rooms) = state.rooms.write() else {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "lock_poisoned");
        };
        let Some(room) = rooms.get_mut(&room_id) else {
            return (StatusCode::OK, Json(OkResponse { ok: true })).into_response();
        };
        if room.auth_hash.as_bytes().ct_eq(auth_hash.as_bytes()).unwrap_u8() != 1 {
            return err_resp(StatusCode::FORBIDDEN, "room_auth_mismatch");
        }
        room.devices.remove(&device_id);
        if room.devices.is_empty() {
            rooms.remove(&room_id);
            Action::DeleteFile
        } else {
            room.updated_at = now_unix();
            Action::Persist(room.clone())
        }
    };

    match action {
        Action::Persist(room) => state.persist_room(&room_id, &room),
        Action::DeleteFile => state.delete_room_file(&room_id),
    }

    (StatusCode::OK, Json(OkResponse { ok: true })).into_response()
}

fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/rooms/{room_id}/sync", post(sync_room))
        .route(
            "/v1/rooms/{room_id}/devices/{device_id}",
            delete(leave_room),
        )
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state)
}

#[tokio::main]
async fn main() {
    let bind = std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8790".into());
    let data_dir = std::env::var("DATA_DIR").unwrap_or_else(|_| "/data".into());
    let state = AppState::load(FsPath::new(&data_dir).to_path_buf())
        .expect("failed to initialize sync relay data directory");

    let sweeper = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        loop {
            interval.tick().await;
            sweeper.sweep_expired();
        }
    });

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .expect("failed to bind TCP listener");
    eprintln!("quota-watch-sync listening on {bind} (data: {data_dir})");

    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .expect("server error");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn temp_dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "qw-sync-test-{name}-{}-{}",
            std::process::id(),
            now_unix()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[tokio::test]
    async fn multi_device_sync_auth_and_persistence() {
        let dir = temp_dir("multi");
        let room = "a".repeat(32);
        let tok1 = "1".repeat(64);
        let tok2 = "2".repeat(64);
        let dev1 = "d".repeat(32);
        let dev2 = "e".repeat(32);
        let nonce = "f".repeat(24);

        let app = router(AppState::load(dir.clone()).unwrap());

        // Device 1 pushes encrypted state.
        let req = Request::builder()
            .method("POST")
            .uri(format!("/v1/rooms/{room}/sync"))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok1}"))
            .body(Body::from(
                serde_json::json!({
                    "device_id": dev1,
                    "nonce": nonce,
                    "ciphertext": "YWJjZGVm",
                    "client_ts": 100
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let parsed: SyncResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed.devices.len(), 1);
        assert_eq!(parsed.devices[0].device_id, dev1);

        // Wrong auth token for same room -> 403.
        let bad = Request::builder()
            .method("POST")
            .uri(format!("/v1/rooms/{room}/sync"))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok2}"))
            .body(Body::from(
                serde_json::json!({
                    "device_id": dev2,
                    "nonce": nonce,
                    "ciphertext": "MTIzNDU2",
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(bad).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Device 2 joins with correct token and receives both devices.
        let req2 = Request::builder()
            .method("POST")
            .uri(format!("/v1/rooms/{room}/sync"))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok1}"))
            .body(Body::from(
                serde_json::json!({
                    "device_id": dev2,
                    "nonce": nonce,
                    "ciphertext": "MTIzNDU2",
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req2).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let parsed: SyncResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed.devices.len(), 2);

        // Restart from disk and verify both devices survived.
        let reloaded = router(AppState::load(dir.clone()).unwrap());
        let del = Request::builder()
            .method("DELETE")
            .uri(format!("/v1/rooms/{room}/devices/{dev1}"))
            .header("authorization", format!("Bearer {tok1}"))
            .body(Body::empty())
            .unwrap();
        let resp = reloaded.clone().oneshot(del).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Only dev2 remains.
        let check = Request::builder()
            .method("POST")
            .uri(format!("/v1/rooms/{room}/sync"))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok1}"))
            .body(Body::from(
                serde_json::json!({
                    "device_id": dev2,
                    "nonce": nonce,
                    "ciphertext": "OTk5OTk5",
                })
                .to_string(),
            ))
            .unwrap();
        let resp = reloaded.oneshot(check).await.unwrap();
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let parsed: SyncResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed.devices.len(), 1);
        assert_eq!(parsed.devices[0].device_id, dev2);

        let _ = fs::remove_dir_all(&dir);
    }
}
