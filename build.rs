use liquid_glass_win_build::{ResourceBuilder, STANDARD_ICON_SIZES, WinResourceConfig};

/// Matches Quota Watch's obsidian Liquid Glass brand mark with twin split quota bars.
fn sample_quota_icon(x: f64, y: f64) -> Option<[u8; 3]> {
    // Smooth squircle tile silhouette
    let corner = (x.abs() - 0.58).max(0.0).hypot((y.abs() - 0.58).max(0.0));
    if corner > 0.36 {
        return None;
    }
    // Subtle top-left Liquid Glass specular gradient on deep obsidian body
    let sheen = (1.0 - ((x + 0.55).hypot(y + 0.55) / 2.2)).clamp(0.0, 1.0);
    let mut rgb = [
        (14.0 + 22.0 * sheen) as u8,
        (18.0 + 30.0 * sheen) as u8,
        (28.0 + 44.0 * sheen) as u8,
    ];
    // Luminous outer Liquid Glass squircle rim
    if corner > 0.25 {
        let rim_hi = (0.55 + 0.45 * (-x - y).clamp(-1.0, 1.0)).clamp(0.35, 1.0);
        rgb = [
            (95.0 + 75.0 * rim_hi) as u8,
            (168.0 + 68.0 * rim_hi) as u8,
            (235.0 + 20.0 * rim_hi) as u8,
        ];
    }
    // Top split bar (5h quota: sky-blue = you, warm coral = family)
    if x.abs() < 0.56 && (y + 0.22).abs() < 0.145 {
        rgb = if x < 0.08 {
            [120, 195, 255]
        } else if x < 0.16 {
            [18, 24, 36]
        } else {
            [255, 159, 90]
        };
    }
    // Bottom split bar (weekly quota: sky-blue = you, warm coral = family)
    if x.abs() < 0.56 && (y - 0.22).abs() < 0.145 {
        rgb = if x < 0.24 {
            [120, 195, 255]
        } else if x < 0.32 {
            [18, 24, 36]
        } else {
            [255, 159, 90]
        };
    }
    Some(rgb)
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");

    let cfg = WinResourceConfig::new("quota-watch", "Nyades.QuotaWatch")
        .with_default_delayloads()
        .with_extra_delayload("winhttp.dll");
    let mut builder = ResourceBuilder::new();
    builder.add_icon_group(1, &STANDARD_ICON_SIZES, sample_quota_icon);
    builder
        .emit_for_bin(&cfg)
        .expect("emit Windows resources for quota-watch");
}
