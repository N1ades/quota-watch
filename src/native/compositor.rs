//! Windows.UI.Composition + D3D11 capture-safe WGC HostBackdrop lens + 5-level bicubic mipmap
//! pyramid + MasterKPG/rust-glass optical pixel shader swap chain.

use super::desktop_capture::{DesktopCapture, ScreenRect};
use super::host_glass::{self, HostOptics};
use crate::canvas::{Canvas, GlassElement, MAX_GLASS_ELEMENTS, TILE_SIZE, valid_tile_row_mask};
use std::cell::OnceCell;
use windows::Win32::Graphics::{
    Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_BUFFER,
        D3D_SRV_DIMENSION_TEXTURE2D, Fxc::D3DCompile,
    },
    Direct3D11::*,
    Dxgi::{
        self,
        Common::{
            DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
            DXGI_SAMPLE_DESC,
        },
    },
};
use windows::{
    System::DispatcherQueueController,
    UI::Composition::{Compositor, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual},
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
const PYR_MIPS: u32 = 6; // mip 0 (full) + 5 tent-downsample levels (matches rust-glass)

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
    content: SpriteVisual,
    factory: Dxgi::IDXGIFactory2,
    swap: Dxgi::IDXGISwapChain1,
    ctx: ID3D11DeviceContext,
    size: (u32, u32),
    layout_size: (u32, u32),
    composer: Compositor,
    pipeline: Pass,
    capture: Option<DesktopCapture>,
    live_active: bool,
    has_painted: bool,
    last_uniforms: [f32; 32],
    last_has_overlay_bg: bool,
    host_strength: f32,
    softness: host_glass::Backdrop,
    bands: Option<host_glass::EdgeBands>,
    tone: host_glass::Tone,
}

fn create_composition_swapchain(
    factory: &Dxgi::IDXGIFactory2,
    dev: &ID3D11Device,
    w: u32,
    h: u32,
) -> Result<Dxgi::IDXGISwapChain1> {
    let mut desc = Dxgi::DXGI_SWAP_CHAIN_DESC1 {
        Width: w.max(1),
        Height: h.max(1),
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: Dxgi::DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: Dxgi::DXGI_SCALING_STRETCH,
        SwapEffect: Dxgi::DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };
    match unsafe { factory.CreateSwapChainForComposition(dev, &raw const desc, None) } {
        Ok(s) => Ok(s),
        Err(_) => {
            desc.SwapEffect = Dxgi::DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
            unsafe { factory.CreateSwapChainForComposition(dev, &raw const desc, None) }
        }
    }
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
        // Limit DXGI GPU frame queue to 1 so dragging never backs up 2–3 frames behind the cursor.
        if let Ok(dxgi1) = dev.cast::<Dxgi::IDXGIDevice1>() {
            unsafe {
                let _ = dxgi1.SetMaximumFrameLatency(1);
            }
        }
        let factory: Dxgi::IDXGIFactory2 =
            unsafe { Dxgi::CreateDXGIFactory2(Dxgi::DXGI_CREATE_FACTORY_FLAGS(0))? };
        let swap = create_composition_swapchain(&factory, &dev, w, h)?;
        let front = unsafe { raw.CreateCompositionSurfaceForSwapChain(&swap)? };
        let brush = composer.CreateSurfaceBrushWithSurface(&front)?;
        content.SetBrush(&brush)?;

        let children = layer.Children()?;
        children.InsertAtBottom(&backdrop)?;
        let bands = host_glass::EdgeBands::new(&composer, &host_brush, &children).ok();
        let tone = host_glass::Tone::new(&composer, &children)?;
        children.InsertAtTop(&content)?;

        let capture = DesktopCapture::new(host, &dev, w, h).ok();
        let pipeline = Pass::new(dev, w, h)?;
        let mut scene = Self {
            target,
            layer,
            backdrop,
            content,
            factory,
            swap,
            ctx,
            size: (w, h),
            layout_size: (w, h),
            composer,
            pipeline,
            capture,
            live_active: false,
            has_painted: false,
            last_uniforms: [0.0; 32],
            last_has_overlay_bg: false,
            host_strength: -1.0,
            softness,
            bands,
            tone,
        };
        scene.layout(w, h)?;
        scene.target.SetRoot(&scene.layer)?;
        Ok(scene)
    }

    fn layout(&mut self, w: u32, h: u32) -> Result<()> {
        let mut size = self.layer.Size()?;
        size.X = w as f32;
        size.Y = h as f32;
        self.layer.SetSize(size)?;
        self.backdrop.SetSize(size)?;
        self.tone.visual.SetSize(size)?;
        self.content.SetSize(size)?;
        self.layout_size = (w, h);
        Ok(())
    }

    pub fn deactivate_backdrop(&mut self) {
        self.live_active = false;
        if let Some(cap) = self.capture.as_mut() {
            cap.deactivate();
        }
    }

    /// Non-blocking check whether any underlying window behind Quota Watch updated or moved.
    /// Costs < 0.05 ms when desktop is static so idle GPU usage stays 0%.
    pub fn poll_desktop_dirty(&mut self, want_live: bool) -> bool {
        if !want_live {
            self.deactivate_backdrop();
            return false;
        }
        self.live_active = true;
        if let Some(cap) = self.capture.as_mut() {
            cap.update(&self.ctx)
        } else {
            false
        }
    }

    /// Returns true once live Windows desktop capture has produced a valid texture for `want_live`,
    /// allowing `Canvas` to skip dead CPU `content`/`surfaces` plane work.
    pub fn live_desktop_ready(&self, want_live: bool) -> bool {
        want_live && self.capture.as_ref().is_some_and(DesktopCapture::has_valid_frame)
    }

    pub fn has_painted_live(&self) -> bool {
        self.has_painted && self.live_active
    }

    /// Ultra-fast GPU-only pointer specular light update (~10 us CPU, 0 bytes texture upload,
    /// skips desktop copy & blur pyramid!). Used when pointer moves inside window with unchanged ink.
    pub fn present_pointer_only(&mut self, mx: f32, my: f32, chrome_glow: f32) -> bool {
        if !self.live_active || !self.has_painted {
            return false;
        }
        self.last_uniforms[7] = chrome_glow;
        self.last_uniforms[19] = my;
        self.last_uniforms[20] = mx;
        let (w, h) = self.size;
        unsafe {
            let Ok(buffer) = self.swap.GetBuffer::<ID3D11Texture2D>(0) else {
                return false;
            };
            if self
                .pipeline
                .repaint_uniforms_only(&self.ctx, &buffer, w, h, &self.last_uniforms)
                .is_err()
            {
                return false;
            }
            self.ctx
                .CopyResource(&self.pipeline.textures.last_frame, &buffer);
            let _ = self.swap.Present(0, Dxgi::DXGI_PRESENT(0));
        }
        true
    }

    /// Fast pure-GPU backdrop update when stationary desktop behind Quota Watch changed
    /// (zero CPU software rasterization and zero PCIe UI texture uploads -> ~0.1% idle CPU!).
    pub fn present_backdrop_only(&mut self) -> bool {
        if !self.live_active || !self.has_painted {
            return false;
        }
        let Some(cap) = self.capture.as_ref() else {
            return false;
        };
        if !cap.has_valid_frame() {
            return false;
        }
        let (w, h) = self.size;
        let desktop_tex = (&cap.crop_tex, cap.crop_srv.as_ref());
        unsafe {
            let Ok(buffer) = self.swap.GetBuffer::<ID3D11Texture2D>(0) else {
                return false;
            };
            if self
                .pipeline
                .repaint_desktop(
                    &self.ctx,
                    &buffer,
                    w,
                    h,
                    &self.last_uniforms,
                    self.last_has_overlay_bg,
                    desktop_tex,
                )
                .is_err()
            {
                return false;
            }
            self.ctx
                .CopyResource(&self.pipeline.textures.last_frame, &buffer);
            let _ = self.swap.Present(0, Dxgi::DXGI_PRESENT(0));
        }
        true
    }

    /// Pre-warms nearby underlying windows when a drag begins so crossing window boundaries is instant.
    pub fn prewarm_drag_windows(&mut self) {
        if self.live_active
            && let Some(cap) = self.capture.as_mut()
        {
            cap.prewarm_nearby(&self.ctx);
        }
    }

    /// Handles cross-monitor `WM_DPICHANGED` live mid-drag: stretches the DirectComposition
    /// visual cleanly to the new DPI window dimensions, invalidates the old monitor's Z-order
    /// cache, pre-warms windows on the new monitor, and immediately repaints the new background.
    pub fn on_dpi_changed(&mut self, new_rect: ScreenRect) {
        let nw = new_rect.width().max(1) as u32;
        let nh = new_rect.height().max(1) as u32;
        if self.layout_size != (nw, nh) {
            let _ = self.layout(nw, nh);
        }
        if let Some(cap) = self.capture.as_mut() {
            cap.invalidate_geometry();
            if self.live_active {
                cap.prewarm_nearby(&self.ctx);
            }
        }
        let _ = self.repaint_backdrop_during_drag(Some(new_rect), false);
    }

    /// Zero-lag GPU-only backdrop re-refraction during native Win32 `HTCAPTION` window dragging:
    /// accepts an optional predicted pre-move `override_rect` from `WM_MOVING` so the new GPU frame
    /// is flushed to the `FLIP_DISCARD` swapchain BEFORE Windows commits the move to DWM!
    pub fn repaint_backdrop_during_drag(
        &mut self,
        override_rect: Option<ScreenRect>,
        copy_last_frame: bool,
    ) -> bool {
        if !self.live_active || !self.has_painted {
            return false;
        }
        let Some(cap) = self.capture.as_mut() else {
            return false;
        };
        let fresh = cap.update_at(&self.ctx, override_rect, true);
        if !fresh || !cap.has_valid_frame() {
            return false;
        }
        let (hw, hh) = cap.last_host_size();
        if hw > 0 && hh > 0 && self.layout_size != (hw, hh) {
            let _ = self.layout(hw, hh);
        }
        let (w, h) = self.size;
        let Some(cap) = self.capture.as_ref() else {
            return false;
        };
        let desktop_tex = (&cap.crop_tex, cap.crop_srv.as_ref());
        unsafe {
            let Ok(buffer) = self.swap.GetBuffer::<ID3D11Texture2D>(0) else {
                return false;
            };
            if self
                .pipeline
                .repaint_desktop(
                    &self.ctx,
                    &buffer,
                    w,
                    h,
                    &self.last_uniforms,
                    self.last_has_overlay_bg,
                    desktop_tex,
                )
                .is_err()
            {
                return false;
            }
            if copy_last_frame {
                self.ctx
                    .CopyResource(&self.pipeline.textures.last_frame, &buffer);
            }
            let _ = self.swap.Present(0, Dxgi::DXGI_PRESENT(0));
            self.ctx.Flush();
        }
        true
    }

    /// Reads back the latest rendered GPU glass frame (including real refracted Windows desktop)
    /// as straight BGRA pixels for one-click clipboard screenshots (`Ctrl+Shift+S`).
    pub fn readback_last_frame(&self) -> Result<(u32, u32, Vec<u8>)> {
        let (w, h) = self.size;
        let stage_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut stage = None;
        unsafe {
            self.pipeline
                .dev
                .CreateTexture2D(&stage_desc, None, Some(&raw mut stage))?;
            let stage = stage.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            self.ctx
                .CopyResource(&stage, &self.pipeline.textures.last_frame);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(&stage, 0, D3D11_MAP_READ, 0, Some(&raw mut m))?;
            let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
            let src = std::slice::from_raw_parts(m.pData.cast::<u8>(), (m.RowPitch as usize) * h as usize);
            for y in 0..h as usize {
                let srow = &src[y * m.RowPitch as usize..y * m.RowPitch as usize + (w as usize) * 4];
                let drow = &mut out[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
                drow.copy_from_slice(srow);
            }
            self.ctx.Unmap(&stage, 0);
            Ok((w, h, out))
        }
    }

    pub fn present(&mut self, cv: &Canvas, want_live_desktop: bool) -> Result<()> {
        let (w, h) = cv.size();
        let (w, h) = (w as u32, h as u32);
        let resizing = self.size != (w, h);

        // Zero-flicker cross-monitor DPI resize:
        // Keep the old swapchain displaying smoothly while we allocate the new-size textures,
        // preserve & update the live backdrop, and render+flush a brand-new composition swapchain
        // offscreen — then atomically attach its finished surface brush in one DWM transaction!
        let mut staged_swap = None;
        if resizing {
            self.pipeline.textures = Textures::new(&self.pipeline.dev, w, h)?;
            if let Some(cap) = self.capture.as_mut() {
                let _ = cap.resize(&self.ctx, w, h);
            }
            if let Ok(fresh) = create_composition_swapchain(&self.factory, &self.pipeline.dev, w, h) {
                staged_swap = Some(fresh);
            } else {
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
                self.size = (w, h);
            }
        }

        let params = &cv.glass;
        let sc = params[2].max(0.5);
        let solid = params[21] > 0.5 || params[4] >= 0.999;
        let live_wanted = want_live_desktop && !solid;

        let mut desktop_active = false;
        if live_wanted {
            self.live_active = true;
            if let Some(cap) = self.capture.as_mut() {
                let _ = cap.update(&self.ctx);
                desktop_active = cap.has_valid_frame();
            }
        } else {
            self.deactivate_backdrop();
        }

        let opt = HostOptics {
            opacity: params[4],
            blur: params[11],
            refraction: params[24],
            dispersion: params[25],
            depth: params[26],
            scale: sc,
            dark: params[3] > 0.5,
            solid: solid || desktop_active,
        };

        if desktop_active {
            // When zero-copy GPU desktop refraction is active, our D3D11 shader renders BOTH the
            // refracted/blurred desktop AND the UI directly — disable DWM HostBackdrop layers!
            self.tone.set(1.0, opt.dark)?;
            if self.host_strength != 0.0 {
                self.backdrop.SetOpacity(0.0)?;
                self.backdrop.SetIsVisible(false)?;
                self.host_strength = 0.0;
            }
            if let Some(bands) = self.bands.as_mut() {
                let _ = bands.update(&self.composer, (w, h), params[16].max(200.0), opt);
            }
        } else {
            self.tone.set(opt.opacity, opt.dark)?;
            let (k, sigma) = host_glass::host_optical_parameters(opt);
            if sigma > 0.0 {
                self.softness.set(sigma)?;
            }
            if (self.host_strength - k).abs() > 1e-4 {
                self.backdrop.SetOpacity(k)?;
                self.backdrop.SetIsVisible(k > 0.0)?;
                self.host_strength = k;
            }
            if let Some(bands) = self.bands.as_mut()
                && bands
                    .update(&self.composer, (w, h), params[16].max(200.0), opt)
                    .is_err()
            {
                self.bands = None;
            }
        }

        let mut cached_u = *params;
        cached_u[27] = cv.glass_elements.len().min(MAX_GLASS_ELEMENTS) as f32;
        cached_u[28] = if desktop_active { 1.0 } else { 0.0 };
        self.last_uniforms = cached_u;
        self.last_has_overlay_bg = cv.has_overlay_bg && cv.overlay_bg.len() == (w as usize) * (h as usize);

        if let Some(new_swap) = staged_swap {
            let desktop_tex = if desktop_active {
                self.capture.as_ref().map(|c| (&c.crop_tex, c.crop_srv.as_ref()))
            } else {
                None
            };
            unsafe {
                let buffer: ID3D11Texture2D = new_swap.GetBuffer(0)?;
                self.pipeline
                    .paint(&self.ctx, &buffer, w, h, cv, params, desktop_tex, false)?;
                self.ctx
                    .CopyResource(&self.pipeline.textures.last_frame, &buffer);
                new_swap.Present(0, Dxgi::DXGI_PRESENT(0)).ok()?;
                self.ctx.Flush();
            }
            let raw: ICompositorInterop = self.composer.cast()?;
            let front = unsafe { raw.CreateCompositionSurfaceForSwapChain(&new_swap)? };
            let brush = self.composer.CreateSurfaceBrushWithSurface(&front)?;
            self.content.SetBrush(&brush)?;
            if self.layout_size != (w, h) {
                self.layout(w, h)?;
            }
            self.swap = new_swap;
            self.size = (w, h);
        } else {
            if self.layout_size != (w, h) {
                self.layout(w, h)?;
            }
            let desktop_tex = if desktop_active {
                self.capture.as_ref().map(|c| (&c.crop_tex, c.crop_srv.as_ref()))
            } else {
                None
            };
            unsafe {
                let buffer: ID3D11Texture2D = self.swap.GetBuffer(0)?;
                self.pipeline
                    .paint(&self.ctx, &buffer, w, h, cv, params, desktop_tex, false)?;
                self.ctx
                    .CopyResource(&self.pipeline.textures.last_frame, &buffer);
                self.swap.Present(0, Dxgi::DXGI_PRESENT(0)).ok()?;
            }
        }
        self.has_painted = true;
        Ok(())
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.capture = None;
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

const SHADER_CACHE_MAGIC: &[u8; 4] = b"QWS1";

fn shader_cache_path() -> Option<std::path::PathBuf> {
    crate::config::data_dir().ok().map(|d| d.join("shader-cache.dxbc"))
}

fn read_shader_cache(expected_hash: &[u8; 32]) -> Option<[Vec<u8>; 4]> {
    let bytes = std::fs::read(shader_cache_path()?).ok()?;
    if bytes.len() < 4 + 32 + 16 || &bytes[..4] != SHADER_CACHE_MAGIC || &bytes[4..36] != expected_hash
    {
        return None;
    }
    let mut off = 36usize;
    let mut lens = [0usize; 4];
    for len in &mut lens {
        *len = u32::from_le_bytes(bytes[off..off + 4].try_into().ok()?) as usize;
        off += 4;
        if *len == 0 || *len > 2 * 1024 * 1024 {
            return None;
        }
    }
    let total: usize = lens.iter().sum();
    if off + total != bytes.len() {
        return None;
    }
    let mut out = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for (slot, len) in out.iter_mut().zip(lens) {
        *slot = bytes[off..off + len].to_vec();
        off += len;
    }
    Some(out)
}

fn write_shader_cache(hash: &[u8; 32], blobs: &[Vec<u8>; 4]) {
    let Some(path) = shader_cache_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let total: usize = 4 + 32 + 16 + blobs.iter().map(Vec::len).sum::<usize>();
    let mut buf = Vec::with_capacity(total);
    buf.extend_from_slice(SHADER_CACHE_MAGIC);
    buf.extend_from_slice(hash);
    for b in blobs {
        buf.extend_from_slice(&(b.len() as u32).to_le_bytes());
    }
    for b in blobs {
        buf.extend_from_slice(b);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, &buf).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn compile_all_shaders() -> Result<[Vec<u8>; 4]> {
    Ok([
        compile(b"vert\0", b"vs_5_0\0")?,
        compile(b"compose_bg\0", b"ps_5_0\0")?,
        compile(b"downsample\0", b"ps_5_0\0")?,
        compile(b"frag\0", b"ps_5_0\0")?,
    ])
}

fn load_or_compile_shaders() -> Result<([Vec<u8>; 4], bool)> {
    let hash = crate::crypto::sha256(include_bytes!("material.hlsl")).ok();
    if let Some(h) = &hash
        && let Some(cached) = read_shader_cache(h)
    {
        return Ok((cached, true));
    }
    let compiled = compile_all_shaders()?;
    if let Some(h) = &hash {
        write_shader_cache(h, &compiled);
    }
    Ok((compiled, false))
}

fn create_shaders(
    dev: &ID3D11Device,
    blobs: &[Vec<u8>; 4],
) -> Result<(
    ID3D11VertexShader,
    ID3D11PixelShader,
    ID3D11PixelShader,
    ID3D11PixelShader,
)> {
    let (mut v, mut p_compose, mut p_blur, mut p_main) = (None, None, None, None);
    unsafe {
        dev.CreateVertexShader(&blobs[0], None, Some(&raw mut v))?;
        dev.CreatePixelShader(&blobs[1], None, Some(&raw mut p_compose))?;
        dev.CreatePixelShader(&blobs[2], None, Some(&raw mut p_blur))?;
        dev.CreatePixelShader(&blobs[3], None, Some(&raw mut p_main))?;
    }
    Ok((
        v.ok_or_else(|| Error::from_hresult(E_FAIL))?,
        p_compose.ok_or_else(|| Error::from_hresult(E_FAIL))?,
        p_blur.ok_or_else(|| Error::from_hresult(E_FAIL))?,
        p_main.ok_or_else(|| Error::from_hresult(E_FAIL))?,
    ))
}

struct Textures {
    back_pyr: ID3D11Texture2D,
    back_full_srv: Option<ID3D11ShaderResourceView>,
    mip0_rtv: Option<ID3D11RenderTargetView>,
    mip_srvs: [Option<ID3D11ShaderResourceView>; 5],
    mip_rtvs: [Option<ID3D11RenderTargetView>; 5],
    ink: ID3D11Texture2D,
    fills: ID3D11Texture2D,
    overlay_tex: ID3D11Texture2D,
    last_frame: ID3D11Texture2D,
    ink_srv: Option<ID3D11ShaderResourceView>,
    fills_srv: Option<ID3D11ShaderResourceView>,
    overlay_srv: Option<ID3D11ShaderResourceView>,
    w: u32,
    h: u32,
    tile_cols: usize,
    tile_rows: usize,
    ink_gpu_tiles: Vec<u64>,
    ink_gpu_hashes: Vec<u64>,
    ink_gpu_initialized: bool,
    overlay_gpu_rect: Option<(usize, usize, usize, usize)>,
    overlay_gpu_gen: u64,
}

fn create_tex(dev: &ID3D11Device, w: u32, h: u32, mips: u32, bind: u32) -> Result<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: mips,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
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
        let back_pyr = create_tex(
            dev,
            w,
            h,
            PYR_MIPS,
            (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
        )?;
        // SRV-only DEFAULT textures (never BIND_RENDER_TARGET on CPU-uploaded textures — avoids
        // GPU DCC/tiled render-target stalls on UpdateSubresource!).
        let ink = create_tex(dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
        let fills = create_tex(dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
        let overlay_tex = create_tex(dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
        let last_frame = create_tex(dev, w, h, 1, 0)?;

        let mut back_full_srv = None;
        let full_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: PYR_MIPS,
                },
            },
        };
        let mut mip0_rtv = None;
        let mip0_rdesc = D3D11_RENDER_TARGET_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
            },
        };
        let mut mip_srvs = [const { None }; 5];
        let mut mip_rtvs = [const { None }; 5];
        let mut ink_srv = None;
        let mut fills_srv = None;
        let mut overlay_srv = None;

        unsafe {
            dev.CreateShaderResourceView(&back_pyr, Some(&full_desc), Some(&raw mut back_full_srv))?;
            dev.CreateRenderTargetView(&back_pyr, Some(&mip0_rdesc), Some(&raw mut mip0_rtv))?;
            for lvl in 0..5u32 {
                let sdesc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_SRV {
                            MostDetailedMip: lvl,
                            MipLevels: 1,
                        },
                    },
                };
                dev.CreateShaderResourceView(
                    &back_pyr,
                    Some(&sdesc),
                    Some(&raw mut mip_srvs[lvl as usize]),
                )?;

                let rdesc = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_RTV { MipSlice: lvl + 1 },
                    },
                };
                dev.CreateRenderTargetView(
                    &back_pyr,
                    Some(&rdesc),
                    Some(&raw mut mip_rtvs[lvl as usize]),
                )?;
            }
            dev.CreateShaderResourceView(&ink, None, Some(&raw mut ink_srv))?;
            dev.CreateShaderResourceView(&fills, None, Some(&raw mut fills_srv))?;
            dev.CreateShaderResourceView(&overlay_tex, None, Some(&raw mut overlay_srv))?;
        }
        let tile_cols = (w as usize).div_ceil(TILE_SIZE).max(1);
        let tile_rows = (h as usize).div_ceil(TILE_SIZE).max(1);
        Ok(Self {
            back_pyr,
            back_full_srv,
            mip0_rtv,
            mip_srvs,
            mip_rtvs,
            ink,
            fills,
            overlay_tex,
            last_frame,
            ink_srv,
            fills_srv,
            overlay_srv,
            w,
            h,
            tile_cols,
            tile_rows,
            ink_gpu_tiles: vec![0; tile_rows],
            ink_gpu_hashes: vec![0; tile_cols * tile_rows],
            ink_gpu_initialized: false,
            overlay_gpu_rect: None,
            overlay_gpu_gen: 0,
        })
    }
}

struct Pass {
    dev: ID3D11Device,
    v: ID3D11VertexShader,
    p_compose: ID3D11PixelShader,
    p_blur: ID3D11PixelShader,
    p_main: ID3D11PixelShader,
    uniforms: [Option<ID3D11Buffer>; 1],
    blur_cb: [Option<ID3D11Buffer>; 1],
    elem_buf: ID3D11Buffer,
    elem_srv: Option<ID3D11ShaderResourceView>,
    sampler: [Option<ID3D11SamplerState>; 1],
    textures: Textures,
}

impl Pass {
    fn new(dev: ID3D11Device, w: u32, h: u32) -> Result<Self> {
        let (blobs, from_cache) = load_or_compile_shaders()?;
        let (v, p_compose, p_blur, p_main) = match create_shaders(&dev, &blobs) {
            Ok(s) => s,
            Err(_) if from_cache => {
                let fresh = compile_all_shaders()?;
                if let Ok(hash) = crate::crypto::sha256(include_bytes!("material.hlsl")) {
                    write_shader_cache(&hash, &fresh);
                }
                create_shaders(&dev, &fresh)?
            }
            Err(e) => return Err(e),
        };
        let (mut b_frame, mut b_blur, mut b_elem, mut elem_srv, mut s) =
            (None, None, None, None, None);
        unsafe {

            let frame_desc = D3D11_BUFFER_DESC {
                ByteWidth: (size_of::<[f32; 32]>()) as u32,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            dev.CreateBuffer(&frame_desc, None, Some(&raw mut b_frame))?;

            let blur_desc = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            dev.CreateBuffer(&blur_desc, None, Some(&raw mut b_blur))?;

            let elem_desc = D3D11_BUFFER_DESC {
                ByteWidth: (MAX_GLASS_ELEMENTS * size_of::<GlassElement>()) as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
                StructureByteStride: size_of::<GlassElement>() as u32,
            };
            dev.CreateBuffer(&elem_desc, None, Some(&raw mut b_elem))?;
            let elem_buf = b_elem.ok_or_else(|| Error::from_hresult(E_FAIL))?;

            let elem_srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D_SRV_DIMENSION_BUFFER,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_SRV {
                        Anonymous1: D3D11_BUFFER_SRV_0 { FirstElement: 0 },
                        Anonymous2: D3D11_BUFFER_SRV_1 {
                            NumElements: MAX_GLASS_ELEMENTS as u32,
                        },
                    },
                },
            };
            dev.CreateShaderResourceView(&elem_buf, Some(&elem_srv_desc), Some(&raw mut elem_srv))?;

            let sampler = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            dev.CreateSamplerState(&sampler, Some(&raw mut s))?;

            let textures = Textures::new(&dev, w, h)?;
            Ok(Self {
                dev,
                textures,
                v,
                p_compose,
                p_blur,
                p_main,
                uniforms: [b_frame],
                blur_cb: [b_blur],
                elem_buf,
                elem_srv,
                sampler: [s],
            })
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &mut self,
        ctx: &ID3D11DeviceContext,
        buffer: &ID3D11Texture2D,
        w: u32,
        h: u32,
        cv: &Canvas,
        u_in: &[f32; 32],
        desktop_tex: Option<(&ID3D11Texture2D, Option<&ID3D11ShaderResourceView>)>,
        force_all_dirty_tiles: bool,
    ) -> Result<()> {
        let (wu, hu) = (w as usize, h as usize);
        let expected = wu * hu;
        let has_desktop = desktop_tex.is_some();
        let is_solid = u_in[21] > 0.5 || u_in[4] >= 0.999;
        let need_fills_upload = !has_desktop || is_solid;
        if cv.pixels.len() != expected
            || (!has_desktop && cv.content.len() != expected)
            || (need_fills_upload && cv.surfaces.len() != expected)
        {
            return Err(Error::new(E_FAIL, "Canvas plane size mismatch"));
        }
        let mut rt = None;
        unsafe {
            self.dev
                .CreateRenderTargetView(buffer, None, Some(&raw mut rt))?;
            let t = &mut self.textures;

            // Common fullscreen triangle pipeline state
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.v, None);
            ctx.PSSetSamplers(0, Some(&self.sampler));

            if let Some((crop_tex, crop_srv)) = desktop_tex {
                if cv.has_overlay_bg && cv.overlay_bg.len() == expected {
                    // O(1) generation-checked single-box upload for modal/loupe overlay plane
                    let (ox0, oy0, ox1, oy1) = cv.overlay_rect.unwrap_or((0, 0, wu, hu));
                    let (ox0, oy0, ox1, oy1) = (ox0.min(wu), oy0.min(hu), ox1.min(wu), oy1.min(hu));
                    let same_rect = t.overlay_gpu_rect == Some((ox0, oy0, ox1, oy1));
                    if force_all_dirty_tiles || !same_rect || cv.overlay_gen != t.overlay_gpu_gen {
                        let (ux0, uy0, ux1, uy1) = match t.overlay_gpu_rect {
                            Some((px0, py0, px1, py1)) => {
                                (ox0.min(px0), oy0.min(py0), ox1.max(px1), oy1.max(py1))
                            }
                            None => (0, 0, wu, hu),
                        };
                        if ux0 < ux1 && uy0 < uy1 {
                            let dbox = D3D11_BOX {
                                left: ux0 as u32,
                                top: uy0 as u32,
                                front: 0,
                                right: ux1 as u32,
                                bottom: uy1 as u32,
                                back: 1,
                            };
                            ctx.UpdateSubresource(
                                &t.overlay_tex,
                                0,
                                Some(&dbox),
                                cv.overlay_bg.as_ptr().add(uy0 * wu + ux0).cast(),
                                w * 4,
                                0,
                            );
                        }
                        t.overlay_gpu_rect = Some((ox0, oy0, ox1, oy1));
                        t.overlay_gpu_gen = cv.overlay_gen;
                    }
                    ctx.PSSetShaderResources(0, Some(&[None, None]));
                    ctx.OMSetRenderTargets(Some(&[t.mip0_rtv.clone()]), None);
                    ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                        Width: w as f32,
                        Height: h as f32,
                        MaxDepth: 1.0,
                        ..Default::default()
                    }]));
                    ctx.PSSetShader(&self.p_compose, None);
                    ctx.PSSetShaderResources(0, Some(&[crop_srv.cloned(), t.overlay_srv.clone()]));
                    ctx.Draw(3, 0);
                    ctx.PSSetShaderResources(0, Some(&[None, None]));
                    ctx.OMSetRenderTargets(None, None);
                } else {
                    // Pure zero-copy GPU VRAM copy of real Windows 11 desktop into mip 0!
                    ctx.CopySubresourceRegion(&t.back_pyr, 0, 0, 0, 0, crop_tex, 0, None);
                }
            } else {
                ctx.UpdateSubresource(&t.back_pyr, 0, None, cv.content.as_ptr().cast(), w * 4, 0);
            }

            // O(1) draw-command-hashed single-merged-box upload for `t.ink` (ZERO pixel memory reads!)
            let can_tile_diff = !force_all_dirty_tiles
                && t.ink_gpu_initialized
                && !cv.ink_all_dirty
                && cv.tile_cols == t.tile_cols
                && cv.tile_rows == t.tile_rows
                && t.tile_cols <= 64
                && cv.ink_tiles.len() == t.tile_rows
                && cv.ink_tile_hashes.len() == t.ink_gpu_hashes.len();
            if can_tile_diff {
                let tcols = t.tile_cols;
                let valid_mask = valid_tile_row_mask(tcols);
                let mut min_tx = usize::MAX;
                let mut min_ty = usize::MAX;
                let mut max_tx = 0usize;
                let mut max_ty = 0usize;
                let mut changed = false;
                for ty in 0..t.tile_rows {
                    let curr_mask = cv.ink_tiles[ty] & valid_mask;
                    let prev_mask = t.ink_gpu_tiles[ty] & valid_mask;
                    let mut bits = curr_mask | prev_mask;
                    if bits == 0 {
                        continue;
                    }
                    let row = ty * tcols;
                    while bits != 0 {
                        let tx = bits.trailing_zeros() as usize;
                        bits &= bits - 1;
                        let idx = row + tx;
                        let new_h = cv.ink_tile_hashes[idx];
                        if new_h != t.ink_gpu_hashes[idx] {
                            t.ink_gpu_hashes[idx] = new_h;
                            min_tx = min_tx.min(tx);
                            min_ty = min_ty.min(ty);
                            max_tx = max_tx.max(tx);
                            max_ty = max_ty.max(ty);
                            changed = true;
                        }
                    }
                    t.ink_gpu_tiles[ty] = curr_mask;
                }
                if changed {
                    let x0 = min_tx * TILE_SIZE;
                    let y0 = min_ty * TILE_SIZE;
                    let x1 = ((max_tx + 1) * TILE_SIZE).min(wu);
                    let y1 = ((max_ty + 1) * TILE_SIZE).min(hu);
                    let dbox = D3D11_BOX {
                        left: x0 as u32,
                        top: y0 as u32,
                        front: 0,
                        right: x1 as u32,
                        bottom: y1 as u32,
                        back: 1,
                    };
                    ctx.UpdateSubresource(
                        &t.ink,
                        0,
                        Some(&dbox),
                        cv.pixels.as_ptr().add(y0 * wu + x0).cast(),
                        w * 4,
                        0,
                    );
                }
            } else {
                // Cold frame / resize / solid mode: single contiguous full-frame UpdateSubresource
                ctx.UpdateSubresource(&t.ink, 0, None, cv.pixels.as_ptr().cast(), w * 4, 0);
                if !cv.ink_all_dirty
                    && cv.tile_cols == t.tile_cols
                    && cv.tile_rows == t.tile_rows
                    && t.tile_cols <= 64
                    && cv.ink_tiles.len() == t.tile_rows
                    && cv.ink_tile_hashes.len() == t.ink_gpu_hashes.len()
                {
                    let valid_mask = valid_tile_row_mask(t.tile_cols);
                    for (dst, &src) in t.ink_gpu_tiles.iter_mut().zip(&cv.ink_tiles) {
                        *dst = src & valid_mask;
                    }
                    t.ink_gpu_hashes.copy_from_slice(&cv.ink_tile_hashes);
                    t.ink_gpu_initialized = true;
                } else {
                    // Non-tiled frame (e.g. Frame 0 before WGC ready or solid mode): force one
                    // clean full upload + hash snapshot on the first fast tiled frame afterward.
                    t.ink_gpu_initialized = false;
                    t.ink_gpu_tiles.fill(0);
                    t.ink_gpu_hashes.fill(0);
                }
            }

            // Skip `t.fills` upload completely when `has_desktop && !is_solid` (shader ignores `fills`!)
            if need_fills_upload {
                ctx.UpdateSubresource(&t.fills, 0, None, cv.surfaces.as_ptr().cast(), w * 4, 0);
            }

            // Upload GlassElement structured buffer
            let count = cv.glass_elements.len().min(MAX_GLASS_ELEMENTS);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(
                &self.elem_buf,
                0,
                D3D11_MAP_WRITE_DISCARD,
                0,
                Some(&raw mut mapped),
            )?;
            if count > 0 && !mapped.pData.is_null() {
                std::ptr::copy_nonoverlapping(
                    cv.glass_elements.as_ptr(),
                    mapped.pData.cast::<GlassElement>(),
                    count,
                );
            }
            ctx.Unmap(&self.elem_buf, 0);

            // Dynamic mip-level budget: only run the Gaussian downsample levels actually sampled
            // by the current blur radius (cuts blur GPU work 50-80% at Clear/Prism settings!).
            let blur_lvls = blur_mip_levels(u_in[11], u_in[2], cv.has_overlay_bg, is_solid);
            if blur_lvls > 0 && let Some(blur_cb) = self.blur_cb[0].as_ref() {
                ctx.PSSetShader(&self.p_blur, None);
                ctx.PSSetConstantBuffers(1, Some(&self.blur_cb));
                for lvl in 0..blur_lvls {
                    let sw = (t.w >> lvl).max(1) as f32;
                    let sh = (t.h >> lvl).max(1) as f32;
                    let dw = (t.w >> (lvl + 1)).max(1) as f32;
                    let dh = (t.h >> (lvl + 1)).max(1) as f32;
                    let info = [1.0 / sw, 1.0 / sh, 1.0 / dw, 1.0 / dh];
                    ctx.UpdateSubresource(blur_cb, 0, None, info.as_ptr().cast(), 0, 0);
                    ctx.PSSetShaderResources(0, Some(&[None]));
                    ctx.OMSetRenderTargets(Some(&[t.mip_rtvs[lvl].clone()]), None);
                    ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                        Width: dw,
                        Height: dh,
                        MaxDepth: 1.0,
                        ..Default::default()
                    }]));
                    ctx.PSSetShaderResources(0, Some(&[t.mip_srvs[lvl].clone()]));
                    ctx.Draw(3, 0);
                    ctx.PSSetShaderResources(0, Some(&[None]));
                    ctx.OMSetRenderTargets(None, None);
                }
            }

            // Main MasterKPG/rust-glass optical Liquid Glass composition pass
            let mut u = *u_in;
            u[27] = count as f32;
            u[28] = if has_desktop { 1.0 } else { 0.0 };
            let constant = self.uniforms[0]
                .as_ref()
                .ok_or_else(|| Error::from_hresult(E_FAIL))?;
            ctx.UpdateSubresource(constant, 0, None, u.as_ptr().cast(), 0, 0);
            ctx.OMSetRenderTargets(Some(&[rt]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            ctx.PSSetShader(&self.p_main, None);
            ctx.PSSetConstantBuffers(0, Some(&self.uniforms));
            let srvs = [
                t.back_full_srv.clone(),
                t.ink_srv.clone(),
                t.fills_srv.clone(),
                self.elem_srv.clone(),
            ];
            ctx.PSSetShaderResources(0, Some(&srvs));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None, None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    /// Re-runs ONLY the desktop copy/compose, 5-level tent blur pyramid, and optical glass shader
    /// using the already-uploaded UI ink/fills/overlay textures & `GlassElement` buffer.
    #[allow(clippy::too_many_arguments)]
    fn repaint_desktop(
        &self,
        ctx: &ID3D11DeviceContext,
        buffer: &ID3D11Texture2D,
        w: u32,
        h: u32,
        u_cached: &[f32; 32],
        has_overlay_bg: bool,
        desktop_tex: (&ID3D11Texture2D, Option<&ID3D11ShaderResourceView>),
    ) -> Result<()> {
        let mut rt = None;
        unsafe {
            self.dev
                .CreateRenderTargetView(buffer, None, Some(&raw mut rt))?;
            let t = &self.textures;
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.v, None);
            ctx.PSSetSamplers(0, Some(&self.sampler));

            let (crop_tex, crop_srv) = desktop_tex;
            if has_overlay_bg {
                ctx.PSSetShaderResources(0, Some(&[None, None]));
                ctx.OMSetRenderTargets(Some(&[t.mip0_rtv.clone()]), None);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: w as f32,
                    Height: h as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                ctx.PSSetShader(&self.p_compose, None);
                ctx.PSSetShaderResources(0, Some(&[crop_srv.cloned(), t.overlay_srv.clone()]));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(0, Some(&[None, None]));
                ctx.OMSetRenderTargets(None, None);
            } else {
                ctx.CopySubresourceRegion(&t.back_pyr, 0, 0, 0, 0, crop_tex, 0, None);
            }

            let is_solid = u_cached[21] > 0.5 || u_cached[4] >= 0.999;
            let blur_lvls = blur_mip_levels(u_cached[11], u_cached[2], has_overlay_bg, is_solid);
            if blur_lvls > 0 && let Some(blur_cb) = self.blur_cb[0].as_ref() {
                ctx.PSSetShader(&self.p_blur, None);
                ctx.PSSetConstantBuffers(1, Some(&self.blur_cb));
                for lvl in 0..blur_lvls {
                    let sw = (t.w >> lvl).max(1) as f32;
                    let sh = (t.h >> lvl).max(1) as f32;
                    let dw = (t.w >> (lvl + 1)).max(1) as f32;
                    let dh = (t.h >> (lvl + 1)).max(1) as f32;
                    let info = [1.0 / sw, 1.0 / sh, 1.0 / dw, 1.0 / dh];
                    ctx.UpdateSubresource(blur_cb, 0, None, info.as_ptr().cast(), 0, 0);
                    ctx.PSSetShaderResources(0, Some(&[None]));
                    ctx.OMSetRenderTargets(Some(&[t.mip_rtvs[lvl].clone()]), None);
                    ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                        Width: dw,
                        Height: dh,
                        MaxDepth: 1.0,
                        ..Default::default()
                    }]));
                    ctx.PSSetShaderResources(0, Some(&[t.mip_srvs[lvl].clone()]));
                    ctx.Draw(3, 0);
                    ctx.PSSetShaderResources(0, Some(&[None]));
                    ctx.OMSetRenderTargets(None, None);
                }
            }

            let mut u = *u_cached;
            u[28] = 1.0;
            let constant = self.uniforms[0]
                .as_ref()
                .ok_or_else(|| Error::from_hresult(E_FAIL))?;
            ctx.UpdateSubresource(constant, 0, None, u.as_ptr().cast(), 0, 0);
            ctx.OMSetRenderTargets(Some(&[rt]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            ctx.PSSetShader(&self.p_main, None);
            ctx.PSSetConstantBuffers(0, Some(&self.uniforms));
            let srvs = [
                t.back_full_srv.clone(),
                t.ink_srv.clone(),
                t.fills_srv.clone(),
                self.elem_srv.clone(),
            ];
            ctx.PSSetShaderResources(0, Some(&srvs));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None, None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    /// Re-runs ONLY `p_main` with updated 128-byte shader uniforms (pointer specular glow),
    /// reusing the already-blurred `t.back_pyr`, `t.ink`, and `elem_buf` in GPU VRAM (~10 us CPU).
    fn repaint_uniforms_only(
        &self,
        ctx: &ID3D11DeviceContext,
        buffer: &ID3D11Texture2D,
        w: u32,
        h: u32,
        u_cached: &[f32; 32],
    ) -> Result<()> {
        let mut rt = None;
        unsafe {
            self.dev
                .CreateRenderTargetView(buffer, None, Some(&raw mut rt))?;
            let t = &self.textures;
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.v, None);
            ctx.PSSetSamplers(0, Some(&self.sampler));

            let mut u = *u_cached;
            u[28] = 1.0;
            let constant = self.uniforms[0]
                .as_ref()
                .ok_or_else(|| Error::from_hresult(E_FAIL))?;
            ctx.UpdateSubresource(constant, 0, None, u.as_ptr().cast(), 0, 0);
            ctx.OMSetRenderTargets(Some(&[rt]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            ctx.PSSetShader(&self.p_main, None);
            ctx.PSSetConstantBuffers(0, Some(&self.uniforms));
            let srvs = [
                t.back_full_srv.clone(),
                t.ink_srv.clone(),
                t.fills_srv.clone(),
                self.elem_srv.clone(),
            ];
            ctx.PSSetShaderResources(0, Some(&srvs));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None, None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}

fn blur_mip_levels(g_blur: f32, scale: f32, has_overlay_bg: bool, is_solid: bool) -> usize {
    if is_solid {
        return 0;
    }
    if has_overlay_bg {
        return 5;
    }
    let max_blur = 16.0 * g_blur * g_blur;
    if max_blur < 0.06 {
        return 0;
    }
    let lod = (1.0 + max_blur * scale.max(0.5) * 0.75).log2();
    (lod.ceil() as usize).clamp(1, 5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Rect;

    #[test]
    fn bench_frame_draw_and_gpu_paint_latency() {
        if std::env::var_os("QUOTA_WATCH_BENCH").is_none() {
            return;
        }
        use crate::billing::BillingStore;
        use crate::config::{ChartMode, Settings};
        use crate::native::{InputState, LOGICAL_H, LOGICAL_W};
        use crate::sync::SyncConfig;
        use crate::ui::{Overlay, Page, UiState};
        use std::time::Instant;

        let mut dev = None;
        let mut ctx = None;
        if unsafe {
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
            )
        }
        .is_err()
        {
            return;
        }
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        let now_utc = 1_796_620_000i64;
        let snap = crate::tracker::demo_snapshot_with_team(now_utc);

        for (label, scale) in [("100% (1160x700)", 1.0f32), ("150% (1740x1050)", 1.5f32)] {
            let w = (LOGICAL_W * scale).round() as u32;
            let h = (LOGICAL_H * scale).round() as u32;
            let rt_tex = create_tex(&dev, w, h, 1, D3D11_BIND_RENDER_TARGET.0 as u32).unwrap();
            let desk_tex = create_tex(&dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32).unwrap();
            let mut desk_srv = None;
            unsafe {
                dev.CreateShaderResourceView(&desk_tex, None, Some(&raw mut desk_srv)).unwrap();
            }
            let mut pass = Pass::new(dev.clone(), w, h).unwrap();
            let mut cv = Canvas::new().unwrap();
            cv.live_desktop = true;
            let mut settings = Settings::default();
            settings.theme.apply_glass_preset(0);
            settings.theme.reduce_motion = false;
            let mut ui = UiState::new(
                settings,
                SyncConfig::default(),
                BillingStore::default(),
                now_utc,
                0,
            );
            let inp = InputState {
                mx: -100.0,
                my: -100.0,
                pressed: false,
                down: false,
                clicked: false,
                wheel: 0.0,
                ctrl: false,
                now: Instant::now(),
            };

            // Warm up glyph cache & GPU pipeline
            cv.set_viewport(w, h, scale);
            ui.draw(&mut cv, &snap, inp, true, now_utc);
            pass.paint(
                &ctx,
                &rt_tex,
                w,
                h,
                &cv,
                &cv.glass,
                Some((&desk_tex, desk_srv.as_ref())),
                true,
            )
            .unwrap();

            for (case_name, page, mode, overlay) in [
                ("Overview(Quota)", Page::Overview, ChartMode::Quota, Overlay::None),
                ("Overview(Context)", Page::Overview, ChartMode::Context, Overlay::None),
                ("ActiveChats", Page::Chats, ChartMode::Quota, Overlay::None),
                ("Appearance", Page::Overview, ChartMode::Quota, Overlay::Appearance),
            ] {
                ui.page = page;
                ui.lens_y = page.nav_y();
                ui.settings.chart_mode = mode;
                ui.overlay = overlay;
                // Warm up glyphs & advance 24 frames (384 ms) so entrance animations settle realistically
                let mut sim_now = Instant::now();
                for _ in 0..24 {
                    sim_now += std::time::Duration::from_millis(16);
                    cv.set_viewport(w, h, scale);
                    let warm_inp = InputState { now: sim_now, ..inp };
                    ui.draw(&mut cv, &snap, warm_inp, true, now_utc);
                }
                let steady_inp = InputState {
                    now: sim_now + std::time::Duration::from_millis(16),
                    ..inp
                };

                let n = 20u32;
                let t0 = Instant::now();
                for _ in 0..n {
                    cv.set_viewport(w, h, scale);
                    ui.draw(&mut cv, &snap, steady_inp, true, now_utc);
                }
                let cpu_us = t0.elapsed().as_secs_f64() * 1e6 / f64::from(n);

                // Flush between GPU measurements so un-presented frames don't overflow the driver staging ring
                unsafe { ctx.Flush(); }
                let n_cold = 8u32;
                let t1 = Instant::now();
                for _ in 0..n_cold {
                    pass.paint(
                        &ctx,
                        &rt_tex,
                        w,
                        h,
                        &cv,
                        &cv.glass,
                        Some((&desk_tex, desk_srv.as_ref())),
                        true,
                    )
                    .unwrap();
                }
                let gpu_cold_us = t1.elapsed().as_secs_f64() * 1e6 / f64::from(n_cold);

                // Realistic incremental upload (O(1) draw-command tile diff)
                unsafe { ctx.Flush(); }
                let t1b = Instant::now();
                for _ in 0..n {
                    pass.paint(
                        &ctx,
                        &rt_tex,
                        w,
                        h,
                        &cv,
                        &cv.glass,
                        Some((&desk_tex, desk_srv.as_ref())),
                        false,
                    )
                    .unwrap();
                }
                let gpu_inc_us = t1b.elapsed().as_secs_f64() * 1e6 / f64::from(n);

                // Also measure 1-tile delta (simulates hovering a button / toggling a switch / slider value)
                unsafe { ctx.Flush(); }
                let t1d = Instant::now();
                for i in 0..n {
                    let mut cv_delta_hash = cv.ink_tile_hashes[0];
                    cv_delta_hash ^= u64::from(i + 1);
                    let saved = pass.textures.ink_gpu_hashes[0];
                    pass.textures.ink_gpu_hashes[0] = cv_delta_hash;
                    pass.paint(
                        &ctx,
                        &rt_tex,
                        w,
                        h,
                        &cv,
                        &cv.glass,
                        Some((&desk_tex, desk_srv.as_ref())),
                        false,
                    )
                    .unwrap();
                    pass.textures.ink_gpu_hashes[0] = saved;
                }
                let gpu_delta_us = t1d.elapsed().as_secs_f64() * 1e6 / f64::from(n);

                let t2 = Instant::now();
                for _ in 0..n {
                    pass.repaint_desktop(
                        &ctx,
                        &rt_tex,
                        w,
                        h,
                        &cv.glass,
                        cv.has_overlay_bg,
                        (&desk_tex, desk_srv.as_ref()),
                    )
                    .unwrap();
                }
                let backdrop_us = t2.elapsed().as_secs_f64() * 1e6 / f64::from(n);

                let t3 = Instant::now();
                for _ in 0..n {
                    pass.repaint_uniforms_only(&ctx, &rt_tex, w, h, &cv.glass)
                        .unwrap();
                }
                let ptr_us = t3.elapsed().as_secs_f64() * 1e6 / f64::from(n);

                eprintln!(
                    "[{label}] {case_name:18} | CPU: {cpu_us:5.1} us | ColdGPU: {gpu_cold_us:5.1} us (Tot {:.2} ms) | 1TileGPU: {gpu_delta_us:4.1} us (Tot {:.2} ms) | 0TileGPU: {gpu_inc_us:4.1} us | Ptr: {ptr_us:3.1} us | Desk: {backdrop_us:3.1} us",
                    (cpu_us + gpu_cold_us) / 1000.0,
                    (cpu_us + gpu_delta_us) / 1000.0,
                );
            }
        }
    }

    #[test]
    fn hlsl_shaders_compile_cleanly_under_fxc() {
        assert!(!compile(b"vert\0", b"vs_5_0\0").expect("vert compile").is_empty());
        assert!(
            !compile(b"compose_bg\0", b"ps_5_0\0")
                .expect("compose_bg compile")
                .is_empty()
        );
        assert!(
            !compile(b"downsample\0", b"ps_5_0\0")
                .expect("downsample compile")
                .is_empty()
        );
        assert!(!compile(b"frag\0", b"ps_5_0\0").expect("frag compile").is_empty());
    }

    #[test]
    fn d3d11_pass_initializes_and_paints_offscreen_cleanly() {
        let mut dev = None;
        let mut ctx = None;
        let ok = unsafe {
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
            )
        };
        if ok.is_err() {
            return;
        }
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        let rt_tex = create_tex(&dev, 256, 256, 1, D3D11_BIND_RENDER_TARGET.0 as u32).expect("rt");
        let mut pass = Pass::new(dev, 256, 256).expect("Pass::new");
        let mut cv = Canvas::new().expect("Canvas::new");
        cv.begin(256, 256, 1.0, 0x08_080a);
        cv.glass[0] = 256.0;
        cv.glass[1] = 256.0;
        cv.glass[2] = 1.0;
        cv.glass[3] = 1.0;
        cv.glass[4] = 0.09;
        cv.glass[5] = 1.0;
        cv.glass[11] = 0.69;
        cv.glass[24] = 0.72;
        cv.glass[25] = 0.52;
        cv.glass[26] = 0.58;
        cv.begin_ink_layer(true);
        cv.push_glass(
            Rect::new(16.0, 16.0, 120.0, 80.0),
            16.0,
            crate::canvas::GlassCorner::Squircle,
            crate::canvas::GlassKind::Card,
            1,
            0x18_181c,
            0.46,
            0.0,
            0.0,
            0.0,
            1.0,
        );
        pass.paint(&ctx, &rt_tex, 256, 256, &cv, &cv.glass, None, false)
            .expect("Pass::paint");

        let stage_desc = D3D11_TEXTURE2D_DESC {
            Width: 256,
            Height: 256,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut stage = None;
        unsafe {
            pass.dev
                .CreateTexture2D(&stage_desc, None, Some(&raw mut stage))
                .expect("stage");
            let stage = stage.unwrap();
            ctx.CopyResource(&stage, &rt_tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&raw mut m))
                .expect("map");
            let row0 = std::slice::from_raw_parts(m.pData.cast::<u8>(), (m.RowPitch as usize) * 256);
            let mut non_zero = 0usize;
            for y in 0..256 {
                let row = &row0[y * m.RowPitch as usize..y * m.RowPitch as usize + 256 * 4];
                for px in row.chunks_exact(4) {
                    if px[0] > 0 || px[1] > 0 || px[2] > 0 {
                        non_zero += 1;
                    }
                }
            }
            ctx.Unmap(&stage, 0);
            assert!(non_zero > 500, "D3D11 rendered black!");
        }
    }

    #[test]
    fn gpu_liquid_glass_shader_renders_real_desktop_text_refraction() {
        let Some(dir) = std::env::var_os("QUOTA_WATCH_GPU_AUDIT_DIR").map(std::path::PathBuf::from)
        else {
            return;
        };
        use crate::billing::BillingStore;
        use crate::canvas::Font;
        use crate::config::Settings;
        use crate::native::{InputState, LOGICAL_H, LOGICAL_W};
        use crate::sync::SyncConfig;
        use crate::ui::{Overlay, Page, UiState};
        use std::time::Instant;

        let w = LOGICAL_W as u32;
        let h = LOGICAL_H as u32;
        let mut dev = None;
        let mut ctx = None;
        let ok = unsafe {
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
            )
        };
        if ok.is_err() {
            return;
        }
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        let rt_tex = create_tex(&dev, w, h, 1, D3D11_BIND_RENDER_TARGET.0 as u32).expect("rt");
        let stage_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut stage = None;
        unsafe {
            dev.CreateTexture2D(&stage_desc, None, Some(&raw mut stage))
                .expect("stage");
        }
        let stage = stage.unwrap();
        let mut pass = Pass::new(dev.clone(), w, h).expect("Pass::new");

        // Build a synthetic realistic Windows desktop texture WITH crisp high-contrast text,
        // colorful badges, and vertical/horizontal lines so optical refraction is 100% undeniable!
        let make_desktop_tex = |dark: bool| -> (ID3D11Texture2D, Option<ID3D11ShaderResourceView>) {
            let mut desk = Canvas::new().expect("desk canvas");
            desk.begin(w, h, 1.0, if dark { 0x12_151f } else { 0xe6_ecf6 });
            // Diagonal colorful aurora waves
            for y in 0..h {
                for x in 0..w {
                    let u = x as f32 / w as f32;
                    let v = y as f32 / h as f32;
                    let w1 = ((u * 4.5 + v * 2.0) * 3.14159).sin() * 0.5 + 0.5;
                    let w2 = ((u * 2.8 - v * 3.5) * 3.14159).cos() * 0.5 + 0.5;
                    let (r, g, b) = if dark {
                        (
                            (18.0 + 68.0 * w1) as u32,
                            (22.0 + 54.0 * w2 + 34.0 * (1.0 - u)) as u32,
                            (42.0 + 96.0 * (0.5 * w1 + 0.5 * w2)) as u32,
                        )
                    } else {
                        (
                            (192.0 + 52.0 * w1) as u32,
                            (204.0 + 44.0 * w2) as u32,
                            (224.0 + 28.0 * (0.5 * w1 + 0.5 * w2)) as u32,
                        )
                    };
                    desk.pixels[(y * w + x) as usize] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            }
            // Crisp desktop text + green/cyan/pink UI stripes passing directly under cards & window edges!
            let line_col = if dark { 0x38_e890 } else { 0x0b_6e4f };
            for gy in (44..h as i32).step_by(92) {
                desk.fill_ink(Rect::new(0.0, gy as f32, w as f32, 2.0), 0xff_ffff, if dark { 60 } else { 120 });
                desk.text(
                    Font::Bold,
                    24.0,
                    12.0,
                    gy as f32 + 8.0,
                    line_col,
                    "Apple Liquid Glass Refraction · Desktop Text Bending Across Cards & Window Edges",
                );
            }
            desk.rounded_ink(Rect::new(16.0, 290.0, 140.0, 36.0), 8.0, 0x3a_c862, 255);
            desk.text(Font::Bold, 18.0, 36.0, 299.0, 0x0a_120c, "SHOWN LIVE");
            desk.rounded_ink(Rect::new(260.0, 220.0, 180.0, 36.0), 8.0, 0xff_58a6, 255);
            desk.text(Font::Bold, 18.0, 276.0, 229.0, 0xff_ffff, "CAUCHY PRISM");

            let tex = create_tex(&dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32).expect("dtex");
            let mut srv = None;
            unsafe {
                ctx.UpdateSubresource(&tex, 0, None, desk.pixels.as_ptr().cast(), w * 4, 0);
                dev.CreateShaderResourceView(&tex, None, Some(&raw mut srv))
                    .expect("dsrv");
            }
            (tex, srv)
        };

        let (desk_dark_tex, desk_dark_srv) = make_desktop_tex(true);
        let (desk_light_tex, desk_light_srv) = make_desktop_tex(false);

        let now_utc = 1_796_620_000i64;
        let mut snap = crate::tracker::demo_snapshot_with_team(now_utc);
        while snap.events.len() < 40 {
            let mut ev = snap.events[0].clone();
            ev.ts -= (snap.events.len() as i64) * 90;
            snap.events.push(ev);
        }
        let mut cv = Canvas::new().expect("canvas");
        cv.live_desktop = true;

        let cases: [(&str, u8, usize, Page, Overlay, Option<usize>, f32, f32); 9] = [
            ("refract_overview_clear", 0, 0, Page::Overview, Overlay::None, None, 690.0, 425.0),
            ("refract_overview_prism", 0, 2, Page::Overview, Overlay::None, None, 690.0, 425.0),
            ("refract_appearance_prism", 0, 2, Page::Overview, Overlay::Appearance, None, -100.0, -100.0),
            ("refract_appearance_popover", 0, 2, Page::Overview, Overlay::Appearance, Some(6), -100.0, -100.0),
            ("refract_options_prism", 0, 2, Page::Overview, Overlay::Options, None, -100.0, -100.0),
            ("refract_activity_prism", 0, 2, Page::Activity, Overlay::None, None, 1124.0, 240.0),
            ("refract_chats_prism", 0, 2, Page::Chats, Overlay::None, None, -100.0, -100.0),
            ("refract_team_clear", 0, 0, Page::Team, Overlay::None, None, -100.0, -100.0),
            ("refract_overview_light_clear", 1, 0, Page::Overview, Overlay::None, None, -100.0, -100.0),
        ];

        for (name, theme_idx, glass_preset, page, overlay, popup, mx, my) in cases {
            let mut settings = Settings::default();
            settings.theme.index = theme_idx;
            settings.theme.apply_glass_preset(glass_preset);
            settings.theme.reduce_motion = true;
            let mut sync_cfg = SyncConfig::default();
            sync_cfg.enabled = true;
            sync_cfg.member_name = "Nyades".into();
            sync_cfg.group_code = "QW-7F4K-9M2P-X8V3-R5Q1".into();
            let mut billing = BillingStore::default();
            billing.monthly_price = 20.0;
            let mut ui = UiState::new(settings, sync_cfg, billing, now_utc, 0);
            ui.page = page;
            ui.lens_y = page.nav_y();
            ui.overlay = overlay;
            ui.color_popup = popup;
            if let Some(s) = popup {
                ui.color_slot = s;
            }

            cv.set_viewport(w, h, 1.0);
            let inp = InputState {
                mx,
                my,
                pressed: false,
                down: false,
                clicked: false,
                wheel: 0.0,
                ctrl: false,
                now: Instant::now(),
            };
            ui.draw(&mut cv, &snap, inp, true, now_utc);
            let dt = if theme_idx == 1 {
                Some((&desk_light_tex, desk_light_srv.as_ref()))
            } else {
                Some((&desk_dark_tex, desk_dark_srv.as_ref()))
            };
            pass.paint(&ctx, &rt_tex, w, h, &cv, &cv.glass, dt, false)
                .expect("paint");

            let mut out = vec![0u32; (w * h) as usize];
            unsafe {
                ctx.CopyResource(&stage, &rt_tex);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&raw mut m))
                    .expect("map");
                let data = std::slice::from_raw_parts(
                    m.pData.cast::<u8>(),
                    (m.RowPitch as usize) * h as usize,
                );
                for y in 0..h {
                    let row = &data[y as usize * m.RowPitch as usize..];
                    for x in 0..w {
                        let o = x as usize * 4;
                        let b = u32::from(row[o]);
                        let g = u32::from(row[o + 1]);
                        let r = u32::from(row[o + 2]);
                        out[(y * w + x) as usize] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                    }
                }
                ctx.Unmap(&stage, 0);
            }
            crate::canvas::write_rgb_png(&dir.join(format!("{name}.png")), w, h, &out)
                .expect("write png");
        }

        // Also render an audit frame of Team Sync with an active mid-string caret + selection
        // AND the new Apple Liquid Glass 2026 system tray right-click menu!
        {
            let mut settings = Settings::default();
            settings.theme.apply_glass_preset(2);
            settings.theme.reduce_motion = true;
            let mut sync_cfg = SyncConfig::default();
            sync_cfg.enabled = true;
            sync_cfg.member_name = "Alex Nyades".into();
            sync_cfg.group_code = "QW-7F4K-9M2P-X8V3-R5Q1".into();
            let mut ui = UiState::new(settings, sync_cfg, BillingStore::default(), now_utc, 0);
            ui.page = Page::Team;
            ui.lens_y = Page::Team.nav_y();
            ui.begin_edit_at(crate::ui::EditField::MemberName, "Alex Nyades".into(), 5, 300.0, Instant::now());
            if let Some(ed) = &mut ui.active_edit {
                ed.anchor = 5;
                ed.cursor = 11;
                ed.drag_selecting = false;
            }
            cv.set_viewport(w, h, 1.0);
            ui.draw(
                &mut cv,
                &snap,
                InputState {
                    mx: -100.0,
                    my: -100.0,
                    pressed: false,
                    down: false,
                    clicked: false,
                    wheel: 0.0,
                    ctrl: false,
                    now: Instant::now(),
                },
                true,
                now_utc,
            );
            pass.paint(
                &ctx,
                &rt_tex,
                w,
                h,
                &cv,
                &cv.glass,
                Some((&desk_dark_tex, desk_dark_srv.as_ref())),
                false,
            )
            .expect("paint team input");
            let mut out = vec![0u32; (w * h) as usize];
            unsafe {
                ctx.CopyResource(&stage, &rt_tex);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&raw mut m)).expect("map");
                let data = std::slice::from_raw_parts(m.pData.cast::<u8>(), (m.RowPitch as usize) * h as usize);
                for y in 0..h {
                    let row = &data[y as usize * m.RowPitch as usize..];
                    for x in 0..w {
                        let o = x as usize * 4;
                        out[(y * w + x) as usize] =
                            0xFF00_0000 | (u32::from(row[o + 2]) << 16) | (u32::from(row[o + 1]) << 8) | u32::from(row[o]);
                    }
                }
                ctx.Unmap(&stage, 0);
            }
            crate::canvas::write_rgb_png(&dir.join("refract_team_input.png"), w, h, &out).expect("write png");

            // Render Instant Liquid Glass 2026 Tray Right-Click Menu at 2x HiDPI over simulated backdrop
            let tw = crate::popup::WIDTH * 2;
            let th = crate::popup::HEIGHT * 2;
            let mut t_cv = Canvas::new().expect("tray canvas");
            let mut premul = vec![0u32; (tw * th) as usize];
            crate::popup::render_menu_premultiplied(
                &mut t_cv,
                settings.theme,
                crate::canvas::Accessibility::default(),
                tw,
                th,
                2.0,
                "Quota Watch",
                "74% · 79%",
                true,
                Some(1),
                90.0,
                0.0,
                1.0,
                0.0,
                0.0,
                1.0,
                0.0,
                &mut premul,
            );
            // Composite premultiplied tray glass over a simulated blurred colorful desktop
            let mut tout = vec![0u32; (tw * th) as usize];
            for y in 0..th as usize {
                for x in 0..tw as usize {
                    let fx = x as f32 / tw as f32;
                    let fy = y as f32 / th as f32;
                    let br = (28.0 + 70.0 * fx) as u32;
                    let bg = (34.0 + 55.0 * (1.0 - fy)) as u32;
                    let bb = (58.0 + 80.0 * fy) as u32;
                    let px = premul[y * tw as usize + x];
                    let a = (px >> 24) & 0xFF;
                    let inv = 255 - a;
                    let r = (((px >> 16) & 0xFF) + (br * inv + 127) / 255).min(255);
                    let g = (((px >> 8) & 0xFF) + (bg * inv + 127) / 255).min(255);
                    let b = ((px & 0xFF) + (bb * inv + 127) / 255).min(255);
                    tout[y * tw as usize + x] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            }
            crate::canvas::write_rgb_png(&dir.join("refract_tray_menu.png"), tw, th, &tout).expect("write tray png");
        }
    }

    #[test]
    fn hover_signature_and_snapshot_diff_suppress_unnecessary_redraws() {
        use crate::billing::BillingStore;
        use crate::config::{ChartMode, Settings};
        use crate::native::{InputState, LOGICAL_H, LOGICAL_W};
        use crate::sync::SyncConfig;
        use crate::ui::{HEADER_H, Overlay, Page, RAIL_W, UiState};
        use std::time::{Duration, Instant};

        let now_utc = 1_796_620_000i64;
        let snap = crate::tracker::demo_snapshot_with_team(now_utc);

        // 1) Identical snapshot with bumped wall-clock `updated_at` / `last_sync_ts` must NOT redraw.
        let mut snap2 = snap.clone();
        snap2.updated_at += 10;
        snap2.sync.last_sync_ts += 15;
        assert!(snap.same_visible_state(&snap2));
        snap2.buckets[0].remaining_pct -= 0.5;
        assert!(!snap.same_visible_state(&snap2));

        // 2) Hover signature filters out-of-window motion, merges same-card interior motion,
        //    detects control hover transitions, and tracks chart loupe motion pixel-by-pixel.
        let mut cv = Canvas::new().unwrap();
        cv.live_desktop = true;
        let mut settings = Settings::default();
        settings.chart_mode = ChartMode::Quota;
        let mut ui = UiState::new(settings, SyncConfig::default(), BillingStore::default(), now_utc, 0);
        let mut t = Instant::now();
        let inp = InputState {
            mx: -100.0,
            my: -100.0,
            pressed: false,
            down: false,
            clicked: false,
            wheel: 0.0,
            ctrl: false,
            now: t,
        };
        cv.set_viewport(LOGICAL_W as u32, LOGICAL_H as u32, 1.0);
        ui.draw(&mut cv, &snap, inp, true, now_utc);

        // Out-of-window positions all map to 0 (zero redraws on Monitor 2!).
        assert_eq!(cv.hover_signature(-40.0, 200.0, RAIL_W, HEADER_H), 0);
        assert_eq!(cv.hover_signature(LOGICAL_W + 120.0, 300.0, RAIL_W, HEADER_H), 0);

        // Two interior points inside the same empty card space share identical hover signature -> GPU pointer-only!
        let s_card_a = cv.hover_signature(460.0, 170.0, RAIL_W, HEADER_H);
        let s_card_b = cv.hover_signature(475.0, 175.0, RAIL_W, HEADER_H);
        assert_ne!(s_card_a, 0);
        assert_eq!(s_card_a, s_card_b);

        // Moving onto a clickable button changes signature -> triggers crisp CPU/spring draw.
        let btn_r = cv.controls.iter().find(|r| r.x > RAIL_W && r.y > HEADER_H).copied().unwrap();
        let s_btn = cv.hover_signature(btn_r.x + 6.0, btn_r.y + 6.0, RAIL_W, HEADER_H);
        assert_ne!(s_btn, s_card_a);

        // Moving inside the Quota timeline chart tracks continuous pixels for the magnifying loupe.
        let s_plot_a = cv.hover_signature(420.0, 420.0, RAIL_W, HEADER_H);
        let s_plot_b = cv.hover_signature(440.0, 420.0, RAIL_W, HEADER_H);
        assert_ne!(s_plot_a, s_plot_b);

        // 3) Settled Appearance modal reuses cached `overlay_bg` and invalidates cleanly on theme change.
        ui.page = Page::Overview;
        ui.overlay = Overlay::Appearance;
        for _ in 0..24 {
            t += Duration::from_millis(16);
            cv.set_viewport(LOGICAL_W as u32, LOGICAL_H as u32, 1.0);
            ui.draw(&mut cv, &snap, InputState { now: t, ..inp }, true, now_utc);
        }
        let gen_before = cv.overlay_gen;
        t += Duration::from_millis(16);
        cv.set_viewport(LOGICAL_W as u32, LOGICAL_H as u32, 1.0);
        ui.draw(&mut cv, &snap, InputState { now: t, ..inp }, true, now_utc);
        assert!(ui.modal_backdrop_reused, "Settled modal should reuse cached backdrop");
        assert_eq!(cv.overlay_gen, gen_before, "Cached modal backdrop must not bump overlay_gen");

        // Changing background opacity immediately invalidates the modal backdrop cache.
        ui.settings.theme.background_opacity = ui.settings.theme.background_opacity.wrapping_add(10).min(90);
        t += Duration::from_millis(16);
        cv.set_viewport(LOGICAL_W as u32, LOGICAL_H as u32, 1.0);
        ui.draw(&mut cv, &snap, InputState { now: t, ..inp }, true, now_utc);
        assert!(!ui.modal_backdrop_reused, "Opacity change must refresh modal backdrop");
        assert_ne!(cv.overlay_gen, gen_before);
    }

    #[test]
    fn frame0_non_tiled_to_frame1_live_tiled_and_dpi_resize_never_panics() {
        use crate::billing::BillingStore;
        use crate::config::Settings;
        use crate::native::{InputState, LOGICAL_H, LOGICAL_W};
        use crate::sync::SyncConfig;
        use crate::ui::{Overlay, Page, UiState};
        use std::time::{Duration, Instant};

        let mut dev = None;
        let mut ctx = None;
        if unsafe {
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
            )
        }
        .is_err()
        {
            return;
        }
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        let now_utc = 1_796_620_000i64;
        let snap = crate::tracker::demo_snapshot_with_team(now_utc);
        let mut cv = Canvas::new().unwrap();
        let mut ui = UiState::new(
            Settings::default(),
            SyncConfig::default(),
            BillingStore::default(),
            now_utc,
            0,
        );
        let mut t = Instant::now();

        for scale in [1.0f32, 1.5f32, 1.25f32] {
            let w = (LOGICAL_W * scale).round() as u32;
            let h = (LOGICAL_H * scale).round() as u32;
            let rt_tex = create_tex(&dev, w, h, 1, D3D11_BIND_RENDER_TARGET.0 as u32).unwrap();
            let desk_tex = create_tex(&dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32).unwrap();
            let mut desk_srv = None;
            unsafe {
                dev.CreateShaderResourceView(&desk_tex, None, Some(&raw mut desk_srv))
                    .unwrap();
            }
            let mut pass = Pass::new(dev.clone(), w, h).unwrap();

            // Simulate exact real Windows startup sequence:
            // Frame 0: live_desktop=false (WGC not yet ready), painted with desktop_tex=None
            // Frame 1..5: live_desktop=true (WGC ready), switching pages, opening/closing Appearance, solid toggle
            let steps: [(bool, Page, Overlay, bool); 6] = [
                (false, Page::Overview, Overlay::None, false),
                (true, Page::Overview, Overlay::None, false),
                (true, Page::Chats, Overlay::None, false),
                (true, Page::Overview, Overlay::Appearance, false),
                (true, Page::Overview, Overlay::None, true),
                (true, Page::Overview, Overlay::None, false),
            ];
            for (live, page, ov, solid) in steps {
                t += Duration::from_millis(16);
                ui.page = page;
                ui.lens_y = page.nav_y();
                ui.overlay = ov;
                ui.settings.theme.reduce_transparency = solid;
                cv.live_desktop = live;
                cv.set_viewport(w, h, scale);
                let inp = InputState {
                    mx: 500.0,
                    my: 300.0,
                    pressed: false,
                    down: false,
                    clicked: false,
                    wheel: 0.0,
                    ctrl: false,
                    now: t,
                };
                ui.draw(&mut cv, &snap, inp, true, now_utc);
                let dt = if live && !solid {
                    Some((&desk_tex, desk_srv.as_ref()))
                } else {
                    None
                };
                pass.paint(&ctx, &rt_tex, w, h, &cv, &cv.glass, dt, false)
                    .expect("paint transition");
            }
        }
    }
}
