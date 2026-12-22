//! Thin native shell. All controls and live presentation are owned by the TUI.

use std::{
    cell::{Cell, RefCell},
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
    rc::Rc,
    sync::mpsc::Sender,
};

use gtk4::{gdk, gio, glib, pango, prelude::*};
use vte4::prelude::*;

use super::protocol::{CONTROL_FD, HostConnection};

pub(super) const DEFAULT_WIDTH: i32 = 960;
pub(super) const DEFAULT_HEIGHT: i32 = 660;

#[derive(Debug)]
pub(super) enum WindowAction {
    Quit,
    ForceQuit,
    CancelQuit,
    Restart,
    CorrectPosition,
    CancelCorrection,
    NotificationFailed(String),
    Exited { generation: u64, status: i32 },
    SpawnFailed { generation: u64, message: String },
}

pub(super) struct TerminalWindow {
    pub window: gtk4::ApplicationWindow,
    terminal: Rc<RefCell<vte4::Terminal>>,
    body: gtk4::Box,
    notice: gtk4::Box,
    notice_text: gtk4::Label,
    retry: gtk4::Button,
    generation: Rc<Cell<u64>>,
    actions: Sender<WindowAction>,
}

impl TerminalWindow {
    pub fn build(application: &gtk4::Application, actions: Sender<WindowAction>) -> Self {
        let provider = gtk4::CssProvider::new();
        provider.load_from_data(include_str!("terminal.css"));
        if let Some(display) = gdk::Display::default() {
            super::icons::register(&display);
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let window = gtk4::ApplicationWindow::builder()
            .application(application)
            .title("DeskEye")
            .icon_name(super::icons::APPLICATION_ID)
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class("deskeye");
        let titlebar = gtk4::HeaderBar::new();
        let title = gtk4::Label::new(Some("DeskEye"));
        title.add_css_class("brand");
        titlebar.set_title_widget(Some(&title));
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let notice = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        notice.add_css_class("notice");
        let notice_text = gtk4::Label::new(None);
        notice_text.set_wrap(true);
        notice_text.set_xalign(0.0);
        notice_text.set_hexpand(true);
        let retry = gtk4::Button::with_label("Reopen controls");
        let retry_sender = actions.clone();
        retry.connect_clicked(move |_| {
            let _ = retry_sender.send(WindowAction::Restart);
        });
        notice.append(&notice_text);
        notice.append(&retry);
        notice.set_visible(false);
        body.append(&notice);
        let terminal = Rc::new(RefCell::new(new_terminal(1.0)));
        body.append(&*terminal.borrow());
        window.set_child(Some(&body));

        let zoom = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        for (name, label, delta, accelerators) in [
            ("zoom-out", "−", -0.1, vec!["<Control>minus"]),
            ("zoom-reset", "100%", 0.0, vec!["<Control>0"]),
            ("zoom-in", "+", 0.1, vec!["<Control>plus", "<Control>equal"]),
        ] {
            let button = gtk4::Button::with_label(label);
            button.add_css_class("flat");
            button.add_css_class("deskeye-control");
            button.set_action_name(Some(&format!("app.{name}")));
            button.set_tooltip_text(Some(match name {
                "zoom-in" => "Larger text (Ctrl++)",
                "zoom-out" => "Smaller text (Ctrl+−)",
                _ => "Reset text size (Ctrl+0)",
            }));
            let action = gio::SimpleAction::new(name, None);
            let active = Rc::clone(&terminal);
            action.connect_activate(move |_, _| {
                let terminal = active.borrow();
                let scale = if delta == 0.0 {
                    1.0
                } else {
                    (terminal.font_scale() + delta).clamp(0.7, 1.6)
                };
                terminal.set_font_scale(scale);
                terminal.grab_focus();
            });
            application.add_action(&action);
            application.set_accels_for_action(&format!("app.{name}"), &accelerators);
            zoom.append(&button);
        }
        titlebar.pack_start(&zoom);
        let quit = gtk4::Button::with_label("Quit DeskEye");
        quit.add_css_class("flat");
        quit.add_css_class("deskeye-control");
        quit.set_action_name(Some("app.quit"));
        titlebar.pack_end(&quit);
        let action = gio::SimpleAction::new("quit", None);
        let quit_sender = actions.clone();
        action.connect_activate(move |_, _| {
            let _ = quit_sender.send(WindowAction::Quit);
        });
        application.add_action(&action);
        application.set_accels_for_action("app.quit", &["<Control><Shift>q"]);
        window.set_titlebar(Some(&titlebar));
        window.connect_close_request(|window| {
            window.set_visible(false);
            glib::Propagation::Stop
        });
        Self {
            window,
            terminal,
            body,
            notice,
            notice_text,
            retry,
            generation: Rc::new(Cell::new(0)),
            actions,
        }
    }

    pub fn start_helper(&self, executable: &Path, generation: u64) -> io::Result<HostConnection> {
        let (host, client) = UnixStream::pair()?;
        let connection = HostConnection::new(host)?;
        self.generation.set(generation);
        let scale = self.terminal.borrow().font_scale();
        let terminal = new_terminal(scale);
        self.body.remove(&*self.terminal.borrow());
        self.body.append(&terminal);
        *self.terminal.borrow_mut() = terminal.clone();
        let executable = executable
            .to_str()
            .ok_or_else(|| io::Error::other("DeskEye's executable path is not UTF-8"))?;
        let stderr = std::io::stderr().as_fd().try_clone_to_owned()?;
        let sender = self.actions.clone();
        let current = Rc::clone(&self.generation);
        terminal.connect_child_exited(move |_, status| {
            if current.get() == generation {
                let _ = sender.send(WindowAction::Exited { generation, status });
            }
        });
        let sender = self.actions.clone();
        // SAFETY: VTE takes ownership of both descriptors and maps them to
        // unused, distinct descriptors before exec. The post-fork callback is
        // empty; all Rust work happens in the exec'ed helper, not after fork.
        unsafe {
            terminal.spawn_with_fds_async(
                vte4::PtyFlags::DEFAULT,
                None,
                &[executable, "--desktop-client"],
                &["TERM=xterm-256color", "COLORTERM=truecolor"],
                vec![OwnedFd::from(client), stderr],
                &[CONTROL_FD, 4],
                glib::SpawnFlags::DEFAULT,
                || {},
                10_000,
                None::<&gio::Cancellable>,
                move |result| {
                    if let Err(error) = result {
                        let _ = sender.send(WindowAction::SpawnFailed {
                            generation,
                            message: error.to_string(),
                        });
                    }
                },
            );
        }
        terminal.grab_focus();
        Ok(connection)
    }

    pub fn present(&self) {
        self.window.present();
        self.terminal.borrow().grab_focus();
    }

    pub fn notice(&self, text: Option<&str>, retry: bool) {
        self.notice_text.set_text(text.unwrap_or_default());
        self.retry.set_visible(retry);
        self.notice.set_visible(text.is_some());
    }

    pub fn confirm_forced_quit(&self, sender: Sender<WindowAction>) {
        let dialog = gtk4::MessageDialog::builder()
            .transient_for(&self.window).modal(true)
            .message_type(gtk4::MessageType::Warning)
            .text("The controls are not responding")
            .secondary_text("Monitoring is still running. Quit DeskEye anyway? Unsaved edits in the controls may be lost.")
            .build();
        dialog.add_button("Keep monitoring", gtk4::ResponseType::Cancel);
        dialog.add_button("Quit DeskEye", gtk4::ResponseType::Accept);
        dialog.connect_response(move |dialog, response| {
            let _ = sender.send(if response == gtk4::ResponseType::Accept {
                WindowAction::ForceQuit
            } else {
                WindowAction::CancelQuit
            });
            dialog.close();
        });
        dialog.present();
    }

    pub fn confirm_correction(&self, sender: Sender<WindowAction>) {
        let dialog = gtk4::MessageDialog::builder()
            .transient_for(&self.window)
            .modal(true)
            .message_type(gtk4::MessageType::Question)
            .text("Correct the desk position?")
            .secondary_text("This switches sitting and standing and starts a new position timer.")
            .buttons(gtk4::ButtonsType::OkCancel)
            .build();
        dialog.connect_response(move |dialog, response| {
            let action = if response == gtk4::ResponseType::Ok {
                WindowAction::CorrectPosition
            } else {
                WindowAction::CancelCorrection
            };
            let _ = sender.send(action);
            dialog.close();
        });
        dialog.present();
    }

    #[cfg(test)]
    pub fn terminal(&self) -> vte4::Terminal {
        self.terminal.borrow().clone()
    }
}

fn new_terminal(scale: f64) -> vte4::Terminal {
    let terminal = vte4::Terminal::new();
    terminal.set_font(Some(&pango::FontDescription::from_string("monospace 10")));
    terminal.set_font_scale(scale);
    terminal.set_colors(
        Some(&gdk::RGBA::new(0.902, 0.929, 0.937, 1.0)),
        Some(&gdk::RGBA::new(0.063, 0.094, 0.118, 1.0)),
        &[],
    );
    terminal.set_allow_hyperlink(false);
    terminal.set_audible_bell(false);
    terminal.set_scrollback_lines(0);
    terminal.set_size(110, 34);
    terminal.set_hexpand(true);
    terminal.set_vexpand(true);
    terminal.set_margin_start(16);
    terminal.set_margin_end(16);
    terminal.set_margin_top(12);
    terminal.set_margin_bottom(12);
    terminal
}

#[cfg(test)]
mod tests {
    use super::super::protocol::{FromUi, ToUi};
    use super::*;
    use crate::{
        config::AppConfig,
        domain::DeskPosition,
        history::DailySummary,
        monitor::{
            CameraDiscovery, HistorySnapshot, MonitorState, RuntimeEvent, commands::RuntimeCommand,
        },
        osal::camera::CameraDevice,
    };
    use std::{
        sync::mpsc::{self, TryRecvError},
        time::{Duration, Instant},
    };

    struct Host {
        config: AppConfig,
        state: MonitorState,
        commands: Vec<RuntimeCommand>,
        hidden: bool,
        cancelled: bool,
        quit: bool,
    }

    impl Host {
        fn new() -> Self {
            let mut config = AppConfig::default();
            config.camera.device_index = Some(0);
            Self {
                config,
                state: MonitorState {
                    camera_index: Some(0),
                    camera_connected: true,
                    position: Some(DeskPosition::Standing),
                    position_since: Some(Instant::now()),
                    ..Default::default()
                },
                commands: Vec::new(),
                hidden: false,
                cancelled: false,
                quit: false,
            }
        }

        fn drive(&mut self, connection: &HostConnection, window: &TerminalWindow) {
            loop {
                match connection.try_recv() {
                    Ok(FromUi::Ready) => {
                        connection
                            .send(ToUi::Initialize {
                                config: self.config.clone(),
                                state: Box::new(self.state.clone()),
                                cameras: CameraDiscovery {
                                    devices: vec![CameraDevice {
                                        index: 0,
                                        name: Some("Test camera".into()),
                                    }],
                                    error: None,
                                },
                            })
                            .unwrap();
                    }
                    Ok(FromUi::Command(command)) => {
                        match &command {
                            RuntimeCommand::LoadHistory(selected) => {
                                let today = chrono::Local::now().date_naive();
                                let summary = |date| DailySummary {
                                    date,
                                    sitting_seconds: 3600,
                                    standing_seconds: 1800,
                                    sitting_sessions: 2,
                                    standing_sessions: 1,
                                };
                                connection
                                    .send(ToUi::Event(RuntimeEvent::HistoryLoaded(Ok(
                                        HistorySnapshot {
                                            today: summary(today),
                                            dates: vec![today, today - chrono::Days::new(1)],
                                            summaries: vec![
                                                summary(today),
                                                summary(today - chrono::Days::new(1)),
                                            ],
                                            achievements: Vec::new(),
                                            selected: Some(summary(selected.unwrap_or(today))),
                                        },
                                    ))))
                                    .unwrap();
                            }
                            RuntimeCommand::ApplyConfig { request_id, config } => {
                                self.config = config.clone();
                                connection
                                    .send(ToUi::Event(RuntimeEvent::ConfigurationApplied {
                                        request_id: *request_id,
                                        config: config.clone(),
                                    }))
                                    .unwrap();
                            }
                            _ => {}
                        }
                        self.commands.push(command);
                    }
                    Ok(FromUi::Hide) => {
                        self.hidden = true;
                        window.window.set_visible(false);
                    }
                    Ok(FromUi::CancelQuit) => self.cancelled = true,
                    Ok(FromUi::Quit) => self.quit = true,
                    Ok(_) => {}
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
        }
    }

    fn contents(window: &TerminalWindow) -> String {
        window
            .terminal()
            .text_format(vte4::Format::Text)
            .map(|text| text.to_string())
            .unwrap_or_default()
    }

    fn click_label(window: &TerminalWindow, label: &str) {
        let text = contents(window);
        let (row, line, start) = text
            .lines()
            .enumerate()
            .find_map(|(row, line)| line.find(label).map(|start| (row, line, start)))
            .unwrap_or_else(|| panic!("Missing control {label:?} in:\n{text}"));
        let column = line[..start].chars().count() + 1;
        let row = row + 1;
        window
            .terminal()
            .feed_child(format!("\x1b[<0;{column};{row}M\x1b[<0;{column};{row}m").as_bytes());
    }

    fn wait_for(
        connection: &HostConnection,
        window: &TerminalWindow,
        host: &mut Host,
        predicate: impl Fn(&Host, &str) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let context = glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
            host.drive(connection, window);
            let text = contents(window);
            if predicate(host, &text) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for embedded UI; contents:\n{text}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn capture(window: &TerminalWindow, name: &str) {
        let Ok(directory) = std::env::var("DESKEYE_SCREENSHOTS") else {
            return;
        };
        std::fs::create_dir_all(&directory).unwrap();
        // Let the frame clock consume VTE's most recent damage before capturing
        // its cached render node; the text model can update ahead of painting.
        let deadline = Instant::now() + Duration::from_millis(60);
        while Instant::now() < deadline {
            let context = glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let snapshot = gtk4::Snapshot::new();
        gtk4::WidgetPaintable::new(Some(&window.window)).snapshot(
            &snapshot,
            f64::from(window.window.width()),
            f64::from(window.window.height()),
        );
        let node = snapshot.to_node().unwrap();
        window
            .window
            .renderer()
            .unwrap()
            .render_texture(&node, None)
            .save_to_png(Path::new(&directory).join(name))
            .unwrap();
    }

    fn capture_titlebar_hovers(window: &TerminalWindow) {
        let mut widgets = vec![window.window.clone().upcast::<gtk4::Widget>()];
        let mut buttons = Vec::new();
        while let Some(widget) = widgets.pop() {
            if let Ok(button) = widget.clone().downcast::<gtk4::Button>() {
                buttons.push(button);
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                widgets.push(widget);
            }
        }
        assert_eq!(
            buttons
                .iter()
                .filter(|button| button.has_css_class("deskeye-control"))
                .count(),
            4
        );
        for class in ["minimize", "maximize", "close"] {
            let button = buttons
                .iter()
                .find(|button| button.has_css_class(class))
                .unwrap();
            assert!(!button.has_css_class("deskeye-control"));
            button.set_state_flags(gtk4::StateFlags::PRELIGHT, false);
            capture(window, &format!("00-hover-{class}.png"));
            button.set_state_flags(gtk4::StateFlags::ACTIVE, false);
            capture(window, &format!("00-pressed-{class}.png"));
            button.unset_state_flags(gtk4::StateFlags::PRELIGHT | gtk4::StateFlags::ACTIVE);
        }
    }

    #[test]
    fn titlebar_css_keeps_native_hover_backgrounds_on_the_image_only() {
        for block in include_str!("terminal.css").split('}') {
            let Some((selector, _)) = block.split_once('{') else {
                continue;
            };
            if selector.contains("button") {
                assert!(
                    selector.contains(".deskeye-control")
                        || (selector.contains("windowcontrols")
                            && selector.trim_end().ends_with("image")),
                    "unscoped titlebar rule overrides native window buttons: {selector}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires X11/Wayland and DESKEYE_TEST_BINARY pointing to a built deskeye executable"]
    fn embedded_process_uses_live_protocol_and_retains_state_across_hide_and_restart() {
        gtk4::init().unwrap();
        gtk4::Settings::default()
            .unwrap()
            .set_property("gtk-decoration-layout", "menu:minimize,maximize,close");
        let executable = std::env::var_os("DESKEYE_TEST_BINARY")
            .expect("set DESKEYE_TEST_BINARY to target/debug/deskeye");
        let app = gtk4::Application::new(
            Some("io.github.jermigra.DeskEye.LiveTest"),
            gio::ApplicationFlags::NON_UNIQUE,
        );
        app.register(None::<&gio::Cancellable>).unwrap();
        let (sender, events) = mpsc::channel();
        let window = TerminalWindow::build(&app, sender);
        assert_eq!(
            window.window.icon_name().as_deref(),
            Some(super::super::icons::APPLICATION_ID)
        );
        // The window icon must resolve from the executable's resources, not an
        // installed icon theme or an absolute path into the source checkout.
        let theme = gtk4::IconTheme::for_display(&WidgetExt::display(&window.window));
        let icon = theme.lookup_icon(
            super::super::icons::APPLICATION_ID,
            &[],
            32,
            1,
            gtk4::TextDirection::None,
            gtk4::IconLookupFlags::empty(),
        );
        assert!(
            icon.file()
                .unwrap()
                .uri()
                .starts_with("resource:///io/github/jermigra/DeskEye/icons/")
        );
        // The themed PNG pixels and SNI ARGB pixels agree exactly.
        for artwork in super::super::icons::Artwork::ALL {
            let pixbuf = gtk4::gdk_pixbuf::Pixbuf::from_resource_at_scale(
                &format!(
                    "/io/github/jermigra/DeskEye/icons/32x32/apps/{}.png",
                    artwork.icon_name()
                ),
                32,
                32,
                false,
            )
            .unwrap();
            let pixels = pixbuf.read_pixel_bytes();
            let argb = artwork
                .pixmaps()
                .into_iter()
                .find(|icon| icon.width == 32)
                .unwrap()
                .data;
            for y in 0..32 {
                for x in 0..32 {
                    let start = y * pixbuf.rowstride() as usize + x * 4;
                    let rgba = &pixels.as_ref()[start..start + 4];
                    assert_eq!(
                        &argb[(y * 32 + x) * 4..(y * 32 + x + 1) * 4],
                        &[rgba[3], rgba[0], rgba[1], rgba[2]]
                    );
                }
            }
        }
        let connection = window.start_helper(Path::new(&executable), 1).unwrap();
        let mut host = Host::new();
        window.present();
        wait_for(&connection, &window, &mut host, |_, text| {
            text.contains("30m")
                && text.contains("SESSION AVERAGES")
                && text
                    .lines()
                    .any(|line| line.split_whitespace().next() == Some("STANDING"))
        });
        assert!(!contents(&window).contains("LIVE STATUS"));
        capture_titlebar_hovers(&window);
        capture(&window, "01-dashboard.png");
        assert!(
            host.commands
                .iter()
                .all(|command| matches!(command, RuntimeCommand::LoadHistory(_)))
        );
        click_label(&window, "F2 History");
        wait_for(&connection, &window, &mut host, |_, text| {
            text.contains("RECENT DAYS")
        });
        capture(&window, "02-history.png");
        window.terminal().feed_child(b"\x1bOR"); // F3
        wait_for(&connection, &window, &mut host, |_, text| {
            text.contains("RECENT CAPTURES")
        });
        capture(&window, "03-diagnostics.png");
        window.terminal().feed_child(b"\x1bOS"); // F4
        wait_for(&connection, &window, &mut host, |_, text| {
            text.contains("Configuration")
        });
        capture(&window, "04-settings.png");
        window.terminal().feed_child(b"\x1b[B\r4");
        wait_for(&connection, &window, &mut host, |_, text| {
            text.contains("4_")
        });
        click_label(&window, "[Save]");
        wait_for(&connection, &window, &mut host, |host, text| {
            host.config.camera.processing_fps == 4 && text.contains("YOUR DESK")
        });
        window.terminal().feed_child(b"\x1bOS\x1b[B\r5");
        wait_for(&connection, &window, &mut host, |_, text| {
            text.contains("5_")
        });
        connection.send(ToUi::RequestQuit).unwrap();
        wait_for(&connection, &window, &mut host, |_, text| {
            text.contains("unsaved settings")
        });
        window.terminal().feed_child(b"c");
        wait_for(&connection, &window, &mut host, |host, text| {
            host.cancelled && text.contains("5_")
        });
        window.window.close();
        assert!(!window.window.is_visible());
        window.present();
        wait_for(&connection, &window, &mut host, |_, text| {
            text.contains("5_")
        });
        window.terminal().feed_child(b"q");
        wait_for(&connection, &window, &mut host, |host, _| host.hidden);
        assert!(!window.window.is_visible());
        assert_eq!(host.config.camera.processing_fps, 4);
        assert!(!host.commands.iter().any(|command| matches!(
            command,
            RuntimeCommand::Shutdown
                | RuntimeCommand::DiscoverCameras
                | RuntimeCommand::SetInitialPosition(_)
        )));

        // Simulate loss of the presentation. Its replacement must bootstrap
        // the running state without applying a camera or resetting position.
        connection.shutdown();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let context = glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
            if events
                .try_iter()
                .any(|event| matches!(event, WindowAction::Exited { generation: 1, .. }))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "UI helper did not exit after parent EOF"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        host.commands.clear();
        let replacement = window.start_helper(Path::new(&executable), 2).unwrap();
        window.present();
        wait_for(&replacement, &window, &mut host, |_, text| {
            text.lines()
                .any(|line| line.split_whitespace().next() == Some("STANDING"))
        });
        assert!(
            host.commands
                .iter()
                .all(|command| matches!(command, RuntimeCommand::LoadHistory(_)))
        );
        replacement.send(ToUi::RequestQuit).unwrap();
        wait_for(&replacement, &window, &mut host, |host, _| host.quit);
        replacement.shutdown();
        window.window.destroy();
        app.connect_activate(|application| application.quit());
        app.run_with_args(&["deskeye-live-test"]);
    }
}
