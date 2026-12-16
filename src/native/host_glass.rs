//! Windows HostBackdropBrush + D2D GaussianBlur + Adaptive Tone + Affine shoulder bands.
//! Adapted directly from Nyades Pulse's Liquid Glass compositor stack.

use crate::canvas::Rect;
use std::sync::Mutex;
use windows::Foundation::{IPropertyValue, PropertyValue as P};
use windows::Graphics::Effects::*;
use windows::UI::Composition::{
    CompositionBackdropBrush, CompositionColorBrush, CompositionEffectBrush,
    CompositionEffectSourceParameter, Compositor, SpriteVisual, VisualCollection,
};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
use windows::Win32::System::WinRT::Graphics::Direct2D::*;
use windows::core::{GUID, HSTRING, Interface, PCWSTR, Result, implement};

const BLUR: GUID = GUID::from_u128(0x1feb6d69_2fe6_4ac9_8c58_1d7f93e7a6a5);
const AFFINE: GUID = GUID::from_u128(0x6aa97485_6354_4cfc_908c_e4a74f62c96c);

#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Node {
    id: GUID,
    name: Mutex<HSTRING>,
    properties: Vec<IPropertyValue>,
    source: IGraphicsEffectSource,
}
impl IGraphicsEffectSource_Impl for Node_Impl {}
impl IGraphicsEffect_Impl for Node_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self
            .name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }
    fn SetName(&self, name: &HSTRING) -> Result<()> {
        *self
            .name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = name.clone();
        Ok(())
    }
}
impl IGraphicsEffectD2D1Interop_Impl for Node_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.id)
    }
    fn GetNamedPropertyMapping(
        &self,
        name: &PCWSTR,
        index: *mut u32,
        mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        if self.id != BLUR || name.is_null() || index.is_null() || mapping.is_null() {
            return Err(E_INVALIDARG.into());
        }
        if unsafe { name.to_string() }.ok().as_deref() != Some("StandardDeviation") {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            index.write(0);
            mapping.write(GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT);
        }
        Ok(())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.properties.len() as u32)
    }
    fn GetProperty(&self, i: u32) -> Result<IPropertyValue> {
        self.properties
            .get(i as usize)
            .cloned()
            .ok_or_else(|| E_INVALIDARG.into())
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
    fn GetSource(&self, i: u32) -> Result<IGraphicsEffectSource> {
        if i != 0 {
            return Err(E_INVALIDARG.into());
        }
        Ok(self.source.clone())
    }
}

pub fn build_bands(
    comp: &Compositor,
    host: &CompositionBackdropBrush,
    children: &VisualCollection,
) -> Result<Vec<SpriteVisual>> {
    let key = HSTRING::from("BackdropSrc");
    let mut out = Vec::new();
    for (dx, dy) in [(-3.5, 0.), (3.5, 0.), (0., -3.5), (0., 3.5)] {
        let blur: IGraphicsEffect = Node {
            id: BLUR,
            name: Mutex::new("RequiredBlur".into()),
            properties: vec![
                P::CreateSingle(2.)?.cast()?,
                P::CreateUInt32(1)?.cast()?,
                P::CreateUInt32(1)?.cast()?,
            ],
            source: CompositionEffectSourceParameter::Create(&key)?.cast()?,
        }
        .into();
        let transform: IGraphicsEffect = Node {
            id: AFFINE,
            name: Mutex::new("Refraction".into()),
            properties: vec![
                P::CreateUInt32(1)?.cast()?,
                P::CreateUInt32(1)?.cast()?,
                P::CreateSingleArray(&[1., 0., 0., 1., dx, dy])?.cast()?,
                P::CreateSingle(0.)?.cast()?,
            ],
            source: blur.cast()?,
        }
        .into();
        let factory = comp.CreateEffectFactory(&transform)?;
        let brush = factory.CreateBrush()?;
        brush.SetSourceParameter(&key, host)?;
        let band = comp.CreateSpriteVisual()?;
        band.SetBrush(&brush)?;
        band.SetOpacity(0.82)?;
        band.SetIsVisible(false)?;
        out.push(band);
    }
    for band in &out {
        children.InsertAtTop(band)?;
    }
    Ok(out)
}

pub fn layout_bands(
    comp: &Compositor,
    bands: &[SpriteVisual],
    (w, h): (u32, u32),
    rect: Option<Rect>,
    rail_logical_w: f32,
) -> Result<()> {
    if let Some(r) = rect {
        let sc = r.w / rail_logical_w.max(1.0);
        let mut size = bands
            .first()
            .ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?
            .Size()?;
        size.X = w as f32;
        size.Y = h as f32;
        let lh = h as f32 / sc.max(0.5);
        let clips = [
            (0., 28., 6., (lh - 28.).max(32.)),
            (rail_logical_w - 7., 28., rail_logical_w, (lh - 28.).max(32.)),
            (16., 0., rail_logical_w - 16., 5.),
            (16., (lh - 5.).max(6.), rail_logical_w - 16., lh),
        ];
        for (band, (x0, y0, x1, y1)) in bands.iter().zip(clips) {
            band.SetSize(size)?;
            let clip = comp.CreateInsetClipWithInsets(
                x0 * sc,
                y0 * sc,
                (size.X - x1 * sc).max(0.),
                (size.Y - y1 * sc).max(0.),
            )?;
            band.SetClip(&clip)?;
            band.SetIsVisible(true)?;
        }
    } else {
        for b in bands {
            b.SetIsVisible(false)?;
        }
    }
    Ok(())
}

pub struct Backdrop {
    pub brush: CompositionEffectBrush,
    key: HSTRING,
    sigma: f32,
}

impl Backdrop {
    pub fn new(comp: &Compositor, source: &CompositionBackdropBrush) -> Result<Self> {
        let key: HSTRING = "GlassBlur.StandardDeviation".into();
        let name: HSTRING = "BackdropSrc".into();
        let effect: IGraphicsEffect = Node {
            id: BLUR,
            name: Mutex::new("GlassBlur".into()),
            properties: vec![
                P::CreateSingle(2.)?.cast()?,
                P::CreateUInt32(1)?.cast()?,
                P::CreateUInt32(1)?.cast()?,
            ],
            source: CompositionEffectSourceParameter::Create(&name)?.cast()?,
        }
        .into();
        let props: windows_collections::IIterable<HSTRING> = vec![key.clone()].into();
        let factory = comp.CreateEffectFactoryWithProperties(&effect, &props)?;
        let brush = factory.CreateBrush()?;
        brush.SetSourceParameter(&name, source)?;
        let mut b = Self {
            brush,
            key,
            sigma: -1.,
        };
        b.set(2.)?;
        Ok(b)
    }

    pub fn set(&mut self, sigma: f32) -> Result<()> {
        if (self.sigma - sigma).abs() > 1e-3 {
            self.brush.Properties()?.InsertScalar(&self.key, sigma)?;
            self.sigma = sigma;
        }
        Ok(())
    }
}

/// Computes host backdrop opacity and D2D Gaussian standard deviation.
/// Blur = 0, opacity = 100%, or Reduce Transparency bypasses host filters completely.
pub fn host_parameters(opacity: f32, blur: f32, scale: f32, solid: bool) -> (f32, f32) {
    let b = blur.clamp(0., 1.);
    if !(0.0..1.0).contains(&opacity) || solid || !b.is_finite() || b <= 0. {
        return (0., 0.);
    }
    let amount = 1. - (1. - b).powi(4);
    let sigma = (2. + 28. * b * b) * scale.clamp(0.5, 3.0);
    (amount, sigma.max(2.))
}

pub struct Tone {
    pub visual: SpriteVisual,
    dark: CompositionColorBrush,
    light: CompositionColorBrush,
    state: f32,
}

impl Tone {
    pub fn new(comp: &Compositor, children: &VisualCollection) -> Result<Self> {
        let color = |x| windows::UI::Color {
            A: 255,
            R: x,
            G: x,
            B: x,
        };
        let dark = comp.CreateColorBrushWithColor(color(0))?;
        let light = comp.CreateColorBrushWithColor(color(255))?;
        let visual = comp.CreateSpriteVisual()?;
        visual.SetIsVisible(false)?;
        visual.SetOpacity(0.)?;
        children.InsertAtTop(&visual)?;
        Ok(Self {
            visual,
            dark,
            light,
            state: 0.,
        })
    }

    pub fn set(&mut self, alpha: f32, dark: bool) -> Result<()> {
        let next = Self::strength(alpha, dark);
        if (next - self.state).abs() > 1e-4 {
            self.visual
                .SetBrush(if dark { &self.dark } else { &self.light })?;
            self.visual.SetOpacity(next.abs())?;
            self.visual.SetIsVisible(next != 0.)?;
            self.state = next;
        }
        Ok(())
    }

    fn strength(alpha: f32, dark: bool) -> f32 {
        let a = alpha.clamp(0., 1.);
        if a >= 1. {
            return 0.;
        }
        // Exact Nyades Pulse adaptive neutral tone curve:
        // zero tint at 0% opacity (pure optical blur), smooth ramp through 0..23%.
        let x = (a / 0.23).min(1.);
        let range = x * x * (3. - 2. * x);
        range * if dark { -0.717 } else { 0.552 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_blur_and_tone_are_monotone_and_respect_solid() {
        for dark in [false, true] {
            let mut old = 1.0;
            for i in 0..=100 {
                let a = i as f32 / 100.0;
                let t = Tone::strength(a, dark);
                let transmitted = (1.0 - a) * (1.0 - t.abs());
                assert!(transmitted <= old + 1e-6);
                old = transmitted;
            }
        }
        assert_eq!(host_parameters(1.0, 0.7, 1.0, false), (0.0, 0.0));
        assert_eq!(host_parameters(0.2, 0.7, 1.0, true), (0.0, 0.0));
        assert_eq!(host_parameters(0.2, 0.0, 1.0, false), (0.0, 0.0));
        assert!(host_parameters(0.2, 0.7, 1.25, false).1 > 10.0);
    }
}
