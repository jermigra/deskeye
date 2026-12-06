#[path = "support/diagnostics_fixtures.rs"]
mod diagnostics_fixtures;

use std::{io, time::Duration};

use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use deskeye::ui::diagnostics::{self, RenderOptions};
use ratatui::{Terminal, backend::CrosstermBackend};

struct PreviewTerminal;

impl PreviewTerminal {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        if let Err(error) = execute!(io::stdout(), EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        Ok(Self)
    }
}

impl Drop for PreviewTerminal {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

fn main() -> io::Result<()> {
    let fixtures = diagnostics_fixtures::all();
    let _session = PreviewTerminal::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut selected = 0;

    loop {
        let fixture = &fixtures[selected];
        let footer = format!("{} · ←/→ browse · q quit", fixture.name);
        terminal.draw(|frame| {
            diagnostics::render(
                frame,
                frame.area(),
                &fixture.state,
                RenderOptions {
                    display_time: fixture.display_time,
                    frozen: fixture.frozen,
                    details: false,
                    scroll: 0,
                    motion_target: Duration::from_secs(4),
                    stable_target: Duration::from_secs(3),
                    footer_hint: Some(&footer),
                },
            );
        })?;

        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => break,
            KeyCode::Right | KeyCode::Down => selected = (selected + 1) % fixtures.len(),
            KeyCode::Left | KeyCode::Up => {
                selected = selected.checked_sub(1).unwrap_or(fixtures.len() - 1);
            }
            _ => {}
        }
    }
    Ok(())
}
