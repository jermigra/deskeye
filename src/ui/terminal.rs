//! Standalone runtime ownership and terminal-mode restoration. Presentation
//! controllers never own the monitor or change the terminal's operating mode.

use std::{
    io,
    sync::mpsc::{self, TryRecvError},
    time::Duration,
};

use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};

use super::{
    CommandClient,
    interactions::{Effect, LiveUi, UiHost},
};
use crate::{
    config::AppConfig,
    monitor::{MonitorService, RuntimeEvent, commands::RuntimeCommand},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum TerminalPresentation {
    Keyboard,
    Interactive,
}

pub fn run(runtime: MonitorService, config: AppConfig) -> io::Result<()> {
    run_with_presentation(runtime, config, TerminalPresentation::Keyboard)
}

pub fn run_with_mouse(runtime: MonitorService, config: AppConfig, mouse: bool) -> io::Result<()> {
    let presentation = if mouse {
        TerminalPresentation::Interactive
    } else {
        TerminalPresentation::Keyboard
    };
    run_with_presentation(runtime, config, presentation)
}

fn run_with_presentation(
    mut runtime: MonitorService,
    config: AppConfig,
    presentation: TerminalPresentation,
) -> io::Result<()> {
    let mut terminal = TerminalSession::enter_with_mouse(matches!(
        presentation,
        TerminalPresentation::Interactive
    ))?;
    let commands = CommandClient(runtime.command_sender());
    let mut ui = LiveUi::new(config, UiHost::Standalone);
    let result = run_loop(&runtime, &commands, &mut terminal, &mut ui, presentation);
    runtime.stop();
    result
}

fn run_loop(
    runtime: &MonitorService,
    commands: &CommandClient,
    terminal: &mut TerminalSession,
    ui: &mut LiveUi,
    presentation: TerminalPresentation,
) -> io::Result<()> {
    runtime
        .send(RuntimeCommand::DiscoverCameras)
        .map_err(|_| io::Error::other("monitor runtime terminated unexpectedly"))?;
    ui.app.request_history(commands);
    let (notification_errors, received_errors) = mpsc::channel();
    let mut should_exit = false;
    while !should_exit {
        while let Some(event) = next_runtime_event(runtime.try_recv())? {
            if let RuntimeEvent::ReminderNotificationRequested {
                reminder_id,
                snooze_minutes,
            } = event
            {
                let errors = notification_errors.clone();
                if let Err(error) = crate::notifications::show_sitting_reminder(
                    commands.command_sender(),
                    reminder_id,
                    snooze_minutes,
                    Box::new(move |error| {
                        let _ = errors.send(error);
                    }),
                ) {
                    ui.app.notification_failed(error);
                }
            } else {
                ui.runtime_event(event, commands);
            }
            if drain_exit_effects(ui) {
                should_exit = true;
                break;
            }
        }
        if should_exit {
            break;
        }
        for error in received_errors.try_iter() {
            ui.app.notification_failed(error);
        }
        ui.tick(commands);
        terminal.terminal.draw(|frame| match presentation {
            TerminalPresentation::Keyboard => ui.app.render(frame),
            TerminalPresentation::Interactive => ui.render(frame, frame.area()),
        })?;
        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => ui.key(key, commands),
                Event::Mouse(event) if presentation == TerminalPresentation::Interactive => {
                    ui.mouse(event, commands)
                }
                Event::Resize(_, _) => ui.invalidate_hits(),
                _ => {}
            }
        }
        should_exit = drain_exit_effects(ui);
    }
    Ok(())
}

fn drain_exit_effects(ui: &mut LiveUi) -> bool {
    let mut should_exit = false;
    while let Some(effect) = ui.effects.pop_front() {
        should_exit |= matches!(effect, Effect::Quit | Effect::Hide);
    }
    should_exit
}

fn next_runtime_event(
    received: Result<RuntimeEvent, TryRecvError>,
) -> io::Result<Option<RuntimeEvent>> {
    match received {
        Ok(event) => Ok(Some(event)),
        Err(TryRecvError::Empty) => Ok(None),
        Err(TryRecvError::Disconnected) => {
            Err(io::Error::other("monitor runtime terminated unexpectedly"))
        }
    }
}

pub(super) struct TerminalSession {
    pub(super) terminal: Terminal<CrosstermBackend<io::Stdout>>,
    mouse: bool,
}

impl TerminalSession {
    pub(super) fn enter_with_mouse(mouse: bool) -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        if mouse && let Err(error) = execute!(stdout, EnableMouseCapture) {
            let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
            let _ = disable_raw_mode();
            return Err(error);
        }
        let terminal = match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => terminal,
            Err(error) => {
                if mouse {
                    let _ = execute!(io::stdout(), DisableMouseCapture);
                }
                let _ = execute!(io::stdout(), LeaveAlternateScreen);
                let _ = disable_raw_mode();
                return Err(error);
            }
        };
        Ok(Self { terminal, mouse })
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        if self.mouse {
            let _ = execute!(self.terminal.backend_mut(), DisableMouseCapture);
        }
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unexpected_runtime_termination_is_reported_as_an_io_failure() {
        let error = next_runtime_event(Err(TryRecvError::Disconnected)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(error.to_string(), "monitor runtime terminated unexpectedly");
    }
}
