//! Verified portable GitHub Release auto-updater (Nyades Atlas / Pulse architecture).
//! Checks the latest published stable GitHub Release, validates repository origin,
//! GitHub-provided SHA-256 digest, and PE x64 header, and delegates atomic swap +
//! startup health verification + rollback to a staged helper process.

use crate::crypto::sha256_hex;
use crate::http_win;
use crate::json::Value;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

pub mod install;
pub mod policy;

pub const REPO_WEB: &str = "https://github.com/N1ades/quota-watch";
pub const RELEASES_WEB: &str = "https://github.com/N1ades/quota-watch/releases";
pub const API_PATH: &str = "/repos/N1ades/quota-watch/releases/latest";
pub const ASSET: &str = "Quota-Watch-Windows-x64.exe";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MAX_EXE: u64 = 64 * 1024 * 1024;
const MIN_EXE: u64 = 256 * 1024;

type R<T> = Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub tag: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Offer),
    Installing {
        version: String,
        detail: String,
    },
    Restarting {
        version: String,
    },
    Error {
        message: String,
        offer: Option<Offer>,
    },
}

impl UpdateStatus {
    pub fn available(&self) -> Option<&Offer> {
        match self {
            Self::Available(o) => Some(o),
            Self::Error { offer, .. } => offer.as_ref(),
            _ => None,
        }
    }

    pub fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Installing { .. } | Self::Restarting { .. }
        )
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Checking => "checking",
            Self::UpToDate => "uptodate",
            Self::Available(_) => "available",
            Self::Installing { .. } => "installing",
            Self::Restarting { .. } => "restarting",
            Self::Error { .. } => "error",
        }
    }
}

pub fn version(s: &str) -> R<[u32; 3]> {
    let mut parts = s.split('.');
    let mut out = [0u32; 3];
    for slot in &mut out {
        let Some(p) = parts.next() else {
            return Err("Only stable three-part versions are supported".into());
        };
        if p.is_empty()
            || p.len() > 6
            || (p.len() > 1 && p.starts_with('0'))
            || !p.bytes().all(|b| b.is_ascii_digit())
        {
            return Err("Invalid release version".into());
        }
        *slot = p.parse().map_err(|_| "Invalid release version")?;
    }
    if parts.next().is_some() {
        return Err("Only stable three-part versions are supported".into());
    }
    Ok(out)
}

pub fn parse_release(raw: &[u8], current: &str) -> R<Option<Offer>> {
    let text = std::str::from_utf8(raw).map_err(|_| "Invalid GitHub release UTF-8")?;
    let v = Value::parse(text).map_err(|_| "Invalid GitHub release metadata")?;
    let draft = v.get("draft").and_then(Value::as_bool).unwrap_or(true);
    let prerelease = v.get("prerelease").and_then(Value::as_bool).unwrap_or(true);
    let published = v
        .get("published_at")
        .and_then(Value::as_str)
        .unwrap_or("");
    if draft || prerelease || published.is_empty() {
        return Err("Only a published stable release may update Quota Watch".into());
    }
    let tag_name = v
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or("Missing release tag")?;
    let ver = tag_name
        .strip_prefix('v')
        .ok_or("Expected vX.Y.Z release tag")?;
    let order = version(ver)?;
    let html_url = v
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("");
    if html_url != format!("{REPO_WEB}/releases/tag/{tag_name}") {
        return Err("Release origin does not match the Quota Watch repository".into());
    }
    if order <= version(current)? {
        return Ok(None);
    }
    let assets = v
        .get("assets")
        .and_then(Value::as_array)
        .ok_or("Missing release assets")?;
    let matches: Vec<&Value> = assets
        .iter()
        .filter(|a| a.get("name").and_then(Value::as_str) == Some(ASSET))
        .collect();
    if matches.len() != 1 {
        return Err("Official Windows x64 executable asset is missing or duplicated".into());
    }
    let a = matches[0];
    let state = a.get("state").and_then(Value::as_str).unwrap_or("");
    let size = a.get("size").and_then(Value::as_f64).unwrap_or(0.0) as u64;
    let url = a
        .get("browser_download_url")
        .and_then(Value::as_str)
        .unwrap_or("");
    if state != "uploaded"
        || size < MIN_EXE
        || size > MAX_EXE
        || url != format!("{REPO_WEB}/releases/download/{tag_name}/{ASSET}")
    {
        return Err("Invalid Quota Watch Windows release asset".into());
    }
    let digest = a
        .get("digest")
        .and_then(Value::as_str)
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("GitHub SHA-256 digest is required for automatic updates")?;
    Ok(Some(Offer {
        version: ver.to_owned(),
        tag: tag_name.to_owned(),
        size,
        sha256: digest.to_ascii_lowercase(),
    }))
}

pub fn redirect_target(url: &str) -> R<(&str, &str)> {
    let rest = url
        .strip_prefix("https://")
        .ok_or("Only HTTPS asset redirects are permitted")?;
    let (host, path) = rest.split_once('/').ok_or("Missing redirect path")?;
    if !matches!(
        host,
        "release-assets.githubusercontent.com" | "objects.githubusercontent.com"
    ) || path.is_empty()
        || path.len() > 16_384
        || path.contains(['#', '\\', '\r', '\n', '\0'])
        || path.starts_with('/')
    {
        return Err("Unexpected asset redirect origin or path".into());
    }
    Ok((host, &rest[host.len()..]))
}

pub fn verify_payload(offer: &Offer, bytes: &[u8]) -> R<()> {
    if bytes.len() as u64 != offer.size || sha256_hex(bytes)? != offer.sha256 {
        return Err("Downloaded asset size or SHA-256 mismatch".into());
    }
    if bytes.len() < 0x40 || bytes.get(..2) != Some(b"MZ") {
        return Err("Asset is not a Windows executable".into());
    }
    let pe_off: [u8; 4] = bytes[0x3c..0x40].try_into().unwrap();
    let pe = u32::from_le_bytes(pe_off) as usize;
    let sig = bytes.get(pe..pe.saturating_add(4));
    let machine = bytes
        .get(pe.saturating_add(4)..pe.saturating_add(6))
        .and_then(|s| s.try_into().ok())
        .map(u16::from_le_bytes);
    if sig != Some(b"PE\0\0") || machine != Some(0x8664) {
        return Err("Asset is not a Windows x64 executable".into());
    }
    Ok(())
}

fn fetch_metadata() -> R<Option<Vec<u8>>> {
    let r = http_win::request(
        "Quota Watch updater",
        "GET",
        true,
        "api.github.com",
        443,
        API_PATH,
        "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n",
        &[],
        1024 * 1024,
        12_000,
    )?;
    match r.status {
        200 => Ok(Some(r.body)),
        404 => Ok(None),
        code => Err(format!("GitHub releases HTTP {code}")),
    }
}

fn fetch_asset(tag: &str, size: u64) -> R<Vec<u8>> {
    let path = format!("/N1ades/quota-watch/releases/download/{tag}/{ASSET}");
    let mut r = http_win::request(
        "Quota Watch updater",
        "GET",
        true,
        "github.com",
        443,
        &path,
        "Accept: application/octet-stream\r\n",
        &[],
        size,
        20_000,
    )?;
    for _ in 0..3 {
        if r.status == 200 {
            return Ok(r.body);
        }
        let loc = r
            .location
            .ok_or_else(|| format!("GitHub release asset HTTP {}", r.status))?;
        let (host, next_path) = redirect_target(&loc)?;
        r = http_win::request(
            "Quota Watch updater",
            "GET",
            true,
            host,
            443,
            next_path,
            "Accept: application/octet-stream\r\n",
            &[],
            size,
            30_000,
        )?;
    }
    Err("Too many asset redirects".into())
}

pub fn latest() -> R<Option<Offer>> {
    match fetch_metadata()? {
        Some(bytes) => parse_release(&bytes, VERSION),
        None => Ok(None),
    }
}

pub fn download(expected: &str) -> R<(Offer, Vec<u8>)> {
    let offer = latest()?.ok_or("No newer stable Quota Watch release")?;
    if offer.version != expected {
        return Err("Available version changed; check again before installing".into());
    }
    let bytes = fetch_asset(&offer.tag, offer.size)?;
    verify_payload(&offer, &bytes)?;
    Ok((offer, bytes))
}

struct Inner {
    status: UpdateStatus,
    in_flight: bool,
    stop: bool,
}

pub struct UpdateService {
    inner: Mutex<Inner>,
    stop_cv: Condvar,
    restart_ready: AtomicBool,
    on_change: Arc<dyn Fn() + Send + Sync>,
    on_restart: Arc<dyn Fn() + Send + Sync>,
}

impl UpdateService {
    pub fn start(
        on_change: impl Fn() + Send + Sync + 'static,
        on_restart: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        let svc = Arc::new(Self {
            inner: Mutex::new(Inner {
                status: UpdateStatus::Idle,
                in_flight: false,
                stop: false,
            }),
            stop_cv: Condvar::new(),
            restart_ready: AtomicBool::new(false),
            on_change: Arc::new(on_change),
            on_restart: Arc::new(on_restart),
        });
        let bg = Arc::clone(&svc);
        let _ = thread::Builder::new()
            .name("qw-updater".into())
            .stack_size(256 * 1024)
            .spawn(move || bg.schedule_loop());
        svc
    }

    pub fn status(&self) -> UpdateStatus {
        self.inner
            .lock()
            .map(|g| g.status.clone())
            .unwrap_or_default()
    }

    pub fn shutdown(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.stop = true;
            self.stop_cv.notify_all();
        }
    }

    fn set_status(&self, status: UpdateStatus, finish: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.status = status;
            if finish {
                g.in_flight = false;
            }
        }
        (self.on_change)();
    }

    fn try_begin(&self, status: UpdateStatus) -> bool {
        let started = if let Ok(mut g) = self.inner.lock() {
            if g.in_flight || g.stop {
                false
            } else {
                g.in_flight = true;
                g.status = status;
                true
            }
        } else {
            false
        };
        if started {
            (self.on_change)();
        }
        started
    }

    pub fn check_now(self: &Arc<Self>) {
        if !self.try_begin(UpdateStatus::Checking) {
            return;
        }
        let svc = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("qw-update-check".into())
            .stack_size(256 * 1024)
            .spawn(move || svc.run_check(true));
    }

    pub fn install(self: &Arc<Self>, expected_version: String) {
        let prev_offer = self.status().available().cloned();
        if !self.try_begin(UpdateStatus::Installing {
            version: expected_version.clone(),
            detail: "Downloading & verifying SHA-256…".into(),
        }) {
            return;
        }
        let svc = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("qw-update-install".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let prepared = match install::prepare(&expected_version) {
                    Ok(p) => p,
                    Err(message) => {
                        svc.set_status(
                            UpdateStatus::Error {
                                message,
                                offer: prev_offer,
                            },
                            true,
                        );
                        return;
                    }
                };
                svc.set_status(
                    UpdateStatus::Installing {
                        version: expected_version.clone(),
                        detail: "Starting verified update helper…".into(),
                    },
                    false,
                );
                match install::launch(prepared) {
                    Ok(()) => {
                        svc.restart_ready.store(true, Ordering::Release);
                        svc.set_status(
                            UpdateStatus::Restarting {
                                version: expected_version,
                            },
                            false,
                        );
                        (svc.on_restart)();
                    }
                    Err(message) => {
                        svc.set_status(
                            UpdateStatus::Error {
                                message,
                                offer: prev_offer,
                            },
                            true,
                        );
                    }
                }
            });
    }

    fn wait_interruptible(&self, delay: Duration) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let deadline = std::time::Instant::now() + delay;
        while !g.stop {
            let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return true;
            };
            if rem.is_zero() {
                return true;
            }
            match self.stop_cv.wait_timeout(g, rem) {
                Ok((guard, _)) => g = guard,
                Err(_) => return false,
            }
        }
        false
    }

    fn schedule_loop(self: &Arc<Self>) {
        if !self.wait_interruptible(Duration::from_secs(4)) {
            return;
        }
        loop {
            if self.try_begin(UpdateStatus::Checking) {
                self.run_check(false);
            }
            if !self.wait_interruptible(Duration::from_secs(6 * 60 * 60)) {
                return;
            }
        }
    }

    fn run_check(&self, show_errors: bool) {
        match latest() {
            Ok(Some(offer)) => self.set_status(UpdateStatus::Available(offer), true),
            Ok(None) => self.set_status(UpdateStatus::UpToDate, true),
            Err(message) => {
                if show_errors {
                    self.set_status(
                        UpdateStatus::Error {
                            message,
                            offer: None,
                        },
                        true,
                    );
                } else {
                    self.set_status(UpdateStatus::Idle, true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, digest: Option<&str>) -> Vec<u8> {
        let d_field = match digest {
            Some(d) => format!(r#","digest":"{d}""#),
            None => String::new(),
        };
        format!(
            r#"{{"tag_name":"{tag}","draft":false,"prerelease":false,"published_at":"2026-12-16T00:00:00Z","html_url":"{REPO_WEB}/releases/tag/{tag}","assets":[{{"name":"{ASSET}","state":"uploaded","size":1048576{d_field},"browser_download_url":"{REPO_WEB}/releases/download/{tag}/{ASSET}"}}]}}"#
        )
        .into_bytes()
    }

    #[test]
    fn stable_newer_only_and_strict_verification() {
        let d = format!("sha256:{}", "a".repeat(64));
        let offer = parse_release(&release("v0.2.1", Some(&d)), "0.2.0")
            .unwrap()
            .unwrap();
        assert_eq!(offer.version, "0.2.1");
        assert_eq!(offer.sha256, "a".repeat(64));
        assert!(parse_release(&release("v0.2.0", Some(&d)), "0.2.0")
            .unwrap()
            .is_none());
        assert!(parse_release(&release("v0.1.9", Some(&d)), "0.2.0")
            .unwrap()
            .is_none());
        assert!(parse_release(&release("v0.2.1-rc.1", Some(&d)), "0.2.0").is_err());
        assert!(parse_release(&release("v0.2.1", None), "0.2.0").is_err());

        assert!(redirect_target(
            "https://release-assets.githubusercontent.com/github-production-release-asset/a?x=1"
        )
        .is_ok());
        for bad in [
            "http://release-assets.githubusercontent.com/x",
            "https://example.invalid/x",
            "https://release-assets.githubusercontent.com.evil/x",
            "https://release-assets.githubusercontent.com@evil/x",
            "https://release-assets.githubusercontent.com:8443/x",
            "https://release-assets.githubusercontent.com/x#y",
            "https://release-assets.githubusercontent.com//x",
        ] {
            assert!(redirect_target(bad).is_err(), "{bad}");
        }

        let mut b = vec![0u8; 1024];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&128u32.to_le_bytes());
        b[128..132].copy_from_slice(b"PE\0\0");
        b[132..134].copy_from_slice(&0x8664u16.to_le_bytes());
        let mut o = Offer {
            version: "0.2.1".into(),
            tag: "v0.2.1".into(),
            size: b.len() as u64,
            sha256: sha256_hex(&b).unwrap(),
        };
        assert!(verify_payload(&o, &b).is_ok());
        o.size += 1;
        assert!(verify_payload(&o, &b).is_err());
        o.size -= 1;
        b[132] = 0;
        o.sha256 = sha256_hex(&b).unwrap();
        assert!(verify_payload(&o, &b).is_err());
    }
}
