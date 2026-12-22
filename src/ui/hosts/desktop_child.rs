//! Inherited-socket terminal helper. This module never creates monitor,
//! persistence, camera, notification, or GTK resources.
use std::{
    io,
    os::unix::net::UnixStream,
    sync::mpsc::{self, TryRecvError},
    time::Duration,
};

use crossterm::event::{self, Event, KeyEventKind};
use ratatui::widgets::Paragraph;

use super::session::TerminalSession;
use crate::{
    desktop::protocol::{FromUi, ToUi, UiConnection},
    monitor::RuntimeEvent,
    ui::app::{
        CommandClient,
        interactions::{Effect, LiveUi, UiHost},
    },
};

pub(crate) fn run_embedded(stream: UnixStream) -> io::Result<()> {
    let connection = UiConnection::new(stream)?;
    // The guard is created before Ready: every failure/EOF path restores both
    // mouse capture and terminal mode, including during initialization.
    let result = (|| {
        let mut terminal = TerminalSession::enter_with_mouse(true)?;
        connection.send(FromUi::Ready)?;
        let (sender, received) = mpsc::channel();
        let commands = CommandClient::new(sender);
        let mut ui: Option<LiveUi> = None;
        let mut requested_page = None;
        let mut warning = None;
        let mut requested_quit = false;
        loop {
            loop {
                match connection.try_recv() {
                    Ok(ToUi::Initialize {
                        config,
                        state,
                        cameras,
                    }) => {
                        // Initialize is a bootstrap only. An already initialized
                        // session retains its drafts if the host resynchronizes.
                        if let Some(ui) = &mut ui {
                            ui.configuration(config);
                            ui.runtime_event(RuntimeEvent::StateChanged(state), &commands);
                        } else {
                            let mut controller = LiveUi::new(config.clone(), UiHost::Embedded);
                            if let Some(page) = requested_page.take() {
                                controller.open_page(page, &commands);
                            }
                            controller.initialize(config, *state, cameras, &commands);
                            controller.warning(warning.take());
                            if requested_quit {
                                controller.request_quit();
                            }
                            ui = Some(controller);
                        }
                    }
                    Ok(ToUi::Event(event)) => {
                        if let Some(ui) = &mut ui {
                            ui.runtime_event(event, &commands);
                        }
                    }
                    Ok(ToUi::Configuration(config)) => {
                        if let Some(ui) = &mut ui {
                            ui.configuration(config);
                        }
                    }
                    Ok(ToUi::OpenPage(requested)) => {
                        if let Some(ui) = &mut ui {
                            ui.open_page(requested, &commands);
                        } else {
                            requested_page = Some(requested);
                        }
                    }
                    Ok(ToUi::RequestQuit) => {
                        if let Some(ui) = &mut ui {
                            ui.request_quit();
                        } else {
                            requested_quit = true;
                        }
                    }
                    Ok(ToUi::Warning(message)) => {
                        if let Some(ui) = &mut ui {
                            ui.warning(message);
                        } else {
                            warning = message;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    // Parent closed the private channel. Dropping the guard is
                    // sufficient; in particular, do not send Shutdown.
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if let Some(ui) = &mut ui {
                ui.tick(&commands);
                for command in received.try_iter() {
                    if let Err(error) = connection.send(FromUi::Command(command)) {
                        ui.transport_failure(format!("Could not send command: {error}"));
                        // A bounded writer may reject a command without closing
                        // the channel. Surface that failure and unlock the draft.
                        if matches!(
                            error.kind(),
                            io::ErrorKind::BrokenPipe
                                | io::ErrorKind::ConnectionReset
                                | io::ErrorKind::NotConnected
                        ) {
                            return Ok(());
                        }
                    }
                }
                while let Some(effect) = ui.effects.pop_front() {
                    let message = match effect {
                        Effect::Hide => FromUi::Hide,
                        Effect::Quit => FromUi::Quit,
                        Effect::QuitPending => FromUi::QuitPending,
                        Effect::CancelQuit => FromUi::CancelQuit,
                    };
                    if let Err(error) = connection.send(message) {
                        ui.transport_failure(format!("Could not contact desktop: {error}"));
                    }
                }
                terminal
                    .terminal
                    .draw(|frame| ui.render(frame, frame.area()))?;
            } else {
                terminal.terminal.draw(|frame| {
                    frame.render_widget(Paragraph::new("Connecting to DeskEye…"), frame.area())
                })?;
            }
            if event::poll(Duration::from_millis(50))? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        if let Some(ui) = &mut ui {
                            ui.key(key, &commands);
                        }
                    }
                    Event::Mouse(mouse) => {
                        if let Some(ui) = &mut ui {
                            ui.mouse(mouse, &commands);
                        }
                    }
                    Event::Resize(_, _) => {
                        if let Some(ui) = &mut ui {
                            ui.invalidate_hits();
                        }
                    }
                    _ => {}
                }
            }
        }
    })();
    connection.shutdown();
    result
}
