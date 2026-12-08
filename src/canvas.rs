use ab_glyph::{Font as _, FontRef, FontVec, GlyphId, ScaleFont, point};
use std::collections::HashMap;
use tiny_skia::{FillRule, Paint, PathBuilder, PixmapMut, Stroke, Transform};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Font {
    Regular,
    Semibold,
    Brand,
}

struct Glyph {
    left: i32,
    top: i32,
    width: usize,
    alpha: Vec<u8>,
}

pub struct Canvas {
    width: u32,
    height: u32,
    scale: f32,
    offset: (f32, f32),
    pixels: Vec<u32>,
    fonts: [FontRef<'static>; 4],
    /// Runtime system fallback font (e.g. Segoe UI) for Cyrillic / extended Unicode chat titles.
    fallback: Option<FontVec>,
    glyphs: HashMap<(usize, u32, GlyphId), Glyph>,
}

fn em_font(face: &impl ab_glyph::Font, px: f32) -> f32 {
    px * face.height_unscaled() / face.units_per_em().unwrap_or(1000.)
}

fn load_system_fallback() -> Option<FontVec> {
    for path in [
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\consola.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(font) = FontVec::try_from_vec(bytes)
        {
            return Some(font);
        }
    }
    None
}

fn glyph_run(
    faces: &[FontRef<'static>; 4],
    fallback: Option<&FontVec>,
    font: Font,
    text: &str,
    px: f32,
    mut draw: impl FnMut(usize, GlyphId, f32, f32),
) -> f32 {
    let main = font as usize;
    let primary = faces[main].as_scaled(em_font(&faces[main], px));
    let symbols = faces[3].as_scaled(em_font(&faces[3], px));
    let fb = fallback.map(|f| f.as_scaled(em_font(f, px * 0.96)));
    let mut previous = None;
    let mut cursor = 0.;
    for ch in text.chars() {
        let id = primary.glyph_id(ch);
        let (index, scale_y, h_adv, kern_val, gid) = if id.0 != 0 {
            let k = match previous {
                Some((pi, last)) if pi == main => primary.kern(last, id),
                _ => 0.,
            };
            (main, primary.scale().y, primary.h_advance(id), k, id)
        } else {
            let sid = symbols.glyph_id(ch);
            if sid.0 != 0 {
                let k = match previous {
                    Some((pi, last)) if pi == 3 => symbols.kern(last, sid),
                    _ => 0.,
                };
                (3, symbols.scale().y, symbols.h_advance(sid), k, sid)
            } else if let Some(ref fbs) = fb {
                let fid = fbs.glyph_id(ch);
                if fid.0 != 0 {
                    let k = match previous {
                        Some((pi, last)) if pi == 4 => fbs.kern(last, fid),
                        _ => 0.,
                    };
                    (4, fbs.scale().y, fbs.h_advance(fid), k, fid)
                } else {
                    let rep = symbols.glyph_id('\u{fffd}');
                    (3, symbols.scale().y, symbols.h_advance(rep), 0., rep)
                }
            } else {
                let rep = symbols.glyph_id('\u{fffd}');
                (3, symbols.scale().y, symbols.h_advance(rep), 0., rep)
            }
        };
        cursor += kern_val;
        draw(index, gid, scale_y, cursor);
        cursor += h_adv;
        previous = Some((index, gid));
    }
    cursor
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let load = |bytes: &'static [u8]| FontRef::try_from_slice(bytes).map_err(|e| e.to_string());
        let mut canvas = Self {
            width: 0,
            height: 0,
            scale: 1.,
            offset: (0., 0.),
            pixels: Vec::new(),
            glyphs: HashMap::new(),
            fonts: [
                load(include_bytes!(
                    "../assets/realtimetextroundedtest-regular.otf"
                ))?,
                load(include_bytes!(
                    "../assets/realtimetextroundedtest-semibold.otf"
                ))?,
                load(include_bytes!("../assets/NEMESYS-Regular.ttf"))?,
                load(include_bytes!("../assets/BeyondSymbols.ttf"))?,
            ],
            fallback: load_system_fallback(),
        };
        canvas.resize(width, height)?;
        Ok(canvas)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        if width == self.width && height == self.height {
            return Ok(());
        }
        let count = (width as usize)
            .checked_mul(height as usize)
            .filter(|&n| n > 0 && n <= 64 * 1024 * 1024)
            .ok_or("Unsupported window size")?;
        self.pixels
            .try_reserve(count.saturating_sub(self.pixels.len()))
            .map_err(|e| e.to_string())?;
        self.pixels.resize(count, 0xff000000);
        if self.pixels.capacity() > count.saturating_mul(2)
            && self.pixels.capacity() - count >= 256 * 1024
        {
            self.pixels.shrink_to_fit();
        }
        self.width = width;
        self.height = height;
        Ok(())
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn scale(&self) -> f32 {
        self.scale
    }
    pub fn logical_width(&self) -> f32 {
        self.width as f32 / self.scale
    }
    pub fn logical_height(&self) -> f32 {
        self.height as f32 / self.scale
    }
    pub fn set_scale(&mut self, scale: f32) {
        let scale = scale.clamp(1. / 4096., 8.);
        if scale != self.scale && scale.is_finite() {
            self.scale = scale;
            self.glyphs.clear();
        }
    }
    pub fn set_offset(&mut self, x: f32, y: f32) {
        self.offset = (x, y);
    }
    pub fn buffer(&self) -> &[u32] {
        &self.pixels
    }
    pub fn clear(&mut self, rgb: u32) {
        self.pixels.fill(0xff000000 | rgb);
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: u32) {
        let right = ((x + w + self.offset.0) * self.scale)
            .round()
            .clamp(0., self.width as f32) as usize;
        let bottom = ((y + h + self.offset.1) * self.scale)
            .round()
            .clamp(0., self.height as f32) as usize;
        let left = ((x + self.offset.0) * self.scale)
            .round()
            .clamp(0., self.width as f32) as usize;
        let top = ((y + self.offset.1) * self.scale)
            .round()
            .clamp(0., self.height as f32) as usize;
        if left >= right || top >= bottom {
            return;
        }
        let stride = self.width as usize;
        for row in self.pixels[top * stride..bottom * stride].chunks_exact_mut(stride) {
            row[left..right].fill(rgb | 0xff000000);
        }
    }

    /// Subtle vertical hatch inside a filled rectangle, used to distinguish
    /// pre-tracking baseline ("Prior") from live-attributed You/Family segments.
    pub fn fill_hatched_rect(&mut self, x: f32, y: f32, w: f32, h: f32, base: u32, stripe: u32) {
        self.fill_rect(x, y, w, h, base);
        let right = ((x + w + self.offset.0) * self.scale)
            .round()
            .clamp(0., self.width as f32) as usize;
        let bottom = ((y + h + self.offset.1) * self.scale)
            .round()
            .clamp(0., self.height as f32) as usize;
        let left = ((x + self.offset.0) * self.scale)
            .round()
            .clamp(0., self.width as f32) as usize;
        let top = ((y + self.offset.1) * self.scale)
            .round()
            .clamp(0., self.height as f32) as usize;
        if left >= right || top >= bottom {
            return;
        }
        let stride = self.width as usize;
        let step = (6. * self.scale).round().max(4.) as usize;
        let stripe_px = stripe | 0xff000000;
        for (ry, row) in self.pixels[top * stride..bottom * stride]
            .chunks_exact_mut(stride)
            .enumerate()
        {
            for px in left..right {
                if (px + ry) % step < 2 {
                    row[px] = stripe_px;
                }
            }
        }
    }

    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, stroke: f32, rgb: u32) {
        self.fill_rect(x, y, w, stroke, rgb);
        self.fill_rect(x, y + h - stroke, w, stroke, rgb);
        self.fill_rect(x, y, stroke, h, rgb);
        self.fill_rect(x + w - stroke, y, stroke, h, rgb);
    }

    fn surface(&mut self) -> PixmapMut<'_> {
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(
                self.pixels.as_mut_ptr().cast::<u8>(),
                self.pixels.len() * 4,
            )
        };
        PixmapMut::from_bytes(bytes, self.width, self.height).unwrap()
    }
    fn transform(&self) -> Transform {
        Transform::from_row(
            self.scale,
            0.,
            0.,
            self.scale,
            self.offset.0 * self.scale,
            self.offset.1 * self.scale,
        )
    }
    fn paint(rgb: u32) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8, 255);
        paint.anti_alias = true;
        paint
    }
    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, stroke: f32, rgb: u32) {
        let mut path = PathBuilder::new();
        path.move_to(x1, y1);
        path.line_to(x2, y2);
        if let Some(path) = path.finish() {
            let transform = self.transform();
            let stroke = Stroke {
                width: stroke,
                ..Stroke::default()
            };
            self.surface()
                .stroke_path(&path, &Self::paint(rgb), &stroke, transform, None);
        }
    }
    pub fn polyline(&mut self, pts: &[(f32, f32)], stroke: f32, rgb: u32) {
        if pts.len() < 2 {
            return;
        }
        let mut path = PathBuilder::new();
        path.move_to(pts[0].0, pts[0].1);
        for &(x, y) in &pts[1..] {
            path.line_to(x, y);
        }
        if let Some(path) = path.finish() {
            let transform = self.transform();
            let stroke = Stroke {
                width: stroke,
                ..Stroke::default()
            };
            self.surface()
                .stroke_path(&path, &Self::paint(rgb), &stroke, transform, None);
        }
    }
    pub fn circle(&mut self, x: f32, y: f32, r: f32, rgb: u32) {
        if let Some(path) = PathBuilder::from_circle(x, y, r) {
            let transform = self.transform();
            self.surface()
                .fill_path(&path, &Self::paint(rgb), FillRule::Winding, transform, None);
        }
    }
    pub fn text_width(&self, text: &str, size: f32, font: Font) -> f32 {
        glyph_run(
            &self.fonts,
            self.fallback.as_ref(),
            font,
            text,
            size * self.scale,
            |_, _, _, _| {},
        ) / self.scale
    }

    pub fn text(&mut self, x: f32, y: f32, text: &str, size: f32, font: Font, color: u32) {
        let px = size * self.scale;
        let f = &self.fonts[font as usize];
        let scaled = f.as_scaled(em_font(f, px));
        let baseline = ((y + self.offset.1) * self.scale
            + (px + scaled.ascent() + scaled.descent()) * 0.5)
            .round() as i32;
        let left_edge = (x + self.offset.0) * self.scale;
        let source = [(color >> 16) & 255, (color >> 8) & 255, color & 255];
        glyph_run(
            &self.fonts,
            self.fallback.as_ref(),
            font,
            text,
            px,
            |index, id, scale, advance| {
                let glyph = self
                    .glyphs
                    .entry((index, scale.to_bits(), id))
                    .or_insert_with(|| {
                        let outline = if index < 4 {
                            self.fonts[index]
                                .outline_glyph(id.with_scale_and_position(scale, point(0., 0.)))
                        } else {
                            self.fallback.as_ref().and_then(|fb| {
                                fb.outline_glyph(id.with_scale_and_position(scale, point(0., 0.)))
                            })
                        };
                        let Some(outline) = outline else {
                            return Glyph {
                                left: 0,
                                top: 0,
                                width: 0,
                                alpha: Vec::new(),
                            };
                        };
                        let bounds = outline.px_bounds();
                        let width = bounds.width() as usize;
                        let mut alpha = vec![0; width * bounds.height() as usize];
                        outline.draw(|x, y, coverage| {
                            alpha[y as usize * width + x as usize] =
                                (coverage * 255.).round() as u8
                        });
                        Glyph {
                            left: bounds.min.x as i32,
                            top: bounds.min.y as i32,
                            width,
                            alpha,
                        }
                    });
                let left = (left_edge + advance).round() as i32 + glyph.left;
                let top = baseline + glyph.top;
                if glyph.width > 0 {
                    for (dy, row) in glyph.alpha.chunks_exact(glyph.width).enumerate() {
                        let y = top + dy as i32;
                        if y < 0 || y >= self.height as i32 {
                            continue;
                        }
                        for (dx, &alpha) in row.iter().enumerate() {
                            let x = left + dx as i32;
                            if alpha == 0 || x < 0 || x >= self.width as i32 {
                                continue;
                            }
                            let pixel =
                                &mut self.pixels[y as usize * self.width as usize + x as usize];
                            let a = alpha as u32;
                            let mix = |dst, src| (dst * (255 - a) + src * a + 127u32) / 255u32;
                            *pixel = 0xff000000
                                | mix((*pixel >> 16) & 255, source[0]) << 16
                                | mix((*pixel >> 8) & 255, source[1]) << 8
                                | mix(*pixel & 255, source[2]);
                        }
                    }
                }
            },
        );
    }

    #[cfg(test)]
    pub fn save_bmp(&self, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let len = self.pixels.len() as u32 * 4;
        file.write_all(b"BM")?;
        for n in [
            54 + len,
            0,
            54,
            40,
            self.width,
            (-(self.height as i32)) as u32,
            32 << 16 | 1,
            0,
            len,
            0,
            0,
            0,
            0,
        ] {
            file.write_all(&n.to_le_bytes())?;
        }
        for pixel in &self.pixels {
            file.write_all(&pixel.to_le_bytes())?;
        }
        file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_render_brand_and_ui_glyphs() {
        let mut c = Canvas::new(240, 40).unwrap();
        assert!(c.text_width("QUOTA WATCH", 28., Font::Brand) > 100.);
        for ch in "%=−–—≠·(%)←→°…".chars() {
            assert_ne!(c.fonts[3].glyph_id(ch).0, 0, "{ch}");
            let label = ch.to_string();
            c.clear(0);
            c.text(4., 4., &label, 14., Font::Regular, 0xffffff);
            assert!(c.buffer().iter().any(|p| p & 0xffffff != 0), "{ch}");
        }
    }
}
