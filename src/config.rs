use crate::theme::{IniKeyStyle, Theme, persist};
use std::{fs, io, path::PathBuf};

pub use liquid_glass_win::theme::{UI_SCALE_MAX, UI_SCALE_MIN, step_ui_scale};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelGroup {
    Gemini = 0,
    ThirdParty = 1,
}

impl ModelGroup {
    pub fn key(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::ThirdParty => "3p",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Gemini => "Gemini",
            Self::ThirdParty => "Claude/GPT",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "gemini" => Some(Self::Gemini),
            "3p" => Some(Self::ThirdParty),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartRange {
    FiveHours = 0,
    Day = 1,
    Week = 2,
}

impl ChartRange {
    pub const ALL: [Self; 3] = [Self::FiveHours, Self::Day, Self::Week];

    pub fn label(self) -> &'static str {
        match self {
            Self::FiveHours => "5h",
            Self::Day => "24h",
            Self::Week => "7d",
        }
    }

    pub fn key(self) -> &'static str {
        self.label()
    }

    pub fn seconds(self) -> i64 {
        match self {
            Self::FiveHours => 5 * 3600,
            Self::Day => 24 * 3600,
            Self::Week => 7 * 24 * 3600,
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "5h" => Some(Self::FiveHours),
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartMode {
    Quota = 0,
    Context = 1,
}

impl ChartMode {
    pub const ALL: [Self; 2] = [Self::Quota, Self::Context];

    pub fn key(self) -> &'static str {
        match self {
            Self::Quota => "quota",
            Self::Context => "context",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "quota" => Some(Self::Quota),
            "context" => Some(Self::Context),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatSort {
    Chat = 0,
    Ctx = 1,
    Time = 2,
    Steps = 3,
    Fresh = 4,
    Cache = 5,
    Out = 6,
    Img = 7,
    Miss = 8,
    Share = 9,
}

impl ChatSort {
    pub fn key(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Ctx => "ctx",
            Self::Time => "time",
            Self::Steps => "steps",
            Self::Fresh => "fresh",
            Self::Cache => "cache",
            Self::Out => "out",
            Self::Img => "img",
            Self::Miss => "miss",
            Self::Share => "share",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Some(match s {
            "chat" => Self::Chat,
            "ctx" => Self::Ctx,
            "time" => Self::Time,
            "steps" => Self::Steps,
            "fresh" => Self::Fresh,
            "cache" => Self::Cache,
            "out" => Self::Out,
            "img" => Self::Img,
            "miss" => Self::Miss,
            "share" => Self::Share,
            _ => return None,
        })
    }

    pub fn default_asc(self) -> bool {
        matches!(self, Self::Chat)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub theme: Theme,
    pub poll_secs: u16,
    pub grace_secs: u16,
    pub group: ModelGroup,
    pub range: ChartRange,
    pub chart_mode: ChartMode,
    pub chat_sort: ChatSort,
    pub chat_sort_asc: bool,
    pub family_only: bool,
    pub ui_scale: u16,
    /// When true, closing the main window hides it to the system tray and keeps background tracking alive.
    pub close_to_tray: bool,
    /// When true, launching Quota Watch opens directly in the system tray without popping the main window.
    pub start_minimized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            poll_secs: 10,
            grace_secs: 30,
            group: ModelGroup::Gemini,
            range: ChartRange::FiveHours,
            chart_mode: ChartMode::Quota,
            chat_sort: ChatSort::Share,
            chat_sort_asc: false,
            family_only: false,
            ui_scale: 100,
            close_to_tray: true,
            start_minimized: false,
        }
    }
}

pub fn data_dir() -> io::Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("Quota Watch"))
        .ok_or_else(|| io::Error::other("LOCALAPPDATA is missing"))
}

fn settings_path() -> io::Result<PathBuf> {
    data_dir().map(|p| p.join("settings.ini"))
}

impl Settings {
    pub fn parse(data: &str) -> Self {
        let mut s = Self::default();
        for line in data.lines() {
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let k = key.trim();
            let v = val.trim();
            if persist::parse_ini_key(&mut s.theme, k, val) {
                continue;
            }
            match k {
                "poll_secs" => {
                    if let Ok(n) = v.parse::<u16>() {
                        s.poll_secs = n.clamp(5, 120);
                    }
                }
                "grace_secs" => {
                    if let Ok(n) = v.parse::<u16>() {
                        s.grace_secs = n.clamp(10, 120);
                    }
                }
                "group" => {
                    if let Some(g) = ModelGroup::from_key(v) {
                        s.group = g;
                    }
                }
                "range" => {
                    if let Some(r) = ChartRange::from_key(v) {
                        s.range = r;
                    }
                }
                "chart_mode" => {
                    if let Some(m) = ChartMode::from_key(v) {
                        s.chart_mode = m;
                    }
                }
                "chat_sort" => {
                    if let Some(cs) = ChatSort::from_key(v) {
                        s.chat_sort = cs;
                    }
                }
                "chat_sort_asc" => s.chat_sort_asc = v == "true" || v == "1",
                "family_only" => s.family_only = v == "true" || v == "1",
                "ui_scale" => {
                    if let Ok(n) = v.parse::<u16>() {
                        s.ui_scale = n.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
                    }
                }
                "close_to_tray" => s.close_to_tray = v == "true" || v == "1",
                "start_minimized" => s.start_minimized = v == "true" || v == "1",
                _ => {}
            }
        }
        s
    }

    pub fn load() -> Self {
        Self::read().unwrap_or_default()
    }

    pub fn read() -> io::Result<Self> {
        settings_path()
            .and_then(fs::read_to_string)
            .map(|s| Self::parse(&s))
    }

    pub fn encode(&self) -> String {
        let mut lines = persist::encode_ini_lines(&self.theme, IniKeyStyle::Standard);
        lines.push(format!("poll_secs={}", self.poll_secs));
        lines.push(format!("grace_secs={}", self.grace_secs));
        lines.push(format!("group={}", self.group.key()));
        lines.push(format!("range={}", self.range.key()));
        lines.push(format!("chart_mode={}", self.chart_mode.key()));
        lines.push(format!("chat_sort={}", self.chat_sort.key()));
        lines.push(format!("chat_sort_asc={}", self.chat_sort_asc));
        lines.push(format!("family_only={}", self.family_only));
        lines.push(format!("ui_scale={}", self.ui_scale));
        lines.push(format!("close_to_tray={}", self.close_to_tray));
        lines.push(format!("start_minimized={}", self.start_minimized));
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }

    pub fn save(&self) -> io::Result<()> {
        let dest = settings_path()?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = dest.with_extension("tmp");
        fs::write(&tmp, self.encode())?;
        fs::rename(tmp, dest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_clamps_ranges() {
        let s = Settings {
            theme: Theme {
                index: 6,
                hue_shift: 45,
                background_opacity: 35,
                background_blur: 80,
                glass_refraction: 88,
                glass_dispersion: 64,
                glass_depth: 70,
                live_desktop_refraction: false,
                reduce_motion: true,
                reduce_transparency: true,
                custom: [0x101010, 0x202020, 0xf0f0f0, 0x73caff],
                custom_ext: [0x141418, 0x262630, 0x5588ff, 0xffaa66],
                custom_ext_mask: 0b1101,
            },
            poll_secs: 25,
            grace_secs: 45,
            group: ModelGroup::ThirdParty,
            range: ChartRange::Week,
            chart_mode: ChartMode::Context,
            chat_sort: ChatSort::Miss,
            chat_sort_asc: true,
            family_only: true,
            ui_scale: 125,
            close_to_tray: false,
            start_minimized: true,
        };
        assert_eq!(Settings::parse(&s.encode()), s);
        let bad = Settings::parse(
            "poll_secs=1\ngrace_secs=999\ntheme=99\nui_scale=999\nhue_shift=999\nbg_opacity=250\nbg_blur=250\nglass_refraction=250\nglass_dispersion=250\nglass_depth=250\n",
        );
        assert_eq!(bad.poll_secs, 5);
        assert_eq!(bad.grace_secs, 120);
        assert_eq!(bad.theme.index, 0);
        assert_eq!(bad.theme.hue_shift, 180);
        assert_eq!(bad.theme.background_opacity, 100);
        assert_eq!(bad.theme.background_blur, 100);
        assert_eq!(bad.theme.glass_refraction, 100);
        assert_eq!(bad.theme.glass_dispersion, 100);
        assert_eq!(bad.theme.glass_depth, 100);
        assert_eq!(bad.ui_scale, UI_SCALE_MAX);
    }
}
