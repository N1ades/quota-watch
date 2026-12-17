use std::{env, fs, path::PathBuf};

fn word(v: &mut Vec<u8>, n: u16) {
    v.extend(n.to_le_bytes());
}
fn dword(v: &mut Vec<u8>, n: u32) {
    v.extend(n.to_le_bytes());
}
fn align(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}
fn resource(out: &mut Vec<u8>, ty: u16, id: u16, data: &[u8]) {
    align(out);
    dword(out, data.len() as u32);
    dword(out, 32);
    for n in [0xffff, ty, 0xffff, id] {
        word(out, n);
    }
    dword(out, 0);
    word(out, 0);
    word(out, 0);
    dword(out, 0);
    dword(out, 0);
    out.extend(data);
    align(out);
}

// Generate the executable and tray icons together so 16px..64px notification
// icons remain crisp across 100%-200% Windows 11 DPI scaling.
// Matches Quota Watch's obsidian Liquid Glass brand mark with twin split quota bars.
fn quota_icon(size: usize) -> Vec<u8> {
    let mut dib = Vec::new();
    for n in [40, size as u32, 2 * size as u32] {
        dword(&mut dib, n);
    }
    word(&mut dib, 1);
    word(&mut dib, 32);
    for n in [0, (size * size * 4) as u32, 0, 0, 0, 0] {
        dword(&mut dib, n);
    }
    for row in (0..size).rev() {
        for col in 0..size {
            let mut sum = [0u32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = (col as f64 + (sx as f64 + 0.5) / 4.) / size as f64 * 2. - 1.;
                    let y = (row as f64 + (sy as f64 + 0.5) / 4.) / size as f64 * 2. - 1.;
                    // Smooth squircle tile silhouette
                    let corner = (x.abs() - 0.58).max(0.).hypot((y.abs() - 0.58).max(0.));
                    if corner > 0.36 {
                        continue;
                    }
                    // Subtle top-left Liquid Glass specular gradient on deep obsidian body
                    let sheen = (1.0 - ((x + 0.55).hypot(y + 0.55) / 2.2)).clamp(0.0, 1.0);
                    let mut rgb = [
                        (14.0 + 22.0 * sheen) as u32,
                        (18.0 + 30.0 * sheen) as u32,
                        (28.0 + 44.0 * sheen) as u32,
                    ];
                    // Luminous outer Liquid Glass squircle rim
                    if corner > 0.25 {
                        let rim_hi = (0.55 + 0.45 * (-x - y).clamp(-1.0, 1.0)).clamp(0.35, 1.0);
                        rgb = [
                            (95.0 + 75.0 * rim_hi) as u32,
                            (168.0 + 68.0 * rim_hi) as u32,
                            (235.0 + 20.0 * rim_hi) as u32,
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
                    sum[0] += rgb[2];
                    sum[1] += rgb[1];
                    sum[2] += rgb[0];
                    sum[3] += 1;
                }
            }
            let n = sum[3].max(1);
            dib.extend([
                (sum[0] / n) as u8,
                (sum[1] / n) as u8,
                (sum[2] / n) as u8,
                (sum[3] * 255 / 16) as u8,
            ]);
        }
    }
    dib.resize(dib.len() + size.div_ceil(32) * 4 * size, 0);
    dib
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    let mut res = Vec::new();
    resource(&mut res, 0, 0, &[]);
    let sizes = [16, 24, 32, 48, 64];
    let mut icons = Vec::new();
    word(&mut icons, 0);
    word(&mut icons, 1);
    word(&mut icons, sizes.len() as u16);
    for (i, size) in sizes.into_iter().enumerate() {
        let id = (i + 1) as u16;
        let dib = quota_icon(size);
        resource(&mut res, 3, id, &dib);
        icons.extend([size as u8, size as u8, 0, 0]);
        word(&mut icons, 1);
        word(&mut icons, 32);
        dword(&mut icons, dib.len() as u32);
        word(&mut icons, id);
    }
    resource(&mut res, 14, 1, &icons);
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.3.5".into());
    let manifest = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<assemblyIdentity name="Nyades.QuotaWatch" version="{pkg_ver}.0" type="win32" processorArchitecture="amd64"/>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings><dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware><dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness><heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType></windowsSettings></application>
</assembly>"#
    );
    resource(&mut res, 24, 1, manifest.as_bytes());
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("quota-watch.res");
    fs::write(&path, res).unwrap();
    println!("cargo:rustc-link-arg-bin=quota-watch={}", path.display());
    println!("cargo:rustc-link-arg-bin=quota-watch=/MANIFEST:NO");
    // The idle tray daemon does not need GDI, DWM, Direct3D, DXGI, or registry DLLs loaded.
    println!("cargo:rustc-link-arg-bin=quota-watch=delayimp.lib");
    println!("cargo:rustc-link-arg-bin=quota-watch=/IGNORE:4199");
    println!("cargo:rustc-link-arg-bin=quota-watch=/DELAYLOAD:GDI32.dll");
    println!("cargo:rustc-link-arg-bin=quota-watch=/DELAYLOAD:ADVAPI32.dll");
    println!("cargo:rustc-link-arg-bin=quota-watch=/DELAYLOAD:dwmapi.dll");
    println!("cargo:rustc-link-arg-bin=quota-watch=/DELAYLOAD:d3d11.dll");
    println!("cargo:rustc-link-arg-bin=quota-watch=/DELAYLOAD:dxgi.dll");
    println!("cargo:rustc-link-arg-bin=quota-watch=/DELAYLOAD:d3dcompiler_47.dll");
    println!("cargo:rustc-link-arg-bin=quota-watch=/DELAYLOAD:winhttp.dll");
}
