const NAMES: [&str; 7] = [
    "Dark", "Light", "Violet", "Rose", "Ocean", "Forest", "Custom",
];

const PRESETS: [[u32; 4]; 6] = [
    [0x000000, 0x0c0c0c, 0xffffff, 0xffffff],
    [0xf2f3f5, 0xffffff, 0x20232b, 0x4959aa],
    [0x140e21, 0x21172f, 0xf2eaff, 0xb89aff],
    [0x211018, 0x321a26, 0xffeaf2, 0xff9ac4],
    [0x0b1724, 0x14283b, 0xe6f4ff, 0x73caff],
    [0x0d1c16, 0x192e24, 0xe8fff0, 0x89dbac],
];

/// Contrasting secondary accent used for "Family" spend so it stays immediately
/// distinct from "You" (primary accent) on every preset, including monochrome Dark.
const FAMILY_PRESETS: [u32; 6] = [
    0xff9f5a, // Dark: warm amber against white
    0xd9683f, // Light: burnt coral against indigo
    0xffa873, // Violet: warm peach against lavender
    0x7fd4ff, // Rose: sky cyan against pink
    0xffa86b, // Ocean: warm amber against sky blue
    0xffa86b, // Forest: warm amber against mint
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub index: u8,
    /// Background, panel, text and accent as 0xRRGGBB.
    pub custom: [u32; 4],
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            index: 0,
            custom: PRESETS[0],
        }
    }
}

impl Theme {
    pub fn palette(self) -> [u32; 4] {
        match self.index {
            6 => self.custom,
            i => PRESETS.get(i as usize).copied().unwrap_or(PRESETS[0]),
        }
    }

    pub fn family_accent(self) -> u32 {
        match self.index {
            6 => complementary_accent(self.custom[1], self.custom[3]),
            i => FAMILY_PRESETS
                .get(i as usize)
                .copied()
                .unwrap_or(FAMILY_PRESETS[0]),
        }
    }

    pub fn name(self) -> &'static str {
        NAMES.get(self.index as usize).copied().unwrap_or(NAMES[0])
    }
}

fn complementary_accent(panel: u32, accent: u32) -> u32 {
    let r = ((accent >> 16) & 255) as f32 / 255.;
    let g = ((accent >> 8) & 255) as f32 / 255.;
    let b = (accent & 255) as f32 / 255.;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let panel_luma = (0.2126 * ((panel >> 16) & 255) as f32
        + 0.7152 * ((panel >> 8) & 255) as f32
        + 0.0722 * (panel & 255) as f32)
        / 255.;
    let dark_panel = panel_luma < 0.5;
    if d < 0.12 {
        return if dark_panel { 0xff9f5a } else { 0xd9683f };
    }
    let hue = if (max - r).abs() < 1e-6 {
        ((g - b) / d).rem_euclid(6.)
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    let h = (hue * 60. + 155.).rem_euclid(360.);
    let s = 0.78_f32;
    let l = if dark_panel { 0.68_f32 } else { 0.46_f32 };
    hsl_to_rgb(h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> u32 {
    let c = (1. - (2. * l - 1.).abs()) * s;
    let x = c * (1. - ((h / 60.) % 2. - 1.).abs());
    let m = l - c / 2.;
    let (r, g, b) = match h as i32 {
        0..=59 => (c, x, 0.),
        60..=119 => (x, c, 0.),
        120..=179 => (0., c, x),
        180..=239 => (0., x, c),
        240..=299 => (x, 0., c),
        _ => (c, 0., x),
    };
    let to_u8 = |v: f32| ((v + m).clamp(0., 1.) * 255.).round() as u32;
    (to_u8(r) << 16) | (to_u8(g) << 8) | to_u8(b)
}
