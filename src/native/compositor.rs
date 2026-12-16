//! Windows.UI.Composition HostBackdropBrush refraction + D3D11 5-level bicubic mipmap
//! pyramid + MasterKPG/rust-glass optical pixel shader swap chain.

use super::host_glass::{self, HostOptics};
use crate::canvas::{Canvas, GlassElement, MAX_GLASS_ELEMENTS};
use std::cell::OnceCell;
use windows::Win32::Graphics::{
    Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
        D3D_SRV_DIMENSION_BUFFER, D3D_SRV_DIMENSION_TEXTURE2D, Fxc::D3DCompile,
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
    swap: Dxgi::IDXGISwapChain1,
    ctx: ID3D11DeviceContext,
    size: (u32, u32),
    composer: Compositor,
    pipeline: Pass,
    host_strength: f32,
    softness: host_glass::Backdrop,
    bands: Option<host_glass::EdgeBands>,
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
        let bands = host_glass::EdgeBands::new(&composer, &host_brush, &children).ok();
        let tone = host_glass::Tone::new(&composer, &children)?;
        children.InsertAtTop(&content)?;

        let pipeline = Pass::new(dev, w, h)?;
        let scene = Self {
            target,
            layer,
            backdrop,
            content,
            swap,
            ctx,
            size: (w, h),
            composer,
            pipeline,
            host_strength: -1.0,
            softness,
            bands,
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
        self.tone.visual.SetSize(size)?;
        self.content.SetSize(size)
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
        }

        let params = &cv.glass;
        let sc = params[2].max(0.5);
        let opt = HostOptics {
            opacity: params[4],
            blur: params[11],
            refraction: params[24],
            dispersion: params[25],
            depth: params[26],
            scale: sc,
            dark: params[3] > 0.5,
            solid: params[21] > 0.5,
        };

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
    back_pyr: ID3D11Texture2D,
    back_full_srv: Option<ID3D11ShaderResourceView>,
    mip_srvs: [Option<ID3D11ShaderResourceView>; 5],
    mip_rtvs: [Option<ID3D11RenderTargetView>; 5],
    ink: ID3D11Texture2D,
    fills: ID3D11Texture2D,
    ink_srv: Option<ID3D11ShaderResourceView>,
    fills_srv: Option<ID3D11ShaderResourceView>,
    w: u32,
    h: u32,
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
        let ink = create_tex(dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
        let fills = create_tex(dev, w, h, 1, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;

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
        let mut mip_srvs = [const { None }; 5];
        let mut mip_rtvs = [const { None }; 5];
        let mut ink_srv = None;
        let mut fills_srv = None;

        unsafe {
            dev.CreateShaderResourceView(&back_pyr, Some(&full_desc), Some(&raw mut back_full_srv))?;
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
        }
        Ok(Self {
            back_pyr,
            back_full_srv,
            mip_srvs,
            mip_rtvs,
            ink,
            fills,
            ink_srv,
            fills_srv,
            w,
            h,
        })
    }
}

struct Pass {
    dev: ID3D11Device,
    v: ID3D11VertexShader,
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
        let (mut v, mut p_blur, mut p_main) = (None, None, None);
        let (mut b_frame, mut b_blur, mut b_elem, mut elem_srv, mut s) =
            (None, None, None, None, None);
        unsafe {
            dev.CreateVertexShader(&compile(b"vert\0", b"vs_5_0\0")?, None, Some(&raw mut v))?;
            dev.CreatePixelShader(
                &compile(b"downsample\0", b"ps_5_0\0")?,
                None,
                Some(&raw mut p_blur),
            )?;
            dev.CreatePixelShader(
                &compile(b"frag\0", b"ps_5_0\0")?,
                None,
                Some(&raw mut p_main),
            )?;

            let frame_desc = D3D11_BUFFER_DESC {
                ByteWidth: (size_of::<[f32; 28]>()) as u32,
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

            let missing = || Error::from_hresult(E_FAIL);
            let textures = Textures::new(&dev, w, h)?;
            Ok(Self {
                dev,
                textures,
                v: v.ok_or_else(missing)?,
                p_blur: p_blur.ok_or_else(missing)?,
                p_main: p_main.ok_or_else(missing)?,
                uniforms: [b_frame],
                blur_cb: [b_blur],
                elem_buf,
                elem_srv,
                sampler: [s],
            })
        }
    }

    fn paint(
        &self,
        ctx: &ID3D11DeviceContext,
        buffer: &ID3D11Texture2D,
        w: u32,
        h: u32,
        cv: &Canvas,
        u_in: &[f32; 28],
    ) -> Result<()> {
        let expected = (w as usize) * (h as usize);
        if cv.content.len() != expected
            || cv.pixels.len() != expected
            || cv.surfaces.len() != expected
        {
            return Err(Error::new(E_FAIL, "Canvas plane size mismatch"));
        }
        let mut rt = None;
        unsafe {
            self.dev
                .CreateRenderTargetView(buffer, None, Some(&raw mut rt))?;
            let t = &self.textures;
            ctx.UpdateSubresource(&t.back_pyr, 0, None, cv.content.as_ptr().cast(), w * 4, 0);
            ctx.UpdateSubresource(&t.ink, 0, None, cv.pixels.as_ptr().cast(), w * 4, 0);
            ctx.UpdateSubresource(&t.fills, 0, None, cv.surfaces.as_ptr().cast(), w * 4, 0);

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

            // Common fullscreen triangle pipeline state
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.v, None);
            ctx.PSSetSamplers(0, Some(&self.sampler));

            // 5-level tent downsample pyramid (exact rust-glass blur.wgsl) when not solid
            let is_solid = u_in[21] > 0.5 || u_in[4] >= 0.999;
            if !is_solid && let Some(blur_cb) = self.blur_cb[0].as_ref() {
                ctx.PSSetShader(&self.p_blur, None);
                ctx.PSSetConstantBuffers(1, Some(&self.blur_cb));
                for lvl in 0..5usize {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Rect;

    #[test]
    fn hlsl_shaders_compile_cleanly_under_fxc() {
        assert!(!compile(b"vert\0", b"vs_5_0\0").expect("vert compile").is_empty());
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
            )
            .expect("D3D11CreateDevice");
        }
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        let rt_tex = create_tex(
            &dev,
            256,
            256,
            1,
            D3D11_BIND_RENDER_TARGET.0 as u32,
        )
        .expect("rt tex");
        let pass = Pass::new(dev, 256, 256).expect("Pass::new");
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
        pass.paint(&ctx, &rt_tex, 256, 256, &cv, &cv.glass)
            .expect("Pass::paint");

        // Read back rendered pixels from GPU to verify non-black, non-NaN output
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
            pass.dev.CreateTexture2D(&stage_desc, None, Some(&raw mut stage)).expect("stage");
            let stage = stage.unwrap();
            ctx.CopyResource(&stage, &rt_tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&raw mut m)).expect("map");
            let row0 = std::slice::from_raw_parts(m.pData.cast::<u8>(), (m.RowPitch as usize) * 256);
            let mut non_zero = 0usize;
            let mut max_rgb = 0u8;
            let mut max_a = 0u8;
            for y in 0..256 {
                let row = &row0[y * m.RowPitch as usize..y * m.RowPitch as usize + 256 * 4];
                for px in row.chunks_exact(4) {
                    if px[0] > 0 || px[1] > 0 || px[2] > 0 { non_zero += 1; }
                    max_rgb = max_rgb.max(px[0]).max(px[1]).max(px[2]);
                    max_a = max_a.max(px[3]);
                }
            }
            ctx.Unmap(&stage, 0);
            println!("D3D11_READBACK: non_zero={non_zero} max_rgb={max_rgb} max_a={max_a}");
            assert!(non_zero > 500, "D3D11 rendered black!");
        }
    }

    #[test]
    fn gpu_liquid_glass_shader_renders_all_views() {
        let Some(dir) = std::env::var_os("QUOTA_WATCH_GPU_AUDIT_DIR").map(std::path::PathBuf::from)
        else {
            return;
        };
        use crate::billing::BillingStore;
        use crate::config::Settings;
        use crate::native::{InputState, LOGICAL_H, LOGICAL_W};
        use crate::sync::SyncConfig;
        use crate::ui::{Overlay, Page, UiState};
        use std::time::Instant;

        let w = LOGICAL_W as u32;
        let h = LOGICAL_H as u32;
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
            )
            .expect("D3D11CreateDevice");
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
            dev.CreateTexture2D(&stage_desc, None, Some(&raw mut stage)).expect("stage");
        }
        let stage = stage.unwrap();
        let pass = Pass::new(dev, w, h).expect("Pass::new");

        let now_utc = 1_796_620_000i64;
        let snap = crate::tracker::demo_snapshot_with_team(now_utc);
        let mut cv = Canvas::new().expect("canvas");

        // Synthetic vivid Apple-style wallpaper backdrop (simulates Windows 11 HostBackdrop behind our glass)
        let wallpaper = |x: u32, y: u32, dark: bool| -> (f32, f32, f32) {
            let u = x as f32 / w as f32;
            let v = y as f32 / h as f32;
            let wave1 = ((u * 5.0 + v * 2.2) * 3.14159).sin() * 0.5 + 0.5;
            let wave2 = ((u * 3.0 - v * 4.0) * 3.14159).cos() * 0.5 + 0.5;
            if dark {
                (
                    0.07 + 0.24 * wave1 * (1.0 - v * 0.4),
                    0.09 + 0.20 * wave2 + 0.14 * (1.0 - u),
                    0.18 + 0.36 * (0.5 * wave1 + 0.5 * wave2),
                )
            } else {
                (
                    0.72 + 0.22 * wave1,
                    0.78 + 0.18 * wave2,
                    0.86 + 0.12 * (0.5 * wave1 + 0.5 * wave2),
                )
            }
        };

        let cases: [(&str, u8, usize, Page, Overlay, f32, f32); 6] = [
            ("preview-overview-dark", 0, 1, Page::Overview, Overlay::None, 690.0, 425.0),
            ("preview-team-dark", 0, 1, Page::Team, Overlay::None, -100.0, -100.0),
            ("preview-billing-dark", 0, 1, Page::Billing, Overlay::None, -100.0, -100.0),
            ("preview-overview-light", 1, 0, Page::Overview, Overlay::None, -100.0, -100.0),
            ("preview-appearance", 0, 2, Page::Overview, Overlay::Appearance, 740.0, 320.0),
            ("gpu_overview_prism_loupe", 0, 2, Page::Overview, Overlay::None, 690.0, 425.0),
        ];

        for (name, theme_idx, glass_preset, page, overlay, mx, my) in cases {
            let mut settings = Settings::default();
            settings.theme.index = theme_idx;
            settings.theme.apply_glass_preset(glass_preset);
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

            let [bg, _, _, _] = ui.settings.theme.palette();
            cv.begin(w, h, 1.0, bg);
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
            pass.paint(&ctx, &rt_tex, w, h, &cv, &cv.glass).expect("paint");

            let dark = theme_idx != 1;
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
                        let sb = row[o] as f32 / 255.0;
                        let sg = row[o + 1] as f32 / 255.0;
                        let sr = row[o + 2] as f32 / 255.0;
                        let sa = row[o + 3] as f32 / 255.0;
                        // Premultiplied SRC_OVER onto simulated blurred desktop wallpaper
                        let (wr, wg, wb) = wallpaper(x, y, dark);
                        let r = ((sr + wr * (1.0 - sa)) * 255.0).round().clamp(0.0, 255.0) as u32;
                        let g = ((sg + wg * (1.0 - sa)) * 255.0).round().clamp(0.0, 255.0) as u32;
                        let b = ((sb + wb * (1.0 - sa)) * 255.0).round().clamp(0.0, 255.0) as u32;
                        out[(y * w + x) as usize] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                    }
                }
                ctx.Unmap(&stage, 0);
            }
            crate::canvas::write_rgb_png(&dir.join(format!("{name}.png")), w, h, &out)
                .expect("write png");
        }
    }
}
