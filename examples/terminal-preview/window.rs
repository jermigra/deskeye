use std::{
    cell::{Cell, RefCell},
    io::{self, Read},
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    rc::Rc,
    time::Duration,
};

use gtk4::{gdk, gio, glib, pango, prelude::*};
use vte4::prelude::*;

use super::{CONTROL_FD, Options, capture};

pub(super) const DEFAULT_WIDTH: i32 = 960;
pub(super) const DEFAULT_HEIGHT: i32 = 660;

pub(super) struct PreviewWindow {
    pub window: gtk4::ApplicationWindow,
    pub terminal: vte4::Terminal,
    pub mouse_events: Cell<usize>,
    pub wheel_events: Cell<usize>,
    pub hide_events: Cell<usize>,
    pub child_pid: Cell<Option<glib::Pid>>,
    pub failure: RefCell<Option<String>>,
    control: RefCell<Option<UnixStream>>,
}

pub(super) fn run(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = &options.capture_dir {
        std::fs::create_dir_all(path)?;
    }
    let application = gtk4::Application::new(
        Some("io.github.jermigra.DeskEye.TerminalPreview"),
        if options.capture_dir.is_some() {
            gio::ApplicationFlags::NON_UNIQUE
        } else {
            gio::ApplicationFlags::empty()
        },
    );
    let state: Rc<RefCell<Option<Rc<PreviewWindow>>>> = Rc::new(RefCell::new(None));
    let active = Rc::clone(&state);
    let hold = Rc::new(RefCell::new(None));
    application.connect_activate(move |application| {
        if let Some(preview) = active.borrow().as_ref() {
            preview.window.present();
            preview.terminal.grab_focus();
            return;
        }
        *hold.borrow_mut() = Some(application.hold());
        match build(application, &options) {
            Ok(preview) => {
                if let Some(directory) = &options.capture_dir {
                    capture::install(application, &preview, directory.clone());
                }
                *active.borrow_mut() = Some(preview);
            }
            Err(error) => {
                eprintln!("could not start terminal preview: {error}");
                application.quit();
            }
        }
    });
    let state_for_shutdown = Rc::clone(&state);
    application.connect_shutdown(move |_| {
        if let Some(preview) = state_for_shutdown.borrow().as_ref()
            && let Some(control) = preview.control.borrow_mut().take()
        {
            // The helper detects EOF and restores its terminal within one poll.
            let _ = control.shutdown(Shutdown::Both);
        }
    });
    // Registration must happen before checking is_remote: run() unregisters on
    // return, so querying it afterwards cannot distinguish a successful reopen.
    application.register(None::<&gio::Cancellable>)?;
    if application.is_remote() {
        // run() forwards activation to the primary instance and unregisters
        // cleanly; this process intentionally never builds a local window.
        return if application.run_with_args(&["deskeye-terminal-preview"])
            == glib::ExitCode::SUCCESS
        {
            Ok(())
        } else {
            Err("Could not reopen the running terminal preview".into())
        };
    }
    application.run_with_args(&["deskeye-terminal-preview"]);
    let preview = state.borrow();
    let preview = preview
        .as_ref()
        .ok_or("The terminal preview did not initialize")?;
    if let Some(error) = preview.failure.borrow_mut().take() {
        return Err(error.into());
    }
    Ok(())
}

fn build(
    application: &gtk4::Application,
    options: &Options,
) -> Result<Rc<PreviewWindow>, Box<dyn std::error::Error>> {
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(include_str!("../../src/desktop/terminal.css"));
    gtk4::style_context_add_provider_for_display(
        &gdk::Display::default().ok_or("No graphical display available")?,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let window = gtk4::ApplicationWindow::builder()
        .application(application)
        .title("DeskEye · Terminal preview")
        .default_width(DEFAULT_WIDTH)
        .default_height(DEFAULT_HEIGHT)
        .build();
    window.add_css_class("deskeye");
    let titlebar = gtk4::HeaderBar::new();
    let title = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let brand = gtk4::Label::new(Some("DeskEye"));
    brand.add_css_class("brand");
    title.append(&brand);
    let badge = gtk4::Label::new(Some("Sample data"));
    badge.set_markup("<small>Sample data</small>");
    badge.set_valign(gtk4::Align::Center);
    title.append(&badge);
    titlebar.set_title_widget(Some(&title));

    let terminal = vte4::Terminal::new();
    terminal.set_font(Some(&pango::FontDescription::from_string("monospace 10")));
    terminal.set_colors(
        Some(&gdk::RGBA::new(0.902, 0.929, 0.937, 1.0)),
        Some(&gdk::RGBA::new(0.063, 0.094, 0.118, 1.0)),
        &[],
    );
    terminal.set_scrollback_lines(0);
    terminal.set_allow_hyperlink(false);
    terminal.set_audible_bell(false);
    terminal.set_hexpand(true);
    terminal.set_vexpand(true);
    terminal.set_size(110, 34);
    terminal.set_margin_top(12);
    terminal.set_margin_bottom(12);
    terminal.set_margin_start(16);
    terminal.set_margin_end(16);

    let zoom = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    for (text, delta, tooltip) in [
        ("−", -0.1, "Smaller text (Ctrl+−)"),
        ("100%", 0.0, "Reset text size (Ctrl+0)"),
        ("+", 0.1, "Larger text (Ctrl++)"),
    ] {
        let button = gtk4::Button::with_label(text);
        button.set_tooltip_text(Some(tooltip));
        button.add_css_class("flat");
        button.add_css_class("deskeye-control");
        if delta == 0.0 {
            let button = button.downgrade();
            terminal.connect_notify_local(Some("font-scale"), move |terminal, _| {
                if let Some(button) = button.upgrade() {
                    button.set_label(&format!("{:.0}%", terminal.font_scale() * 100.0));
                }
            });
        }
        let terminal = terminal.clone();
        button.connect_clicked(move |_| {
            change_zoom(&terminal, delta);
            terminal.grab_focus();
        });
        zoom.append(&button);
    }
    titlebar.pack_start(&zoom);
    let quit = gtk4::Button::with_label("Quit preview");
    quit.set_tooltip_text(Some(
        "End the preview (Ctrl+Shift+Q). Closing the window only hides it.",
    ));
    quit.add_css_class("flat");
    quit.add_css_class("deskeye-control");
    quit.set_action_name(Some("app.quit"));
    titlebar.pack_end(&quit);
    window.set_titlebar(Some(&titlebar));
    window.set_child(Some(&terminal));

    let action = gio::SimpleAction::new("quit", None);
    let app = application.clone();
    action.connect_activate(move |_, _| app.quit());
    application.add_action(&action);
    application.set_accels_for_action("app.quit", &["<Control><Shift>q"]);
    for (name, delta, accelerators) in [
        ("zoom-in", 0.1, vec!["<Control>plus", "<Control>equal"]),
        ("zoom-out", -0.1, vec!["<Control>minus"]),
        ("zoom-reset", 0.0, vec!["<Control>0"]),
    ] {
        let action = gio::SimpleAction::new(name, None);
        let terminal = terminal.clone();
        action.connect_activate(move |_, _| change_zoom(&terminal, delta));
        application.add_action(&action);
        application.set_accels_for_action(&format!("app.{name}"), &accelerators);
    }
    window.connect_close_request(|window| {
        window.set_visible(false);
        glib::Propagation::Stop
    });

    let (control, child_control) = UnixStream::pair()?;
    control.set_nonblocking(true)?;
    let preview = Rc::new(PreviewWindow {
        window,
        terminal,
        mouse_events: Cell::new(0),
        wheel_events: Cell::new(0),
        hide_events: Cell::new(0),
        child_pid: Cell::new(None),
        failure: RefCell::new(None),
        control: RefCell::new(Some(control)),
    });
    let executable = std::env::current_exe()?;
    let executable = executable
        .to_str()
        .ok_or("The preview executable path must be UTF-8")?;
    let mut args = vec![executable, "--child", "--control-fd", "3"];
    if options.standing {
        args.push("--standing");
    }
    let ready = Rc::clone(&preview);
    let app = application.clone();
    // SAFETY: VTE owns child_control and maps it to the single documented fd in
    // the exec'ed helper. The child-setup callback does nothing (no Rust work
    // after fork). No shell, command interpolation, or public socket is involved.
    unsafe {
        preview.terminal.spawn_with_fds_async(
            vte4::PtyFlags::DEFAULT,
            None,
            &args,
            &["TERM=xterm-256color", "COLORTERM=truecolor"],
            vec![OwnedFd::from(child_control)],
            &[CONTROL_FD],
            glib::SpawnFlags::DEFAULT,
            || {},
            10_000,
            None::<&gio::Cancellable>,
            move |result| match result {
                Ok(pid) => ready.child_pid.set(Some(pid)),
                Err(error) => {
                    *ready.failure.borrow_mut() =
                        Some(format!("Could not start preview helper: {error}"));
                    app.quit();
                }
            },
        );
    }
    let ended = Rc::clone(&preview);
    let app = application.clone();
    preview.terminal.connect_child_exited(move |_, status| {
        *ended.failure.borrow_mut() = Some(format!(
            "The preview helper exited unexpectedly (status {status})"
        ));
        app.quit();
    });
    let active = Rc::clone(&preview);
    let app = application.clone();
    glib::timeout_add_local(Duration::from_millis(30), move || {
        let mut bytes = [0; 128];
        let received = {
            let mut control = active.control.borrow_mut();
            let Some(control) = control.as_mut() else {
                return glib::ControlFlow::Break;
            };
            control.read(&mut bytes)
        };
        match received {
            Ok(0) => {
                *active.failure.borrow_mut() = Some("The preview helper disconnected".into());
                app.quit();
                return glib::ControlFlow::Break;
            }
            Ok(count) => {
                for command in &bytes[..count] {
                    match command {
                        b'h' => {
                            active.hide_events.set(active.hide_events.get() + 1);
                            active.window.set_visible(false);
                        }
                        b'm' => active.mouse_events.set(active.mouse_events.get() + 1),
                        b'w' => active.wheel_events.set(active.wheel_events.get() + 1),
                        b'q' => app.quit(),
                        _ => {}
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => {
                *active.failure.borrow_mut() =
                    Some(format!("Preview control connection failed: {error}"));
                app.quit();
                return glib::ControlFlow::Break;
            }
        }
        glib::ControlFlow::Continue
    });
    preview.window.present();
    preview.terminal.grab_focus();
    Ok(preview)
}

pub(super) fn change_zoom(terminal: &vte4::Terminal, delta: f64) {
    let scale = if delta == 0.0 {
        1.0
    } else {
        (terminal.font_scale() + delta).clamp(0.7, 1.6)
    };
    terminal.set_font_scale(scale);
}

impl PreviewWindow {
    pub fn text(&self) -> String {
        self.terminal
            .text_format(vte4::Format::Text)
            .map(|text| text.to_string())
            .unwrap_or_default()
    }
}
