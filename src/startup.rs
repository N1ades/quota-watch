use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

const SYNCHRONIZE: u32 = 0x0010_0000;
const WAIT_TIMEOUT: u32 = 258;
const HKEY_CURRENT_USER: isize = -2147483647_i32 as isize; // 0x80000001
const KEY_READ: u32 = 0x20019;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "QuotaWatch";

type Handle = *mut c_void;

#[repr(C)]
struct SystemTimeWin {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
}

#[repr(C)]
struct TimeZoneInfo {
    bias: i32,
    standard_name: [u16; 32],
    standard_date: SystemTimeWin,
    standard_bias: i32,
    daylight_name: [u16; 32],
    daylight_date: SystemTimeWin,
    daylight_bias: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn GetTimeZoneInformation(info: *mut TimeZoneInfo) -> u32;
    fn GetCurrentProcess() -> Handle;
    fn SetProcessWorkingSetSize(process: Handle, min: usize, max: usize) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(
        key: isize,
        subkey: *const u16,
        options: u32,
        access: u32,
        result: *mut isize,
    ) -> i32;
    fn RegCreateKeyExW(
        key: isize,
        subkey: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        access: u32,
        security: *const c_void,
        result: *mut isize,
        disposition: *mut u32,
    ) -> i32;
    fn RegQueryValueExW(
        key: isize,
        name: *const u16,
        reserved: *const u32,
        ty: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        key: isize,
        name: *const u16,
        reserved: u32,
        ty: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub struct ProcessWatch(OwnedHandle);

impl ProcessWatch {
    pub fn for_pid(pid: u32) -> io::Result<Self> {
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    pub fn exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) != WAIT_TIMEOUT }
    }
}

pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    ProcessWatch::for_pid(pid).is_ok_and(|w| !w.exited())
}

/// Hints Windows to move cold startup/UI pages out of the process working set.
pub fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Returns local UTC offset in seconds (e.g. +10800 for UTC+3).
pub fn local_utc_offset_secs() -> i64 {
    let mut info: TimeZoneInfo = unsafe { std::mem::zeroed() };
    let mode = unsafe { GetTimeZoneInformation(&mut info) };
    let bias_mins = match mode {
        1 => info.bias + info.standard_bias,
        2 => info.bias + info.daylight_bias,
        _ => info.bias,
    };
    -(bias_mins as i64) * 60
}

fn expected_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(format!("\"{}\" --background", exe.display()))
}

pub fn status() -> Result<bool, String> {
    let subkey = wide(RUN_SUBKEY);
    let mut hkey: isize = 0;
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != 0 {
        return Ok(false);
    }
    struct KeyGuard(isize);
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
    let _guard = KeyGuard(hkey);
    let name = wide(VALUE_NAME);
    let mut ty = 0u32;
    let mut len = 0u32;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if rc != 0 || ty != REG_SZ || len < 2 {
        return Ok(false);
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2)];
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            buf.as_mut_ptr().cast::<u8>(),
            &mut len,
        )
    };
    if rc != 0 {
        return Ok(false);
    }
    let trimmed = buf
        .iter()
        .position(|&c| c == 0)
        .map_or(buf.as_slice(), |i| &buf[..i]);
    let value = String::from_utf16_lossy(trimmed);
    let expected = expected_command()?;
    Ok(value.eq_ignore_ascii_case(&expected))
}

pub fn register() -> Result<(), String> {
    let subkey = wide(RUN_SUBKEY);
    let mut hkey: isize = 0;
    let mut disp = 0u32;
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            &mut disp,
        )
    };
    if rc != 0 {
        return Err(format!("Registry open failed (error {rc})"));
    }
    let cmd = wide(&expected_command()?);
    let name = wide(VALUE_NAME);
    let rc = unsafe {
        RegSetValueExW(
            hkey,
            name.as_ptr(),
            0,
            REG_SZ,
            cmd.as_ptr().cast::<u8>(),
            (cmd.len() * 2) as u32,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    if rc != 0 {
        return Err(format!("Registry write failed (error {rc})"));
    }
    Ok(())
}

pub fn unregister() -> Result<(), String> {
    let subkey = wide(RUN_SUBKEY);
    let mut hkey: isize = 0;
    let rc =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) };
    if rc != 0 {
        return Ok(());
    }
    let name = wide(VALUE_NAME);
    let rc = unsafe { RegDeleteValueW(hkey, name.as_ptr()) };
    unsafe {
        RegCloseKey(hkey);
    }
    // ERROR_FILE_NOT_FOUND (2) is fine — already unregistered.
    if rc != 0 && rc != 2 {
        return Err(format!("Registry delete failed (error {rc})"));
    }
    Ok(())
}
