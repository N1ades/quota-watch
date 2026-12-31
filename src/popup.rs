//! Instant (< 25 ms) Apple Liquid Glass 2026 system tray right-click menu (`--menu-child`)
//! powered by `liquid_glass_win::popup`.

use crate::startup;
use crate::theme::Theme;
use liquid_glass_win::popup::{PopupIcon, PopupItem, PopupSpec, RowTone, run_popup};
use std::io::{Read, Write};

pub const WIDTH: u32 = 264;
pub const HEIGHT: u32 = 239;
pub const TITLE: &str = "Quota Watch — Tray";
pub const STARTUP_CHANGED: u8 = b'S';

const CLASS_NAME: &str = "Nyades.QuotaWatch.TrayMenu";
const TOGGLE_STARTUP_ID: i32 = 100;

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Dismiss = 0,
    Open = 10,
    Quit = 11,
    CheckUpdate = 12,
    Refresh = 13,
}

impl Action {
    fn from_id(id: i32) -> Self {
        match id {
            10 => Self::Open,
            11 => Self::Quit,
            12 => Self::CheckUpdate,
            13 => Self::Refresh,
            _ => Self::Dismiss,
        }
    }
}

/// Builds the declarative Acrylic Liquid Glass tray popup specification for Quota Watch.
pub fn build_spec(theme: Theme, badge: &str, startup_on: bool) -> PopupSpec {
    let pill = if badge.is_empty() {
        format!("v{}", crate::updater::VERSION)
    } else {
        badge.to_owned()
    };
    PopupSpec {
        class_name: CLASS_NAME.to_owned(),
        title: TITLE.to_owned(),
        heading: "Quota Watch".to_owned(),
        badge: pill,
        width_dip: WIDTH,
        theme,
        items: vec![
            PopupItem::ActionRow {
                id: Action::Open as i32,
                label: "Open Quota Watch".to_owned(),
                right_label: None,
                icon: PopupIcon::Window,
                tone: RowTone::Normal,
            },
            PopupItem::ToggleRow {
                id: TOGGLE_STARTUP_ID,
                label: "Start with Windows".to_owned(),
                icon: PopupIcon::Bolt,
                checked: startup_on,
                keep_open: true,
            },
            PopupItem::ActionRow {
                id: Action::Refresh as i32,
                label: "Refresh now".to_owned(),
                right_label: None,
                icon: PopupIcon::Refresh,
                tone: RowTone::Normal,
            },
            PopupItem::ActionRow {
                id: Action::CheckUpdate as i32,
                label: "Check for updates".to_owned(),
                right_label: None,
                icon: PopupIcon::Update,
                tone: RowTone::Normal,
            },
            PopupItem::Separator,
            PopupItem::ActionRow {
                id: Action::Quit as i32,
                label: "Quit Quota Watch".to_owned(),
                right_label: None,
                icon: PopupIcon::Quit,
                tone: RowTone::Danger,
            },
        ],
    }
}

pub fn run_child() -> Result<Action, String> {
    let mut words = [[0u8; 4]; 5];
    std::io::stdin()
        .read_exact(words.as_flattened_mut())
        .map_err(|e| e.to_string())?;
    let [pid, x, y, dpi, badge_len] = words.map(u32::from_le_bytes);
    let mut badge_buf = vec![0u8; (badge_len as usize).min(64)];
    if !badge_buf.is_empty() {
        std::io::stdin()
            .read_exact(&mut badge_buf)
            .map_err(|e| e.to_string())?;
    }
    let badge = String::from_utf8(badge_buf).unwrap_or_default();
    let parent = startup::ProcessWatch::for_pid(pid).map_err(|e| e.to_string())?;
    let theme = crate::config::Settings::load().theme;
    let startup_on = startup::status().unwrap_or(false);
    let spec = build_spec(theme, &badge, startup_on);
    let scale = dpi.clamp(48, 384) as f32 / 96.0;

    let chosen = run_popup(
        spec,
        [x as i32, y as i32],
        scale,
        || parent.exited(),
        |id, next_checked| {
            if id != TOGGLE_STARTUP_ID {
                return false;
            }
            let res = if next_checked {
                startup::register()
            } else {
                startup::unregister()
            };
            if res.is_ok() {
                let mut out = std::io::stdout();
                let _ = out.write_all(&[STARTUP_CHANGED]);
                let _ = out.flush();
                true
            } else {
                false
            }
        },
    )
    .map_err(|e| e.to_string())?;

    Ok(chosen.map_or(Action::Dismiss, Action::from_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_height_matches_constant() {
        let spec = build_spec(Theme::default(), "94% · 88%", true);
        assert_eq!(spec.logical_height(), HEIGHT);
    }
}
