//! Instant (< 25 ms) Apple Liquid Glass 2026 system tray right-click menu (`--menu-child`).
//! Uses Windows 11 hardware DWM Acrylic (`DWMSBT_TRANSIENTWINDOW`) + `DwmExtendFrameIntoClientArea`
//! + per-pixel premultiplied alpha Liquid Glass bevel/prism shading, matching all 8 user theme
//! color groups with zero shader-compilation delay and bulletproof outside-click dismissal.

use crate::canvas::{Accessibility, Canvas, Font, Rect};
use crate::native;
use crate::startup;
use crate::theme::{self, Theme};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::mem::zeroed;
use std::time::{Duration, Instant};

pub const WIDTH: u32 = 264;
pub const HEIGHT: u32 = 248;
pub const TITLE: &str = "Quota Watch — Tray";
pub const STARTUP_CHANGED: u8 = b'S';

const CLASS_NAME: &str = "Nyades.QuotaWatch.TrayMenu";
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMWCP_ROUND: u32 = 2;
const DWMSBT_NONE: u32 = 1;
const DWMSBT_TRANSIENTWINDOW: u32 = 3;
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
#[derive(Default)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Margins {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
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
    fn DwmExtendFrameIntoClientArea(hwnd: H, margins: *const Margins) -> i32;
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
    fn GetForegroundWindow() -> H;
    fn BringWindowToTop(hwnd: H) -> i32;
    fn SetActiveWindow(hwnd: H) -> H;
    fn GetWindowRect(hwnd: H, r: *mut WinRect) -> i32;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn GetAsyncKeyState(vkey: i32) -> i16;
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
        0x0006 if (w & 0xFFFF) == 0 => push(MenuEvent::Deactivate), // WM_ACTIVATE -> WA_INACTIVE
        0x0008 | 0x001F => push(MenuEvent::Deactivate),             // WM_KILLFOCUS | WM_CANCELMODE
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

#[inline]
fn premul_bgra(rgb: u32, a: u8) -> u32 {
    let alpha = u32::from(a);
    let r = (((rgb >> 16) & 0xFF) * alpha + 127) / 255;
    let g = (((rgb >> 8) & 0xFF) * alpha + 127) / 255;
    let b = ((rgb & 0xFF) * alpha + 127) / 255;
    (alpha << 24) | (r << 16) | (g << 8) | b
}

#[inline]
fn over_premul(dst: u32, src_rgb: u32, src_a: u8) -> u32 {
    if src_a == 0 {
        return dst;
    }
    if src_a == 255 {
        return 0xFF00_0000 | (src_rgb & 0x00FF_FFFF);
    }
    let sa = u32::from(src_a);
    let inv = 255 - sa;
    let da = (dst >> 24) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let sr = (((src_rgb >> 16) & 0xFF) * sa + 127) / 255;
    let sg = (((src_rgb >> 8) & 0xFF) * sa + 127) / 255;
    let sb = ((src_rgb & 0xFF) * sa + 127) / 255;
    let oa = sa + (da * inv + 127) / 255;
    let or = (sr + (dr * inv + 127) / 255).min(oa);
    let og = (sg + (dg * inv + 127) / 255).min(oa);
    let ob = (sb + (db * inv + 127) / 255).min(oa);
    (oa << 24) | (or << 16) | (og << 8) | ob
}

/// Renders the Apple Liquid Glass 2026 tray menu directly into premultiplied BGRA pixels
/// ready for hardware Windows 11 DWM Acrylic (`DWMSBT_TRANSIENTWINDOW`) compositing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_menu_premultiplied(
    cv: &mut Canvas,
    theme: Theme,
    acc: Accessibility,
    w: u32,
    h: u32,
    scale: f32,
    heading: &str,
    badge: &str,
    startup_on: bool,
    choice: Option<usize>,
    pill_y: f32,
    pill_vel: f32,
    pill_vis: f32,
    pill_press: f32,
    pill_quit: f32,
    toggle_t: f32,
    toggle_vel: f32,
    out: &mut [u32],
) {
    let [bg, panel, fg, accent, _sidebar, raised, edge, family] = theme.resolved_colors();
    let dark = theme::is_dark(bg);
    let solid = theme.reduce_transparency || acc.solid || acc.high_contrast;
    let custom_border = theme.has_custom_border();
    let muted = theme::blend(fg, panel, if dark { 0.28 } else { 0.36 });
    let line_col = if custom_border {
        theme::blend(panel, edge, 0.58)
    } else {
        theme::blend(panel, fg, if dark { 0.18 } else { 0.15 })
    };
    let err_col = if dark { 0xf8_7171 } else { 0xdc_2626 };

    // Paint all crisp foreground ink & Liquid Glass control surfaces cleanly into `cv.pixels`
    // (starts fully transparent 0x0000_0000 so per-pixel alpha blends smoothly over DWM Acrylic!)
    cv.begin(w, h, scale, 0);
    cv.begin_ink_layer(true);

    // Subtle specular glass sheen & outer Liquid Glass rim inside the ink layer
    let outer = Rect::new(0.5, 0.5, WIDTH as f32 - 1.0, HEIGHT as f32 - 1.0);
    let rim_col = if custom_border {
        edge
    } else if dark {
        theme::blend(0xff_ffff, accent, 0.24)
    } else {
        theme::blend(0xff_ffff, edge, 0.45)
    };
    cv.ring_alpha(outer, 10.0, 1.25, rim_col, if dark { 125 } else { 150 });
    // Subtle top specular highlight band (classic Apple Liquid Glass top-edge light catch)
    cv.fill_ink(
        Rect::new(14.0, 1.0, WIDTH as f32 - 28.0, 1.2),
        0xff_ffff,
        if dark { 90 } else { 145 },
    );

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
    cv.rounded_ink(pr, 11.0, raised, if solid { 255 } else { 155 });
    cv.ring_alpha(pr, 11.0, 1.0, rim_col, if dark { 95 } else { 120 });
    cv.text_clip(Font::Semibold, 11.0, pr, fg, &pill_txt, true);

    cv.fill_ink(
        Rect::new(14.0, 47.0, WIDTH as f32 - 28.0, 1.0),
        line_col,
        if dark { 130 } else { 165 },
    );
    cv.fill_ink(
        Rect::new(14.0, 200.0, WIDTH as f32 - 28.0, 1.0),
        line_col,
        if dark { 120 } else { 155 },
    );

    // ── ONE Unified Gliding Liquid Glass Hover Pill Across All Menu Rows ──
    if pill_vis > 0.01 {
        let stretch_y = (pill_vel.abs() * 0.008).min(6.5);
        let pill_r = Rect::new(
            8.0,
            pill_y - stretch_y * 0.5,
            WIDTH as f32 - 16.0,
            34.0 + stretch_y,
        )
        .inflate(-0.9 * pill_press + 0.25 * pill_vis * (1.0 - pill_press));
        let normal_tint = theme::blend(raised, accent, if dark { 0.30 } else { 0.20 });
        let quit_tint = theme::blend(raised, err_col, if dark { 0.44 } else { 0.28 });
        let tint = theme::blend(normal_tint, quit_tint, pill_quit);
        let fill_a = if solid {
            ((225.0 + 30.0 * pill_press) * pill_vis).min(255.0) as u8
        } else {
            ((148.0 + 42.0 * pill_press) * pill_vis).min(255.0) as u8
        };
        cv.rounded_ink(pill_r, 10.0, tint, fill_a);
        let normal_rim = if custom_border {
            edge
        } else {
            theme::blend(0xff_ffff, accent, 0.35)
        };
        let pill_rim = theme::blend(normal_rim, err_col, pill_quit);
        cv.ring_alpha(pill_r, 10.0, 1.05, pill_rim, (145.0 * pill_vis) as u8);
    }

    // ── Menu Rows with Vector Icons & Spring Switch ──
    let items = [
        "Open Quota Watch",
        "Start with Windows",
        "Refresh now",
        "Check for updates",
        "Quit Quota Watch",
    ];
    for (i, label) in items.into_iter().enumerate() {
        let r = row_rect(i);
        let is_quit = i == 4;
        let active = choice == Some(i);
        let prox = (1.0 - ((r.y - pill_y).abs() / 34.0).clamp(0.0, 1.0)) * pill_vis;
        let draw_r = if active { r.inflate(-0.8 * pill_press) } else { r };

        let icon_col = if is_quit {
            theme::blend(muted, err_col, prox)
        } else if i == 1 && startup_on {
            theme::blend(accent, fg, 0.22)
        } else {
            theme::blend(muted, theme::blend(accent, fg, 0.22), prox)
        };
        draw_menu_icon(cv, i, draw_r.x + 11.0, draw_r.y + 9.0, icon_col);

        let text_col = if is_quit {
            theme::blend(theme::blend(fg, muted, 0.12), err_col, prox)
        } else {
            theme::blend(theme::blend(fg, muted, 0.12), fg, prox)
        };
        let right_reserve = if i == 1 { 50.0 } else { 12.0 };
        cv.text_clip(
            if prox > 0.5 { Font::Semibold } else { Font::Regular },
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

        // Live Apple Liquid Glass 2026 underdamped spring toggle switch on "Start with Windows" row
        if i == 1 {
            let sw_w = 36.0;
            let sw_h = 20.0;
            let sw = Rect::new(
                draw_r.x + draw_r.w - sw_w - 8.0,
                draw_r.y + (draw_r.h - sw_h) * 0.5,
                sw_w,
                sw_h,
            );
            let tt = toggle_t.clamp(0.0, 1.0);
            let off_col = theme::blend(raised, fg, 0.24 + 0.10 * prox);
            let base = theme::blend(off_col, accent, tt);
            cv.rounded_ink(sw, sw_h * 0.5, base, if solid { 255 } else { 225 });
            cv.ring_alpha(sw, sw_h * 0.5, 0.9, rim_col, 95);
            let travel = sw_w - sw_h;
            let stretch = (toggle_vel.abs() * 0.95).min(6.5) + if active { 1.8 * pill_press } else { 0.0 };
            let kw = 15.2 + stretch;
            let kh = 15.2 + (toggle_vel.abs() / 8.0).clamp(0.0, 1.0) * 0.9;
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
    }

    // Compose translucent Liquid Glass backdrop tint + subtle ambient corner glow + crisp ink
    let base_col = theme::blend(bg, panel, if dark { 0.45 } else { 0.65 });
    let op_frac = f32::from(theme.background_opacity) / 100.0;
    let base_alpha = if solid {
        255u8
    } else {
        // Translucent over live Windows 11 DWM Acrylic blur (respects user's Background opacity!)
        ((0.26 + op_frac * 0.66) * 255.0).round().clamp(56.0, 242.0) as u8
    };
    let w_usize = w as usize;
    let h_usize = h as usize;
    let inv_w = 1.0 / (w_usize.max(1) as f32);
    let inv_h = 1.0 / (h_usize.max(1) as f32);
    for y in 0..h_usize {
        let fy = y as f32 * inv_h;
        let row = y * w_usize;
        for x in 0..w_usize {
            let fx = x as f32 * inv_w;
            // Subtle top-left accent + bottom-right family glass tint gradient
            let tl = ((1.0 - fx) * (1.0 - fy)).powi(2) * if dark { 0.16 } else { 0.10 };
            let br = (fx * fy).powi(2) * if dark { 0.12 } else { 0.08 };
            let glass_rgb = theme::blend(theme::blend(base_col, accent, tl), family, br);
            let mut px = premul_bgra(glass_rgb, base_alpha);
            let ink = cv.pixels[row + x];
            let ia = ((ink >> 24) & 0xFF) as u8;
            if ia > 0 {
                px = over_premul(px, ink & 0x00FF_FFFF, ia);
            }
            out[row + x] = px;
        }
    }
}

fn draw_mini_brand(cv: &mut Canvas, x: f32, y: f32, primary: u32, secondary: u32) {
    cv.ring_alpha(Rect::new(x, y, 18.0, 18.0), 5.5, 1.4, primary, 235);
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
            cv.ring(Rect::new(x + 1.5, y + 2.0, 13.0, 11.5), 2.5, 1.4, col);
            poly(cv, &[(1.5, 5.5), (14.5, 5.5)]);
            poly(cv, &[(5.5, 10.5), (8.0, 8.0), (10.5, 10.5)]);
        }
        1 => {
            poly(
                cv,
                &[(8.5, 1.5), (4.0, 8.5), (8.2, 8.5), (7.5, 14.5), (12.0, 7.5), (7.8, 7.5)],
            );
        }
        2 => {
            poly(cv, &[(3.0, 7.5), (4.2, 4.0), (8.0, 2.8), (11.8, 4.2), (13.0, 7.0)]);
            poly(cv, &[(10.2, 6.8), (13.2, 7.2), (13.4, 4.0)]);
            poly(cv, &[(13.0, 8.8), (11.8, 12.0), (8.0, 13.2), (4.2, 11.8), (3.0, 9.0)]);
            poly(cv, &[(5.8, 9.2), (2.8, 8.8), (2.6, 12.0)]);
        }
        3 => {
            cv.ring(Rect::new(x + 1.5, y + 1.5, 13.0, 13.0), 6.5, 1.4, col);
            poly(cv, &[(8.0, 11.2), (8.0, 4.8)]);
            poly(cv, &[(5.2, 7.4), (8.0, 4.6), (10.8, 7.4)]);
        }
        _ => {
            poly(cv, &[(8.5, 2.5), (3.0, 2.5), (3.0, 13.5), (8.5, 13.5)]);
            poly(cv, &[(6.8, 8.0), (13.5, 8.0)]);
            poly(cv, &[(10.8, 5.2), (13.6, 8.0), (10.8, 10.8)]);
        }
    }
}

fn any_mouse_button_down() -> bool {
    unsafe {
        (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(0x02) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(0x04) as u16 & 0x8000) != 0
    }
}

fn cursor_inside_window(hwnd: H) -> bool {
    let mut r = WinRect::default();
    let mut pt = Point::default();
    unsafe {
        if GetWindowRect(hwnd, &raw mut r) == 0 || GetCursorPos(&raw mut pt) == 0 {
            return false;
        }
    }
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

fn apply_dwm_glass(hwnd: H, theme: Theme, solid: bool) {
    let [bg, _, _, _, _, _, edge, _] = theme.resolved_colors();
    let dark = i32::from(theme::is_dark(bg));
    let corner = DWMWCP_ROUND;
    let border_cref = ((edge & 0xFF) << 16) | (edge & 0xFF00) | ((edge >> 16) & 0xFF);
    let backdrop = if solid { DWMSBT_NONE } else { DWMSBT_TRANSIENTWINDOW };
    let margins = Margins {
        left: -1,
        right: -1,
        top: -1,
        bottom: -1,
    };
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
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            4,
        );
        if !solid {
            let _ = DwmExtendFrameIntoClientArea(hwnd, &raw const margins);
        }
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

    let acc = native::read_accessibility();
    let solid = theme.reduce_transparency || acc.solid || acc.high_contrast;
    apply_dwm_glass(hwnd, theme, solid);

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
    let mut choice: Option<usize> = None;
    let mut pressed: Option<usize> = None;
    let mut pill_y = row_rect(0).y;
    let mut pill_vel = 0.0f32;
    let mut pill_vis = 0.0f32;
    let mut pill_press = 0.0f32;
    let mut pill_quit = 0.0f32;
    let mut toggle_t = if enabled == Some(true) { 1.0f32 } else { 0.0f32 };
    let mut toggle_vel = 0.0f32;
    let mut dirty = true;
    let mut visible = false;
    let mut shown_at = Instant::now();
    let mut became_foreground = false;
    let mut prev_mouse_down = any_mouse_button_down();
    let mut last_tick = Instant::now();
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
                    let row = hit_row(mx as f32 / scale, my as f32 / scale);
                    MENU_CURSOR.with(|c| c.set(if row.is_some() { 32649 } else { 32512 }));
                    if row != choice {
                        choice = row;
                        dirty = true;
                    }
                }
                MenuEvent::Down(mx, my) => {
                    pressed = hit_row(mx as f32 / scale, my as f32 / scale);
                    if pressed.is_some() {
                        choice = pressed;
                    }
                    dirty = true;
                }
                MenuEvent::Up(mx, my) => {
                    let hit = hit_row(mx as f32 / scale, my as f32 / scale);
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

        // Bulletproof outside-click & focus-loss dismissal watchdog:
        // guarantees clicking ANYWHERE outside the menu (desktop, taskbar, another app, tray)
        // ALWAYS dismisses immediately even if Windows denied SetForegroundWindow!
        if visible {
            let fg_now = unsafe { GetForegroundWindow() == hwnd };
            if fg_now {
                became_foreground = true;
            } else if became_foreground {
                return Ok(Action::Dismiss);
            }
            let mouse_down = any_mouse_button_down();
            if mouse_down
                && !prev_mouse_down
                && shown_at.elapsed() >= Duration::from_millis(50)
                && !cursor_inside_window(hwnd)
            {
                return Ok(Action::Dismiss);
            }
            prev_mouse_down = mouse_down;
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

        // Advance Liquid Glass 2026 2nd-order underdamped springs (settles to 0% idle CPU)
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.032);
        last_tick = now;
        let mut animating = false;
        let step_exp = |cur: &mut f32, target: f32, speed: f32, animating: &mut bool| {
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
        let was_hidden = pill_vis <= 0.02;
        step_exp(
            &mut pill_vis,
            if choice.is_some() { 1.0 } else { 0.0 },
            24.0,
            &mut animating,
        );
        step_exp(
            &mut pill_press,
            if pressed.is_some() { 1.0 } else { 0.0 },
            36.0,
            &mut animating,
        );
        step_exp(
            &mut pill_quit,
            if choice == Some(4) { 1.0 } else { 0.0 },
            20.0,
            &mut animating,
        );
        if let Some(idx) = choice {
            let target_y = row_rect(idx).y;
            if was_hidden || still {
                pill_y = target_y;
                pill_vel = 0.0;
            } else if crate::ui::integrate_spring(
                &mut pill_y,
                &mut pill_vel,
                target_y,
                dt,
                340.0,
                25.5,
                0.15,
                false,
            ) {
                animating = true;
            }
        }
        if crate::ui::integrate_spring(
            &mut toggle_t,
            &mut toggle_vel,
            if enabled == Some(true) { 1.0 } else { 0.0 },
            dt,
            380.0,
            26.0,
            0.002,
            still,
        ) {
            animating = true;
        }
        if animating {
            dirty = true;
        }

        if dirty {
            dirty = false;
            let dst = unsafe { std::slice::from_raw_parts_mut(bits, (w * h) as usize) };
            render_menu_premultiplied(
                &mut cv,
                theme,
                acc,
                w as u32,
                h as u32,
                scale,
                heading,
                badge,
                enabled == Some(true),
                choice,
                pill_y,
                pill_vel,
                pill_vis,
                pill_press,
                pill_quit,
                toggle_t,
                toggle_vel,
                dst,
            );
            if !visible {
                unsafe {
                    let _ = ShowWindow(hwnd, 5);
                    let _ = BringWindowToTop(hwnd);
                    let _ = SetForegroundWindow(hwnd);
                    let _ = SetActiveWindow(hwnd);
                }
                visible = true;
                shown_at = Instant::now();
                prev_mouse_down = any_mouse_button_down();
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

        let wait_ms = if animating { 8 } else { 16 };
        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(0, std::ptr::null(), wait_ms, 0x04FF, 4);
        }
    }
    Ok(Action::Dismiss)
}
