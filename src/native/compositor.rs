//! Windows.UI.Composition HostBackdropBrush underlay + D3D11 premultiplied swap chain.

use super::host_glass;
use crate::canvas::{Canvas, Rect};
use std::cell::OnceCell;
use windows::Win32::Graphics::{
    Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile},
    Direct3D11::*,
    Dxgi::{
        self,
        Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    },
};
use windows::{
    System::DispatcherQueueController,
    UI::Composition::{
        CompositionRoundedRectangleGeometry, Compositor, ContainerVisual,
        Desktop::DesktopWindowTarget, SpriteVisual,
    },
    Win32::{
        Foundation::{E_FAIL, HMODULE, HWND},
        System::WinRT::{
            Composition::{ICompositorDesktopInterop, ICompositorInterop},
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    },
    core::{Error, Interface, PCSTR, Result},
};

const USE_HOST_BRUSH: u32 = 17;

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: isize,
        attr: u32,
        val: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
}

struct Dispatcher(DispatcherQueueController);
impl Drop for Dispatcher {
    fn drop(&mut self) {
        let _ = self.0.ShutdownQueueAsync();
    }
}
thread_local! {
    static QUEUE: OnceCell<Dispatcher> = const { OnceCell::new() };
}

fn ensure_dispatcher() -> Result<()> {
    QUEUE.with(|slot| {
        if slot.get().is_none() {
            let options = DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            };
            let controller = unsafe { CreateDispatcherQueueController(options)? };
            let _ = slot.set(Dispatcher(controller));
        }
        Ok(())
    })
}

fn request_host_brush(host: isize) -> Result<()> {
    let yes = 1u32;
    windows::core::HRESULT(unsafe {
        DwmSetWindowAttribute(host, USE_HOST_BRUSH, (&raw const yes).cast(), 4)
    })
    .ok()
}

pub struct Scene {
    target: DesktopWindowTarget,
    layer: ContainerVisual,
    backdrop: SpriteVisual,
    lens: SpriteVisual,
    geometry: CompositionRoundedRectangleGeometry,
    focus: Option<Rect>,
    content: SpriteVisual,
    swap: Dxgi::IDXGISwapChain1,
    ctx: ID3D11DeviceContext,
    size: (u32, u32),
    composer: Compositor,
    pipeline: Pass,
    bands: Vec<SpriteVisual>,
    host_strength: f32,
    softness: host_glass::Backdrop,
    tone: host_glass::Tone,
}

impl Scene {
    pub fn new(host: isize, w: u32, h: u32) -> Result<Self> {
        request_host_brush(host)?;
        ensure_dispatcher()?;
        let composer = Compositor::new()?;
        let desktop: ICompositorDesktopInterop = composer.cast()?;
        let raw: ICompositorInterop = composer.cast()?;
        let target = unsafe { desktop.CreateDesktopWindowTarget(HWND(host as *mut _), true)? };
        let layer = composer.CreateContainerVisual()?;
        let backdrop = composer.CreateSpriteVisual()?;
        let content = composer.CreateSpriteVisual()?;
        let host_brush = composer.CreateHostBackdropBrush()?;
        let softness = host_glass::Backdrop::new(&composer, &host_brush)?;
        backdrop.SetBrush(&softness.brush)?;
        backdrop.SetOpacity(0.64)?;
        backdrop.SetIsVisible(false)?;
        let lens = composer.CreateSpriteVisual()?;
        lens.SetBrush(&softness.brush)?;
        lens.SetOpacity(0.42)?;
        lens.SetIsVisible(false)?;
        let geometry = composer.CreateRoundedRectangleGeometry()?;
        let clip = composer.CreateGeometricClipWithGeometry(&geometry)?;
        lens.SetClip(&clip)?;

        let mut dev = None;
        let mut ctx = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut dev),
                None,
                Some(&raw mut ctx),
            )?;
        }
        let dev = dev.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let ctx = ctx.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let factory: Dxgi::IDXGIFactory2 =
            unsafe { Dxgi::CreateDXGIFactory2(Dxgi::DXGI_CREATE_FACTORY_FLAGS(0))? };
        let desc = Dxgi::DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: Dxgi::DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: Dxgi::DXGI_SCALING_STRETCH,
            SwapEffect: Dxgi::DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let swap = unsafe { factory.CreateSwapChainForComposition(&dev, &raw const desc, None)? };
        let front = unsafe { raw.CreateCompositionSurfaceForSwapChain(&swap)? };
        let brush = composer.CreateSurfaceBrushWithSurface(&front)?;
        content.SetBrush(&brush)?;

        let children = layer.Children()?;
        children.InsertAtBottom(&backdrop)?;
        children.InsertAtTop(&lens)?;
        let bands = host_glass::build_bands(&composer, &host_brush, &children).unwrap_or_default();
        let tone = host_glass::Tone::new(&composer, &children)?;
        children.InsertAtTop(&content)?;

        let pipeline = Pass::new(dev, w, h)?;
        let scene = Self {
            target,
            layer,
            backdrop,
            lens,
            geometry,
            focus: None,
            content,
            swap,
            ctx,
            size: (w, h),
            composer,
            pipeline,
            bands,
            host_strength: -1.0,
            softness,
            tone,
        };
        scene.layout(w, h)?;
        scene.target.SetRoot(&scene.layer)?;
        Ok(scene)
    }

    fn layout(&self, w: u32, h: u32) -> Result<()> {
        let mut size = self.layer.Size()?;
        size.X = w as f32;
        size.Y = h as f32;
        self.layer.SetSize(size)?;
        self.backdrop.SetSize(size)?;
        self.lens.SetSize(size)?;
        self.tone.visual.SetSize(size)?;
        self.content.SetSize(size)
    }

    fn aperture(&mut self, rect: Option<Rect>, rail_logical_w: f32) -> Result<()> {
        if self.focus == rect {
            return Ok(());
        }
        if let Some(r) = rect {
            let mut size = self.layer.Size()?;
            size.X = r.w;
            size.Y = r.h;
            self.geometry.SetSize(size)?;
            size.X = 20.0 * (r.w / rail_logical_w.max(1.0));
            size.Y = size.X;
            self.geometry.SetCornerRadius(size)?;
            size.X = r.x;
            size.Y = r.y;
            self.geometry.SetOffset(size)?;
        }
        if !self.bands.is_empty()
            && host_glass::layout_bands(&self.composer, &self.bands, self.size, rect, rail_logical_w)
                .is_err()
        {
            for band in self.bands.drain(..) {
                let _ = band.SetIsVisible(false);
            }
        }
        self.lens.SetIsVisible(rect.is_some())?;
        self.backdrop.SetIsVisible(rect.is_some())?;
        self.focus = rect;
        Ok(())
    }

    pub fn present(&mut self, cv: &Canvas) -> Result<()> {
        let (w, h) = cv.size();
        let (w, h) = (w as u32, h as u32);
        if self.size != (w, h) {
            unsafe {
                self.ctx.ClearState();
                self.swap.ResizeBuffers(
                    2,
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    Dxgi::DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
            self.pipeline.textures = Textures::new(&self.pipeline.dev, w, h)?;
            self.layout(w, h)?;
            self.size = (w, h);
            self.focus = None;
        }
        let params = &cv.glass;
        let sc = params[2].max(0.5);
        let solid = params[21] > 0.5;
        self.tone.set(params[4], params[3] > 0.5)?;
        let (k, sigma) = host_glass::host_parameters(params[4], params[11], sc, solid);
        if sigma > 0.0 {
            self.softness.set(sigma)?;
        }
        if (self.host_strength - k).abs() > 1e-4 {
            self.backdrop.SetOpacity(k)?;
            self.lens.SetOpacity(0.40 * k)?;
            for band in &self.bands {
                band.SetOpacity(0.24 * k * (1.0 - k))?;
            }
            self.host_strength = k;
        }
        let rail_logical_w = params[16].max(200.0);
        let rail = Rect::new(-20.0 * sc, 0.0, (rail_logical_w + 20.0) * sc, h as f32);
        self.aperture((k > 0.0).then_some(rail), rail_logical_w + 20.0)?;

        unsafe {
            let buffer: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            self.pipeline.paint(&self.ctx, &buffer, w, h, cv, params)?;
            self.swap.Present(0, Dxgi::DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = self.target.Close();
        let _ = self.composer.Close();
    }
}

fn compile(entry: &'static [u8], target: &'static [u8]) -> Result<Vec<u8>> {
    let source = include_bytes!("material.hlsl");
    let (mut code, mut error) = (None, None);
    unsafe {
        let hr = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr()),
            PCSTR(target.as_ptr()),
            1 << 15,
            0,
            &raw mut code,
            Some(&raw mut error),
        );
        if let Some(e) = error
            && hr.is_err()
        {
            let bytes =
                std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize());
            return Err(Error::new(
                E_FAIL,
                String::from_utf8_lossy(bytes).into_owned(),
            ));
        }
        hr?;
        let blob = code.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        Ok(
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
                .to_vec(),
        )
    }
}

struct Textures {
    back: ID3D11Texture2D,
    ink: ID3D11Texture2D,
    fills: ID3D11Texture2D,
    views: [Option<ID3D11ShaderResourceView>; 3],
}

fn create_tex(dev: &ID3D11Device, w: u32, h: u32) -> Result<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let mut t = None;
    unsafe {
        dev.CreateTexture2D(&d, None, Some(&raw mut t))?;
    }
    t.ok_or_else(|| Error::from_hresult(E_FAIL))
}

impl Textures {
    fn new(dev: &ID3D11Device, w: u32, h: u32) -> Result<Self> {
        let back = create_tex(dev, w, h)?;
        let ink = create_tex(dev, w, h)?;
        let fills = create_tex(dev, w, h)?;
        let mut views = [None, None, None];
        unsafe {
            dev.CreateShaderResourceView(&back, None, Some(&raw mut views[0]))?;
            dev.CreateShaderResourceView(&ink, None, Some(&raw mut views[1]))?;
            dev.CreateShaderResourceView(&fills, None, Some(&raw mut views[2]))?;
        }
        Ok(Self {
            back,
            ink,
            fills,
            views,
        })
    }
}

struct Pass {
    dev: ID3D11Device,
    v: ID3D11VertexShader,
    p: ID3D11PixelShader,
    uniforms: [Option<ID3D11Buffer>; 1],
    sampler: [Option<ID3D11SamplerState>; 1],
    textures: Textures,
}

impl Pass {
    fn new(dev: ID3D11Device, w: u32, h: u32) -> Result<Self> {
        let (mut v, mut p, mut b, mut s) = (None, None, None, None);
        unsafe {
            dev.CreateVertexShader(&compile(b"vert\0", b"vs_5_0\0")?, None, Some(&raw mut v))?;
            dev.CreatePixelShader(&compile(b"frag\0", b"ps_5_0\0")?, None, Some(&raw mut p))?;
            let buffer = D3D11_BUFFER_DESC {
                ByteWidth: 96,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            dev.CreateBuffer(&buffer, None, Some(&raw mut b))?;
            let sampler = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: 0.,
                ..Default::default()
            };
            dev.CreateSamplerState(&sampler, Some(&raw mut s))?;
        }
        let missing = || Error::from_hresult(E_FAIL);
        let textures = Textures::new(&dev, w, h)?;
        Ok(Self {
            dev,
            textures,
            v: v.ok_or_else(missing)?,
            p: p.ok_or_else(missing)?,
            uniforms: [b],
            sampler: [s],
        })
    }

    fn paint(
        &self,
        ctx: &ID3D11DeviceContext,
        buffer: &ID3D11Texture2D,
        w: u32,
        h: u32,
        cv: &Canvas,
        u: &[f32; 24],
    ) -> Result<()> {
        let expected = (w as usize) * (h as usize);
        if cv.content.len() != expected || cv.pixels.len() != expected || cv.surfaces.len() != expected
        {
            return Err(Error::new(E_FAIL, "Canvas plane size mismatch"));
        }
        let mut rt = None;
        unsafe {
            self.dev
                .CreateRenderTargetView(buffer, None, Some(&raw mut rt))?;
            let t = &self.textures;
            ctx.UpdateSubresource(&t.back, 0, None, cv.content.as_ptr().cast(), w * 4, 0);
            ctx.UpdateSubresource(&t.ink, 0, None, cv.pixels.as_ptr().cast(), w * 4, 0);
            ctx.UpdateSubresource(&t.fills, 0, None, cv.surfaces.as_ptr().cast(), w * 4, 0);
            let constant = self.uniforms[0]
                .as_ref()
                .ok_or_else(|| Error::from_hresult(E_FAIL))?;
            ctx.UpdateSubresource(constant, 0, None, u.as_ptr().cast(), 0, 0);
            ctx.OMSetRenderTargets(Some(&[rt]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.v, None);
            ctx.PSSetShader(&self.p, None);
            ctx.PSSetSamplers(0, Some(&self.sampler));
            ctx.PSSetConstantBuffers(0, Some(&self.uniforms));
            ctx.PSSetShaderResources(0, Some(&t.views));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}
