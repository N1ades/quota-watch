//! Staged atomic replacement, startup health handshake, and automatic rollback.

use super::{MAX_EXE, Offer, VERSION, download, latest, policy, verify_payload, version};
use crate::crypto::sha256_hex;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::null;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type R<T> = Result<T, String>;
type Handle = *mut c_void;

const HELPER: &str = "apply.exe";
const REPLACEMENT: &str = "replacement.exe";
const BACKUP: &str = "previous.exe";
const READY: &str = "ready.sha256";
const HEALTH: &str = "healthy.txt";

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_SYNCHRONIZE: u32 = 0x0010_0000;
const WAIT_OBJECT_0: u32 = 0;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CloseHandle(h: Handle) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn QueryFullProcessImageNameW(
        process: Handle,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn ReplaceFileW(
        replaced: *const u16,
        replacement: *const u16,
        backup: *const u16,
        flags: u32,
        exclude: *const c_void,
        reserved: *const c_void,
    ) -> i32;
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn plain_file(p: &Path) -> R<()> {
    let m = fs::symlink_metadata(p).map_err(err)?;
    if !m.is_file() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err("Update file must be an ordinary local file".into());
    }
    Ok(())
}

fn limited(p: &Path) -> R<Vec<u8>> {
    plain_file(p)?;
    let f = fs::File::open(p).map_err(err)?;
    if f.metadata().map_err(err)?.len() > MAX_EXE {
        return Err("Executable exceeds update size limit".into());
    }
    let mut v = Vec::new();
    f.take(MAX_EXE + 1).read_to_end(&mut v).map_err(err)?;
    if v.len() as u64 > MAX_EXE {
        return Err("Executable changed size".into());
    }
    Ok(v)
}

fn write_new(p: &Path, data: &[u8]) -> R<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(err)?;
    f.write_all(data).and_then(|()| f.sync_all()).map_err(err)
}

fn supported_name(p: &Path) -> bool {
    p.file_name().and_then(|x| x.to_str()).is_some_and(|x| {
        matches!(
            x.to_ascii_lowercase().as_str(),
            "quota-watch.exe" | "quota watch.exe" | "quota-watch-windows-x64.exe"
        )
    })
}

fn stage_name(ver: &str, nonce: &str) -> String {
    format!(".quota-watch-update-v{ver}-{nonce}")
}

fn valid_stage(stage: &Path, ver: &str) -> bool {
    let prefix = format!(".quota-watch-update-v{ver}-");
    stage
        .file_name()
        .and_then(|x| x.to_str())
        .and_then(|x| x.strip_prefix(&prefix))
        .is_some_and(|n| !n.is_empty() && n.len() <= 24 && n.bytes().all(|b| b.is_ascii_digit()))
}

pub struct Prepared {
    stage: PathBuf,
    offer: Offer,
}

pub fn prepare(expected: &str) -> R<Prepared> {
    version(expected)?;
    let exe = policy::private_path(&std::env::current_exe().map_err(err)?)?;
    plain_file(&exe)?;
    if !supported_name(&exe) {
        return Err(
            "Use quota-watch.exe, Quota Watch.exe, or Quota-Watch-Windows-x64.exe for portable updates"
                .into(),
        );
    }
    let (offer, bytes) = download(expected)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(err)?
        .as_millis()
        .to_string();
    let stage = exe
        .parent()
        .ok_or("Missing installation folder")?
        .join(stage_name(&offer.version, &nonce));
    fs::create_dir(&stage).map_err(|e| format!("Cannot create update staging folder: {e}"))?;
    policy::private_path(&stage)?;
    write_new(&stage.join(REPLACEMENT), &bytes)?;
    let old = limited(&exe)?;
    write_new(&stage.join(HELPER), &old)?;
    policy::private_path(&stage.join(REPLACEMENT))?;
    policy::private_path(&stage.join(HELPER))?;
    Ok(Prepared { stage, offer })
}

pub fn launch(p: Prepared) -> R<()> {
    let mut child = Command::new(p.stage.join(HELPER))
        .arg("--apply-update")
        .arg(std::process::id().to_string())
        .arg(&p.offer.version)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(err)?;
    let deadline = Instant::now() + Duration::from_secs(75);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().map_err(err)? {
            let detail = fs::read_to_string(p.stage.join("update-error.txt")).unwrap_or_default();
            return Err(format!("Updater stopped before restart: {status} {detail}"));
        }
        if let Ok(s) = fs::read_to_string(p.stage.join(READY))
            && s == p.offer.sha256
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(150));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("Update helper did not become ready; Quota Watch was not closed".into())
}

struct Process(Handle);
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open_parent(pid: u32) -> R<(Process, PathBuf)> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid) };
    if h.is_null() {
        return Err("Original Quota Watch process is not available".into());
    }
    let process = Process(h);
    let mut b = vec![0u16; 32_768];
    let mut n = b.len() as u32;
    if unsafe { QueryFullProcessImageNameW(h, 0, b.as_mut_ptr(), &raw mut n) } == 0 {
        return Err("Cannot verify original Quota Watch process path".into());
    }
    let p = PathBuf::from(String::from_utf16(&b[..n as usize]).map_err(err)?)
        .canonicalize()
        .map_err(err)?;
    Ok((process, p))
}

fn replace(target: &Path, replacement: &Path, backup: &Path) -> R<()> {
    plain_file(target)?;
    plain_file(replacement)?;
    if backup.exists() {
        return Err("Update backup path already exists".into());
    }
    let t = wide(target);
    let r = wide(replacement);
    let b = wide(backup);
    if unsafe { ReplaceFileW(t.as_ptr(), r.as_ptr(), b.as_ptr(), 0, null(), null()) } == 0 {
        return Err(format!(
            "Atomic replacement failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn wait_child(mut c: Child, seconds: u64) -> R<()> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        if let Some(s) = c.try_wait().map_err(err)? {
            return if s.success() {
                Ok(())
            } else {
                Err(format!("Updated Quota Watch validation failed: {s}"))
            };
        }
        thread::sleep(Duration::from_millis(200));
    }
    let _ = c.kill();
    let _ = c.wait();
    Err("Updated Quota Watch validation timed out".into())
}

fn validate_new(target: &Path, expected: &str) -> R<()> {
    let c = Command::new(target)
        .args(["--update-identity", "quota-watch", "public", expected])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(err)?;
    wait_child(c, 15)
}

fn restart(target: &Path) -> R<()> {
    Command::new(target).spawn().map_err(err)?;
    Ok(())
}

fn restart_healthy(target: &Path, stage: &Path, sha: &str) -> R<()> {
    let mut c = Command::new(target)
        .arg("--update-health")
        .arg(stage)
        .spawn()
        .map_err(err)?;
    let expected = format!("{}:{sha}", c.id());
    let result = (|| -> R<()> {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if let Some(s) = c.try_wait().map_err(err)? {
                return Err(format!("Updated Quota Watch stopped during startup: {s}"));
            }
            if fs::read_to_string(stage.join(HEALTH)).ok().as_deref() == Some(&expected) {
                thread::sleep(Duration::from_millis(400));
                if c.try_wait().map_err(err)?.is_none() {
                    return Ok(());
                }
                return Err("Updated Quota Watch exited after startup handshake".into());
            }
            thread::sleep(Duration::from_millis(200));
        }
        Err("Updated Quota Watch did not acknowledge healthy startup".into())
    })();
    if result.is_err() && c.try_wait().ok().flatten().is_none() {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

pub fn validate_health_stage(raw_stage: &Path) -> R<PathBuf> {
    let stage = policy::private_path(raw_stage)?;
    let exe = policy::private_path(&std::env::current_exe().map_err(err)?)?;
    if !supported_name(&exe)
        || !valid_stage(&stage, VERSION)
        || exe.parent() != stage.parent()
        || stage.join(REPLACEMENT).exists()
    {
        return Err("Invalid update health stage".into());
    }
    let sha = sha256_hex(&limited(&exe)?)?;
    if fs::read_to_string(stage.join(READY)).ok().as_deref() != Some(&sha)
        || !stage.join(BACKUP).is_file()
    {
        return Err("Health stage does not match this exact update".into());
    }
    Ok(stage)
}

pub fn report_health(stage: &Path) -> R<()> {
    let exe = policy::private_path(&std::env::current_exe().map_err(err)?)?;
    let sha = sha256_hex(&limited(&exe)?)?;
    write_new(
        &stage.join(HEALTH),
        format!("{}:{sha}", std::process::id()).as_bytes(),
    )
}

pub fn apply_cli(args: &[String]) -> R<()> {
    let result = apply_inner(args);
    if let Err(e) = &result
        && let Ok(exe) = std::env::current_exe()
            .map_err(err)
            .and_then(|p| policy::private_path(&p))
        && exe.file_name().and_then(|n| n.to_str()) == Some(HELPER)
        && let (Some(stage), Some(ver)) = (exe.parent(), args.get(3))
        && valid_stage(stage, ver)
        && version(ver).is_ok()
    {
        let _ = write_new(&stage.join("update-error.txt"), e.as_bytes());
    }
    result
}

fn apply_inner(args: &[String]) -> R<()> {
    if args.len() != 4 || args.get(1).map(String::as_str) != Some("--apply-update") {
        return Err("Invalid Quota Watch updater invocation".into());
    }
    let pid = args[2]
        .parse::<u32>()
        .map_err(|_| "Invalid original process")?;
    let expected = &args[3];
    if version(expected)? <= version(VERSION)? {
        return Err("Update downgrade rejected".into());
    }
    let helper = policy::private_path(&std::env::current_exe().map_err(err)?)?;
    if helper.file_name().and_then(|x| x.to_str()) != Some(HELPER) {
        return Err("Updater must be the staged Quota Watch helper".into());
    }
    let stage = helper.parent().ok_or("Missing update stage")?;
    if !valid_stage(stage, expected) {
        return Err("Unexpected update stage".into());
    }
    let (parent, target) = open_parent(pid)?;
    let target = policy::private_path(&target)?;
    if !supported_name(&target) || target.parent() != stage.parent() {
        return Err("Original process is not the Quota Watch installation beside this stage".into());
    }
    let old_sha = sha256_hex(&limited(&target)?)?;
    if sha256_hex(&limited(&helper)?)? != old_sha {
        return Err("Helper must be copied from the running Quota Watch executable".into());
    }
    let offer = latest()?.ok_or("No newer stable release")?;
    if offer.version != *expected {
        return Err("Release changed before restart".into());
    }
    let replacement = policy::private_path(&stage.join(REPLACEMENT))?;
    verify_payload(&offer, &limited(&replacement)?)?;
    let target_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("quota-watch.exe");
    let journal = format!(
        "{{\n  \"product\": \"quota-watch\",\n  \"edition\": \"public\",\n  \"from\": \"{VERSION}\",\n  \"to\": \"{expected}\",\n  \"old_sha256\": \"{old_sha}\",\n  \"new_sha256\": \"{}\",\n  \"target\": \"{target_name}\"\n}}\n",
        offer.sha256
    );
    write_new(&stage.join("update-journal.json"), journal.as_bytes())?;
    write_new(&stage.join(READY), offer.sha256.as_bytes())?;
    if unsafe { WaitForSingleObject(parent.0, 60_000) } != WAIT_OBJECT_0 {
        return Err("Original Quota Watch did not exit; update not applied".into());
    }
    let backup = stage.join(BACKUP);
    let result = (|| -> R<()> {
        policy::private_path(&target)?;
        if sha256_hex(&limited(&target)?)? != old_sha {
            return Err("Original Quota Watch changed while waiting".into());
        }
        policy::private_path(&replacement)?;
        verify_payload(&offer, &limited(&replacement)?)?;
        replace(&target, &replacement, &backup)?;
        write_new(&stage.join("swapped.sha256"), offer.sha256.as_bytes())?;
        if sha256_hex(&limited(&target)?)? != offer.sha256
            || sha256_hex(&limited(&backup)?)? != old_sha
        {
            return Err("Post-install hash mismatch".into());
        }
        validate_new(&target, expected)?;
        restart_healthy(&target, stage, &offer.sha256)?;
        let _ = write_new(&stage.join("installed.sha256"), offer.sha256.as_bytes());
        Ok(())
    })();
    if let Err(e) = result {
        let mut message = e;
        let backup_ok = backup.is_file()
            && limited(&backup)
                .and_then(|b| sha256_hex(&b))
                .is_ok_and(|h| h == old_sha);
        if backup_ok {
            if !target.exists() {
                if let Err(x) = fs::rename(&backup, &target) {
                    message = format!("{message}; rollback failed: {x}");
                }
            } else if limited(&target)
                .and_then(|b| sha256_hex(&b))
                .is_ok_and(|h| h != old_sha)
                && let Err(x) = replace(&target, &backup, &stage.join("failed.exe"))
            {
                message = format!("{message}; rollback failed: {x}");
            }
        }
        if limited(&target)
            .and_then(|b| sha256_hex(&b))
            .is_ok_and(|h| h == old_sha)
        {
            if let Err(x) = restart(&target) {
                message = format!("{message}; previous executable restored but restart failed: {x}");
            }
        } else {
            message = format!(
                "{message}; automatic rollback could not verify previous executable, see durable update journal"
            );
        }
        let _ = write_new(&stage.join("update-error.txt"), message.as_bytes());
        return Err(message);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_names_and_atomic_swap_with_rollback() {
        assert!(valid_stage(
            Path::new(".quota-watch-update-v0.2.1-123"),
            "0.2.1"
        ));
        assert!(!valid_stage(
            Path::new(".quota-watch-update-v0.2.1-evil"),
            "0.2.1"
        ));
        assert!(supported_name(Path::new(r"C:\app\quota-watch.exe")));
        assert!(supported_name(Path::new(r"C:\app\Quota Watch.exe")));
        assert!(supported_name(Path::new(
            r"C:\app\Quota-Watch-Windows-x64.exe"
        )));
        assert!(!supported_name(Path::new(r"C:\app\custom.exe")));

        let dir = std::env::temp_dir().join(format!(
            "qw-update-fixture-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        fs::create_dir(&dir).unwrap();
        let target = dir.join("old.txt");
        let replacement = dir.join("new.txt");
        let backup = dir.join("backup.txt");
        let failed = dir.join("failed.txt");
        write_new(&target, b"old").unwrap();
        write_new(&replacement, b"new").unwrap();
        replace(&target, &replacement, &backup).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        replace(&target, &backup, &failed).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(fs::read(&failed).unwrap(), b"new");
        for p in [target, failed] {
            fs::remove_file(p).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}
