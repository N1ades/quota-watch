//! Apple Liquid Glass 2026 system tray right-click menu (`--menu-child`).
//! Renders via the same DirectComposition + D3D11 optical refraction engine (`compositor::Scene`)
//! and 8-group theme palette as the main Quota Watch window, with automatic themed GDI fallback.

use crate::canvas::{Accessibility, Canvas, Font, GlassCorner, GlassKind, Rect};
use crate::native::{self, compositor};
use crate::startup;
use crate::theme::{self, Theme};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::mem::zeroed;
use std::time::Instant;

pub const WIDTH: u32 = 264;
pub const HEIGHT: u32 = 248;
pub const TITLE: &str = "Quota Watch — Tray";
pub const STARTUP_CHANGED: u8 = b'S';

const CLASS_NAME: &str = "Nyades.QuotaWatch.TrayMenu";
const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_ROUND: u32 = 2;
const ROW_COUNT: usize = 5;

#[repr(i32)]
pub enum Action {
    Dismiss = 0,
    Open = 10,
    Quit = 11,
    CheckUpdate = 12,
    Refresh = 13,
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
    fn GetWindowLongW(hwnd: H, index: i32) -> i32;
    fn SetWindowLongW(hwnd: H, index: i32, value: i32) -> i32;
    fn SetWindowPos(hwnd: H, after: H, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: H, low: u32, high: u32, how: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn MsgWaitForMultipleObjectsEx(n: u32, p: *const H, ms: u32, mask: u32, flags: u32) -> u32;
    fn GetDC(hwnd: H) -> H;
    fn ReleaseDC(hwnd: H, dc: H) -> i32;
    fn SetCursor(cursor: H) -> H;
    fn LoadCursorW(inst: H, name: *const u16) -> H;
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
    static MENU_CURSOR: Cell<usize> = const { Cell::new(32512) };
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
        0x0020 => {
            if (l & 0xFFFF) == 1 {
                let id = MENU_CURSOR.with(Cell::get);
                unsafe {
                    let _ = SetCursor(LoadCursorW(0, std::ptr::dangling::<u16>().with_addr(id)));
                }
                return 1;
            }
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
    let mut words = [[0u8; 4]; 5];
    std::io::stdin()
        .read_exact(words.as_flattened_mut())
        .map_err(|e| e.to_string())?;
    let [pid, x, y, dpi, badge_len] = words.map(u32::from_le_bytes);
    let mut badge_buf = vec![0u8; (badge_len as usize).min(64)];
    if !badge_buf.is_empty() {
        std::io::stdin()
            .read_exact(&mut badge_buf)
            .map_err(|e| e.to_string())?;
    }
    let badge = String::from_utf8(badge_buf).unwrap_or_default();
    let parent = startup::ProcessWatch::for_pid(pid).map_err(|e| e.to_string())?;
    run(
        crate::config::Settings::load().theme,
        [x as i32, y as i32],
        dpi.clamp(48, 384) as f32 / 96.0,
        &badge,
        &parent,
    )
}

fn row_rect(idx: usize) -> Rect {
    let y = match idx {
        0 => 54.0,
        1 => 90.0,
        2 => 126.0,
        3 => 162.0,
        _ => 206.0,
    };
    Rect::new(8.0, y, WIDTH as f32 - 16.0, 34.0)
}

fn hit_row(x: f32, y: f32) -> Option<usize> {
    (0..ROW_COUNT).find(|&i| row_rect(i).contains(x, y))
}

/// Renders the complete Apple Liquid Glass 2026 tray menu onto `cv` (shared by both
/// the live `--menu-child` popup and the offscreen GPU visual audit test).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_menu(
    cv: &mut Canvas,
    theme: Theme,
    acc: Accessibility,
    layered: bool,
    w: u32,
    h: u32,
    scale: f32,
    heading: &str,
    badge: &str,
    startup_on: bool,
    choice: Option<usize>,
    pressed: Option<usize>,
    hover_t: &[f32; ROW_COUNT],
    press_t: &[f32; ROW_COUNT],
    toggle_t: f32,
    ptr: (f32, f32),
) {
    let [bg, panel, fg, accent, _sidebar, raised, edge, family] = theme.resolved_colors();
    let dark = theme::is_dark(bg);
    let solid = theme.reduce_transparency || acc.solid || acc.high_contrast || !layered;
    let custom_border = theme.has_custom_border();
    let muted = theme::blend(fg, panel, if dark { 0.30 } else { 0.36 });
    let line_col = if custom_border {
        theme::blend(panel, edge, 0.55)
    } else {
        theme::blend(panel, fg, if dark { 0.16 } else { 0.14 })
    };
    let err_col = if dark { 0xf8_7171 } else { 0xdc_2626 };

    cv.begin(w, h, scale, bg);
    let ch = |c: u32, n: u32| ((c >> n) & 255) as f32 / 255.0;
    cv.glass = [
        w as f32,
        h as f32,
        scale,
        if dark { 1.0 } else { 0.0 },
        if solid {
            1.0
        } else {
            (f32::from(theme.background_opacity) / 100.0).max(0.16)
        },
        1.0,
        0.0,
        0.55,
        ch(accent, 16),
        ch(accent, 8),
        ch(accent, 0),
        (f32::from(theme.background_blur) / 100.0).max(0.32),
        ch(edge, 16),
        ch(edge, 8),
        ch(edge, 0),
        if custom_border { 0.92 } else { 0.0 },
        0.0,
        0.0,
        0.0,
        ptr.1,
        ptr.0,
        if solid { 1.0 } else { 0.0 },
        0.0,
        0.0,
        f32::from(theme.glass_refraction) / 100.0,
        f32::from(theme.glass_dispersion) / 100.0,
        f32::from(theme.glass_depth) / 100.0,
        0.0,
        0.0,
        ch(bg, 16),
        ch(bg, 8),
        ch(bg, 0),
    ];

    if !solid {
        cv.ambient_wash(44.0, 28.0, 140.0, accent, if dark { 24 } else { 15 });
        cv.ambient_wash(WIDTH as f32 - 36.0, HEIGHT as f32 - 30.0, 150.0, family, if dark { 20 } else { 12 });
    }
    cv.begin_ink_layer(!solid);

    let outer = Rect::new(0.5, 0.5, WIDTH as f32 - 1.0, HEIGHT as f32 - 1.0);
    if solid {
        cv.rounded_ink(outer, 12.0, panel, 255);
        cv.ring_alpha(outer, 12.0, 1.1, edge, 255);
    }

    // ── Header: Mini Brand Mark + Title + Live Quota Badge Pill ──
    draw_mini_brand(cv, 14.0, 15.0, accent, family);
    cv.text(Font::Semibold, 14.0, 39.0, 15.5, fg, heading);
    let pill_txt = if badge.is_empty() {
        format!("v{}", crate::updater::VERSION)
    } else {
        badge.to_owned()
    };
    let pw = (cv.measure(Font::Semibold, 11.0, &pill_txt) + 16.0).clamp(52.0, 108.0);
    let pr = Rect::new(WIDTH as f32 - 12.0 - pw, 13.0, pw, 22.0);
    if solid {
        cv.rounded_ink(pr, 11.0, raised, 255);
        cv.ring_alpha(pr, 11.0, 1.0, line_col, 200);
    } else {
        cv.push_glass(
            pr,
            11.0,
            GlassCorner::Capsule,
            GlassKind::Capsule,
            1,
            raised,
            0.44,
            0.0,
            0.0,
            0.0,
            0.82,
        );
    }
    cv.text_clip(Font::Semibold, 11.0, pr, fg, &pill_txt, true);

    cv.fill_ink(Rect::new(14.0, 47.0, WIDTH as f32 - 28.0, 1.0), line_col, 190);

    // ── Menu Rows with Vector Icons & Animated Liquid Glass Pills ──
    let items = [
        "Open Quota Watch",
        "Start with Windows",
        "Refresh now",
        "Check for updates",
        "Quit Quota Watch",
    ];
    for (i, label) in items.into_iter().enumerate() {
        let r = row_rect(i);
        let ht = hover_t[i];
        let pt = press_t[i];
        let is_quit = i == 4;
        let active = choice == Some(i);
        let draw_r = r.inflate(-0.9 * pt + 0.25 * ht * (1.0 - pt));

        if ht > 0.01 {
            let tint = if is_quit {
                theme::blend(raised, err_col, 0.42)
            } else {
                theme::blend(raised, accent, if dark { 0.28 } else { 0.18 })
            };
            if solid {
                cv.rounded_ink(
                    draw_r,
                    10.0,
                    tint,
                    ((215.0 + 40.0 * pt) * ht).min(255.0) as u8,
                );
            } else {
                cv.push_glass(
                    draw_r,
                    10.0,
                    GlassCorner::Squircle,
                    if is_quit {
                        GlassKind::PrimaryBtn
                    } else {
                        GlassKind::ActiveBlob
                    },
                    2,
                    tint,
                    (if is_quit { 0.62 } else { 0.54 }) * ht,
                    ht,
                    pt,
                    ht,
                    0.85 + 0.16 * pt,
                );
            }
        }

        let icon_col = if is_quit && (active || ht > 0.4) {
            err_col
        } else if active || (i == 1 && startup_on) {
            theme::blend(accent, fg, 0.22)
        } else {
            muted
        };
        draw_menu_icon(cv, i, draw_r.x + 11.0, draw_r.y + 9.0, icon_col);

        let text_col = if is_quit && active {
            err_col
        } else if active {
            fg
        } else {
            theme::blend(fg, muted, 0.12)
        };
        let right_reserve = if i == 1 { 50.0 } else { 12.0 };
        cv.text_clip(
            if active { Font::Semibold } else { Font::Regular },
            13.0,
            Rect::new(
                draw_r.x + 34.0,
                draw_r.y,
                draw_r.w - 34.0 - right_reserve,
                draw_r.h,
            ),
            text_col,
            label,
            false,
        );

        // Live Apple Liquid Glass 2026 toggle switch on "Start with Windows" row
        if i == 1 {
            let sw_w = 36.0;
            let sw_h = 20.0;
            let sw = Rect::new(
                draw_r.x + draw_r.w - sw_w - 8.0,
                draw_r.y + (draw_r.h - sw_h) * 0.5,
                sw_w,
                sw_h,
            );
            let off_col = theme::blend(raised, fg, 0.24 + 0.10 * ht);
            let base = theme::blend(off_col, accent, toggle_t);
            if solid {
                cv.rounded_ink(sw, sw_h * 0.5, base, 255);
            } else {
                cv.push_glass(
                    sw,
                    sw_h * 0.5,
                    GlassCorner::Capsule,
                    if toggle_t > 0.5 {
                        GlassKind::PrimaryBtn
                    } else {
                        GlassKind::Toggle
                    },
                    3,
                    base,
                    0.56 + 0.30 * toggle_t,
                    ht,
                    pt,
                    toggle_t,
                    0.78,
                );
            }
            let travel = sw_w - sw_h;
            let mid = (toggle_t * std::f32::consts::PI).sin();
            let kw = 15.2 + 3.6 * mid + 1.8 * pt;
            let kh = 15.2 - 0.6 * mid + 0.5 * pt;
            let kx = sw.x + sw_h * 0.5 + travel * toggle_t;
            let ky = sw.y + sw_h * 0.5;
            let knob = Rect::new(
                (kx - kw * 0.5).clamp(sw.x + 2.2, sw.x + sw.w - kw - 2.2),
                ky - kh * 0.5,
                kw,
                kh,
            );
            cv.rounded_ink(knob, kh * 0.5, 0xff_ffff, 255);
        }

        if i == 3 {
            cv.fill_ink(Rect::new(14.0, 200.0, WIDTH as f32 - 28.0, 1.0), line_col, 175);
        }
    }
    let _ = pressed;
}

fn draw_mini_brand(cv: &mut Canvas, x: f32, y: f32, primary: u32, secondary: u32) {
    cv.ring_alpha(Rect::new(x, y, 18.0, 18.0), 5.5, 1.4, primary, 225);
    cv.rounded_ink(Rect::new(x + 3.0, y + 4.5, 6.8, 3.6), 1.8, primary, 255);
    cv.rounded_ink(Rect::new(x + 10.8, y + 4.5, 4.2, 3.6), 1.8, secondary, 255);
    cv.rounded_ink(Rect::new(x + 3.0, y + 10.0, 9.0, 3.6), 1.8, primary, 255);
    cv.rounded_ink(Rect::new(x + 13.0, y + 10.0, 2.0, 3.6), 1.0, secondary, 255);
}

fn draw_menu_icon(cv: &mut Canvas, idx: usize, x: f32, y: f32, col: u32) {
    let poly = |cv: &mut Canvas, pts: &[(f32, f32)]| {
        let v: Vec<(f32, f32)> = pts.iter().map(|(a, b)| (x + a, y + b)).collect();
        cv.polyline(&v, 1.45, col, false);
    };
    match idx {
        0 => {
            // Open dashboard window
            cv.ring(Rect::new(x + 1.5, y + 2.0, 13.0, 11.5), 2.5, 1.4, col);
            poly(cv, &[(1.5, 5.5), (14.5, 5.5)]);
            poly(cv, &[(5.5, 10.5), (8.0, 8.0), (10.5, 10.5)]);
        }
        1 => {
            // Start with Windows (power / launch bolt)
            poly(cv, &[(8.5, 1.5), (4.0, 8.5), (8.2, 8.5), (7.5, 14.5), (12.0, 7.5), (7.8, 7.5)]);
        }
        2 => {
            // Refresh cycle arrows
            poly(cv, &[(3.0, 7.5), (4.2, 4.0), (8.0, 2.8), (11.8, 4.2), (13.0, 7.0)]);
            poly(cv, &[(10.2, 6.8), (13.2, 7.2), (13.4, 4.0)]);
            poly(cv, &[(13.0, 8.8), (11.8, 12.0), (8.0, 13.2), (4.2, 11.8), (3.0, 9.0)]);
            poly(cv, &[(5.8, 9.2), (2.8, 8.8), (2.6, 12.0)]);
        }
        3 => {
            // Check for updates (up arrow inside circle)
            cv.ring(Rect::new(x + 1.5, y + 1.5, 13.0, 13.0), 6.5, 1.4, col);
            poly(cv, &[(8.0, 11.2), (8.0, 4.8)]);
            poly(cv, &[(5.2, 7.4), (8.0, 4.6), (10.8, 7.4)]);
        }
        _ => {
            // Quit (door + exit arrow)
            poly(cv, &[(8.5, 2.5), (3.0, 2.5), (3.0, 13.5), (8.5, 13.5)]);
            poly(cv, &[(6.8, 8.0), (13.5, 8.0)]);
            poly(cv, &[(10.8, 5.2), (13.6, 8.0), (10.8, 10.8)]);
        }
    }
}

fn switch_to_opaque_redirection(hwnd: H) {
    unsafe {
        let ex = GetWindowLongW(hwnd, -20) as u32;
        let _ = SetWindowLongW(hwnd, -20, (ex & !WS_EX_NOREDIRECTIONBITMAP) as i32);
        let _ = SetWindowPos(hwnd, 0, 0, 0, 0, 0, 0x0037);
    }
}

fn apply_dwm_chrome(hwnd: H, theme: Theme) {
    let [bg, _, _, _, _, _, edge, _] = theme.resolved_colors();
    let dark = i32::from(theme::is_dark(bg));
    let corner = DWMWCP_ROUND;
    let border_cref = ((edge & 0xFF) << 16) | (edge & 0xFF00) | ((edge >> 16) & 0xFF);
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
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border_cref).cast(),
            4,
        );
    }
}

fn run(
    theme: Theme,
    position: [i32; 2],
    scale: f32,
    badge: &str,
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
            WS_EX_NOREDIRECTIONBITMAP | 0x0000_0088, // WS_EX_TOPMOST | WS_EX_TOOLWINDOW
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

    let acc = native::read_accessibility();
    apply_dwm_chrome(hwnd, theme);

    let mut scene = compositor::Scene::new(hwnd, w as u32, h as u32).ok();
    if scene.is_none() {
        switch_to_opaque_redirection(hwnd);
    }

    // Fallback 32-bit DIB for solid/GDI fallback when GPU scene is unavailable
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

    let mut cv = Canvas::new()?;
    let mut enabled = startup::status().ok();
    let mut heading = "Quota Watch";
    let mut choice: Option<usize> = None;
    let mut pressed: Option<usize> = None;
    let mut hover_t = [0.0f32; ROW_COUNT];
    let mut press_t = [0.0f32; ROW_COUNT];
    let mut toggle_t = if enabled == Some(true) { 1.0f32 } else { 0.0f32 };
    let mut ptr = (-100.0f32, -100.0f32);
    let mut dirty = true;
    let mut visible = false;
    let mut last_tick = Instant::now();
    let want_live_refract = theme.live_desktop_refraction
        && !theme.reduce_transparency
        && !acc.solid
        && !acc.high_contrast
        && theme.background_opacity < 100;
    let still = theme.reduce_motion || acc.still || acc.high_contrast;

    MENU_EVENTS.with(|q| q.borrow_mut().clear());
    MENU_CURSOR.with(|c| c.set(32512));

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
                    ptr = (mx as f32 / scale, my as f32 / scale);
                    let row = hit_row(ptr.0, ptr.1);
                    MENU_CURSOR.with(|c| c.set(if row.is_some() { 32649 } else { 32512 }));
                    if row != choice {
                        choice = row;
                    }
                    dirty = true;
                }
                MenuEvent::Down(mx, my) => {
                    ptr = (mx as f32 / scale, my as f32 / scale);
                    pressed = hit_row(ptr.0, ptr.1);
                    if pressed.is_some() {
                        choice = pressed;
                    }
                    dirty = true;
                }
                MenuEvent::Up(mx, my) => {
                    ptr = (mx as f32 / scale, my as f32 / scale);
                    let hit = hit_row(ptr.0, ptr.1);
                    if hit.is_some() && hit == pressed {
                        choice = hit;
                        activate = true;
                    }
                    pressed = None;
                    dirty = true;
                }
                MenuEvent::Key(vk) => match vk {
                    27 => return Ok(Action::Dismiss), // Escape
                    38 => {
                        choice = Some(match choice {
                            Some(i) => (i + ROW_COUNT - 1) % ROW_COUNT,
                            None => ROW_COUNT - 1,
                        });
                        dirty = true;
                    }
                    40 => {
                        choice = Some(match choice {
                            Some(i) => (i + 1) % ROW_COUNT,
                            None => 0,
                        });
                        dirty = true;
                    }
                    13 => {
                        if choice.is_some() {
                            activate = true;
                        }
                    }
                    _ => {}
                },
            }
        }

        if activate && let Some(idx) = choice {
            match idx {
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
                2 => return Ok(Action::Refresh),
                3 => return Ok(Action::CheckUpdate),
                _ => return Ok(Action::Quit),
            }
        }

        // Advance Liquid Glass 2026 springs (settles cleanly to 0% idle CPU)
        let now = Instant::now();
        let dt = now.saturating_duration_since(last_tick).as_secs_f32().clamp(0.001, 0.032);
        last_tick = now;
        let mut animating = false;
        let step_spring = |cur: &mut f32, target: f32, speed: f32, animating: &mut bool| {
            if still || (*cur - target).abs() < 0.004 {
                *cur = target;
            } else {
                let k = 1.0 - (-speed * dt).exp();
                *cur += (target - *cur) * k;
                if (*cur - target).abs() < 0.004 {
                    *cur = target;
                } else {
                    *animating = true;
                }
            }
        };
        for i in 0..ROW_COUNT {
            step_spring(&mut hover_t[i], if choice == Some(i) { 1.0 } else { 0.0 }, 24.0, &mut animating);
            step_spring(&mut press_t[i], if pressed == Some(i) { 1.0 } else { 0.0 }, 36.0, &mut animating);
        }
        step_spring(
            &mut toggle_t,
            if enabled == Some(true) { 1.0 } else { 0.0 },
            22.0,
            &mut animating,
        );
        if animating {
            dirty = true;
        }

        if dirty {
            dirty = false;
            let layered = scene.is_some();
            render_menu(
                &mut cv,
                theme,
                acc,
                layered,
                w as u32,
                h as u32,
                scale,
                heading,
                badge,
                enabled == Some(true),
                choice,
                pressed,
                &hover_t,
                &press_t,
                toggle_t,
                ptr,
            );

            let mut presented_gpu = false;
            if let Some(s) = scene.as_mut() {
                if s.present(&cv, want_live_refract).is_ok() {
                    presented_gpu = true;
                    if !visible {
                        unsafe {
                            let _ = ShowWindow(hwnd, 5);
                            let _ = SetForegroundWindow(hwnd);
                        }
                        visible = true;
                        // Capture live desktop/taskbar right behind the now-visible popup and refract immediately!
                        if want_live_refract && s.poll_desktop_dirty(true) {
                            let _ = s.present_backdrop_only();
                        }
                    }
                } else {
                    scene = None;
                    switch_to_opaque_redirection(hwnd);
                }
            }

            if !presented_gpu && dc != 0 && bmp != 0 && !bits.is_null() {
                let [_, panel, _, _] = theme.palette();
                let flat = cv.flatten_opaque(panel);
                let dst = unsafe { std::slice::from_raw_parts_mut(bits, (w * h) as usize) };
                for (d, &s) in dst.iter_mut().zip(flat.iter()) {
                    *d = s | 0xFF00_0000;
                }
                if !visible {
                    unsafe {
                        let _ = ShowWindow(hwnd, 5);
                        let _ = SetForegroundWindow(hwnd);
                    }
                    visible = true;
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
        } else if visible
            && want_live_refract
            && let Some(s) = scene.as_mut()
            && s.poll_desktop_dirty(true)
        {
            let _ = s.present_backdrop_only();
        }

        let wait_ms = if animating {
            8
        } else if want_live_refract {
            33
        } else {
            50
        };
        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(0, std::ptr::null(), wait_ms, 0x04FF, 4);
        }
    }
    Ok(Action::Dismiss)
}
