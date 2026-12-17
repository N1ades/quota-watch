//! HiDPI native raster canvas with OS typography (Segoe UI + BeyondSymbols DejaVu),
//! separate scene / surface / semantic-ink planes for Liquid Glass, and anti-aliased primitives.

use ab_glyph::{Font as _, FontRef, GlyphId, ScaleFont, point};
use std::collections::HashMap;
use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Stroke, StrokeDash, Transform};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Font {
    Regular = 0,
    Semibold = 1,
    Bold = 2,
    Mono = 4,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn inflate(self, delta: f32) -> Self {
        Self::new(
            self.x - delta,
            self.y - delta,
            self.w + 2. * delta,
            self.h + 2. * delta,
        )
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Transient OS rendering constraints from Windows Accessibility & UISettings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Accessibility {
    pub solid: bool,
    pub still: bool,
    pub high_contrast: bool,
}

pub const MAX_GLASS_ELEMENTS: usize = 128;

/// Apple continuous curvature corner type matching `MasterKPG/rust-glass`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassCorner {
    /// Continuous squircle (`n = 2.83`, `want = r * 1.35`).
    Squircle = 0,
    /// Continuous capsule (`n = 2.18`, `want = half_min * 1.16`).
    Capsule = 1,
    /// Pure circular lens (`n = 2.0`).
    Circle = 2,
}

/// Optical Liquid Glass material profile matching `MasterKPG/rust-glass` v0.4.0 presets.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassKind {
    Card = 0,
    Sidebar = 1,
    ActiveBlob = 2,
    Capsule = 3,
    Button = 4,
    PrimaryBtn = 5,
    Segment = 6,
    Input = 7,
    Toggle = 8,
    Modal = 9,
    Loupe = 10,
}

/// 64-byte GPU-aligned optical glass element uploaded to D3D11 `StructuredBuffer<GlassElement>`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GlassElement {
    /// Logical `(x, y, w, h)`.
    pub rect: [f32; 4],
    /// `(corner_radius, corner_kind, material_kind, z_layer)`.
    pub shape: [f32; 4],
    /// Normalized sRGB tint `(r, g, b, tint_strength 0..1)`.
    pub tint: [f32; 4],
    /// `(hover 0..1, pressed 0..1, active 0..1, bevel_scale)`.
    pub state: [f32; 4],
}

struct Glyph {
    left: i32,
    top: i32,
    w: usize,
    alpha: Vec<u8>,
}

pub const FONT_SYMBOLS: &[u8] = include_bytes!("../assets/BeyondSymbols.ttf");

fn windows_fonts_dir() -> std::path::PathBuf {
    std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join("Fonts")
}

// Licensed through the user's OS; never embed proprietary Windows font files.
fn system_font(slot: usize) -> &'static [u8] {
    use std::sync::OnceLock;
    static REG: OnceLock<Vec<u8>> = OnceLock::new();
    static SEMI: OnceLock<Vec<u8>> = OnceLock::new();
    static BOLD: OnceLock<Vec<u8>> = OnceLock::new();
    static MONO: OnceLock<Vec<u8>> = OnceLock::new();
    let (cell, files): (&OnceLock<Vec<u8>>, &[&str]) = match slot {
        1 => (&SEMI, &["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"]),
        2 => (&BOLD, &["segoeuib.ttf", "seguisb.ttf", "arialbd.ttf"]),
        4 => (&MONO, &["consola.ttf", "CascadiaMono.ttf", "lucon.ttf", "segoeui.ttf"]),
        _ => (&REG, &["segoeui.ttf", "arial.ttf", "tahoma.ttf"]),
    };
    cell.get_or_init(|| {
        let dir = windows_fonts_dir();
        files
            .iter()
            .find_map(|f| std::fs::read(dir.join(f)).ok())
            .unwrap_or_default()
    })
}

fn fallback_fonts() -> &'static [FontRef<'static>] {
    use std::sync::OnceLock;
    static DATA: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    static REFS: OnceLock<Vec<FontRef<'static>>> = OnceLock::new();
    REFS.get_or_init(|| {
        let blobs = DATA.get_or_init(|| {
            let dir = windows_fonts_dir();
            let groups: [&[&str]; 4] = [
                &["segoeui.ttf", "arial.ttf", "consola.ttf"],
                &["YuGothM.ttc", "YuGothR.ttc", "meiryo.ttc"],
                &["msyh.ttc", "simhei.ttf"],
                &["malgun.ttf"],
            ];
            let mut out = Vec::new();
            for group in groups {
                if let Some(bytes) = group.iter().find_map(|f| std::fs::read(dir.join(f)).ok()) {
                    out.push(bytes);
                }
            }
            out
        });
        blobs
            .iter()
            .filter_map(|b| {
                FontRef::try_from_slice_and_index(b, 0)
                    .or_else(|_| FontRef::try_from_slice(b))
                    .ok()
            })
            .collect()
    })
}

fn resolve_fallback(ch: char) -> Option<(usize, &'static FontRef<'static>, GlyphId)> {
    for (i, f) in fallback_fonts().iter().enumerate() {
        let g = f.glyph_id(ch);
        if g.0 != 0 {
            return Some((100 + i, f, g));
        }
    }
    None
}

fn em<F: ab_glyph::Font>(face: &F, px: f32) -> f32 {
    px * face.height_unscaled() / face.units_per_em().unwrap_or(1000.0)
}

pub struct Canvas {
    w: u32,
    h: u32,
    scale: f32,
    pub origin_x: f32,
    pub origin_y: f32,
    /// Foreground semantic ink plane (straight-alpha BGRA: 0xAARRGGBB).
    pub pixels: Vec<u32>,
    /// Underlay scene plane (chart traces, gradients, opaque base).
    pub content: Vec<u32>,
    /// Matte surface plane for cards/controls modulated once by background opacity.
    pub surfaces: Vec<u32>,
    pub split_planes: bool,
    pub window_active: bool,
    pub accessibility: Accessibility,
    /// Shader uniform block `[f32; 32]` shared with DirectComposition + D3D11 Liquid Glass.
    pub glass: [f32; 32],
    /// Optional straight-alpha overlay plane composited over live Windows 11 desktop texture
    /// before building the 5-level mipmap pyramid (used for modal refraction & chart loupe).
    pub overlay_bg: Vec<u32>,
    pub has_overlay_bg: bool,
    /// Minimum z-layer added to elements pushed while rendering an elevated modal sheet.
    pub glass_z_boost: u8,
    /// Optical Liquid Glass UI elements evaluated by the D3D11 `rust-glass` shader.
    pub glass_elements: Vec<GlassElement>,
    pub controls: Vec<Rect>,
    fonts: [FontRef<'static>; 5],
    glyphs: HashMap<(usize, u32, GlyphId), Glyph>,
}

impl Canvas {
    pub fn new() -> Result<Self, String> {
        let load =
            |bytes: &'static [u8]| FontRef::try_from_slice(bytes).map_err(|e| format!("Font: {e}"));
        let reg = load(system_font(0))?;
        let semi = load(system_font(1)).unwrap_or(reg.clone());
        let bold = load(system_font(2)).unwrap_or(semi.clone());
        let sym = load(FONT_SYMBOLS)?;
        let mono = load(system_font(4)).unwrap_or(reg.clone());
        Ok(Self {
            w: 1,
            h: 1,
            scale: 1.0,
            origin_x: 0.0,
            origin_y: 0.0,
            pixels: vec![0],
            content: vec![0],
            surfaces: vec![0],
            split_planes: false,
            window_active: true,
            accessibility: Accessibility::default(),
            glass: [0.0; 32],
            overlay_bg: Vec::new(),
            has_overlay_bg: false,
            glass_z_boost: 0,
            glass_elements: Vec::with_capacity(64),
            controls: Vec::new(),
            fonts: [reg, semi, bold, sym, mono],
            glyphs: HashMap::new(),
        })
    }

    pub fn begin(&mut self, w: u32, h: u32, scale: f32, bg: u32) {
        self.w = w.max(1);
        self.h = h.max(1);
        let sc = scale.clamp(0.5, 4.0);
        if (sc - self.scale).abs() > 0.005 {
            self.scale = sc;
            self.glyphs.clear();
        }
        self.origin_x = 0.0;
        self.origin_y = 0.0;
        self.split_planes = false;
        self.glass = [0.0; 32];
        self.has_overlay_bg = false;
        self.glass_z_boost = 0;
        self.glass_elements.clear();
        self.controls.clear();
        let len = (self.w as usize) * (self.h as usize);
        self.pixels.resize(len, bg | 0xFF00_0000);
        self.pixels.fill(bg | 0xFF00_0000);
        self.content.resize(len, bg | 0xFF00_0000);
        self.content.fill(bg | 0xFF00_0000);
        self.surfaces.resize(len, 0);
        self.surfaces.fill(0);
    }

    /// Snapshots the underlay (`pixels` -> `content`) and starts the translucent surface + crisp ink pass.
    pub fn begin_ink_layer(&mut self, split: bool) {
        std::mem::swap(&mut self.content, &mut self.pixels);
        self.pixels.fill(0);
        self.surfaces.fill(0);
        self.split_planes = split;
    }

    pub fn size(&self) -> (usize, usize) {
        (self.w as usize, self.h as usize)
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn register(&mut self, r: Rect) {
        self.controls.push(Rect::new(
            r.x + self.origin_x,
            r.y + self.origin_y,
            r.w,
            r.h,
        ));
    }

    /// Registers an interactive or structural UI surface for `MasterKPG/rust-glass` D3D11 optics.
    #[allow(clippy::too_many_arguments)]
    pub fn push_glass(
        &mut self,
        r: Rect,
        radius: f32,
        corner: GlassCorner,
        kind: GlassKind,
        z_layer: u8,
        tint_rgb: u32,
        tint_strength: f32,
        hover: f32,
        pressed: f32,
        active: f32,
        bevel_scale: f32,
    ) {
        if r.w <= 1.0 || r.h <= 1.0 || self.glass_elements.len() >= MAX_GLASS_ELEMENTS {
            return;
        }
        let ch = |shift: u32| f32::from(((tint_rgb >> shift) & 0xFF) as u8) / 255.0;
        self.glass_elements.push(GlassElement {
            rect: [r.x + self.origin_x, r.y + self.origin_y, r.w, r.h],
            shape: [
                radius.max(0.0),
                f32::from(corner as u8),
                f32::from(kind as u8),
                f32::from(z_layer.saturating_add(self.glass_z_boost)),
            ],
            tint: [ch(16), ch(8), ch(0), tint_strength.clamp(0.0, 1.0)],
            state: [
                hover.clamp(0.0, 1.0),
                pressed.clamp(0.0, 1.0),
                active.clamp(0.0, 1.0),
                bevel_scale.clamp(0.25, 2.5),
            ],
        });
    }

    /// Composites the currently rendered dashboard (`content` + `surfaces` + `pixels`) into `content`
    /// and into straight-alpha `overlay_bg` strictly inside `region` (the elevated modal + refraction
    /// margin) so modals refract both the live dashboard AND desktop without ghosting outside chrome.
    pub fn snapshot_backdrop_region(&mut self, region: Rect) {
        let len = self.content.len().min(self.pixels.len()).min(self.surfaces.len());
        self.overlay_bg.resize(len, 0);
        self.overlay_bg.fill(0);
        let surf_alpha_scale = self.glass[4].clamp(0.18, 0.85);
        let x0 = self.sx(region.x + self.origin_x).clamp(0, self.w as i32) as usize;
        let y0 = self.sx(region.y + self.origin_y).clamp(0, self.h as i32) as usize;
        let x1 = self
            .sx(region.x + region.w + self.origin_x)
            .clamp(0, self.w as i32) as usize;
        let y1 = self
            .sx(region.y + region.h + self.origin_y)
            .clamp(0, self.h as i32) as usize;
        let w = self.w as usize;
        for y in y0..y1 {
            let row = y * w;
            for x in x0..x1 {
                let i = row + x;
                let mut c = self.content[i] | 0xFF00_0000;
                let mut ov = 0u32;
                let s = self.surfaces[i];
                let sa = (((s >> 24) as f32) * surf_alpha_scale).round().clamp(0.0, 255.0) as u8;
                if sa > 0 {
                    c = blend_px(c, s, sa);
                    ov = (s & 0x00FF_FFFF) | (u32::from(sa) << 24);
                }
                let ink = self.pixels[i];
                let ia = (ink >> 24) as u8;
                if ia == 255 {
                    c = ink;
                    ov = ink | 0xFF00_0000;
                } else if ia > 0 {
                    c = blend_px(c, ink, ia);
                    ov = blend_px(ov, ink, ia);
                }
                self.content[i] = c | 0xFF00_0000;
                self.overlay_bg[i] = ov;
            }
        }
        self.has_overlay_bg = true;
    }

    /// Composites a rectangular region of `pixels` into `content` and `overlay_bg` so the chart
    /// magnifying loupe refracts and magnifies live curves, drop bars, and grid lines over the desktop.
    pub fn snapshot_rect_to_content(&mut self, r: Rect) {
        let len = self.content.len();
        if !self.has_overlay_bg {
            self.overlay_bg.resize(len, 0);
            self.overlay_bg.fill(0);
            self.has_overlay_bg = true;
        }
        let x0 = self.sx(r.x + self.origin_x).clamp(0, self.w as i32) as usize;
        let y0 = self.sx(r.y + self.origin_y).clamp(0, self.h as i32) as usize;
        let x1 = self.sx(r.x + r.w + self.origin_x).clamp(0, self.w as i32) as usize;
        let y1 = self.sx(r.y + r.h + self.origin_y).clamp(0, self.h as i32) as usize;
        let w = self.w as usize;
        for y in y0..y1 {
            let row = y * w;
            for x in x0..x1 {
                let idx = row + x;
                let ink = self.pixels[idx];
                let ia = (ink >> 24) as u8;
                if ia > 0 {
                    let base = self.content[idx] | 0xFF00_0000;
                    self.content[idx] = if ia == 255 {
                        ink | 0xFF00_0000
                    } else {
                        blend_px(base, ink, ia) | 0xFF00_0000
                    };
                    self.overlay_bg[idx] = ink;
                }
            }
        }
    }

    /// Soft ambient luminance glow drawn into the underlay `content` buffer so every curved glass
    /// element has subtle internal light to refract even on quiet dark/light pages.
    pub fn ambient_wash(&mut self, cx: f32, cy: f32, radius: f32, rgb: u32, max_alpha: u8) {
        if radius <= 1.0 || max_alpha == 0 {
            return;
        }
        let sc = self.scale;
        let pcx = (cx + self.origin_x) * sc;
        let pcy = (cy + self.origin_y) * sc;
        let pr = radius * sc;
        let inv_r2 = 1.0 / (pr * pr).max(1.0);
        let x0 = (pcx - pr).floor().clamp(0.0, self.w as f32) as usize;
        let y0 = (pcy - pr).floor().clamp(0.0, self.h as f32) as usize;
        let x1 = (pcx + pr).ceil().clamp(0.0, self.w as f32) as usize;
        let y1 = (pcy + pr).ceil().clamp(0.0, self.h as f32) as usize;
        let w = self.w as usize;
        let a_max = f32::from(max_alpha);
        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - pcy;
            let dy2 = dy * dy;
            let row = y * w;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5) - pcx;
                let d2 = (dx * dx + dy2) * inv_r2;
                if d2 < 1.0 {
                    let f = 1.0 - d2;
                    let a = (f * f * a_max).round() as u8;
                    if a > 0 {
                        self.pixels[row + x] = blend_px(self.pixels[row + x], rgb, a);
                    }
                }
            }
        }
    }

    fn sx(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    /// Always draws directly onto the semantic ink plane (for gauge bars, status dots, hairlines).
    pub fn fill_ink(&mut self, r: Rect, rgb: u32, alpha: u8) {
        self.fill_plane(r, rgb, alpha);
    }

    fn fill_plane(&mut self, r: Rect, rgb: u32, alpha: u8) {
        if r.w <= 0.0 || r.h <= 0.0 || alpha == 0 {
            return;
        }
        let x0 = self.sx(r.x + self.origin_x).clamp(0, self.w as i32) as usize;
        let y0 = self.sx(r.y + self.origin_y).clamp(0, self.h as i32) as usize;
        let x1 = self
            .sx(r.x + self.origin_x + r.w)
            .clamp(0, self.w as i32) as usize;
        let y1 = self
            .sx(r.y + self.origin_y + r.h)
            .clamp(0, self.h as i32) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let w = self.w as usize;
        if alpha == 255 {
            for y in y0..y1 {
                self.pixels[y * w + x0..y * w + x1].fill(rgb | 0xFF00_0000);
            }
        } else {
            for y in y0..y1 {
                for px in &mut self.pixels[y * w + x0..y * w + x1] {
                    *px = blend_px(*px, rgb, alpha);
                }
            }
        }
    }

    fn rect_layer(&mut self, r: Rect, radius: f32, width: f32, rgb: u32, alpha: u8) {
        if r.w <= 0.0 || r.h <= 0.0 || alpha == 0 {
            return;
        }
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let stroke = (width * sc).max(0.0);
        let y0 = top.floor().clamp(0.0, self.h as f32) as usize;
        let y1 = bottom.ceil().clamp(0.0, self.h as f32) as usize;
        for y in y0..y1 {
            let row = y * self.w as usize;
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = rad - (rad * rad - dy * dy).max(0.0).sqrt();
            let x0 = (left + inset).floor().clamp(0.0, self.w as f32) as usize;
            let x1 = (right - inset).ceil().clamp(0.0, self.w as f32) as usize;
            if x1 <= x0 {
                continue;
            }
            let edge = (py - top).min(bottom - py);
            let inner = (rad - stroke).max(0.0);
            let hollow = stroke > 0.0 && edge > stroke;
            let cut = if hollow {
                rad.max(stroke) - (inner * inner - dy * dy).max(0.0).sqrt()
            } else {
                0.0
            };
            let span = &mut self.pixels[row + x0..row + x1];
            let mut margin = span.len();
            if !hollow && span.len() > 2 && edge >= 0.5 {
                let last = span.len() - 1;
                let full = &mut span[1..last];
                if alpha == 255 {
                    full.fill(rgb | 0xFF00_0000);
                } else if full.iter().all(|p| *p == 0) {
                    full.fill((rgb & 0x00FF_FFFF) | (u32::from(alpha) << 24));
                } else {
                    for px in full {
                        *px = blend_px(*px, rgb, alpha);
                    }
                }
                margin = 1;
            } else if hollow {
                margin = ((cut - inset + 1.5).ceil() as usize).min(span.len());
            }
            let end = span.len().saturating_sub(margin).max(margin);
            for dx in (0..margin).chain(end..span.len()) {
                let x = (x0 + dx) as f32 + 0.5;
                let offset = (x - left).min(right - x);
                let mut cov = (offset - inset + 0.5)
                    .clamp(0.0, 1.0)
                    .min((edge + 0.5).clamp(0.0, 1.0));
                if hollow {
                    cov = cov.min((cut - offset + 0.5).clamp(0.0, 1.0));
                }
                if cov > 0.0 {
                    span[dx] = blend_px(span[dx], rgb, (cov * f32::from(alpha)).round() as u8);
                }
            }
        }
    }

    pub fn rounded(&mut self, r: Rect, radius: f32, rgb: u32, alpha: u8) {
        if self.split_planes && r.w.min(r.h) > 2.5 {
            std::mem::swap(&mut self.pixels, &mut self.surfaces);
            self.rect_layer(r, radius, 0.0, rgb, alpha);
            std::mem::swap(&mut self.pixels, &mut self.surfaces);
            return;
        }
        self.rect_layer(r, radius, 0.0, rgb, alpha);
    }

    /// Rounded fill directly onto the semantic ink layer (used for data bars, pills, status badges).
    pub fn rounded_ink(&mut self, r: Rect, radius: f32, rgb: u32, alpha: u8) {
        self.rect_layer(r, radius, 0.0, rgb, alpha);
    }

    /// Clears underlying ink & surface pixels inside a rounded modal rectangle so
    /// translucent Liquid Glass popups never have background text bleeding through.
    pub fn cut_ink(&mut self, r: Rect, radius: f32) {
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let y0 = top.floor().clamp(0.0, self.h as f32) as usize;
        let y1 = bottom.ceil().clamp(0.0, self.h as f32) as usize;
        let w = self.w as usize;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = rad - (rad * rad - dy * dy).max(0.0).sqrt();
            let x0 = (left + inset).floor().clamp(0.0, self.w as f32) as usize;
            let x1 = (right - inset).ceil().clamp(0.0, self.w as f32) as usize;
            if x1 > x0 {
                let row = y * w;
                self.pixels[row + x0..row + x1].fill(0);
                self.surfaces[row + x0..row + x1].fill(0);
            }
        }
    }

    /// Renders a rounded 2D Saturation (x) × Value/Brightness (y) color picker canvas into crisp ink.
    pub fn hsv_square(&mut self, r: Rect, hue_deg: f32, radius: f32) {
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let y0 = top.floor().clamp(0.0, self.h as f32) as usize;
        let y1 = bottom.ceil().clamp(0.0, self.h as f32) as usize;
        let w = self.w as usize;
        let span_x = (right - left).max(1.0);
        let span_y = (bottom - top).max(1.0);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = rad - (rad * rad - dy * dy).max(0.0).sqrt();
            let x0 = (left + inset).floor().clamp(0.0, self.w as f32) as usize;
            let x1 = (right - inset).ceil().clamp(0.0, self.w as f32) as usize;
            if x1 <= x0 {
                continue;
            }
            let edge = (py - top).min(bottom - py);
            let val = (1.0 - (py - top) / span_y).clamp(0.0, 1.0);
            let row = y * w;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let sat = ((px - left) / span_x).clamp(0.0, 1.0);
                let rgb = crate::theme::hsv_to_rgb(hue_deg, sat, val);
                let offset = (px - left).min(right - px);
                let cov = (offset - inset + 0.5)
                    .clamp(0.0, 1.0)
                    .min((edge + 0.5).clamp(0.0, 1.0));
                if cov >= 0.99 {
                    self.pixels[row + x] = rgb | 0xFF00_0000;
                } else if cov > 0.0 {
                    self.pixels[row + x] =
                        blend_px(self.pixels[row + x], rgb, (cov * 255.0).round() as u8);
                }
            }
        }
    }

    /// Renders a rounded horizontal 0°..360° rainbow Hue spectrum bar into crisp ink.
    pub fn hue_bar(&mut self, r: Rect, radius: f32, start_deg: f32) {
        let sc = self.scale;
        let left = (r.x + self.origin_x) * sc;
        let right = (r.x + r.w + self.origin_x) * sc;
        let top = (r.y + self.origin_y) * sc;
        let bottom = (r.y + r.h + self.origin_y) * sc;
        let rad = radius.max(0.0).min(r.h.min(r.w) * 0.5) * sc;
        let y0 = top.floor().clamp(0.0, self.h as f32) as usize;
        let y1 = bottom.ceil().clamp(0.0, self.h as f32) as usize;
        let w = self.w as usize;
        let span_x = (right - left).max(1.0);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let dy = (top + rad - py).max(py - bottom + rad).max(0.0);
            let inset = rad - (rad * rad - dy * dy).max(0.0).sqrt();
            let x0 = (left + inset).floor().clamp(0.0, self.w as f32) as usize;
            let x1 = (right - inset).ceil().clamp(0.0, self.w as f32) as usize;
            if x1 <= x0 {
                continue;
            }
            let edge = (py - top).min(bottom - py);
            let row = y * w;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let frac = ((px - left) / span_x).clamp(0.0, 1.0);
                let rgb = crate::theme::hsv_to_rgb(start_deg + frac * 360.0, 0.92, 0.98);
                let offset = (px - left).min(right - px);
                let cov = (offset - inset + 0.5)
                    .clamp(0.0, 1.0)
                    .min((edge + 0.5).clamp(0.0, 1.0));
                if cov >= 0.99 {
                    self.pixels[row + x] = rgb | 0xFF00_0000;
                } else if cov > 0.0 {
                    self.pixels[row + x] =
                        blend_px(self.pixels[row + x], rgb, (cov * 255.0).round() as u8);
                }
            }
        }
    }

    /// Diagonal hatched rounded fill for pre-tracking `Prior` quota spans.
    pub fn hatched_ink(&mut self, r: Rect, base: u32, stripe: u32) {
        self.fill_plane(r, base, 255);
        let sc = self.scale;
        let x0 = self.sx(r.x + self.origin_x).clamp(0, self.w as i32) as usize;
        let y0 = self.sx(r.y + self.origin_y).clamp(0, self.h as i32) as usize;
        let x1 = self
            .sx(r.x + self.origin_x + r.w)
            .clamp(0, self.w as i32) as usize;
        let y1 = self
            .sx(r.y + self.origin_y + r.h)
            .clamp(0, self.h as i32) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let step = (6.0 * sc).round().max(4.0) as usize;
        let w = self.w as usize;
        let px_col = stripe | 0xFF00_0000;
        for (ry, y) in (y0..y1).enumerate() {
            let row = &mut self.pixels[y * w..y * w + w];
            for px in x0..x1 {
                if (px + ry) % step < 2 {
                    row[px] = px_col;
                }
            }
        }
    }

    pub fn ring(&mut self, r: Rect, radius: f32, width: f32, rgb: u32) {
        self.rect_layer(r, radius, width, rgb, 255);
    }

    pub fn ring_alpha(&mut self, r: Rect, radius: f32, width: f32, rgb: u32, alpha: u8) {
        self.rect_layer(r, radius, width, rgb, alpha);
    }

    pub fn dot(&mut self, cx: f32, cy: f32, radius: f32, rgb: u32) {
        let r = Rect::new(cx - radius, cy - radius, 2.0 * radius, 2.0 * radius);
        self.rect_layer(r, radius, 0.0, rgb, 255);
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, rgb: u32) {
        self.polyline(&[(x1, y1), (x2, y2)], width, rgb, false);
    }

    pub fn polyline(&mut self, pts: &[(f32, f32)], width: f32, rgb: u32, dashed: bool) {
        let Some(&(x0, y0)) = pts.first() else {
            return;
        };
        if pts.len() < 2 {
            return;
        }
        let sc = self.scale;
        let (mut l, mut t, mut r, mut b) = (x0, y0, x0, y0);
        for &(x, y) in pts {
            l = l.min(x);
            t = t.min(y);
            r = r.max(x);
            b = b.max(y);
        }
        let ox = ((l + self.origin_x - width - 2.0) * sc)
            .floor()
            .clamp(0.0, self.w as f32) as usize;
        let oy = ((t + self.origin_y - width - 2.0) * sc)
            .floor()
            .clamp(0.0, self.h as f32) as usize;
        let ex = ((r + self.origin_x + width + 2.0) * sc)
            .ceil()
            .clamp(0.0, self.w as f32) as usize;
        let ey = ((b + self.origin_y + width + 2.0) * sc)
            .ceil()
            .clamp(0.0, self.h as f32) as usize;
        let (bw, bh) = (ex.saturating_sub(ox), ey.saturating_sub(oy));
        if bw == 0 || bh == 0 {
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(
            (x0 + self.origin_x) * sc - ox as f32,
            (y0 + self.origin_y) * sc - oy as f32,
        );
        for &(x, y) in &pts[1..] {
            pb.line_to(
                (x + self.origin_x) * sc - ox as f32,
                (y + self.origin_y) * sc - oy as f32,
            );
        }
        let Some(path) = pb.finish() else {
            return;
        };
        let mut rgba = vec![0u8; bw * bh * 4];
        if let Some(mut pm) = PixmapMut::from_bytes(&mut rgba, bw as u32, bh as u32) {
            let mut paint = Paint::default();
            paint.set_color_rgba8(255, 255, 255, 255);
            paint.anti_alias = true;
            let mut stroke = Stroke {
                width: width * sc,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            if dashed {
                stroke.dash = StrokeDash::new(vec![4.0 * sc, 3.0 * sc], 0.0);
            }
            pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
        for (i, row_px) in rgba.chunks_exact(bw * 4).enumerate() {
            let dst_start = (oy + i) * self.w as usize + ox;
            let dst = &mut self.pixels[dst_start..dst_start + bw];
            for (d, &[_, _, _, a]) in dst.iter_mut().zip(row_px.as_chunks::<4>().0.iter()) {
                if a != 0 {
                    *d = blend_px(*d, rgb, a);
                }
            }
        }
    }

    /// Soft vertical luminance wash under a timeline curve (Nyades Pulse signature).
    pub fn chart_area(&mut self, pts: &[(f32, f32)], baseline: f32, rgb: u32) {
        let s = self.scale;
        let width = self.w as usize;
        let bottom = ((baseline + self.origin_y) * s)
            .round()
            .clamp(0.0, self.h as f32) as usize;
        let fade = (s * 180.0).max(1.0);
        for pair in pts.windows(2) {
            let (x0, y0) = pair[0];
            let (x1, y1) = pair[1];
            let l = (x0 + self.origin_x) * s;
            let r = (x1 + self.origin_x) * s;
            let start = l.round().clamp(0.0, self.w as f32) as usize;
            let end = r.round().clamp(0.0, self.w as f32) as usize;
            for x in start..end {
                let t = ((x as f32 + 0.5 - l) / (r - l).max(0.001)).clamp(0.0, 1.0);
                let top = (((y0 + (y1 - y0) * t) + self.origin_y) * s)
                    .round()
                    .clamp(0.0, bottom as f32) as usize;
                for y in top..bottom {
                    let p = &mut self.pixels[y * width + x];
                    let a = ((bottom - y) as f32 / fade * 62.0).min(74.0) as u8;
                    *p = blend_px(*p, rgb, a);
                }
            }
        }
    }

    fn typeface(&self, font: Font, px: f32) -> Font {
        if self.split_planes && self.glass[4] < 0.36 && matches!(font, Font::Regular) && px <= 13.0
        {
            Font::Semibold
        } else {
            font
        }
    }

    pub fn measure(&self, font: Font, px: f32, text: &str) -> f32 {
        self.run_span(font, px, text, f32::INFINITY, false).1
    }

    pub fn fitting_bytes(&self, font: Font, px: f32, text: &str, width: f32, tail: bool) -> usize {
        self.run_span(font, px, text, width, tail).0
    }

    /// Maps a logical horizontal offset `local_x` relative to the start of `text` to the
    /// nearest UTF-8 byte boundary (snapping at each glyph's midpoint, matching native OS inputs).
    pub fn hit_test_text(&self, font: Font, px: f32, text: &str, local_x: f32) -> usize {
        if local_x <= 0.0 || text.is_empty() {
            return 0;
        }
        let font = self.typeface(font, px);
        let spx = px * self.scale;
        let f_main = &self.fonts[font as usize];
        let f_sym = &self.fonts[3];
        let primary = f_main.as_scaled(em(f_main, spx));
        let symbols = f_sym.as_scaled(em(f_sym, spx));
        let target_px = local_x * self.scale;
        let mut cx = 0.0f32;
        for (byte_idx, ch) in text.char_indices() {
            let gid = primary.glyph_id(ch);
            let adv = if gid.0 != 0 {
                primary.h_advance(gid)
            } else {
                let sg = symbols.glyph_id(ch);
                if sg.0 != 0 {
                    symbols.h_advance(sg)
                } else if let Some((_, fb, fg)) = resolve_fallback(ch) {
                    fb.as_scaled(em(fb, spx)).h_advance(fg)
                } else {
                    primary.h_advance(primary.glyph_id(' '))
                }
            };
            if target_px < cx + adv * 0.5 {
                return byte_idx;
            }
            cx += adv;
        }
        text.len()
    }

    fn run_span(&self, font: Font, px: f32, text: &str, width: f32, tail: bool) -> (usize, f32) {
        let font = self.typeface(font, px);
        let spx = px * self.scale;
        let f_main = &self.fonts[font as usize];
        let f_sym = &self.fonts[3];
        let primary = f_main.as_scaled(em(f_main, spx));
        let symbols = f_sym.as_scaled(em(f_sym, spx));
        let mut cursor = 0.0f32;
        let mut bytes = 0;
        let mut chars = text.chars();
        while let Some(ch) = if tail { chars.next_back() } else { chars.next() } {
            let gid = primary.glyph_id(ch);
            let adv = if gid.0 != 0 {
                primary.h_advance(gid)
            } else {
                let sg = symbols.glyph_id(ch);
                if sg.0 != 0 {
                    symbols.h_advance(sg)
                } else if let Some((_, fb, fg)) = resolve_fallback(ch) {
                    fb.as_scaled(em(fb, spx)).h_advance(fg)
                } else {
                    primary.h_advance(primary.glyph_id(' '))
                }
            };
            if (cursor + adv) / self.scale > width {
                break;
            }
            cursor += adv;
            bytes += ch.len_utf8();
        }
        (bytes, cursor / self.scale)
    }

    pub fn text(&mut self, font: Font, px: f32, x: f32, y: f32, rgb: u32, text: &str) {
        self.text_clipped_bounds(font, px, x, y, 0, self.w as i32, 0, self.h as i32, rgb, text);
    }

    /// Draws `text` starting at `(x, y)` while hard-clipping all glyph pixels to `clip`
    /// (used for horizontally scrolled text input fields so long strings never overflow).
    #[allow(clippy::too_many_arguments)]
    pub fn text_in_clip(
        &mut self,
        font: Font,
        px: f32,
        x: f32,
        y: f32,
        clip: Rect,
        rgb: u32,
        text: &str,
    ) {
        let sc = self.scale;
        let cx0 = ((clip.x + self.origin_x) * sc).floor().clamp(0.0, self.w as f32) as i32;
        let cx1 = ((clip.x + clip.w + self.origin_x) * sc)
            .ceil()
            .clamp(0.0, self.w as f32) as i32;
        let cy0 = ((clip.y + self.origin_y) * sc).floor().clamp(0.0, self.h as f32) as i32;
        let cy1 = ((clip.y + clip.h + self.origin_y) * sc)
            .ceil()
            .clamp(0.0, self.h as f32) as i32;
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        self.text_clipped_bounds(font, px, x, y, cx0, cx1, cy0, cy1, rgb, text);
    }

    #[allow(clippy::too_many_arguments)]
    fn text_clipped_bounds(
        &mut self,
        font: Font,
        px: f32,
        x: f32,
        y: f32,
        clip_x0: i32,
        clip_x1: i32,
        clip_y0: i32,
        clip_y1: i32,
        rgb: u32,
        text: &str,
    ) {
        let font = self.typeface(font, px);
        let spx = px * self.scale;
        let key_px = (spx * 16.0).round() as u32;
        let main = font as usize;
        let f_main = &self.fonts[main];
        let f_sym = &self.fonts[3];
        let primary = f_main.as_scaled(em(f_main, spx));
        let symbols = f_sym.as_scaled(em(f_sym, spx));
        let baseline = ((y + self.origin_y) * self.scale
            + (spx + primary.ascent() + primary.descent()) * 0.5)
            .round() as i32;
        let mut cx = (x + self.origin_x) * self.scale;

        for ch in text.chars() {
            let gid = primary.glyph_id(ch);
            let (fidx, fb_ref, use_gid, adv) = if gid.0 != 0 {
                (main, None, gid, primary.h_advance(gid))
            } else {
                let sg = symbols.glyph_id(ch);
                if sg.0 != 0 {
                    (3, None, sg, symbols.h_advance(sg))
                } else if let Some((fi, fb, fg)) = resolve_fallback(ch) {
                    (fi, Some(fb), fg, fb.as_scaled(em(fb, spx)).h_advance(fg))
                } else {
                    let sp = primary.glyph_id(' ');
                    (main, None, sp, primary.h_advance(sp))
                }
            };
            let g = self.glyphs.entry((fidx, key_px, use_gid)).or_insert_with(|| {
                if let Some(fb_font) = fb_ref {
                    rasterize_glyph(fb_font, use_gid, spx)
                } else {
                    rasterize_glyph(&self.fonts[fidx], use_gid, spx)
                }
            });
            if let Some(gh) = g.alpha.len().checked_div(g.w) {
                let gx0 = cx.round() as i32 + g.left;
                let gy0 = baseline + g.top;
                if gx0 + g.w as i32 > clip_x0 && gx0 < clip_x1 {
                    for row in 0..gh {
                        let py = gy0 + row as i32;
                        if py < clip_y0 || py >= clip_y1 {
                            continue;
                        }
                        let dst_row = (py as usize) * (self.w as usize);
                        let src_row = row * g.w;
                        for col in 0..g.w {
                            let px_i = gx0 + col as i32;
                            if px_i < clip_x0 || px_i >= clip_x1 {
                                continue;
                            }
                            let a = g.alpha[src_row + col];
                            if a > 0 {
                                let dst = &mut self.pixels[dst_row + px_i as usize];
                                *dst = if a == 255 {
                                    rgb | 0xFF00_0000
                                } else {
                                    blend_px(*dst, rgb, a)
                                };
                            }
                        }
                    }
                }
            }
            cx += adv;
        }
    }

    pub fn text_clip(&mut self, font: Font, px: f32, r: Rect, rgb: u32, text: &str, center: bool) {
        let max_w = (r.w - 8.0).max(8.0);
        let (bytes, measured) = self.run_span(font, px, text, max_w, false);
        let shortened;
        let (shown, tw) = if bytes < text.len() {
            let room = (max_w - self.measure(font, px, "…")).max(4.0);
            let n = self.fitting_bytes(font, px, text, room, false);
            shortened = format!("{}…", &text[..n]);
            (shortened.as_str(), self.measure(font, px, &shortened))
        } else {
            (text, measured)
        };
        let x = if center {
            r.x + ((r.w - tw) * 0.5).max(4.0)
        } else {
            r.x
        };
        let y = r.y + (r.h - px) * 0.5 - 1.0;
        self.text(font, px, x, y, rgb, shown);
    }

    pub fn text_right(&mut self, font: Font, px: f32, right_x: f32, y: f32, rgb: u32, text: &str) {
        let tw = self.measure(font, px, text);
        self.text(font, px, right_x - tw, y, rgb, text);
    }

    /// Flattens the 3 Liquid Glass planes (content + translucent surfaces + crisp ink) into opaque
    /// RGB pixels for solid GDI fallback or deterministic offscreen visual audit screenshots.
    pub fn flatten_opaque(&self, bg: u32) -> Vec<u32> {
        let len = self.pixels.len();
        let mut out = Vec::with_capacity(len);
        let op = if self.split_planes {
            self.glass[4].clamp(0.15, 1.0)
        } else {
            1.0
        };
        for i in 0..len {
            let base = if self.content.len() == len {
                self.content[i]
            } else {
                bg | 0xFF00_0000
            };
            let surf = if self.split_planes && self.surfaces.len() == len {
                let s = self.surfaces[i];
                let sa = (((s >> 24) as f32) * op).round().clamp(0.0, 255.0) as u8;
                if sa > 0 {
                    blend_px(base | 0xFF00_0000, s, sa)
                } else {
                    base | 0xFF00_0000
                }
            } else {
                base | 0xFF00_0000
            };
            let ink = self.pixels[i];
            let ia = (ink >> 24) as u8;
            out.push(if ia == 255 {
                ink
            } else if ia == 0 {
                surf
            } else {
                blend_px(surf, ink, ia)
            });
        }
        out
    }

    #[cfg(test)]
    pub fn save_png(&self, path: &std::path::Path, bg: u32) -> Result<(), String> {
        let flat = self.flatten_opaque(bg);
        write_rgb_png(path, self.w, self.h, &flat)
    }
}

#[cfg(test)]
pub fn write_rgb_png(path: &std::path::Path, width: u32, height: u32, pixels: &[u32]) -> Result<(), String> {
    let w = width as usize;
    let h = height as usize;
    let mut raw = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        raw.push(0); // filter type 0 (None)
        for x in 0..w {
            let px = pixels[y * w + x];
            raw.push(((px >> 16) & 0xFF) as u8);
            raw.push(((px >> 8) & 0xFF) as u8);
            raw.push((px & 0xFF) as u8);
        }
    }
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0usize;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65535);
        let is_last = offset + chunk_len >= raw.len();
        zlib.push(u8::from(is_last));
        zlib.extend_from_slice(&(chunk_len as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(chunk_len as u16)).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    fn crc32(kind: &[u8; 4], data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in kind.iter().chain(data.iter()) {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc32(kind, data).to_be_bytes());
    }

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // 8-bit RGB
    ihdr[9] = 2; // truecolor
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &zlib);
    push_chunk(&mut png, b"IEND", &[]);
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    std::fs::write(path, png).map_err(|e| e.to_string())
}

fn rasterize_glyph<F: ab_glyph::Font>(fref: &F, use_gid: GlyphId, spx: f32) -> Glyph {
    let face = fref.as_scaled(em(fref, spx));
    let glyph = use_gid.with_scale_and_position(face.scale(), point(0.0, 0.0));
    if let Some(og) = fref.outline_glyph(glyph) {
        let bb = og.px_bounds();
        let gw = (bb.width().ceil() as usize).max(1);
        let gh = (bb.height().ceil() as usize).max(1);
        let mut alpha = vec![0u8; gw * gh];
        og.draw(|gx, gy, cov| {
            if let Some(slot) = alpha.get_mut((gy as usize) * gw + (gx as usize)) {
                *slot = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        });
        Glyph {
            left: bb.min.x.floor() as i32,
            top: bb.min.y.floor() as i32,
            w: gw,
            alpha,
        }
    } else {
        Glyph {
            left: 0,
            top: 0,
            w: 0,
            alpha: Vec::new(),
        }
    }
}

pub fn blend_px(bg: u32, fg: u32, alpha: u8) -> u32 {
    let ba = bg >> 24;
    if ba == 0 && alpha > 0 {
        return (fg & 0x00FF_FFFF) | (u32::from(alpha) << 24);
    }
    if ba < 255 {
        let a = u32::from(alpha);
        let b = ba * (255 - a);
        let weight = a * 255 + b;
        if weight == 0 {
            return 0;
        }
        let ch = |n: u32| ((((fg >> n) & 255) * a * 255 + ((bg >> n) & 255) * b + weight / 2) / weight) << n;
        return (((weight + 127) / 255) << 24) | ch(16) | ch(8) | ch(0);
    }
    let a = u32::from(alpha);
    let inv = 255 - a;
    let r = (((bg >> 16) & 0xFF) * inv + ((fg >> 16) & 0xFF) * a) / 255;
    let g = (((bg >> 8) & 0xFF) * inv + ((fg >> 8) & 0xFF) * a) / 255;
    let b = ((bg & 0xFF) * inv + ((fg & 0xFF) * a)) / 255;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_and_symbol_fonts_rasterize_cleanly() {
        let mut c = Canvas::new().unwrap();
        c.begin(260, 48, 1.0, 0x08080a);
        assert!(c.measure(Font::Bold, 22.0, "Quota Watch") > 80.0);
        for ch in "%=−–—≠·(%)←→°…↑↗›".chars() {
            let s = ch.to_string();
            c.text(Font::Regular, 14.0, 4.0, 4.0, 0xffffff, &s);
        }
        assert!(c.pixels.iter().any(|&p| (p & 0xffffff) != 0x08080a));
    }
}
