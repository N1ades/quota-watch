//! Lightweight pure-Win32 Liquid Glass tray right-click menu (`--menu-child`).
//! Zero external windowing crate dependencies; renders via `Canvas` + GDI DIB
//! with Windows 11 rounded corners (`DWMWCP_ROUND`).

use crate::canvas::{Canvas, Font, Rect};
use crate::startup;
use crate::theme::{self, Theme};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::mem::zeroed;

pub const WIDTH: u32 = 256;
pub const HEIGHT: u32 = 198;
pub const TITLE: &str = "Quota Watch — Tray";
pub const STARTUP_CHANGED: u8 = b'S';

const CLASS_NAME: &str = "Nyades.QuotaWatch.TrayMenu";
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: u32 = 2;

#[repr(i32)]
pub enum Action {
    Dismiss = 0,
    Open = 10,
    Quit = 11,
    CheckUpdate = 12,
}

type H = isize;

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
    fn SetForegroundWindow(hwnd: H) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: H, low: u32, high: u32, how: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn MsgWaitForMultipleObjectsEx(n: u32, p: *const H, ms: u32, mask: u32, flags: u32) -> u32;
    fn GetDC(hwnd: H) -> H;
    fn ReleaseDC(hwnd: H, dc: H) -> i32;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
}

#[derive(Clone, Copy)]
enum MenuEvent {
    Move(i32, i32),
    Down(i32, i32),
    Up(i32, i32),
    Key(usize),
    Deactivate,
    Close,
    Repaint,
}

thread_local! {
    static MENU_EVENTS: RefCell<VecDeque<MenuEvent>> = const { RefCell::new(VecDeque::new()) };
}

fn push(ev: MenuEvent) {
    MENU_EVENTS.with(|q| q.borrow_mut().push_back(ev));
}

unsafe extern "system" fn menu_proc(hwnd: H, msg: u32, w: usize, l: isize) -> isize {
    let x = i32::from(l as i16);
    let y = i32::from((l >> 16) as i16);
    match msg {
        0x0006 if (w & 0xFFFF) == 0 => push(MenuEvent::Deactivate),
        0x0010 => push(MenuEvent::Close),
        0x000F => {
            push(MenuEvent::Repaint);
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        0x0200 => push(MenuEvent::Move(x, y)),
        0x0201 => push(MenuEvent::Down(x, y)),
        0x0202 => push(MenuEvent::Up(x, y)),
        0x0100 => push(MenuEvent::Key(w)),
        0x0014 => return 1,
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    0
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn run_child() -> Result<Action, String> {
    let mut words = [[0u8; 4]; 4];
    std::io::stdin()
        .read_exact(words.as_flattened_mut())
        .map_err(|e| e.to_string())?;
    let [pid, x, y, dpi] = words.map(u32::from_le_bytes);
    let parent = startup::ProcessWatch::for_pid(pid).map_err(|e| e.to_string())?;
    run(
        crate::config::Settings::load().theme,
        [x as i32, y as i32],
        dpi.clamp(48, 384) as f32 / 96.0,
        &parent,
    )
}

fn hit_row(x: f32, y: f32) -> Option<usize> {
    if (8.0..=(WIDTH as f32 - 8.0)).contains(&x) && (44.0..(44.0 + 4.0 * 36.0)).contains(&y) {
        Some(((y - 44.0) / 36.0) as usize)
    } else {
        None
    }
}

fn run(
    theme: Theme,
    position: [i32; 2],
    scale: f32,
    parent: &startup::ProcessWatch,
) -> Result<Action, String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(-4isize);
    }
    let w = (WIDTH as f32 * scale).round().max(1.0) as i32;
    let h = (HEIGHT as f32 * scale).round().max(1.0) as i32;

    let cls = wide(CLASS_NAME);
    let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WndClassW {
        style: 0,
        proc: menu_proc,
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
    let hwnd = unsafe {
        let _ = RegisterClassW(&raw const wc);
        CreateWindowExW(
            0x0000_0088, // WS_EX_TOPMOST | WS_EX_TOOLWINDOW
            cls.as_ptr(),
            title.as_ptr(),
            0x8000_0000, // WS_POPUP
            position[0],
            position[1],
            w,
            h,
            0,
            0,
            inst,
            0,
        )
    };
    if hwnd == 0 {
        return Err("Failed to create tray popup window".into());
    }
    struct Guard(H);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
    let _guard = Guard(hwnd);

    let [bg, panel, fg, accent] = theme.palette();
    let dark = i32::from(theme::is_dark(bg));
    let corner = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            4,
        );
        let _ = ShowWindow(hwnd, 5);
        let _ = SetForegroundWindow(hwnd);
    }

    // Create 32-bit DIB section for clean GDI blitting
    let info = BitmapInfo {
        size: 40,
        width: w,
        height: -h,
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
    let (dc, bmp, old, bits) = unsafe {
        let dc = CreateCompatibleDC(0);
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &raw const info, 0, &raw mut bits, 0, 0);
        let old = SelectObject(dc, bmp);
        (dc, bmp, old, bits)
    };
    struct DibGuard(H, H, H);
    impl Drop for DibGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = SelectObject(self.0, self.2);
                let _ = DeleteObject(self.1);
                let _ = DeleteDC(self.0);
            }
        }
    }
    let _dib = DibGuard(dc, bmp, old);
    if dc == 0 || bmp == 0 || bits.is_null() {
        return Err("Failed to allocate tray menu DIB".into());
    }

    let mut cv = Canvas::new()?;
    let mut enabled = startup::status().ok();
    let mut heading = "Quota Watch";
    let mut choice = 0usize;
    let mut pressed: Option<usize> = None;
    let mut dirty = true;
    let line_col = theme::blend(panel, fg, 0.16);
    let muted = theme::blend(fg, panel, 0.36);
    let hover_fill = theme::blend(panel, accent, if theme::is_dark(bg) { 0.22 } else { 0.14 });

    MENU_EVENTS.with(|q| q.borrow_mut().clear());

    let mut msg: Msg = unsafe { zeroed() };
    while !parent.exited() {
        unsafe {
            while PeekMessageW(&raw mut msg, 0, 0, 0, 1) != 0 {
                if msg.code == 0x0012 {
                    return Ok(Action::Dismiss);
                }
                let _ = TranslateMessage(&raw const msg);
                let _ = DispatchMessageW(&raw const msg);
            }
        }

        let mut activate = false;
        while let Some(ev) = MENU_EVENTS.with(|q| q.borrow_mut().pop_front()) {
            match ev {
                MenuEvent::Deactivate | MenuEvent::Close => return Ok(Action::Dismiss),
                MenuEvent::Repaint => dirty = true,
                MenuEvent::Move(mx, my) => {
                    if let Some(row) = hit_row(mx as f32 / scale, my as f32 / scale)
                        && row != choice
                    {
                        choice = row;
                        dirty = true;
                    }
                }
                MenuEvent::Down(mx, my) => {
                    pressed = hit_row(mx as f32 / scale, my as f32 / scale);
                    if let Some(row) = pressed {
                        choice = row;
                        dirty = true;
                    }
                }
                MenuEvent::Up(mx, my) => {
                    let hit = hit_row(mx as f32 / scale, my as f32 / scale);
                    if hit.is_some() && hit == pressed {
                        choice = hit.unwrap();
                        activate = true;
                    }
                    pressed = None;
                }
                MenuEvent::Key(vk) => match vk {
                    27 => return Ok(Action::Dismiss), // Escape
                    38 => {
                        choice = (choice + 3) % 4;
                        dirty = true;
                    }
                    40 => {
                        choice = (choice + 1) % 4;
                        dirty = true;
                    }
                    13 => activate = true,
                    _ => {}
                },
            }
        }

        if activate {
            match choice {
                0 => return Ok(Action::Open),
                1 => {
                    let res = if enabled == Some(true) {
                        startup::unregister()
                    } else {
                        startup::register()
                    };
                    if let Err(e) = res {
                        crate::tray::error(&e);
                        heading = "Startup error";
                    } else {
                        enabled = startup::status().ok();
                        heading = "Quota Watch";
                    }
                    let mut pipe = std::io::stdout().lock();
                    let _ = pipe.write_all(&[STARTUP_CHANGED]).and_then(|_| pipe.flush());
                    dirty = true;
                }
                2 => return Ok(Action::CheckUpdate),
                _ => return Ok(Action::Quit),
            }
        }

        if dirty {
            dirty = false;
            cv.begin(w as u32, h as u32, scale, panel);
            cv.begin_ink_layer(false);
            let outer = Rect::new(0.5, 0.5, WIDTH as f32 - 1.0, HEIGHT as f32 - 1.0);
            cv.rounded_ink(outer, 10.0, panel, 255);
            cv.ring_alpha(outer, 10.0, 1.0, line_col, 255);
            cv.text(Font::Semibold, 14.0, 16.0, 12.0, fg, heading);
            cv.text_right(
                Font::Mono,
                11.0,
                WIDTH as f32 - 16.0,
                14.0,
                muted,
                &format!("v{}", crate::updater::VERSION),
            );
            cv.fill_ink(Rect::new(12.0, 38.0, WIDTH as f32 - 24.0, 1.0), line_col, 200);

            let startup_label = if enabled == Some(true) {
                "Disable Windows startup"
            } else {
                "Start with Windows"
            };
            let items = [
                "Open Quota Watch",
                startup_label,
                "Check for updates",
                "Quit Quota Watch",
            ];
            for (i, label) in items.into_iter().enumerate() {
                let r = Rect::new(8.0, 44.0 + i as f32 * 36.0, WIDTH as f32 - 16.0, 32.0);
                if i == choice {
                    cv.rounded_ink(r, 8.0, hover_fill, 255);
                    cv.rounded_ink(Rect::new(r.x + 3.0, r.y + 7.0, 2.5, 18.0), 1.25, accent, 255);
                }
                let col = if i == 3 && i == choice {
                    if theme::is_dark(bg) { 0xf8_7171 } else { 0xdc_2626 }
                } else {
                    fg
                };
                cv.text_clip(
                    if i == choice { Font::Semibold } else { Font::Regular },
                    13.5,
                    Rect::new(r.x + 12.0, r.y, r.w - 18.0, r.h),
                    col,
                    label,
                    false,
                );
            }

            let flat = cv.flatten_opaque(panel);
            let dst = unsafe { std::slice::from_raw_parts_mut(bits, (w * h) as usize) };
            for (d, &s) in dst.iter_mut().zip(flat.iter()) {
                *d = s | 0xFF00_0000;
            }
            unsafe {
                let wdc = GetDC(hwnd);
                if wdc != 0 {
                    let _ = BitBlt(wdc, 0, 0, w, h, dc, 0, 0, 0x00CC_0020);
                    let _ = GdiFlush();
                    let _ = ReleaseDC(hwnd, wdc);
                }
            }
        }

        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 50, 0x04FF, 4);
        }
    }
    Ok(Action::Dismiss)
}
