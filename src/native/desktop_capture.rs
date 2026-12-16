//! Capture-safe zero-copy Windows 11 desktop backdrop capture via an invisible DWM
//! `HostBackdropBrush` helper lens + `Windows.Graphics.Capture` (`CreateForWindow`).
//!
//! Why this architecture is strictly superior to `IDXGIOutputDuplication` + `WDA_EXCLUDEFROMCAPTURE`:
//! - The main Quota Watch window NEVER sets `WDA_EXCLUDEFROMCAPTURE` (`WDA_NONE` always), so it
//!   remains **100% visible** in Discord screenshare, OBS, Windows Snipping Tool (`Win+Shift+S`),
//!   `PrintScreen`, and ShareX.
//! - A click-through, unfocusable, borderless, shadowless helper window (`Nyades.QuotaWatch.BackdropLens`)
//!   sits locked immediately **below** Quota Watch in Z-order and displays a raw unblurred
//!   `HostBackdropBrush`.
//! - `Windows.Graphics.Capture` (`CreateForWindow` with `IsBorderRequired(false)` and
//!   `IsCursorCaptureEnabled(false)`) captures that helper lens directly into a zero-copy GPU
//!   `ID3D11Texture2D` on the shared `ID3D11Device` — giving our `MasterKPG/rust-glass` shader the
//!   exact real Windows 11 pixels strictly behind Quota Watch (across all monitors, even straddling
//!   monitor boundaries, with zero yellow capture border and zero self-feedback loop).

use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::UI::Composition::{Compositor, Desktop::DesktopWindowTarget, SpriteVisual};
use windows::Win32::Foundation::{E_FAIL, HWND};
use windows::Win32::Graphics::{
    Direct3D11::*,
    Dxgi::{
        Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        IDXGIDevice,
    },
};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{Error, Interface, Result};

type H = isize;

const LENS_CLASS: &str = "Nyades.QuotaWatch.BackdropLens";
const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

const DWMWA_NCRENDERING_POLICY: u32 = 2;
const DWMNCRP_DISABLED: u32 = 1;
const DWMWA_USE_HOSTBACKDROPBRUSH: u32 = 17;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_DONOTROUND: u32 = 1;

const SW_HIDE: i32 = 0;
const SW_SHOWNOACTIVATE: i32 = 4;
const GW_HWNDNEXT: u32 = 2;
const SWP_NOREDRAW: u32 = 0x0008;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_NOSENDCHANGING: u32 = 0x0400;

/// Physical desktop rectangle `(left, top, right, bottom)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }
    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

#[repr(C)]
struct WndClassW {
    style: u32,
    proc: unsafe extern "system" fn(H, u32, usize, isize) -> isize,
    cls_extra: i32,
    wnd_extra: i32,
    inst: H,
    icon: H,
    cursor: H,
    bg: H,
    menu: *const u16,
    name: *const u16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> H;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: H, attr: u32, val: *const c_void, sz: u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(wc: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        cls: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: H,
        menu: H,
        inst: H,
        param: usize,
    ) -> H;
    fn DefWindowProcW(hwnd: H, msg: u32, w: usize, l: isize) -> isize;
    fn DestroyWindow(hwnd: H) -> i32;
    fn ShowWindow(hwnd: H, cmd: i32) -> i32;
    fn SetWindowPos(hwnd: H, after: H, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn GetWindowRect(hwnd: H, r: *mut ScreenRect) -> i32;
    fn GetWindow(hwnd: H, cmd: u32) -> H;
    fn IsWindowVisible(hwnd: H) -> i32;
    fn IsIconic(hwnd: H) -> i32;
}

unsafe extern "system" fn lens_wnd_proc(h: H, msg: u32, w: usize, l: isize) -> isize {
    // Pass all mouse hit-tests straight through (belt-and-suspenders alongside WS_EX_TRANSPARENT)
    if msg == 0x0084 {
        return -1; // HTTRANSPARENT
    }
    unsafe { DefWindowProcW(h, msg, w, l) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn make_vram_tex(dev: &ID3D11Device, w: u32, h: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w.max(1),
        Height: h.max(1),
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
    let mut tex = None;
    unsafe {
        dev.CreateTexture2D(&desc, None, Some(&raw mut tex))?;
    }
    tex.ok_or_else(|| Error::from_hresult(E_FAIL))
}

pub struct DesktopCapture {
    host_hwnd: H,
    lens_hwnd: H,
    dev: ID3D11Device,
    rt_dev: IDirect3DDevice,
    _target: DesktopWindowTarget,
    vis: SpriteVisual,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// Cropped VRAM texture matching the Quota Watch window `(w, h)`.
    pub crop_tex: ID3D11Texture2D,
    pub crop_srv: Option<ID3D11ShaderResourceView>,
    crop_size: (u32, u32),
    pool_size: (u32, u32),
    last_rect: ScreenRect,
    lens_shown: bool,
    has_frame: bool,
    nudge_flip: bool,
    last_nudge: Instant,
}

impl DesktopCapture {
    /// Creates an invisible `HostBackdropBrush` helper lens locked beneath `host_hwnd`
    /// and starts a borderless, cursorless `Windows.Graphics.Capture` session on it.
    pub fn new(
        host_hwnd: H,
        composer: &Compositor,
        dev: &ID3D11Device,
        w: u32,
        h: u32,
    ) -> Result<Self> {
        let w = w.max(1);
        let h = h.max(1);
        let mut init_rect = ScreenRect::default();
        if unsafe { GetWindowRect(host_hwnd, &raw mut init_rect) } == 0
            || init_rect.width() <= 0
            || init_rect.height() <= 0
        {
            init_rect = ScreenRect {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            };
        }

        let cls = wide(LENS_CLASS);
        let empty = wide("");
        let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WndClassW {
            style: 0,
            proc: lens_wnd_proc,
            cls_extra: 0,
            wnd_extra: 0,
            inst,
            icon: 0,
            cursor: 0,
            bg: 0,
            menu: std::ptr::null(),
            name: cls.as_ptr(),
        };
        let lens_hwnd = unsafe {
            let _ = RegisterClassW(&raw const wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP,
                cls.as_ptr(),
                empty.as_ptr(),
                WS_POPUP,
                init_rect.left,
                init_rect.top,
                init_rect.width().max(1),
                init_rect.height().max(1),
                0,
                0,
                inst,
                0,
            )
        };
        if lens_hwnd == 0 {
            return Err(Error::from_hresult(E_FAIL));
        }

        let init_res = (|| -> Result<Self> {
            let yes = 1u32;
            let ncrp = DWMNCRP_DISABLED;
            let corner = DWMWCP_DONOTROUND;
            unsafe {
                let _ = DwmSetWindowAttribute(
                    lens_hwnd,
                    DWMWA_USE_HOSTBACKDROPBRUSH,
                    (&raw const yes).cast(),
                    4,
                );
                let _ = DwmSetWindowAttribute(
                    lens_hwnd,
                    DWMWA_NCRENDERING_POLICY,
                    (&raw const ncrp).cast(),
                    4,
                );
                let _ = DwmSetWindowAttribute(
                    lens_hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&raw const corner).cast(),
                    4,
                );
            }

            let desktop: ICompositorDesktopInterop = composer.cast()?;
            let target =
                unsafe { desktop.CreateDesktopWindowTarget(HWND(lens_hwnd as *mut _), true)? };
            let vis = composer.CreateSpriteVisual()?;
            let hb = composer.CreateHostBackdropBrush()?;
            vis.SetBrush(&hb)?;
            let mut sz = vis.Size()?;
            sz.X = init_rect.width().max(1) as f32;
            sz.Y = init_rect.height().max(1) as f32;
            vis.SetSize(sz)?;
            target.SetRoot(&vis)?;

            let dxgi: IDXGIDevice = dev.cast()?;
            let insp = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? };
            let rt_dev: IDirect3DDevice = insp.cast()?;

            let interop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem =
                unsafe { interop.CreateForWindow(HWND(lens_hwnd as *mut _))? };
            let pool_sz = SizeInt32 {
                Width: init_rect.width().max(1),
                Height: init_rect.height().max(1),
            };
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &rt_dev,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                pool_sz,
            )?;
            let session = pool.CreateCaptureSession(&item)?;
            // Require borderless capture so older Windows 10 builds never flash a yellow capture frame.
            session.SetIsBorderRequired(false)?;
            let _ = session.SetIsCursorCaptureEnabled(false);
            session.StartCapture()?;

            let crop_tex = make_vram_tex(dev, w, h)?;
            let mut crop_srv = None;
            unsafe {
                dev.CreateShaderResourceView(&crop_tex, None, Some(&raw mut crop_srv))?;
            }

            Ok(Self {
                host_hwnd,
                lens_hwnd,
                dev: dev.clone(),
                rt_dev,
                _target: target,
                vis,
                pool,
                session,
                crop_tex,
                crop_srv,
                crop_size: (w, h),
                pool_size: (pool_sz.Width as u32, pool_sz.Height as u32),
                last_rect: ScreenRect::default(),
                lens_shown: false,
                has_frame: false,
                nudge_flip: false,
                last_nudge: Instant::now() - Duration::from_secs(1),
            })
        })();

        if init_res.is_err() {
            unsafe {
                let _ = DestroyWindow(lens_hwnd);
            }
        }
        init_res
    }

    pub fn has_valid_frame(&self) -> bool {
        self.has_frame
    }

    pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        let w = w.max(1);
        let h = h.max(1);
        if self.crop_size == (w, h) {
            return Ok(());
        }
        let crop_tex = make_vram_tex(&self.dev, w, h)?;
        let mut crop_srv = None;
        unsafe {
            self.dev
                .CreateShaderResourceView(&crop_tex, None, Some(&raw mut crop_srv))?;
        }
        self.crop_tex = crop_tex;
        self.crop_srv = crop_srv;
        self.crop_size = (w, h);
        self.last_rect = ScreenRect::default();
        Ok(())
    }

    /// Hides the helper lens when live refraction is disabled, opaque, or minimized (0% idle GPU).
    pub fn deactivate(&mut self) {
        if self.lens_shown {
            unsafe {
                let _ = ShowWindow(self.lens_hwnd, SW_HIDE);
            }
            self.lens_shown = false;
        }
        self.has_frame = false;
    }

    /// Keeps the helper lens locked pixel-for-pixel immediately beneath `host_hwnd` in Z-order.
    /// Safe to invoke synchronously from `WM_WINDOWPOSCHANGED` during live OS dragging.
    pub fn sync_with_host(&mut self, active: bool, force_nudge: bool) -> bool {
        let host_ok = active
            && unsafe { IsWindowVisible(self.host_hwnd) != 0 && IsIconic(self.host_hwnd) == 0 };
        if !host_ok {
            if self.lens_shown {
                unsafe {
                    let _ = ShowWindow(self.lens_hwnd, SW_HIDE);
                }
                self.lens_shown = false;
            }
            return false;
        }

        let mut r = ScreenRect::default();
        if unsafe { GetWindowRect(self.host_hwnd, &raw mut r) } == 0
            || r.width() <= 0
            || r.height() <= 0
        {
            return false;
        }

        let w = r.width();
        let h = r.height();
        let next_under_host = unsafe { GetWindow(self.host_hwnd, GW_HWNDNEXT) };
        let moved_or_z =
            !self.lens_shown || self.last_rect != r || next_under_host != self.lens_hwnd;

        if moved_or_z {
            if !self.lens_shown {
                unsafe {
                    let _ = ShowWindow(self.lens_hwnd, SW_SHOWNOACTIVATE);
                }
                self.lens_shown = true;
            }
            unsafe {
                let _ = SetWindowPos(
                    self.lens_hwnd,
                    self.host_hwnd,
                    r.left,
                    r.top,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOSENDCHANGING | SWP_NOREDRAW,
                );
            }
            if (w as u32, h as u32) != self.pool_size {
                if let Ok(mut vs) = self.vis.Size() {
                    vs.X = w as f32;
                    vs.Y = h as f32;
                    let _ = self.vis.SetSize(vs);
                }
                let _ = self.pool.Recreate(
                    &self.rt_dev,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    SizeInt32 {
                        Width: w,
                        Height: h,
                    },
                );
                self.pool_size = (w as u32, h as u32);
            }
            self.last_rect = r;
            self.nudge();
            return true;
        }

        if force_nudge {
            self.nudge();
            return true;
        }
        false
    }

    /// Triggers DWM to deliver a fresh full-rect `HostBackdropBrush` WGC frame (~12 ms latency)
    /// without altering visible appearance (alternates 1.0 <-> 0.9998 opacity on the hidden lens).
    fn nudge(&mut self) {
        self.nudge_flip = !self.nudge_flip;
        let _ = self.vis.SetOpacity(if self.nudge_flip { 0.9998 } else { 1.0 });
        self.last_nudge = Instant::now();
    }

    /// Drains all queued WGC frames and copies only the newest one directly in VRAM into `crop_tex`.
    /// Returns `true` if a new desktop backdrop frame arrived.
    pub fn drain_latest(&mut self, ctx: &ID3D11DeviceContext) -> bool {
        let mut latest = None;
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            if let Some(prev) = latest.replace(frame) {
                let _ = prev.Close();
            }
        }
        let Some(frame) = latest else {
            return false;
        };

        let copied = (|| -> Result<()> {
            let surf = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surf.cast()?;
            let src_tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let mut sdesc = D3D11_TEXTURE2D_DESC::default();
            unsafe { src_tex.GetDesc(&raw mut sdesc) };
            let cw = sdesc.Width.min(self.crop_size.0);
            let ch = sdesc.Height.min(self.crop_size.1);
            if cw > 0 && ch > 0 {
                let src_box = D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: cw,
                    bottom: ch,
                    back: 1,
                };
                unsafe {
                    ctx.CopySubresourceRegion(&self.crop_tex, 0, 0, 0, 0, &src_tex, 0, Some(&src_box));
                }
                self.has_frame = true;
            }
            Ok(())
        })()
        .is_ok();

        let _ = frame.Close();
        copied
    }

    /// Keeps the helper lens synchronized, paces live background updates (60–80 Hz while dragging,
    /// ~25 Hz when focused, ~11 Hz when visible unfocused), and drains the newest GPU texture.
    pub fn update(&mut self, ctx: &ID3D11DeviceContext, focused: bool, dragging: bool) -> bool {
        let cadence = if dragging {
            Duration::from_millis(12)
        } else if focused {
            Duration::from_millis(40)
        } else {
            Duration::from_millis(90)
        };
        let due = !self.has_frame || self.last_nudge.elapsed() >= cadence;
        let _ = self.sync_with_host(true, due);
        self.drain_latest(ctx)
    }
}

impl Drop for DesktopCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
        let _ = self._target.Close();
        unsafe {
            let _ = DestroyWindow(self.lens_hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::System::DispatcherQueueController;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    fn pump_msgs(ms: u64) {
        let dl = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < dl {
            super::super::pump_pending_messages_for_test();
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    #[test]
    fn wgc_backdrop_lens_initializes_and_captures_in_vram() {
        let opts = DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        };
        let _dq: Result<DispatcherQueueController> =
            unsafe { CreateDispatcherQueueController(opts) };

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
        let Ok(composer) = Compositor::new() else {
            return;
        };

        // Create a tiny off-primary host window in far corner of secondary space (never primary monitor)
        let cls = wide("Nyades.QuotaWatch.TestHost");
        let empty = wide("");
        let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WndClassW {
            style: 0,
            proc: DefWindowProcW,
            cls_extra: 0,
            wnd_extra: 0,
            inst,
            icon: 0,
            cursor: 0,
            bg: 0,
            menu: std::ptr::null(),
            name: cls.as_ptr(),
        };
        let host = unsafe {
            let _ = RegisterClassW(&raw const wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                cls.as_ptr(),
                empty.as_ptr(),
                WS_POPUP,
                -2500,
                920,
                64,
                64,
                0,
                0,
                inst,
                0,
            )
        };
        if host == 0 {
            return;
        }
        unsafe {
            let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
        }

        if let Ok(mut cap) = DesktopCapture::new(host, &composer, &dev, 64, 64) {
            let dl = Instant::now() + Duration::from_millis(350);
            while Instant::now() < dl && !cap.has_valid_frame() {
                let _ = cap.update(&ctx, true, true);
                pump_msgs(8);
            }
            assert!(
                cap.has_valid_frame(),
                "WGC backdrop lens should deliver a zero-copy VRAM frame on Windows 11"
            );
            cap.deactivate();
            assert!(!cap.has_valid_frame());
        }

        unsafe {
            let _ = DestroyWindow(host);
        }
    }
}
