use crate::canvas::{Canvas, Font};
use crate::startup;
use crate::theme::Theme;
use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};
use std::io::{Read, Write};

pub const WIDTH: u32 = 248;
pub const HEIGHT: u32 = 162;

pub const TITLE: &str = "Quota Watch — Tray";
pub const STARTUP_CHANGED: u8 = b'S';

#[repr(i32)]
pub enum Action {
    Dismiss = 0,
    Open = 10,
    Quit = 11,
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
        dpi.clamp(48, 384) as f32 / 96.,
        &parent,
    )
}

fn run(
    theme: Theme,
    position: [i32; 2],
    scale: f32,
    parent: &startup::ProcessWatch,
) -> Result<Action, String> {
    let (w, h) = (
        (WIDTH as f32 * scale).round() as u32,
        (HEIGHT as f32 * scale).round() as u32,
    );
    let mut surface = Canvas::new(w, h)?;
    surface.set_scale(scale);
    let mut window = Window::new(
        TITLE,
        w as usize,
        h as usize,
        WindowOptions {
            borderless: true,
            title: false,
            topmost: true,
            none: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    window.set_position(position[0] as isize, position[1] as isize);
    window.set_target_fps(60);

    let [bg, panel, fg, accent] = theme.palette();
    let mut enabled = startup::status().ok();
    let mut heading = "QUOTA WATCH";
    let mut choice = 0usize;
    let mut last_position = None;
    let mut pressed = None;
    let mut down = false;
    let mut was_active = false;
    let mut painted = None;

    while window.is_open() && !parent.exited() {
        let active = window.is_active();
        if (was_active && !active) || window.is_key_pressed(Key::Escape, KeyRepeat::No) {
            break;
        }
        was_active |= active;
        let pos = window.get_mouse_pos(MouseMode::Discard);
        let hit = pos.and_then(|(x, y)| {
            let (x, y) = (x / scale, y / scale);
            ((8.0..240.0).contains(&x) && (44.0..152.0).contains(&y))
                .then_some(((y - 44.) / 36.) as usize)
        });
        if pos != last_position {
            if let Some(i) = hit {
                choice = i;
            }
            last_position = pos;
        }
        if window.is_key_pressed(Key::Down, KeyRepeat::Yes) {
            choice = (choice + 1) % 3;
        }
        if window.is_key_pressed(Key::Up, KeyRepeat::Yes) {
            choice = (choice + 2) % 3;
        }
        let now_down = window.get_mouse_down(MouseButton::Left);
        if now_down && !down {
            pressed = hit;
        }
        let clicked = !now_down && down && hit.is_some() && hit == pressed;
        if clicked {
            choice = hit.unwrap();
        }
        down = now_down;
        if clicked || window.is_key_pressed(Key::Enter, KeyRepeat::No) {
            match choice {
                0 => return Ok(Action::Open),
                2 => return Ok(Action::Quit),
                _ => {
                    let result = if enabled == Some(true) {
                        startup::unregister()
                    } else {
                        startup::register()
                    };
                    if let Err(e) = result {
                        crate::tray::error(&e);
                        heading = "Startup error";
                    } else {
                        enabled = startup::status().ok();
                        heading = "QUOTA WATCH";
                    }
                    let mut pipe = std::io::stdout().lock();
                    pipe.write_all(&[STARTUP_CHANGED])
                        .and_then(|_| pipe.flush())
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        let state = (choice, enabled, heading);
        if painted == Some(state) {
            window.update();
            continue;
        }
        painted = Some(state);
        surface.clear(bg);
        surface.stroke_rect(0.5, 0.5, WIDTH as f32 - 1., HEIGHT as f32 - 1., 1., accent);
        surface.text(
            16.,
            13.,
            heading,
            16.,
            if heading == "QUOTA WATCH" {
                Font::Brand
            } else {
                Font::Regular
            },
            fg,
        );
        surface.line(9., 38., WIDTH as f32 - 9., 38., 1., panel);
        let startup_label = if enabled == Some(true) {
            "Disable Windows startup"
        } else {
            "Start with Windows"
        };
        for (i, label) in ["Open Quota Watch", startup_label, "Quit Quota Watch"]
            .into_iter()
            .enumerate()
        {
            let y = 44. + 36. * i as f32;
            if i == choice {
                surface.fill_rect(8., y, WIDTH as f32 - 16., 34., panel);
                surface.fill_rect(8., y + 6., 2., 22., accent);
            }
            surface.text(18., y + 8., label, 15., Font::Regular, fg);
        }
        window
            .update_with_buffer(surface.buffer(), w as usize, h as usize)
            .map_err(|e| e.to_string())?;
    }
    Ok(Action::Dismiss)
}
