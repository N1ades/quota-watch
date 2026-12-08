use crate::{config::Settings, popup, runtime::Collector, ui_pipe, window};
use std::io::{self, Read, Write};
use std::mem::zeroed;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, atomic::Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

type H = isize;
const CLASS: &str = "QuotaWatch.Tray";
const TRAY: u32 = 0x8001;
const REOPEN: u32 = 0x8003;
const WINDOW_CLOSED: u32 = 0x8004;
const MENU_CLOSED: u32 = 0x8005;
const TRAY_EVENT: u32 = 0x8006;
const RESTORE_ICON: u32 = 0x8007;
const TIP_UPDATED: u32 = 0x8008;
static TASKBAR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;

const fn as_id(id: u16) -> *const u16 {
    id as usize as *const u16
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

type Proc = unsafe extern "system" fn(H, u32, usize, isize) -> isize;

#[repr(C)]
struct Class {
    style: u32,
    proc: Proc,
    extra: i32,
    win_extra: i32,
    instance: H,
    icon: H,
    cursor: H,
    background: H,
    menu: *const u16,
    name: *const u16,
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
    message: u32,
    w: usize,
    l: isize,
    time: u32,
    pt: Point,
    private: u32,
}

#[repr(C)]
struct Icon {
    size: u32,
    window: H,
    id: u32,
    flags: u32,
    callback: u32,
    icon: H,
    tip: [u16; 128],
    state: u32,
    mask: u32,
    info: [u16; 256],
    version: u32,
    title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon: H,
}

#[repr(C)]
struct MonitorInfo {
    size: u32,
    bounds: [i32; 4],
    work: [i32; 4],
    flags: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> H;
    fn GetCurrentThreadId() -> u32;
    fn CreateMutexW(attributes: usize, owner: i32, name: *const u16) -> H;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: H) -> i32;
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmDisableIME(tid: u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const Class) -> u16;
    fn FindWindowW(class: *const u16, title: *const u16) -> H;
    fn FindWindowExW(parent: H, after: H, class: *const u16, title: *const u16) -> H;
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
        instance: H,
        param: usize,
    ) -> H;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn DefWindowProcW(hwnd: H, msg: u32, w: usize, l: isize) -> isize;
    fn GetMessageW(msg: *mut Msg, win: H, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostMessageW(hwnd: H, msg: u32, w: usize, l: isize) -> i32;
    fn SendMessageW(hwnd: H, msg: u32, w: usize, l: isize) -> isize;
    fn SetWindowPos(hwnd: H, after: H, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn PostQuitMessage(exit: i32);
    fn SetForegroundWindow(hwnd: H) -> i32;
    fn IsIconic(hwnd: H) -> i32;
    fn IsZoomed(hwnd: H) -> i32;
    fn ShowWindowAsync(hwnd: H, how: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: H, pid: *mut u32) -> u32;
    fn DestroyWindow(hwnd: H) -> i32;
    fn LoadImageW(instance: H, name: *const u16, ty: u32, cx: i32, cy: i32, flags: u32) -> H;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn GetWindowRect(hwnd: H, rect: *mut [i32; 4]) -> i32;
    fn GetClientRect(hwnd: H, rect: *mut [i32; 4]) -> i32;
    fn MonitorFromPoint(point: Point, flags: u32) -> H;
    fn MonitorFromWindow(hwnd: H, flags: u32) -> H;
    fn GetMonitorInfoW(monitor: H, info: *mut MonitorInfo) -> i32;
    fn GetDpiForWindow(hwnd: H) -> u32;
    fn GetDpiForSystem() -> u32;
    fn MsgWaitForMultipleObjects(
        count: u32,
        handles: *const H,
        wait_all: i32,
        millis: u32,
        wake_mask: u32,
    ) -> u32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(action: u32, data: *const Icon) -> i32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: H,
        attribute: u32,
        value: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
}

pub fn error(message: &str) {
    eprintln!("{message}");
    if let Ok(dir) = crate::config::data_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("last-error.txt"), message);
    }
}

fn post(hwnd: H, msg: u32, w: usize, l: isize) {
    unsafe {
        PostMessageW(hwnd, msg, w, l);
    }
}

unsafe extern "system" fn window_proc(hwnd: H, msg: u32, w: usize, l: isize) -> isize {
    if msg == TRAY {
        post(hwnd, TRAY_EVENT, w, l);
        return 0;
    }
    if msg >= 0xc000 && msg == TASKBAR.load(Ordering::Relaxed) {
        post(hwnd, RESTORE_ICON, 0, 0);
        return 0;
    }
    if msg == 0x10 || (msg == 0x16 && w != 0) {
        unsafe {
            PostQuitMessage(0);
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn icon_cmd(win: H, icon: H, action: u32, tip: &str) -> bool {
    let mut n: Icon = unsafe { zeroed() };
    n.size = size_of::<Icon>() as u32;
    n.window = win;
    n.id = 1;
    n.icon = icon;
    n.callback = TRAY;
    n.flags = if action == 0 { 7 } else { 4 };
    for (out, ch) in n.tip.iter_mut().take(127).zip(tip.encode_utf16()) {
        *out = ch;
    }
    unsafe { Shell_NotifyIconW(action, &n) != 0 }
}

pub fn run(background: bool) -> Result<(), String> {
    let class = wide(CLASS);
    let mutex = unsafe { CreateMutexW(0, 0, wide("Local\\Nyades.QuotaWatch").as_ptr()) };
    if mutex == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    let exists = unsafe { GetLastError() } == 183;
    struct Lock(H);
    impl Drop for Lock {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let _lock = Lock(mutex);
    if exists {
        if background {
            return Ok(());
        }
        for _ in 0..50 {
            let other = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
            if other != 0 {
                post(other, REOPEN, 0, 0);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        return Err("The existing Quota Watch instance is still starting.".into());
    }

    let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);
    let icon = unsafe { LoadImageW(inst, as_id(1), 1, cx, cy, 0x8000) };
    unsafe {
        ImmDisableIME(GetCurrentThreadId());
    }
    let class_info = Class {
        style: 0,
        proc: window_proc,
        extra: 0,
        win_extra: 0,
        instance: inst,
        icon,
        cursor: 0,
        background: 0,
        menu: std::ptr::null(),
        name: class.as_ptr(),
    };
    if unsafe { RegisterClassW(&class_info) } == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    let win = unsafe {
        CreateWindowExW(
            0x80,
            class.as_ptr(),
            wide("Quota Watch").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            inst,
            0,
        )
    };
    if win == 0 {
        return Err(io::Error::last_os_error().to_string());
    }

    let saved = Settings::load();
    TASKBAR.store(
        unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
        Ordering::Relaxed,
    );
    let collector = Arc::new(Collector::start(saved, move || {
        post(win, TIP_UPDATED, 0, 0);
    }));
    let mut app = Tray {
        win,
        icon,
        saved,
        collector,
        ui: None,
        menu: None,
        tip: None,
    };
    app.update_tip();
    let result = if background {
        Ok(())
    } else {
        app.open_window()
    };
    let result = result.and_then(|_| app.events());
    drop(app.ui.take());
    drop(app.menu.take());
    icon_cmd(win, icon, 2, "");
    unsafe {
        DestroyWindow(win);
    }
    result
}

struct UiChild {
    process: Child,
    title: &'static str,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl UiChild {
    fn launch(
        arg: &str,
        title: &'static str,
        win: H,
        done: u32,
        serve: impl FnOnce(ChildStdout, ChildStdin) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let process = Command::new(std::env::current_exe()?)
            .arg(arg)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut child = Self {
            process,
            title,
            worker: None,
        };
        let pid = child.process.id();
        let input = child.process.stdout.take().unwrap();
        let output = child.process.stdin.take().unwrap();
        child.worker = Some(
            thread::Builder::new()
                .name("tray UI".into())
                .stack_size(128 * 1024)
                .spawn(move || {
                    let result = serve(input, output);
                    post(win, done, pid as usize, 0);
                    result
                })?,
        );
        Ok(child)
    }

    fn window(&self) -> Option<H> {
        let title = wide(self.title);
        let mut hwnd = 0;
        loop {
            hwnd = unsafe { FindWindowExW(0, hwnd, std::ptr::null(), title.as_ptr()) };
            if hwnd == 0 {
                return None;
            }
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if pid == self.process.id() {
                return Some(hwnd);
            }
        }
    }

    fn finish(mut self) -> io::Result<ExitStatus> {
        self.worker
            .take()
            .unwrap()
            .join()
            .map_err(|_| io::Error::other("The UI worker stopped unexpectedly."))??;
        self.process.wait()
    }

    fn finished(&mut self, msg: &Msg, done: u32) -> bool {
        (msg.message == done && msg.w == self.process.id() as usize)
            || self.worker.as_ref().is_some_and(JoinHandle::is_finished)
            || self.process.try_wait().ok().flatten().is_some()
    }
}

impl Drop for UiChild {
    fn drop(&mut self) {
        if self.process.try_wait().ok().flatten().is_none() {
            if let Some(hwnd) = self.window() {
                post(hwnd, 0x10, 0, 0);
                for _ in 0..20 {
                    if self.process.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            }
            if self.process.try_wait().ok().flatten().is_none() {
                let _ = self.process.kill();
            }
            let _ = self.process.wait();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Tray {
    win: H,
    icon: H,
    saved: Settings,
    collector: Arc<Collector>,
    ui: Option<UiChild>,
    menu: Option<UiChild>,
    tip: Option<String>,
}

impl Tray {
    fn open_window(&mut self) -> Result<(), String> {
        if let Some(child) = &self.ui {
            ui_pipe::startup_changed();
            if let Some(hwnd) = child.window() {
                unsafe {
                    if IsIconic(hwnd) != 0 {
                        ShowWindowAsync(hwnd, 9);
                    }
                    SetForegroundWindow(hwnd);
                }
            }
            return Ok(());
        }
        let collector = self.collector.clone();
        let settings = self.saved;
        self.ui = Some(
            UiChild::launch(
                "--window-child",
                window::TITLE,
                self.win,
                WINDOW_CLOSED,
                move |input, output| ui_pipe::serve_window(input, output, &collector, settings),
            )
            .map_err(|e| e.to_string())?,
        );
        Ok(())
    }

    fn open_menu(&mut self) -> Result<(), String> {
        if self.menu.is_some() {
            return Ok(());
        }
        let dpi = unsafe { GetDpiForWindow(self.win) }.max(96);
        let scale = dpi as f32 / 96.;
        let mut cursor = Point::default();
        unsafe {
            GetCursorPos(&mut cursor);
        }
        let mut position = [cursor.x, cursor.y];
        let mut monitor: MonitorInfo = unsafe { zeroed() };
        monitor.size = size_of::<MonitorInfo>() as u32;
        let width = (popup::WIDTH as f32 * scale).round() as i32;
        let height = (popup::HEIGHT as f32 * scale).round() as i32;
        if unsafe { GetMonitorInfoW(MonitorFromPoint(cursor, 2), &mut monitor) } != 0 {
            let [l, t, r, b] = monitor.work;
            position[0] = (position[0] - width).clamp(l, (r - width).max(l));
            position[1] = (position[1] - height).clamp(t, (b - height).max(t));
        }
        let words = [
            std::process::id(),
            position[0] as u32,
            position[1] as u32,
            dpi,
        ];
        self.menu = Some(
            UiChild::launch(
                "--menu-child",
                popup::TITLE,
                self.win,
                MENU_CLOSED,
                move |mut input, mut output| {
                    output.write_all(words.map(u32::to_le_bytes).as_flattened())?;
                    let mut event = [0];
                    while input.read(&mut event)? != 0 {
                        if event[0] == popup::STARTUP_CHANGED {
                            ui_pipe::startup_changed();
                        }
                    }
                    Ok(())
                },
            )
            .map_err(|e| e.to_string())?,
        );
        Ok(())
    }

    fn update_tip(&mut self) {
        let next = self.collector.tray_tip();
        if self.tip.as_deref() == Some(next.as_str()) {
            return;
        }
        let added = icon_cmd(
            self.win,
            self.icon,
            u32::from(self.tip.is_some()),
            &next,
        );
        if added {
            self.tip = Some(next);
        }
    }

    fn events(&mut self) -> Result<(), String> {
        let mut msg: Msg = unsafe { zeroed() };
        loop {
            match unsafe { GetMessageW(&mut msg, 0, 0, 0) } {
                -1 => return Err(io::Error::last_os_error().to_string()),
                0 => return Ok(()),
                _ => {}
            }
            if msg.hwnd == self.win {
                if self
                    .ui
                    .as_mut()
                    .is_some_and(|c| c.finished(&msg, WINDOW_CLOSED))
                {
                    let result = self.ui.take().unwrap().finish();
                    self.saved = Settings::read().unwrap_or(self.saved);
                    self.collector.apply(self.saved);
                    crate::startup::trim_working_set();
                    if let Err(e) = result {
                        error(&e.to_string());
                    }
                }
                if self
                    .menu
                    .as_mut()
                    .is_some_and(|c| c.finished(&msg, MENU_CLOSED))
                {
                    match self.menu.take().unwrap().finish() {
                        Ok(status) if status.code() == Some(popup::Action::Open as i32) => {
                            if let Err(e) = self.open_window() {
                                error(&e);
                            }
                        }
                        Ok(status) if status.code() == Some(popup::Action::Quit as i32) => {
                            return Ok(());
                        }
                        Err(e) => error(&e.to_string()),
                        _ => {}
                    }
                }
                match msg.message {
                    TIP_UPDATED => {
                        self.update_tip();
                        continue;
                    }
                    REOPEN => {
                        if let Err(e) = self.open_window() {
                            error(&e);
                        }
                        continue;
                    }
                    WINDOW_CLOSED | MENU_CLOSED => continue,
                    TRAY_EVENT => {
                        if let Err(e) = match msg.l as u32 {
                            0x202 | 0x203 | 0x400 | 0x401 => self.open_window(),
                            0x205 => self.open_menu(),
                            _ => Ok(()),
                        } {
                            error(&e);
                        }
                        continue;
                    }
                    RESTORE_ICON => {
                        self.tip = None;
                        self.update_tip();
                        continue;
                    }
                    _ => {}
                }
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

pub fn window_scale(handle: *mut std::ffi::c_void) -> f32 {
    let dpi = unsafe {
        if handle.is_null() {
            GetDpiForSystem()
        } else {
            GetDpiForWindow(handle as H)
        }
    };
    if dpi == 0 { 1. } else { dpi as f32 / 96. }
}

pub fn primary_work_area() -> (u32, u32) {
    let mut monitor: MonitorInfo = unsafe { zeroed() };
    monitor.size = size_of::<MonitorInfo>() as u32;
    let hmon = unsafe { MonitorFromPoint(Point { x: 0, y: 0 }, 1) };
    if hmon != 0 && unsafe { GetMonitorInfoW(hmon, &mut monitor) } != 0 {
        let [l, t, r, b] = monitor.work;
        return ((r - l).max(640) as u32, (b - t).max(480) as u32);
    }
    (1920, 1040)
}

pub fn is_window_maximized(handle: *mut std::ffi::c_void) -> bool {
    !handle.is_null() && unsafe { IsZoomed(handle as H) != 0 }
}

/// Sleeps the UI thread at 0% CPU until any Win32 input/window message arrives or `timeout_ms` elapses.
pub fn wait_for_window_event(timeout_ms: u32) -> bool {
    // QS_ALLINPUT = 0x04FF; WAIT_OBJECT_0 = 0
    unsafe { MsgWaitForMultipleObjects(0, std::ptr::null(), 0, timeout_ms, 0x04FF) == 0 }
}

/// Resizes the live window's client area to `(client_w, client_h)` while keeping it
/// within the current monitor's work area. Leaves maximized windows untouched.
pub fn resize_window_client(handle: *mut std::ffi::c_void, client_w: u32, client_h: u32) -> bool {
    if handle.is_null() {
        return false;
    }
    let hwnd = handle as H;
    if unsafe { IsZoomed(hwnd) != 0 } {
        return false;
    }
    let mut win = [0i32; 4];
    let mut cli = [0i32; 4];
    if unsafe { GetWindowRect(hwnd, &mut win) == 0 || GetClientRect(hwnd, &mut cli) == 0 } {
        return false;
    }
    let frame_w = ((win[2] - win[0]) - (cli[2] - cli[0])).max(0);
    let frame_h = ((win[3] - win[1]) - (cli[3] - cli[1])).max(0);
    let mut target_w = client_w as i32 + frame_w;
    let mut target_h = client_h as i32 + frame_h;
    let mut x = win[0];
    let mut y = win[1];

    let mut monitor: MonitorInfo = unsafe { zeroed() };
    monitor.size = size_of::<MonitorInfo>() as u32;
    let hmon = unsafe { MonitorFromWindow(hwnd, 2) };
    if hmon != 0 && unsafe { GetMonitorInfoW(hmon, &mut monitor) } != 0 {
        let [wl, wt, wr, wb] = monitor.work;
        let max_w = (wr - wl).max(320);
        let max_h = (wb - wt).max(240);
        target_w = target_w.clamp(320, max_w);
        target_h = target_h.clamp(240, max_h);
        if x + target_w > wr {
            x = (wr - target_w).max(wl);
        }
        if y + target_h > wb {
            y = (wb - target_h).max(wt);
        }
        x = x.max(wl);
        y = y.max(wt);
    }

    // SWP_NOZORDER (0x0004) | SWP_NOACTIVATE (0x0010)
    unsafe { SetWindowPos(hwnd, 0, x, y, target_w, target_h, 0x0014) != 0 }
}

const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_USE_IMMERSIVE_DARK_MODE_OLD: u32 = 19;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_DONOTROUND: u32 = 1;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_CAPTION_COLOR: u32 = 35;
const DWMWA_TEXT_COLOR: u32 = 36;

fn rgb_to_colorref(rgb: u32) -> u32 {
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    (b << 16) | (g << 8) | r
}

fn mix_rgb(a: u32, b: u32, weight: f32) -> u32 {
    let ch = |shift: u32| {
        let x = ((a >> shift) & 255) as f32;
        let y = ((b >> shift) & 255) as f32;
        ((x + (y - x) * weight).round() as u32) << shift
    };
    ch(16) | ch(8) | ch(0)
}

fn is_dark_rgb(rgb: u32) -> bool {
    let r = ((rgb >> 16) & 255) as f32;
    let g = ((rgb >> 8) & 255) as f32;
    let b = (rgb & 255) as f32;
    (0.2126 * r + 0.7152 * g + 0.0722 * b) < 128.0
}

/// Applies the embedded application icon to the window titlebar & Alt+Tab switcher.
pub fn set_window_icon(handle: *mut std::ffi::c_void) {
    if handle.is_null() {
        return;
    }
    let hwnd = handle as H;
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let sm_x = GetSystemMetrics(SM_CXSMICON).max(16);
        let sm_y = GetSystemMetrics(SM_CYSMICON).max(16);
        let small = LoadImageW(inst, as_id(1), 1, sm_x, sm_y, 0x8000);
        if small != 0 {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL, small);
        }
        let big = LoadImageW(inst, as_id(1), 1, 32, 32, 0x8000);
        if big != 0 {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG, big);
        }
    }
}

/// Styles the native Windows 11 titlebar (caption background, title text,
/// minimize/maximize/close button polarity, and outer window border) to match `theme`.
pub fn style_window_chrome(handle: *mut std::ffi::c_void, theme: crate::theme::Theme) {
    if handle.is_null() {
        return;
    }
    let hwnd = handle as H;
    let [bg, panel, fg, _accent] = theme.palette();
    let dark: i32 = i32::from(is_dark_rgb(bg));
    let corners: u32 = DWMWCP_DONOTROUND;
    let caption = rgb_to_colorref(bg);
    let text = rgb_to_colorref(fg);
    let border = rgb_to_colorref(mix_rgb(panel, fg, 0.22));
    unsafe {
        let hr = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of::<i32>() as u32,
        );
        if hr != 0 {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE_OLD,
                (&raw const dark).cast(),
                size_of::<i32>() as u32,
            );
        }
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corners).cast(),
            size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&raw const caption).cast(),
            size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            (&raw const text).cast(),
            size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border).cast(),
            size_of::<u32>() as u32,
        );
        // Force immediate non-client repaint on theme changes without moving/activating window.
        let _ = SetWindowPos(hwnd, 0, 0, 0, 0, 0, 0x0037);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_rgb_to_win32_colorref_and_detects_dark_polarity() {
        assert_eq!(rgb_to_colorref(0x0b1724), 0x0024170b);
        assert_eq!(rgb_to_colorref(0xf2f3f5), 0x00f5f3f2);
        assert!(is_dark_rgb(0x0b1724));
        assert!(is_dark_rgb(0x000000));
        assert!(!is_dark_rgb(0xf2f3f5));
    }
}
