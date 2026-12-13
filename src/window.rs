use crate::canvas::Canvas;
use crate::config::{Settings, data_dir};
use crate::ids;
use crate::layout::{self, Layout};
use crate::startup;
use crate::time_util;
use crate::tracker::DashboardSnapshot;
use crate::ui_pipe::WindowClient;
use crate::widgets::{Action, Key, Startup, Widgets};
use minifb::{
    CursorStyle, InputCallback, Key as WindowKey, MouseButton, MouseMode, Window, WindowOptions,
};
use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const TITLE: &str = "Quota Watch — Antigravity";
const INITIAL_WIDTH: u32 = 960;

#[derive(Default)]
struct StartupTask {
    pending: Option<(Child, Option<bool>)>,
    refresh_again: bool,
}

impl StartupTask {
    fn request(&mut self, model: &mut Widgets, desired: Option<bool>) {
        if self.pending.is_some() {
            self.refresh_again |= desired.is_none();
            return;
        }
        let arg = match desired {
            None => "--status",
            Some(true) => "--register",
            Some(false) => "--unregister",
        };
        let child = std::env::current_exe().and_then(|exe| {
            Command::new(exe)
                .arg(arg)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
        });
        match child {
            Ok(child) => {
                self.pending = Some((child, desired));
                model.startup = Startup::Checking;
            }
            Err(_) => {
                model.startup = Startup::Unavailable;
                if desired.is_some() {
                    model.notice = "Could not change Windows startup.".into();
                }
            }
        }
    }

    fn poll(&mut self, model: &mut Widgets) -> bool {
        let Some((child, desired)) = &mut self.pending else {
            return false;
        };
        let code = match child.try_wait() {
            Ok(None) => return false,
            Ok(Some(exit)) => exit.code(),
            Err(_) => None,
        };
        let desired = *desired;
        self.pending = None;
        model.startup = match (desired, code) {
            (desired, Some(0)) => Startup::Enabled(desired.unwrap_or(true)),
            (None, Some(2)) => Startup::Enabled(false),
            _ => {
                if desired.is_some() {
                    model.notice = "Could not change Windows startup.".into();
                    self.refresh_again = true;
                }
                Startup::Unavailable
            }
        };
        if std::mem::take(&mut self.refresh_again) {
            self.request(model, None);
        }
        true
    }
}

impl Drop for StartupTask {
    fn drop(&mut self) {
        if let Some((child, desired)) = &mut self.pending {
            if desired.is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

#[derive(Debug, PartialEq)]
enum KeyboardEvent {
    Press {
        key: WindowKey,
        shift: bool,
        ctrl: bool,
    },
    Text(char),
}

#[derive(Default)]
struct Keyboard {
    events: Rc<RefCell<Vec<KeyboardEvent>>>,
    shift: [bool; 2],
    ctrl: [bool; 2],
}

impl InputCallback for Keyboard {
    fn add_char(&mut self, value: u32) {
        if !self.ctrl.contains(&true)
            && let Some(ch) = char::from_u32(value).filter(|c| !c.is_control())
        {
            self.events.borrow_mut().push(KeyboardEvent::Text(ch));
        }
    }

    fn set_key_state(&mut self, key: WindowKey, down: bool) {
        match key {
            WindowKey::LeftShift => self.shift[0] = down,
            WindowKey::RightShift => self.shift[1] = down,
            WindowKey::LeftCtrl => self.ctrl[0] = down,
            WindowKey::RightCtrl => self.ctrl[1] = down,
            _ if down => self.events.borrow_mut().push(KeyboardEvent::Press {
                key,
                shift: self.shift.contains(&true),
                ctrl: self.ctrl.contains(&true),
            }),
            _ => {}
        }
    }
}

fn map_key(key: WindowKey) -> Option<Key> {
    Some(match key {
        WindowKey::Tab => Key::Tab,
        WindowKey::Left => Key::Left,
        WindowKey::Right => Key::Right,
        WindowKey::Up => Key::Up,
        WindowKey::Down => Key::Down,
        WindowKey::Home => Key::Home,
        WindowKey::End => Key::End,
        WindowKey::Enter | WindowKey::NumPadEnter => Key::Enter,
        WindowKey::Escape => Key::Escape,
        WindowKey::Space => Key::Space,
        WindowKey::Backspace => Key::Backspace,
        WindowKey::Delete => Key::Delete,
        WindowKey::A => Key::A,
        _ => return None,
    })
}

fn viewed_scale(dpi_scale: f32, ui_scale: f32, width: u32) -> f32 {
    (dpi_scale * ui_scale)
        .clamp(0.5, 4.)
        .min(width.max(1) as f32 / layout::MIN_WIDTH as f32)
}

fn to_logical(point: (f32, f32), scale: f32, scroll: i32) -> (f32, f32) {
    (point.0 / scale, point.1 / scale + scroll as f32)
}

fn reveal(focus: Option<u16>, layout: &Layout, height: i32, scroll: &mut i32) {
    if let Some((_, r)) = layout.controls.iter().find(|(id, _)| Some(*id) == focus) {
        if r.y < *scroll + 4 {
            *scroll = r.y - 4;
        } else if r.y + r.h > *scroll + height - 4 {
            *scroll = r.y + r.h - height + 4;
        }
        *scroll = (*scroll).clamp(0, (layout.viewport_height - height).max(0));
    }
}

pub fn run(settings: Settings, bridge: &mut WindowClient<impl Read, impl Write>) -> io::Result<()> {
    let mut startup_task = StartupTask::default();
    let offset_secs = startup::local_utc_offset_secs();
    let dpi = crate::tray::window_scale(std::ptr::null_mut()).clamp(0.5, 4.);
    let eff = (dpi * settings.ui_scale_factor()).clamp(0.5, 4.);
    let initial_layout = layout::arrange(INITIAL_WIDTH as i32, layout::Page::Dashboard);
    let (work_w, work_h) = crate::tray::primary_work_area();
    let initial = (
        ((INITIAL_WIDTH as f32 * eff).ceil() as u32)
            .min(work_w.saturating_sub(32).max(layout::MIN_WIDTH as u32)),
        ((initial_layout.viewport_height as f32 * eff).ceil() as u32)
            .min(work_h.saturating_sub(64).max(320))
            .max(1),
    );
    let mut canvas = Canvas::new(initial.0, initial.1).map_err(io::Error::other)?;
    canvas.set_scale(viewed_scale(dpi, settings.ui_scale_factor(), initial.0));
    let mut window = Window::new(
        TITLE,
        initial.0 as usize,
        initial.1 as usize,
        WindowOptions {
            resize: true,
            scale_mode: minifb::ScaleMode::UpperLeft,
            ..WindowOptions::default()
        },
    )
    .map_err(io::Error::other)?;
    window.set_target_fps(0);
    crate::tray::set_window_icon(window.get_window_handle());
    crate::tray::style_window_chrome(window.get_window_handle(), settings.theme);

    let keyboard = Keyboard::default();
    let input = keyboard.events.clone();
    window.set_input_callback(Box::new(keyboard));

    let mut model = Widgets::with_billing(
        settings,
        crate::billing::BillingStore::load(),
        time_util::now_utc(),
        offset_secs,
    );
    startup_task.request(&mut model, None);
    let mut base_logical = (INITIAL_WIDTH as i32, initial_layout.viewport_height);
    let mut ignore_resize_until: Option<Instant> = None;
    let mut layout = initial_layout;
    let mut layout_page = model.page;
    let mut scroll = 0i32;
    let mut was_active = window.is_active();
    let mut previous_point = None;
    let mut previous_left = false;
    let mut block_press = false;
    let mut applied = settings;
    let mut previous_notice = String::new();
    let mut dragging_scroll = None;
    let mut dirty = true;
    let mut last_scale_check = Instant::now();
    let mut dpi = crate::tray::window_scale(window.get_window_handle());

    let (mut last_gen, mut snapshot, startup_changed) = bridge
        .snapshot_if_changed(0)?
        .unwrap_or_else(|| (0, DashboardSnapshot::disconnected("Waiting for Antigravity"), false));
    if startup_changed {
        startup_task.request(&mut model, None);
    }
    let mut next_snapshot = Instant::now() + Duration::from_secs(1);
    let mut last_clock_sec = time_util::now_utc();
    let mut last_interaction = Instant::now();

    while window.is_open() {
        let now = Instant::now();
        let now_utc = time_util::now_utc();
        let size = window.get_size();
        let (w, h) = (size.0.max(1) as u32, size.1.max(1) as u32);
        let resized = (w, h) != (canvas.width(), canvas.height());
        if resized || now - last_scale_check >= Duration::from_millis(300) {
            dpi = crate::tray::window_scale(window.get_window_handle());
            last_scale_check = now;
        }
        let scale = viewed_scale(dpi, model.settings.ui_scale_factor(), w);
        if resized || scale != canvas.scale() {
            canvas.resize(w, h).map_err(io::Error::other)?;
            canvas.set_scale(scale);
            dirty = true;
        }
        let logical_width = (canvas.logical_width().floor() as i32).max(layout::MIN_WIDTH);
        let logical_height = canvas.logical_height().floor() as i32;
        if resized {
            let programmatic = ignore_resize_until.is_some_and(|until| now < until);
            if !programmatic && !crate::tray::is_window_maximized(window.get_window_handle()) {
                base_logical = (logical_width, logical_height);
            }
        }
        if layout.viewport_width != logical_width || layout_page != model.page {
            layout = layout::arrange(logical_width, model.page);
            if layout_page != model.page {
                layout_page = model.page;
                scroll = 0;
            }
            dirty = true;
        }
        let max_scroll = (layout.viewport_height - logical_height).max(0);
        scroll = scroll.clamp(0, max_scroll);
        let old_scroll = scroll;

        let active = window.is_active();
        if active && !was_active {
            startup_task.request(&mut model, None);
            next_snapshot = now;
            dirty = true;
        }
        was_active = active;
        dirty |= startup_task.poll(&mut model);
        dirty |= model.tick(now);

        if active && let Some((_, wheel)) = window.get_scroll_wheel() {
            if wheel != 0. {
                let ctrl_held = window.is_key_down(WindowKey::LeftCtrl)
                    || window.is_key_down(WindowKey::RightCtrl);
                if ctrl_held && model.edit.is_none() {
                    if model.step_ui_scale(if wheel > 0. { 1 } else { -1 }) {
                        dirty = true;
                    }
                } else {
                    scroll = (scroll - (wheel * 44.).round() as i32).clamp(0, max_scroll);
                }
            }
        }

        if now >= next_snapshot {
            if let Some((rev, fresh, changed)) = bridge.snapshot_if_changed(last_gen)? {
                last_gen = rev;
                if changed {
                    startup_task.request(&mut model, None);
                }
                snapshot = fresh;
                dirty = true;
            }
            next_snapshot = now + Duration::from_secs(1);
        }

        // Update relative timestamps ("3s ago", countdowns) once every 10s while open.
        if now_utc - last_clock_sec >= 10 {
            last_clock_sec = now_utc;
            dirty = true;
        }

        model.set_view(scroll as f32, logical_height as f32);

        let pointer = window
            .get_mouse_pos(MouseMode::Discard)
            .filter(|_| active)
            .map(|point| to_logical(point, scale, scroll));
        let raw_left = window.get_mouse_down(MouseButton::Left);
        if !raw_left {
            block_press = false;
        } else if pointer.is_none() {
            block_press = true;
        }
        let left = raw_left && !block_press;

        let thumb_h = (logical_height as f32 * logical_height as f32
            / layout.viewport_height.max(1) as f32)
            .max(20.);
        let thumb_y = if max_scroll == 0 {
            0.
        } else {
            scroll as f32 * (logical_height as f32 - thumb_h) / max_scroll as f32
        };

        let mut action = Action::None;
        if let Some((x, y)) = pointer
            && max_scroll > 0
            && left
            && !previous_left
            && x >= logical_width as f32 - 9.
            && model.popup.is_none()
        {
            let py = y - scroll as f32;
            dragging_scroll = Some(if py >= thumb_y && py <= thumb_y + thumb_h {
                py - thumb_y
            } else {
                thumb_h * 0.5
            });
        }
        if !left {
            dragging_scroll = None;
        }
        if let (Some(offset), Some((_, y))) = (dragging_scroll, pointer) {
            scroll = (((y - scroll as f32 - offset) / (logical_height as f32 - thumb_h).max(1.))
                * max_scroll as f32)
                .round()
                .clamp(0., max_scroll as f32) as i32;
        } else if previous_point != pointer || left != previous_left {
            let prev_hover = (
                model.hover,
                model.chart_hover_x,
                model.weekly_hover_x,
                model.chat_sort_hover,
                model.transfer_del_hover,
            );
            if let Some((x, y)) = pointer {
                action = model.pointer(&layout, x, y, left, now);
            } else {
                model.pointer_left();
            }
            dirty |= left
                || previous_left
                || prev_hover
                    != (
                        model.hover,
                        model.chart_hover_x,
                        model.weekly_hover_x,
                        model.chat_sort_hover,
                        model.transfer_del_hover,
                    );
        }
        previous_point = pointer;
        previous_left = left;

        for event in input.borrow_mut().drain(..) {
            if action != Action::None {
                break;
            }
            let (pressed, shift, ctrl) = match event {
                KeyboardEvent::Text(ch) => {
                    model.text(ch);
                    dirty = true;
                    continue;
                }
                KeyboardEvent::Press { key, shift, ctrl } => (
                    key,
                    shift,
                    ctrl || window.is_key_down(WindowKey::LeftCtrl)
                        || window.is_key_down(WindowKey::RightCtrl),
                ),
            };
            if ctrl && pressed == WindowKey::V && model.edit.is_some() {
                if let Some(text) = arboard::Clipboard::new()
                    .ok()
                    .and_then(|mut clip| clip.get_text().ok())
                {
                    model.paste(&text);
                }
            } else if ctrl
                && model.edit.is_none()
                && matches!(
                    pressed,
                    WindowKey::Equal
                        | WindowKey::NumPadPlus
                        | WindowKey::Minus
                        | WindowKey::NumPadMinus
                        | WindowKey::Key0
                        | WindowKey::NumPad0
                )
            {
                match pressed {
                    WindowKey::Equal | WindowKey::NumPadPlus => {
                        model.step_ui_scale(1);
                    }
                    WindowKey::Minus | WindowKey::NumPadMinus => {
                        model.step_ui_scale(-1);
                    }
                    WindowKey::Key0 | WindowKey::NumPad0 => {
                        model.set_ui_scale(100);
                    }
                    _ => {}
                }
            } else if matches!(pressed, WindowKey::PageDown | WindowKey::PageUp)
                && model.popup.is_none()
            {
                let delta = (logical_height - 40).max(1);
                scroll = (scroll
                    + if pressed == WindowKey::PageDown {
                        delta
                    } else {
                        -delta
                    })
                .clamp(0, max_scroll);
            } else if let Some(k) = map_key(pressed) {
                let before = model.focus;
                action = model.key(&layout, k, shift, ctrl, now);
                if model.focus != before && model.popup.is_none() {
                    reveal(model.focus, &layout, logical_height, &mut scroll);
                }
            }
            dirty = true;
        }

        match action {
            Action::Save => {
                let b_res = model.billing.save();
                model.billing_dirty = false;
                match (model.settings.save(), b_res) {
                    (Ok(()), Ok(())) => {
                        model.notice = "Settings and billing saved.".into();
                        dirty = true;
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        model.notice = format!("Could not save settings. {e}");
                        dirty = true;
                    }
                }
            }
            Action::Hide => {
                let _ = model.settings.save();
                if model.billing_dirty {
                    let _ = model.billing.save();
                    model.billing_dirty = false;
                }
                return Ok(());
            }
            Action::ToggleStartup => {
                let desired = match model.startup {
                    Startup::Enabled(enabled) => Some(!enabled),
                    Startup::Unavailable => None,
                    Startup::Checking => continue,
                };
                startup_task.request(&mut model, desired);
                dirty = true;
            }
            Action::RefreshNow => {
                bridge.refresh_now()?;
                next_snapshot = now + Duration::from_millis(250);
                dirty = true;
            }
            Action::ResetStats => {
                bridge.reset_stats()?;
                next_snapshot = now + Duration::from_millis(250);
                dirty = true;
            }
            Action::CopySummary => {
                let summary = snapshot.format_summary(now_utc, offset_secs);
                match arboard::Clipboard::new().and_then(|mut c| c.set_text(summary)) {
                    Ok(()) => model.notice = "Copied quota summary to clipboard.".into(),
                    Err(e) => model.notice = format!("Clipboard error: {e}"),
                }
                dirty = true;
            }
            Action::CopyBill => {
                let summary = crate::billing::compute_month_summary(
                    &model.billing,
                    &snapshot,
                    model.bill_year,
                    model.bill_month,
                    now_utc,
                    offset_secs,
                );
                let text = summary.format_receipt(&model.billing, model.bill_scope, offset_secs);
                match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
                    Ok(()) => model.notice = "Copied monthly split receipt to clipboard.".into(),
                    Err(e) => model.notice = format!("Clipboard error: {e}"),
                }
                dirty = true;
            }
            Action::OpenFolder => {
                if let Ok(dir) = data_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = Command::new("explorer.exe").arg(&dir).spawn();
                    model.notice = format!("Opened {}", dir.display());
                } else {
                    model.notice = "Could not locate data folder.".into();
                }
                dirty = true;
            }
            Action::None => {}
        }

        if model.billing_dirty {
            let _ = model.billing.save();
            model.billing_dirty = false;
            dirty = true;
        }

        if applied != model.settings {
            if applied.theme != model.settings.theme {
                crate::tray::style_window_chrome(window.get_window_handle(), model.settings.theme);
            }
            let scale_changed = applied.ui_scale != model.settings.ui_scale;
            let view_changed =
                applied.range != model.settings.range || applied.group != model.settings.group;
            bridge.apply(model.settings)?;
            let _ = model.settings.save();
            applied = model.settings;
            dirty = true;
            if view_changed {
                next_snapshot = Instant::now() + Duration::from_millis(50);
            }
            if scale_changed {
                let eff = (dpi * model.settings.ui_scale_factor()).clamp(0.5, 4.);
                let target_w = (base_logical.0 as f32 * eff).ceil() as u32;
                let target_h = (base_logical.1 as f32 * eff).ceil() as u32;
                if crate::tray::resize_window_client(window.get_window_handle(), target_w, target_h)
                {
                    ignore_resize_until = Some(Instant::now() + Duration::from_millis(200));
                    continue;
                }
            }
        }

        scroll = scroll.clamp(0, max_scroll);
        model.set_view(scroll as f32, logical_height as f32);
        if scroll != old_scroll || previous_notice != model.notice {
            dirty = true;
            if previous_notice != model.notice {
                previous_notice.clone_from(&model.notice);
            }
        }

        if dirty {
            last_interaction = now;
            render_frame(&mut canvas, &layout, &model, &snapshot, scroll, max_scroll, now_utc, offset_secs, now);
            window.set_cursor_style(match model.hover {
                Some(id) if crate::widgets::is_slider(id) => CursorStyle::ResizeLeftRight,
                Some(id) if crate::widgets::is_text_field(id) => CursorStyle::Ibeam,
                Some(ids::CHART) => CursorStyle::Crosshair,
                _ => CursorStyle::Arrow,
            });
            window
                .update_with_buffer(canvas.buffer(), w as usize, h as usize)
                .map_err(io::Error::other)?;
            dirty = false;
        } else {
            window.update();
            // Sleep at 0% CPU until any Win32 input/window event arrives (no missed clicks).
            let wait_ms = if !active {
                160
            } else if now - last_interaction > Duration::from_millis(300) {
                80
            } else {
                12
            };
            if crate::tray::wait_for_window_event(wait_ms) {
                window.update();
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_frame(
    canvas: &mut Canvas,
    layout: &Layout,
    model: &Widgets,
    snapshot: &DashboardSnapshot,
    scroll: i32,
    max_scroll: i32,
    now_utc: i64,
    offset_secs: i64,
    now_inst: Instant,
) {
    crate::scene::render(
        canvas,
        layout,
        model,
        snapshot,
        scroll,
        now_utc,
        offset_secs,
        now_inst,
    );
    if max_scroll > 0 {
        canvas.set_offset(0., 0.);
        let h = canvas.logical_height();
        let thumb = (h * h / layout.viewport_height.max(1) as f32).max(20.);
        canvas.fill_rect(
            canvas.logical_width() - 6.,
            scroll as f32 * (h - thumb) / max_scroll as f32,
            4.,
            thumb,
            model.settings.theme.palette()[3],
        );
    }
}
