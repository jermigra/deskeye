//! Opt-in rendered smoke check. Mouse reports travel through VTE's PTY and
//! Crossterm, rather than invoking the preview's action handlers directly.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use gtk4::{gdk::prelude::*, glib, prelude::*};
use vte4::prelude::*;

use super::window::{DEFAULT_HEIGHT, DEFAULT_WIDTH, PreviewWindow, change_zoom};

pub(super) fn install(
    application: &gtk4::Application,
    preview: &Rc<PreviewWindow>,
    directory: PathBuf,
) {
    let application = application.clone();
    let preview = Rc::clone(preview);
    let mut stage = 0;
    let mut since = Instant::now();
    let mut initial_position = "";
    let mut initial_pid = None;
    let mut original_char_width = 0;
    let mut first_observation = None;
    let mut selected_history = None;
    let mut initial_columns = 0;
    let captures = Cell::new(0);
    glib::timeout_add_local(Duration::from_millis(80), move || {
        let result = (|| -> Result<bool, Box<dyn std::error::Error>> {
            if since.elapsed() > Duration::from_secs(12) {
                let _ = snapshot(&preview.window, &directory.join("failure.png"));
                return Err(format!(
                    "Rendered smoke check timed out at stage {stage}; terminal contents:\n{}",
                    preview.text()
                )
                .into());
            }
            if since.elapsed() < Duration::from_millis(400) {
                return Ok(false);
            }
            let text = preview.text();
            let opposite = if initial_position == "SITTING" {
                "STANDING"
            } else {
                "SITTING"
            };
            let capture = |name| -> Result<(), Box<dyn std::error::Error>> {
                snapshot(&preview.window, &directory.join(name))?;
                captures.set(captures.get() + 1);
                Ok(())
            };
            match stage {
                0 if text.contains("YOUR DESK")
                    && (has_position(&text, "SITTING") || has_position(&text, "STANDING"))
                    && preview.child_pid.get().is_some() =>
                {
                    initial_position = if has_position(&text, "SITTING") {
                        "SITTING"
                    } else {
                        "STANDING"
                    };
                    initial_pid = preview.child_pid.get();
                    initial_columns = preview.terminal.column_count();
                    capture("01-dashboard.png")?;
                    preview.terminal.feed_child(b" ");
                }
                1 if has_position(&text, opposite) => {
                    capture("02-position-toggled.png")?;
                    click_label(&preview.terminal, &text, "F2 History")?;
                }
                2 if text.contains("RECENT DAYS") && preview.mouse_events.get() >= 1 => {
                    capture("03-history.png")?;
                    selected_history = history_row(&text);
                    preview.terminal.feed_child(b"\x1b[<65;20;12M");
                }
                3 if preview.wheel_events.get() >= 1
                    && selected_history.is_some()
                    && history_row(&text).is_some()
                    && history_row(&text) != selected_history =>
                {
                    capture("04-history-selected.png")?;
                    click_label(&preview.terminal, &text, "F4 Settings")?;
                }
                4 if text.contains("Configuration") && text.contains("Processing rate") => {
                    capture("05-settings.png")?;
                    preview.terminal.feed_child(b"\x1b[C");
                }
                5 if text.contains("Minimum directional motion") => {
                    capture("06-settings-detection.png")?;
                    preview.terminal.feed_child(b"\r5");
                }
                6 if text.contains("5_") => {
                    click_label(&preview.terminal, &text, "[Save]")?;
                }
                7 if text.contains("YOUR DESK") => {
                    click_label(&preview.terminal, &text, "F4 Settings")?;
                }
                8 if text.contains("Configuration") && text.contains("Processing rate") => {
                    preview.terminal.feed_child(b"\x1b[C");
                    return Ok(false);
                }
                8 if text.contains("Configuration") && text.contains("5 seconds") => {
                    capture("07-settings-saved.png")?;
                    click_label(&preview.terminal, &text, "F3 Diagnostics")?;
                }
                9 if text.contains("RECENT CAPTURES") && !text.contains("CAPTURE HEALTH") => {
                    capture("08-diagnostics.png")?;
                    preview.terminal.feed_child(b"i");
                }
                10 if text.contains("CAPTURE HEALTH") => {
                    capture("09-diagnostics-details.png")?;
                    first_observation = observation_row(&text);
                    preview.terminal.feed_child(b"\x1b[<65;20;12M");
                }
                11 if preview.wheel_events.get() >= 2
                    && first_observation.is_some()
                    && observation_row(&text).is_some()
                    && observation_row(&text) != first_observation =>
                {
                    capture("10-diagnostics-scrolled.png")?;
                    original_char_width = preview.terminal.char_width();
                    application.activate_action("zoom-in", None);
                }
                12 if preview.terminal.char_width() > original_char_width => {
                    capture("11-zoomed.png")?;
                    change_zoom(&preview.terminal, 0.0);
                    let compact_columns = initial_columns.saturating_sub(24).max(40);
                    let compact_width = i32::try_from(compact_columns * original_char_width)? + 32;
                    preview.window.set_default_size(compact_width, 540);
                }
                13 if preview.terminal.font_scale() == 1.0
                    && preview.terminal.char_width() == original_char_width
                    && preview.terminal.column_count() < initial_columns
                    && preview.terminal.column_count() > 30 =>
                {
                    click_label(&preview.terminal, &text, "F1 Dashboard")?;
                }
                14 if text.contains("YOUR DESK") && preview.mouse_events.get() >= 6 => {
                    preview.terminal.feed_child(b" ");
                }
                15 if has_position(&text, initial_position) && preview.mouse_events.get() >= 6 => {
                    capture("12-compact.png")?;
                    preview.terminal.feed_child(b"q");
                }
                16 if !preview.window.is_visible() && preview.hide_events.get() == 1 => {
                    preview.window.present();
                }
                17 if preview.window.is_visible() => {
                    preview.terminal.feed_child(b"\x03");
                }
                18 if !preview.window.is_visible() && preview.hide_events.get() == 2 => {
                    preview.window.present();
                    preview.window.close();
                    if preview.window.is_visible() {
                        return Err("Window close did not hide the preview".into());
                    }
                    preview.window.present();
                    preview
                        .window
                        .set_default_size(DEFAULT_WIDTH, DEFAULT_HEIGHT);
                }
                19 if preview.window.is_visible()
                    && preview.terminal.column_count() >= initial_columns.saturating_sub(1)
                    && has_position(&text, initial_position) =>
                {
                    if preview.child_pid.get() != initial_pid {
                        return Err("Hide/reopen replaced the TUI helper".into());
                    }
                    capture("13-reopened.png")?;
                    let report = format!(
                        "PASS: real dashboard, history, settings, and diagnostics rendered in GTK/VTE\nPASS: {} terminal mouse clicks and {} wheel event(s) received through PTY\nPASS: history selection, settings tabs, mouse Save during numeric entry, diagnostics detail toggle and scrolling\nPASS: controls after resize; compact layout; font zoom/reset\nPASS: q, Ctrl+C, and window close hide; reopen retains helper and sample position\n{} PNG screenshots captured\nScope: sample data only; real X11/Wayland panel acceptance not covered\n",
                        preview.mouse_events.get(),
                        preview.wheel_events.get(),
                        captures.get(),
                    );
                    std::fs::write(directory.join("validation.txt"), &report)?;
                    println!("{report}");
                    return Ok(true);
                }
                _ => return Ok(false),
            }
            stage += 1;
            since = Instant::now();
            Ok(false)
        })();
        match result {
            Ok(false) => glib::ControlFlow::Continue,
            Ok(true) => {
                application.quit();
                glib::ControlFlow::Break
            }
            Err(error) => {
                let _ =
                    std::fs::write(directory.join("validation.txt"), format!("FAIL: {error}\n"));
                *preview.failure.borrow_mut() = Some(error.to_string());
                application.quit();
                glib::ControlFlow::Break
            }
        }
    });
}

fn has_position(text: &str, position: &str) -> bool {
    // "DAILY STANDING GOAL" is present even while sitting. Require the actual
    // posture line, whose first word is the uppercase position.
    text.lines()
        .any(|line| line.split_whitespace().next() == Some(position))
}

fn observation_row(text: &str) -> Option<String> {
    text.lines()
        .find(|line| line.split_whitespace().nth(1) == Some("Stable"))
        .map(str::to_owned)
}

fn history_row(text: &str) -> Option<String> {
    text.lines()
        .find(|line| line.trim_start().starts_with('›'))
        .map(str::to_owned)
}

fn click_label(
    terminal: &vte4::Terminal,
    text: &str,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let (row, line, start) = text
        .lines()
        .enumerate()
        .find_map(|(row, line)| line.find(label).map(|start| (row, line, start)))
        .ok_or("Requested control label is not rendered")?;
    let column = line[..start].chars().count() + 1;
    let row = row + 1;
    if row > usize::try_from(terminal.row_count())? {
        return Err("Requested control is outside the viewport".into());
    }
    terminal.feed_child(format!("\x1b[<0;{column};{row}M\x1b[<0;{column};{row}m").as_bytes());
    Ok(())
}

fn snapshot(
    window: &gtk4::ApplicationWindow,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let snapshot = gtk4::Snapshot::new();
    let paintable = gtk4::WidgetPaintable::new(Some(window));
    paintable.snapshot(
        &snapshot,
        f64::from(window.width()),
        f64::from(window.height()),
    );
    let node = snapshot
        .to_node()
        .ok_or("The mapped window produced no render node")?;
    let renderer = window
        .renderer()
        .ok_or("The mapped window has no renderer")?;
    let texture = renderer.render_texture(&node, None);
    texture.save_to_png(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posture_check_cannot_mistake_goal_heading_for_standing() {
        let sitting =
            "YOUR DESK\nSITTING                  26 MIN\nDAILY STANDING GOAL\nStanding 48m";
        assert!(has_position(sitting, "SITTING"));
        assert!(!has_position(sitting, "STANDING"));
        assert!(has_position("  STANDING         26 MIN", "STANDING"));
    }
}
