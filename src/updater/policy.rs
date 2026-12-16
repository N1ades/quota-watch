//! Installation path and process-privilege policy for portable self-updates.
//! Requires a non-elevated session and a privately owned local folder inside the
//! user profile with no reparse points or shared-write ACL entries.

use super::VERSION;
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;

type R<T> = Result<T, String>;
type Handle = *mut c_void;
type Psid = *mut c_void;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_USER_CLASS: u32 = 1;
const TOKEN_ELEVATION_CLASS: u32 = 20;
const SE_FILE_OBJECT: u32 = 1;
const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const DRIVE_FIXED: u32 = 3;
const INHERIT_ONLY_ACE: u8 = 0x08;
const WIN_LOCAL_SYSTEM_SID: u32 = 22;
const WIN_BUILTIN_ADMINS_SID: u32 = 26;

#[repr(C)]
struct TokenElevation {
    token_is_elevated: u32,
}

#[repr(C)]
struct SidAndAttributes {
    sid: Psid,
    attributes: u32,
}

#[repr(C)]
struct TokenUser {
    user: SidAndAttributes,
}

#[repr(C)]
struct Acl {
    acl_revision: u8,
    sbz1: u8,
    acl_size: u16,
    ace_count: u16,
    sbz2: u16,
}

#[repr(C)]
struct AceHeader {
    ace_type: u8,
    ace_flags: u8,
    ace_size: u16,
}

#[repr(C)]
struct AccessAllowedAce {
    header: AceHeader,
    mask: u32,
    sid_start: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn CloseHandle(h: Handle) -> i32;
    fn LocalFree(mem: *mut c_void) -> *mut c_void;
    fn GetDriveTypeW(root: *const u16) -> u32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(
        token: Handle,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret_len: *mut u32,
    ) -> i32;
    fn GetNamedSecurityInfoW(
        object_name: *const u16,
        object_type: u32,
        sec_info: u32,
        owner: *mut Psid,
        group: *mut Psid,
        dacl: *mut *mut Acl,
        sacl: *mut *mut Acl,
        sd: *mut *mut c_void,
    ) -> u32;
    fn IsValidSid(sid: Psid) -> i32;
    fn EqualSid(sid1: Psid, sid2: Psid) -> i32;
    fn IsWellKnownSid(sid: Psid, well_known: u32) -> i32;
    fn GetAce(acl: *const Acl, index: u32, ace: *mut *mut c_void) -> i32;
}

#[link(name = "userenv")]
unsafe extern "system" {
    fn GetUserProfileDirectoryW(token: Handle, buf: *mut u16, size: *mut u32) -> i32;
}

struct Token(Handle);
impl Drop for Token {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Descriptor(*mut c_void);
impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(self.0);
        }
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn token() -> R<Token> {
    let mut h: Handle = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut h) } == 0
        || h.is_null()
    {
        return Err("Cannot verify Windows user token".into());
    }
    let t = Token(h);
    let mut e = TokenElevation {
        token_is_elevated: 0,
    };
    let mut n = 0u32;
    if unsafe {
        GetTokenInformation(
            t.0,
            TOKEN_ELEVATION_CLASS,
            (&raw mut e).cast(),
            size_of::<TokenElevation>() as u32,
            &raw mut n,
        )
    } == 0
        || e.token_is_elevated != 0
    {
        return Err("Automatic updates require a non-elevated Windows session".into());
    }
    Ok(t)
}

fn user_profile(token: &Token) -> R<PathBuf> {
    let mut b = vec![0u16; 32_768];
    let mut n = b.len() as u32;
    if unsafe { GetUserProfileDirectoryW(token.0, b.as_mut_ptr(), &raw mut n) } == 0 {
        return Err("Cannot verify local Windows user profile".into());
    }
    let end = b
        .iter()
        .position(|&x| x == 0)
        .ok_or("Invalid Windows profile")?;
    PathBuf::from(String::from_utf16(&b[..end]).map_err(err)?)
        .canonicalize()
        .map_err(err)
}

fn private_acl(p: &Path, user: Psid) -> R<()> {
    let mut owner: Psid = null_mut();
    let mut dacl: *mut Acl = null_mut();
    let mut raw: *mut c_void = null_mut();
    let w = wide(p);
    let s = unsafe {
        GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            null_mut(),
            &raw mut dacl,
            null_mut(),
            &raw mut raw,
        )
    };
    if s != 0 || raw.is_null() {
        return Err("Cannot verify installation permissions".into());
    }
    let _descriptor = Descriptor(raw);
    let trusted = |sid: Psid| unsafe {
        !sid.is_null()
            && IsValidSid(sid) != 0
            && (EqualSid(sid, user) != 0
                || IsWellKnownSid(sid, WIN_LOCAL_SYSTEM_SID) != 0
                || IsWellKnownSid(sid, WIN_BUILTIN_ADMINS_SID) != 0)
    };
    if !trusted(owner) || dacl.is_null() {
        return Err("Install folder is not privately owned".into());
    }
    const WRITES: u32 =
        0x4000_0000 | 0x1000_0000 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 | 2 | 4 | 16 | 64 | 256;
    let count = u32::from(unsafe { (*dacl).ace_count });
    for i in 0..count {
        let mut ace = null_mut();
        if unsafe { GetAce(dacl, i, &raw mut ace) } == 0 || ace.is_null() {
            return Err("Cannot verify installation ACL".into());
        }
        let h = unsafe { &*ace.cast::<AceHeader>() };
        if h.ace_flags & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        match h.ace_type {
            0 => {
                if usize::from(h.ace_size) < size_of::<AccessAllowedAce>() {
                    return Err("Invalid installation ACL".into());
                }
                let a = unsafe { &*ace.cast::<AccessAllowedAce>() };
                let sid = (&raw const a.sid_start).cast_mut().cast();
                if a.mask & WRITES != 0 && !trusted(sid) {
                    return Err("Shared writable installation folders cannot be updated".into());
                }
            }
            1 | 6 | 10 | 12 => {}
            _ => return Err("Unsupported installation permissions; install manually".into()),
        }
    }
    Ok(())
}

pub fn private_path(p: &Path) -> R<PathBuf> {
    let t = token()?;
    let profile = user_profile(&t)?;
    let p = p.canonicalize().map_err(err)?;
    let drive = match p.components().next() {
        Some(Component::Prefix(pref)) => match pref.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => d,
            _ => return Err("Network or unsupported installation path".into()),
        },
        _ => return Err("Expected local installation path".into()),
    };
    let root = wide(Path::new(&format!("{}:\\", drive as char)));
    if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED
        || p == profile
        || !p.starts_with(&profile)
    {
        return Err(
            "Automatic updates require a private local folder inside your Windows profile".into(),
        );
    }
    let mut bytes = 0u32;
    unsafe {
        let _ = GetTokenInformation(t.0, TOKEN_USER_CLASS, null_mut(), 0, &raw mut bytes);
    }
    if bytes == 0 || bytes > 65_536 {
        return Err("Cannot verify Windows user identity".into());
    }
    let mut buf = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            t.0,
            TOKEN_USER_CLASS,
            buf.as_mut_ptr().cast(),
            bytes,
            &raw mut bytes,
        )
    } == 0
    {
        return Err("Cannot verify Windows user identity".into());
    }
    let user = unsafe { (*buf.as_ptr().cast::<TokenUser>()).user.sid };
    for a in p.ancestors() {
        if !a.starts_with(&profile) {
            break;
        }
        let m = std::fs::symlink_metadata(a).map_err(err)?;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("Reparse-point installation path is unsupported".into());
        }
        private_acl(a, user)?;
    }
    Ok(p)
}

pub fn identity(args: &[String]) -> bool {
    args.len() == 5
        && args.get(1).map(String::as_str) == Some("--update-identity")
        && args.get(2).map(String::as_str) == Some("quota-watch")
        && args.get(3).map(String::as_str) == Some("public")
        && args.get(4).map(String::as_str) == Some(VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_requires_product_edition_and_version() {
        let make = |product: &str, edition: &str, version: &str| {
            ["app", "--update-identity", product, edition, version].map(str::to_string)
        };
        assert!(identity(&make("quota-watch", "public", VERSION)));
        assert!(!identity(&make("quota-watch", "private", VERSION)));
        assert!(!identity(&make("other", "public", VERSION)));
        assert!(!identity(&make("quota-watch", "public", "999.0.0")));
    }
}
