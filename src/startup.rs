//! Windows startup registration, parent process watchdog, working-set trim, and local timezone
//! utilities delegated to `liquid_glass_win::tray::startup`.

use liquid_glass_win::tray::startup as lg_startup;

pub use lg_startup::{ProcessWatch, local_utc_offset_secs, trim_working_set};

const STARTUP: lg_startup::StartupRegistry<'static> =
    lg_startup::StartupRegistry::new("QuotaWatch", "--background");

pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    ProcessWatch::for_pid(pid).is_ok_and(|w| !w.exited())
}

pub fn status() -> Result<bool, String> {
    STARTUP.status().map_err(|e| e.to_string())
}

pub fn register() -> Result<(), String> {
    STARTUP.register().map_err(|e| e.to_string())
}

pub fn unregister() -> Result<(), String> {
    STARTUP.unregister().map_err(|e| e.to_string())
}
