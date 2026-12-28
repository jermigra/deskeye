# DeskEye technical reference

[Back to the README](../README.md)

DeskEye detects desk movement from camera frames processed locally in memory.
It does not save the frames.

## How monitoring works

Choose a camera and set the desk's current position on first launch. DeskEye
checks the scene at 2 FPS by default. By default, a position change requires at
least four seconds of vertical motion followed by three seconds of confirmation.
Confirmation can come from continued motion in the same direction or from
stability. The camera should be upright and move with the desk: downward image
motion means the desk is rising. Short adjustments may be ignored; use the
**Correct position** control if needed. These timing thresholds can be changed in
settings.

Weak visual evidence does not count toward a transition. Longer gaps or camera
interruptions cancel it; camera monitoring reconnects automatically. Diagnostics
show the evidence DeskEye used. Keyboard and pointer inactivity tracking uses
the X11 Screen Saver API in Linux X11 sessions, Mutter's D-Bus idle monitor on
GNOME Wayland, the `ext-idle-notify-v1` protocol on compatible Wayland compositors
such as KDE Plasma and many wlroots-based desktops, the window server's idle
time on macOS, or the current Windows login session's keyboard and pointer input
on Windows. After five idle minutes, the activity timer pauses and resets. Desk
monitoring continues if activity detection is unavailable.

On macOS, cameras are listed by name. The first time DeskEye opens one, macOS
asks whether your terminal app may use the camera; if access was denied, allow
the terminal app in System Settings > Privacy & Security > Camera.
On Windows 11, allow desktop apps to access the camera in Settings > Privacy &
security > Camera. Organization policy may also restrict camera access.

## Run

By default, DeskEye runs in the terminal on Linux and macOS:

```sh
cargo run --locked --bin deskeye
```

To build or run the Linux desktop app, opt in to its feature:

```sh
cargo run --locked --features linux-desktop --bin deskeye
```

The desktop app opens a compact embedded-terminal window and panel menu. Closing
the window, `q`, or Ctrl+C hides controls, leaving monitoring and reminders
running. Choose **Quit DeskEye** in the header, Ctrl+Shift+Q, or **Quit** in the
tray menu to stop DeskEye. Unsaved settings can be saved, discarded, or kept by
cancelling Quit. In a desktop build, add `--tui` to run the terminal interface
explicitly:

```sh
cargo run --locked --features linux-desktop --bin deskeye -- --tui
```

Add `--mouse` to opt into mouse capture in the standalone terminal. The embedded
interface always enables mouse controls.

An optional explicit configuration path can be supplied in either mode:

```sh
cargo run --locked --bin deskeye -- --config /path/to/config.toml
```

The tray icon and **Open DeskEye** menu item reopen the controls. The menu also
opens History, Diagnostics, and Settings directly, and offers a confirmed
position correction. The reusable window shows daily activity, today's average
sitting and standing session lengths, standing-goal progress, camera and motion
diagnostics, and editable settings.
History browses recent days and clears only after confirmation. Settings are
validated and saved when you choose **Save**; changing cameras asks you to set
the desk position again. Vanilla GNOME may require a StatusNotifier indicator
extension for panel icons; when no indicator host is available, use the
applications launcher to reopen DeskEye.

Click the bottom navigation or press F1–F4 for Dashboard, History, Diagnostics,
and Settings. A non-clickable blank row separates navigation from page actions.
From Dashboard, `h`, `c`, and `d` also open those views; `f` corrects
the position. The wheel scrolls history and diagnostics. In Diagnostics, `i`
toggles technical details and `p` freezes the display.
In Settings, click tabs and fields, use the −/+ controls,
or press Enter to type a value. Header controls and Ctrl++/Ctrl+−/Ctrl+0 adjust
the embedded text size. In the standalone terminal, `q` or Ctrl+C exits;
Escape returns from a secondary view or exits from Dashboard/setup.

Settings include an optional sitting reminder. When it triggers, DeskEye sends a
desktop notification and shows the active reminder in its tray and window status.
The terminal interface also shows it on screen. On Linux, snoozing from the
notification delays the next notification, not the active reminder status;
macOS notifications have no Snooze action. Windows desktop notifications are
not included; reminders appear in the terminal.

## Local activity history

History is stored in a local SQLite database. Linux and macOS use
`$XDG_DATA_HOME/deskeye/history.sqlite3`, or
`~/.local/share/deskeye/history.sqlite3` when unset; Windows uses
`%LOCALAPPDATA%\DeskEye\history.sqlite3`. It records desk position
and timestamps, plus achieved daily standing goals with their target and time.
DeskEye does not detect a person's posture; totals pause when monitoring or
activity tracking is unavailable and exclude time while the app is closed or the
computer is suspended. History stays until cleared in the app. Configuration is
stored separately: Linux and macOS use
`$XDG_CONFIG_HOME/deskeye/config.toml`, falling back to
`~/.config/deskeye/config.toml`; Windows uses
`%LOCALAPPDATA%\DeskEye\config.toml`.

## Configuration

The default location is `$XDG_CONFIG_HOME/deskeye/config.toml`, falling back to
`~/.config/deskeye/config.toml` on Linux and macOS, and
`%LOCALAPPDATA%\DeskEye\config.toml` on Windows. Missing values use defaults.
The schema is new and versioned; legacy configuration files are rejected rather
than migrated or overwritten. The application writes configuration atomically.

Example:

```toml
version = 1

[camera]
device_index = 0
processing_fps = 2

[detection]
minimum_motion_duration = 4
stability_duration = 3

[activity]
poll_interval = 1
inactivity_timeout = 300

[user]
sitting_reminder_minutes = 45
sitting_reminder_snooze_minutes = 10
daily_standing_goal_minutes = 60

```

Durations are in seconds. Valid processing rates are 1–10 FPS; minimum motion is
1–60 seconds, stability is 1–30 seconds, activity polling is 1–60 seconds, and
the inactivity timeout is 1–86,400 seconds. Unknown keys and invalid values are
reported as errors.
The sitting reminder interval can be set to `0` (Off) or 1–1440 minutes; the
snooze duration must be 1–1440 minutes.

## Sharing a camera

See the [Linux camera-sharing guide](camera-sharing.md) for setting up and
running the optional relay. On macOS, several apps can use a camera at the same
time, so no relay is needed.

## Development

With Nix installed, enter the development environment:

```sh
nix develop
```

Run the project checks with:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets --features linux-desktop -- -D warnings
cargo test --locked --workspace --all-targets --features linux-desktop
bash tests/share-camera.sh
```

Linux builds are terminal-only by default; enable the optional `linux-desktop`
feature for the desktop window and tray. The desktop application coordinates the
window, tray, notifications, and `MonitorService`; the service's background
worker owns camera monitoring, activity tracking, and history. Its terminal UI
child exchanges bounded messages over a private inherited Unix socket pair;
hiding controls does not stop the application, and failed controls can be
reopened without resetting monitoring. Outside Nix, desktop builds require
GTK4 and GTK4 VTE development files (`libgtk-4-dev` and
`libvte-2.91-gtk4-dev` on Ubuntu 24.04); terminal-only builds do not.

Tray and application icons use the terminal's pixel artwork, with a cropped
character and desk eye on the dark app tile. Their SVG masters are in
`assets/icons/source` and are packaged directly; preserve the crisp pixel edges
and regenerate the PNGs with
`nix shell nixpkgs#resvg -c python3 scripts/generate-icons.py`.
Only 16, 22, 24, 32, and 48-pixel tray PNGs and a 128-pixel application fallback
are generated. Unknown position uses the application icon, and warnings remain
text rather than separate artwork.
Linux desktop builds use
`glib-compile-resources` (provided by the GTK/GLib development tools) to embed the
icons for source launches as well as installed builds.

An isolated sample-data preview of the embedded interface remains available:

```sh
nix develop -c cargo run --locked --features linux-desktop --example terminal-preview
```

It uses the production UI controller, input mapping, and renderers with an
in-memory sample backend in a compact window. It does not open a camera, write
settings/history, start a monitor, or replace the
normal app. Click the bottom navigation or use F1–F4 to switch screens. Space
switches the sample desk position outside Settings. The wheel scrolls history
and diagnostics; Diagnostics starts with technical details hidden (`i` toggles
details, `p` freezes). In Settings, click tabs and fields, use the −/+ controls,
or press Enter to type a value. Save and Cancel affect sample state only.
The header controls and Ctrl++/Ctrl+−/Ctrl+0 change the font size. Closing the window, `q`,
or Ctrl+C hides it; rerun the command to reopen the same preview. **Quit preview**
or Ctrl+Shift+Q ends it. Quit any older preview before running a rebuilt one.
With a graphical session, append `-- --capture-dir target/terminal-preview` to
run the rendered smoke check and save screenshots. This checks terminal mouse
reports through the PTY, not real panel-host behavior.
CI runs this smoke check and the live helper hide/restart integration test under
Xvfb and an isolated D-Bus session; package variants are installed in separate
clean Ubuntu containers.

The camera-sharing tests use mocked tools, so they need no camera or kernel
module. You can also lint the scripts with ShellCheck.

Replay a local video without a camera or graphical session:

```sh
cargo run --locked -p deskeye-replay -- \
  --video tests/fixtures/public/synthetic/medium-semi-close.mp4 \
  --initial-position sitting
```

For repeatable checks, pass a TOML scenario with `--scenario`, for example
`--scenario tests/fixtures/public/synthetic/medium-semi-close.toml --processing-fps 2`
instead of `--video` and `--initial-position`. Nine three-minute synthetic videos
cross three background feature levels with three person distances; each includes
a round trip and independent foreground activity, supporting replay at 1–4 FPS.
Keep personal recordings and reports in ignored `tests/fixtures/local/`. These
controlled scenarios do not model every real-world camera condition; real-camera
behavior still needs testing on a Linux or macOS host with a camera.

## License

DeskEye is licensed under the [MIT License](../LICENSE).
