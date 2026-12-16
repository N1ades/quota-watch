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

// Generate the executable and tray icons together so the 16px notification
// icon remains readable. Windows icon DIBs are stored bottom-up in BGRA.
// Matches Beyond Eyes' dark-teal rounded square aesthetic with a split-quota gauge motif.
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
                    let corner = (x.abs() - 0.63).max(0.).hypot((y.abs() - 0.63).max(0.));
                    if corner > 0.32 {
                        continue;
                    }
                    let mut rgb = [16, 33, 40];
                    // Outer crisp instrument frame corners
                    let ax = x.abs();
                    let ay = y.abs();
                    let bracket = (ax - 0.68).abs() <= 0.055 && (0.36..=0.68).contains(&ay)
                        || (ay - 0.68).abs() <= 0.055 && (0.36..=0.68).contains(&ax);
                    if bracket {
                        rgb = [98, 146, 152];
                    }
                    // Top split bar (5h quota: mint = you, coral = family, slate = remaining)
                    if x.abs() < 0.54 && (y + 0.22).abs() < 0.12 {
                        rgb = if x < -0.14 {
                            [137, 250, 214]
                        } else if x < 0.22 {
                            [255, 162, 107]
                        } else {
                            [52, 84, 90]
                        };
                    }
                    // Bottom split bar (weekly quota)
                    if x.abs() < 0.54 && (y - 0.22).abs() < 0.12 {
                        rgb = if x < 0.05 {
                            [137, 250, 214]
                        } else if x < 0.36 {
                            [255, 162, 107]
                        } else {
                            [52, 84, 90]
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
    let mut res = Vec::new();
    resource(&mut res, 0, 0, &[]);
    let sizes = [16, 24, 32, 48];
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
    let manifest = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<assemblyIdentity name="Nyades.QuotaWatch" version="0.2.0.0" type="win32" processorArchitecture="amd64"/>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings><dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware><dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness><heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType></windowsSettings></application>
</assembly>"#;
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
