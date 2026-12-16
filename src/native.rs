//! Frameless Win32 Liquid Glass window host with DirectComposition HostBackdropBrush
//! + D3D11 premultiplied swap chain, Windows 11 rounded corners, Per-Monitor HiDPI,
//! OS accessibility awareness, and automatic solid GDI fallback.

pub mod compositor;
pub mod desktop_capture;
pub mod host_glass;

use crate::canvas::{Accessibility, Canvas};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::mem::zeroed;
use std::time::{Duration, Instant};

pub const LOGICAL_W: f32 = 1160.0;
pub const LOGICAL_H: f32 = 700.0;
pub const TITLE: &str = "Quota Watch";
const CLASS_NAME: &str = "Nyades.QuotaWatch.Liquid";

type H = isize;
const WS_POPUP: u32 = 0x8000_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: u32 = 2;
const DWMWA_BORDER_COLOR: u32 = 34;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: H,
    code: u32,
    w: usize,
    l: isize,
    time: u32,
    pt: Point,
    private: u32,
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

#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    monitor: WorkArea,
    work: WorkArea,
    flags: u32,
}

#[repr(C)]
struct BitmapInfo {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bpp: u16,
    compression: u32,
    image_size: u32,
    hres: i32,
    vres: i32,
    used: u32,
    important: u32,
    color: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> H;
    fn GetLastError() -> u32;
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(hmem: isize) -> *mut u8;
    fn GlobalUnlock(hmem: isize) -> i32;
    fn GlobalFree(hmem: isize) -> isize;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(src: H) -> H;
    fn DeleteDC(dc: H) -> i32;
    fn CreateDIBSection(
        dc: H,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut u32,
        section: H,
        offset: u32,
    ) -> H;
    fn SelectObject(dc: H, obj: H) -> H;
    fn DeleteObject(obj: H) -> i32;
    fn BitBlt(dest: H, x: i32, y: i32, w: i32, h: i32, src: H, sx: i32, sy: i32, op: u32) -> i32;
    fn GdiFlush() -> i32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: H,
        attr: u32,
        value: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(wc: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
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
    fn SetWindowLongW(hwnd: H, index: i32, val: i32) -> i32;
    fn GetWindowLongW(hwnd: H, index: i32) -> i32;
    fn SetWindowPos(hwnd: H, after: H, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: H, low: u32, high: u32, how: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn MsgWaitForMultipleObjectsEx(n: u32, p: *const H, ms: u32, mask: u32, flags: u32) -> u32;
    fn GetDC(hwnd: H) -> H;
    fn ReleaseDC(hwnd: H, dc: H) -> i32;
    fn GetForegroundWindow() -> H;
    fn GetKeyState(key: i32) -> i16;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn SetCapture(hwnd: H) -> H;
    fn GetCapture() -> H;
    fn ReleaseCapture() -> i32;
    fn OpenClipboard(hwnd: H) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(fmt: u32, hmem: isize) -> isize;
    fn CloseClipboard() -> i32;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn ScreenToClient(hwnd: H, pt: *mut Point) -> i32;
    fn WindowFromPoint(pt: Point) -> H;
    fn SetCursor(cur: H) -> H;
    fn LoadCursorW(inst: H, name: *const u16) -> H;
    fn IsIconic(hwnd: H) -> i32;
    fn GetClientRect(hwnd: H, r: *mut WorkArea) -> i32;
    fn GetWindowRect(hwnd: H, r: *mut WorkArea) -> i32;
    fn GetDpiForWindow(hwnd: H) -> u32;
    fn GetDpiForSystem() -> u32;
    fn MonitorFromPoint(pt: Point, flags: u32) -> H;
    fn MonitorFromRect(rect: *const WorkArea, flags: u32) -> H;
    fn MonitorFromWindow(hwnd: H, flags: u32) -> H;
    fn GetMonitorInfoW(m: H, info: *mut MonitorInfo) -> i32;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn fit_scale(dpi: f32, ui_scale_pct: u16, work_w: i32, work_h: i32) -> f32 {
    let desired = (dpi / 96.0) * (f32::from(ui_scale_pct.clamp(75, 150)) / 100.0);
    let max_w = (work_w.max(640) - 24) as f32 / LOGICAL_W;
    let max_h = (work_h.max(480) - 24) as f32 / LOGICAL_H;
    desired.min(max_w).min(max_h).clamp(0.65, 3.0)
}

pub fn primary_work_area() -> WorkArea {
    let mut info = MonitorInfo {
        size: size_of::<MonitorInfo>() as u32,
        ..Default::default()
    };
    let m = unsafe { MonitorFromPoint(Point { x: 0, y: 0 }, 1) };
    if m != 0 && unsafe { GetMonitorInfoW(m, &raw mut info) } != 0 {
        info.work
    } else {
        WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    }
}

pub fn read_accessibility() -> Accessibility {
    use windows::UI::ViewManagement::{AccessibilitySettings, UISettings};
    let options = UISettings::new().ok();
    let high_contrast = AccessibilitySettings::new()
        .and_then(|a| a.HighContrast())
        .unwrap_or(false);
    let still = options
        .as_ref()
        .and_then(|o| o.AnimationsEnabled().ok())
        == Some(false);
    let solid = options
        .as_ref()
        .and_then(|o| o.AdvancedEffectsEnabled().ok())
        == Some(false);
    Accessibility {
        solid,
        still,
        high_contrast,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Tab,
    BackTab,
    NextPage,
    PreviousPage,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Enter,
    Escape,
    Space,
    Backspace,
    Delete,
    SelectAll,
    Paste,
    Copy,
    ScaleUp,
    ScaleDown,
    ScaleReset,
    Screenshot,
}

#[derive(Clone, Copy, Debug)]
pub struct InputState {
    pub mx: f32,
    pub my: f32,
    pub pressed: bool,
    pub down: bool,
    pub clicked: bool,
    pub wheel: f32,
    pub ctrl: bool,
    pub now: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    Down(i32, i32),
    Up(i32, i32),
    Wheel(i16, bool),
    Char(u16),
    Press(Key),
    Blur,
    LostCapture,
    Repaint,
    Material,
    DpiChanged,
    Close,
}

thread_local! {
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
}

fn post(e: Event) {
    EVENTS.with(|q| q.borrow_mut().push_back(e));
}

fn map_vk(vk: usize, ctrl: bool, shift: bool, repeat: bool) -> Option<Key> {
    if repeat && !matches!(vk, 8 | 37 | 38 | 39 | 40 | 46) {
        return None;
    }
    Some(match vk {
        8 => Key::Backspace,
        13 => Key::Enter,
        27 => Key::Escape,
        32 => Key::Space,
        35 => Key::End,
        36 => Key::Home,
        37 => Key::Left,
        38 => Key::Up,
        39 => Key::Right,
        40 => Key::Down,
        46 => Key::Delete,
        9 => match (ctrl, shift) {
            (true, true) => Key::PreviousPage,
            (true, false) => Key::NextPage,
            (false, true) => Key::BackTab,
            (false, false) => Key::Tab,
        },
        65 if ctrl => Key::SelectAll,
        67 if ctrl => Key::Copy,
        86 if ctrl => Key::Paste,
        83 if ctrl && shift => Key::Screenshot,
        0xBB | 0x6B if ctrl => Key::ScaleUp,
        0xBD | 0x6D if ctrl => Key::ScaleDown,
        0x30 | 0x60 if ctrl => Key::ScaleReset,
        _ => return None,
    })
}

unsafe extern "system" fn window_proc(h: H, msg: u32, w: usize, l: isize) -> isize {
    let x = i32::from(l as i16);
    let y = i32::from((l >> 16) as i16);
    match msg {
        0x0003 | 0x0047 => {
            post(Event::Repaint);
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x0007 => post(Event::Repaint),
        0x0010 => post(Event::Close),
        0x000f => {
            post(Event::Repaint);
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x031e | 0x031a | 0x001a => {
            post(Event::Material);
            return unsafe { DefWindowProcW(h, msg, w, l) };
        }
        0x0201 => {
            unsafe {
                let _ = SetCapture(h);
            }
            post(Event::Down(x, y));
        }
        0x0202 => {
            post(Event::Up(x, y));
            unsafe {
                if GetCapture() == h {
                    let _ = ReleaseCapture();
                }
            }
        }
        0x020a => {
            let ctrl = unsafe { GetKeyState(17) < 0 };
            post(Event::Wheel((w >> 16) as i16, ctrl));
        }
        0x0008 | 0x001f => {
            post(Event::Blur);
            unsafe {
                if GetCapture() == h {
                    let _ = ReleaseCapture();
                }
            }
        }
        0x0215 => post(Event::LostCapture),
        0x0102 => {
            if w >= 32 && unsafe { GetKeyState(17) >= 0 } {
                post(Event::Char(w as u16));
            }
        }
        0x0100 => {
            if let Some(k) = map_vk(
                w,
                unsafe { GetKeyState(17) < 0 },
                unsafe { GetKeyState(16) < 0 },
                l & (1 << 30) != 0,
            ) {
                post(Event::Press(k));
            }
        }
        0x02e0 if l != 0 => {
            let r = unsafe { &*(l as *const WorkArea) };
            let mut info = MonitorInfo {
                size: size_of::<MonitorInfo>() as u32,
                ..Default::default()
            };
            unsafe {
                let m = MonitorFromRect(r, 2);
                let (nx, ny, nw, nh) = if m != 0 && GetMonitorInfoW(m, &raw mut info) != 0 {
                    let sc = fit_scale(
                        f32::from(w as u16),
                        100,
                        info.work.right - info.work.left,
                        info.work.bottom - info.work.top,
                    );
                    let ww = (LOGICAL_W * sc).round() as i32;
                    let hh = (LOGICAL_H * sc).round() as i32;
                    (
                        r.left.clamp(info.work.left, (info.work.right - ww).max(info.work.left)),
                        r.top.clamp(info.work.top, (info.work.bottom - hh).max(info.work.top)),
                        ww,
                        hh,
                    )
                } else {
                    (r.left, r.top, r.right - r.left, r.bottom - r.top)
                };
                let _ = SetWindowPos(h, 0, nx, ny, nw, nh, 0x14);
            }
            post(Event::DpiChanged);
        }
        0x0014 => return 1,
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    0
}

fn switch_to_opaque_redirection(hwnd: H) {
    unsafe {
        let ex = GetWindowLongW(hwnd, -20) as u32;
        let _ = SetWindowLongW(hwnd, -20, (ex & !WS_EX_NOREDIRECTIONBITMAP) as i32);
        let _ = SetWindowPos(hwnd, 0, 0, 0, 0, 0, 0x0037);
    }
}

struct Dib {
    dc: H,
    bmp: H,
    old: H,
    bits: *mut u32,
    w: usize,
    h: usize,
}

impl Dib {
    fn new(w: usize, h: usize) -> Result<Self, String> {
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return Err("Invalid surface size".into());
        }
        let info = BitmapInfo {
            size: 40,
            width: w as i32,
            height: -(h as i32),
            planes: 1,
            bpp: 32,
            compression: 0,
            image_size: 0,
            hres: 0,
            vres: 0,
            used: 0,
            important: 0,
            color: 0,
        };
        unsafe {
            let dc = CreateCompatibleDC(0);
            if dc == 0 {
                return Err("CreateCompatibleDC failed".into());
            }
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &raw const info, 0, &raw mut bits, 0, 0);
            if bmp == 0 || bits.is_null() {
                if bmp != 0 {
                    let _ = DeleteObject(bmp);
                }
                let _ = DeleteDC(dc);
                return Err("CreateDIBSection failed".into());
            }
            let old = SelectObject(dc, bmp);
            if old == 0 || old == -1 {
                let _ = DeleteObject(bmp);
                let _ = DeleteDC(dc);
                return Err("SelectObject failed".into());
            }
            Ok(Self {
                dc,
                bmp,
                old,
                bits,
                w,
                h,
            })
        }
    }

    fn write_opaque(&mut self, pixels: &[u32]) {
        if pixels.len() != self.w * self.h {
            return;
        }
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, self.w * self.h) };
        for (d, &s) in dst.iter_mut().zip(pixels.iter()) {
            *d = s | 0xFF00_0000;
        }
    }

    fn blit(&self, hwnd: H) -> bool {
        unsafe {
            let dc = GetDC(hwnd);
            if dc == 0 {
                return false;
            }
            let ok = BitBlt(dc, 0, 0, self.w as i32, self.h as i32, self.dc, 0, 0, 0x00CC_0020);
            let flush = GdiFlush();
            let _ = ReleaseDC(hwnd, dc);
            ok != 0 && flush != 0
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Surface {
    pub hwnd: H,
    pub constraints: Accessibility,
    pub layered: bool,
    pub dirty: bool,
    dib: Dib,
    scene: Option<compositor::Scene>,
    down: bool,
    dragging: Option<(i32, i32, i32, i32)>,
    high_surrogate: Option<u16>,
    visible: bool,
}

impl Surface {
    pub fn new(ui_scale: u16) -> Result<Self, String> {
        unsafe {
            // Per-Monitor V2 DPI awareness so window size & fonts stay sharp on 125%/150%/200%.
            let _ = SetProcessDpiAwarenessContext(-4isize);
        }
        let area = primary_work_area();
        let dpi = unsafe { GetDpiForSystem() }.max(96) as f32;
        let sc = fit_scale(dpi, ui_scale, area.right - area.left, area.bottom - area.top);
        let w = (LOGICAL_W * sc).round() as usize;
        let h = (LOGICAL_H * sc).round() as usize;
        let dib = Dib::new(w, h)?;

        let cls = wide(CLASS_NAME);
        let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WndClassW {
            style: 0,
            proc: window_proc,
            cls_extra: 0,
            wnd_extra: 0,
            inst,
            icon: 0,
            cursor: 0,
            bg: 0,
            menu: std::ptr::null(),
            name: cls.as_ptr(),
        };
        let title = wide(TITLE);
        let x = area.left + (area.right - area.left - w as i32).max(0) / 2;
        let y = area.top + (area.bottom - area.top - h as i32).max(0) / 2;
        let hwnd = unsafe {
            let _ = RegisterClassW(&raw const wc);
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
                cls.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_MINIMIZEBOX,
                x,
                y,
                w as i32,
                h as i32,
                0,
                0,
                inst,
                0,
            )
        };
        if hwnd == 0 {
            return Err(format!("CreateWindowExW failed: {}", unsafe { GetLastError() }));
        }
        crate::tray::set_window_icon(hwnd as *mut std::ffi::c_void);
        EVENTS.with(|q| q.borrow_mut().clear());

        let scene = match compositor::Scene::new(hwnd, w as u32, h as u32) {
            Ok(s) => Some(s),
            Err(_) => {
                switch_to_opaque_redirection(hwnd);
                None
            }
        };
        let mut s = Self {
            hwnd,
            constraints: read_accessibility(),
            layered: scene.is_some(),
            dirty: true,
            dib,
            scene,
            down: false,
            dragging: None,
            high_surrogate: None,
            visible: false,
        };
        s.apply_frame_chrome(crate::theme::Theme::default());
        Ok(s)
    }

    pub fn apply_frame_chrome(&mut self, theme: crate::theme::Theme) {
        let [bg, panel, fg, _] = theme.palette();
        let dark: i32 = i32::from(crate::theme::is_dark(bg));
        let corner: u32 = DWMWCP_ROUND;
        let border_rgb = crate::theme::blend(panel, fg, 0.16);
        let border_cref: u32 = ((border_rgb & 0xFF) << 16)
            | (border_rgb & 0xFF00)
            | ((border_rgb >> 16) & 0xFF);
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner).cast(),
                size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_BORDER_COLOR,
                (&raw const border_cref).cast(),
                size_of::<u32>() as u32,
            );
        }
    }

    pub fn resize_for_scale(&mut self, ui_scale: u16) {
        let mut wr = WorkArea::default();
        if unsafe { GetWindowRect(self.hwnd, &raw mut wr) } == 0 {
            return;
        }
        let mut info = MonitorInfo {
            size: size_of::<MonitorInfo>() as u32,
            ..Default::default()
        };
        let m = unsafe { MonitorFromWindow(self.hwnd, 2) };
        let work = if m != 0 && unsafe { GetMonitorInfoW(m, &raw mut info) } != 0 {
            info.work
        } else {
            primary_work_area()
        };
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;
        let sc = fit_scale(dpi, ui_scale, work.right - work.left, work.bottom - work.top);
        let w = (LOGICAL_W * sc).round() as i32;
        let h = (LOGICAL_H * sc).round() as i32;
        let x = wr.left.clamp(work.left, (work.right - w).max(work.left));
        let y = wr.top.clamp(work.top, (work.bottom - h).max(work.top));
        unsafe {
            let _ = SetWindowPos(self.hwnd, 0, x, y, w, h, 0x0014);
        }
        self.dirty = true;
    }

    pub fn size(&self) -> (usize, usize) {
        let mut r = WorkArea::default();
        if unsafe { GetClientRect(self.hwnd, &raw mut r) } != 0 && r.right > 0 && r.bottom > 0 {
            (r.right as usize, r.bottom as usize)
        } else {
            (self.dib.w, self.dib.h)
        }
    }

    /// Non-blocking live window drag so the refracted Windows 11 desktop updates at 60–144 FPS
    /// smoothly while dragging Quota Watch across text, browsers, and images.
    pub fn begin_drag(&mut self) {
        let mut pt = Point::default();
        let mut wr = WorkArea::default();
        unsafe {
            if GetCursorPos(&raw mut pt) != 0 && GetWindowRect(self.hwnd, &raw mut wr) != 0 {
                let _ = SetCapture(self.hwnd);
                self.dragging = Some((pt.x, pt.y, wr.left, wr.top));
            }
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    /// Checks whether live desktop content behind Quota Watch changed (zero GPU repaint when idle).
    pub fn poll_desktop_dirty(&mut self, want_live: bool) -> bool {
        let active = want_live && !self.minimized();
        if let Some(scene) = self.scene.as_mut() {
            scene.poll_desktop_dirty(active)
        } else {
            false
        }
    }

    /// Copies the latest GPU-rendered refracted Liquid Glass window directly to the Windows clipboard.
    pub fn copy_screenshot_to_clipboard(&self) -> Result<(), String> {
        let Some(scene) = self.scene.as_ref() else {
            return Err("GPU compositor inactive".into());
        };
        let (w, h, bgra) = scene
            .readback_last_frame()
            .map_err(|e| format!("Readback failed: {e}"))?;
        copy_bgra_to_clipboard(self.hwnd, w, h, &bgra)
    }

    pub fn minimize(&mut self) {
        self.down = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, 6); // SW_MINIMIZE
        }
    }

    pub fn focused(&self) -> bool {
        unsafe { GetForegroundWindow() == self.hwnd && IsIconic(self.hwnd) == 0 }
    }

    pub fn minimized(&self) -> bool {
        unsafe { IsIconic(self.hwnd) != 0 }
    }

    pub fn set_cursor(&self, ibeam: bool, hand: bool) {
        let mut pt = Point::default();
        if unsafe { GetCursorPos(&raw mut pt) == 0 || WindowFromPoint(pt) != self.hwnd } {
            return;
        }
        let id = if ibeam {
            32513usize
        } else if hand {
            32649usize
        } else {
            32512usize
        };
        unsafe {
            let _ = SetCursor(LoadCursorW(0, std::ptr::dangling::<u16>().with_addr(id)));
        }
    }

    pub fn present(
        &mut self,
        cv: &Canvas,
        fallback_bg: u32,
        live_desktop_refraction: bool,
    ) -> Result<(), String> {
        let (w, h) = cv.size();
        if w != self.dib.w || h != self.dib.h {
            self.dib = Dib::new(w, h)?;
        }
        if let Some(scene) = self.scene.as_mut() {
            if scene.present(cv, live_desktop_refraction).is_ok() {
                if !self.visible {
                    unsafe {
                        let _ = ShowWindow(self.hwnd, 5);
                    }
                    self.visible = true;
                }
                return Ok(());
            }
            self.scene = None;
            self.layered = false;
            switch_to_opaque_redirection(self.hwnd);
            self.dirty = true;
        }
        let flat = cv.flatten_opaque(fallback_bg);
        self.dib.write_opaque(&flat);
        if !self.dib.blit(self.hwnd) {
            return Err("GDI fallback presentation failed".into());
        }
        if !self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, 5);
            }
            self.visible = true;
        }
        Ok(())
    }

    pub fn wait(&self, timeout: Duration) {
        if timeout.is_zero() || EVENTS.with(|q| !q.borrow().is_empty()) {
            return;
        }
        let ms = timeout.as_millis().clamp(1, 250) as u32;
        let res = unsafe { MsgWaitForMultipleObjectsEx(0, std::ptr::null(), ms, 0x04ff, 4) };
        if res == u32::MAX {
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    /// Pumps Win32 messages and returns `(InputState, keys_pressed, chars_typed, should_close)`.
    pub fn poll(
        &mut self,
        scale: f32,
        editing_text: bool,
    ) -> Option<(InputState, Vec<Key>, Vec<char>)> {
        let mut msg: Msg = unsafe { zeroed() };
        unsafe {
            while PeekMessageW(&raw mut msg, 0, 0, 0, 1) != 0 {
                if msg.code == 0x0012 {
                    return None;
                }
                if msg.code != 0x0100 || msg.w != 32 || editing_text {
                    let _ = TranslateMessage(&raw const msg);
                }
                let _ = DispatchMessageW(&raw const msg);
            }
        }
        let focus = self.focused();
        let mut pt = Point::default();
        unsafe {
            let _ = GetCursorPos(&raw mut pt);
            let _ = ScreenToClient(self.hwnd, &raw mut pt);
        }
        let mut input = InputState {
            mx: pt.x as f32 / scale,
            my: pt.y as f32 / scale,
            pressed: false,
            down: self.down,
            clicked: false,
            wheel: 0.0,
            ctrl: unsafe { GetKeyState(17) < 0 },
            now: Instant::now(),
        };
        let mut keys = Vec::new();
        let mut chars = Vec::new();

        if !focus {
            self.down = false;
            self.dragging = None;
            input.down = false;
            self.high_surrogate = None;
        }

        // Update non-blocking live drag smoothly every frame so desktop glass refracts at 144Hz mid-drag
        if let Some((cx0, cy0, wx0, wy0)) = self.dragging {
            let still_down = unsafe { GetAsyncKeyState(1) < 0 };
            if !still_down {
                self.dragging = None;
                self.down = false;
                input.down = false;
                unsafe {
                    if GetCapture() == self.hwnd {
                        let _ = ReleaseCapture();
                    }
                }
            } else {
                let mut cur = Point::default();
                if unsafe { GetCursorPos(&raw mut cur) } != 0 {
                    let nx = wx0 + (cur.x - cx0);
                    let ny = wy0 + (cur.y - cy0);
                    unsafe {
                        let _ = SetWindowPos(self.hwnd, 0, nx, ny, 0, 0, 0x0015);
                    }
                    self.dirty = true;
                }
            }
        }

        while let Some(ev) = EVENTS.with(|q| q.borrow_mut().pop_front()) {
            self.dirty = true;
            match ev {
                Event::Repaint | Event::DpiChanged => {}
                Event::Material => {
                    self.constraints = read_accessibility();
                }
                Event::Close => return None,
                Event::Blur | Event::LostCapture => {
                    self.down = false;
                    self.dragging = None;
                    input.down = false;
                    self.high_surrogate = None;
                }
                _ if !focus => {}
                Event::Down(x, y) | Event::Up(x, y) => {
                    input.mx = x as f32 / scale;
                    input.my = y as f32 / scale;
                    let is_down = matches!(ev, Event::Down(..));
                    if !is_down && self.dragging.is_some() {
                        self.dragging = None;
                        self.down = false;
                        input.down = false;
                        break;
                    }
                    input.pressed = is_down && !self.down;
                    input.clicked = !is_down && self.down;
                    self.down = is_down;
                    input.down = is_down;
                    break;
                }
                Event::Wheel(ticks, ctrl) => {
                    input.wheel += f32::from(ticks) / 120.0;
                    input.ctrl |= ctrl;
                }
                Event::Char(unit) => {
                    if (0xD800..=0xDBFF).contains(&unit) {
                        self.high_surrogate = Some(unit);
                        continue;
                    }
                    for ch in char::decode_utf16(
                        self.high_surrogate.take().into_iter().chain(Some(unit)),
                    )
                    .flatten()
                    {
                        chars.push(ch);
                    }
                }
                Event::Press(k) => {
                    keys.push(k);
                    break;
                }
            }
        }
        Some((input, keys, chars))
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.scene = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Copies a top-down 32-bit BGRA GPU framebuffer to the Windows clipboard as a standard CF_DIB.
fn copy_bgra_to_clipboard(hwnd: H, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
    let expected = (w as usize) * (h as usize) * 4;
    if w == 0 || h == 0 || bgra.len() < expected {
        return Err("Empty framebuffer".into());
    }
    let header_len = 40usize;
    let total = header_len + expected;
    unsafe {
        let hmem = GlobalAlloc(0x0002, total); // GMEM_MOVEABLE
        if hmem == 0 {
            return Err("GlobalAlloc failed".into());
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return Err("GlobalLock failed".into());
        }
        let hdr = BitmapInfo {
            size: 40,
            width: w as i32,
            height: h as i32, // bottom-up DIB for maximum app compatibility
            planes: 1,
            bpp: 32,
            compression: 0,
            image_size: expected as u32,
            hres: 0,
            vres: 0,
            used: 0,
            important: 0,
            color: 0,
        };
        std::ptr::copy_nonoverlapping((&raw const hdr).cast::<u8>(), ptr, header_len);
        let row_bytes = (w as usize) * 4;
        for y in 0..h as usize {
            let src_row = &bgra[y * row_bytes..(y + 1) * row_bytes];
            let dst_y = (h as usize - 1) - y;
            let dst_ptr = ptr.add(header_len + dst_y * row_bytes);
            std::ptr::copy_nonoverlapping(src_row.as_ptr(), dst_ptr, row_bytes);
            // Force opaque alpha byte on pasted screenshot DIB
            for x in 0..w as usize {
                *dst_ptr.add(x * 4 + 3) = 255;
            }
        }
        let _ = GlobalUnlock(hmem);
        if OpenClipboard(hwnd) == 0 {
            let _ = GlobalFree(hmem);
            return Err("OpenClipboard failed".into());
        }
        let _ = EmptyClipboard();
        let res = SetClipboardData(8, hmem); // CF_DIB = 8
        let _ = CloseClipboard();
        if res == 0 {
            let _ = GlobalFree(hmem);
            return Err("SetClipboardData failed".into());
        }
        Ok(())
    }
}
