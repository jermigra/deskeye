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
motion means the desk is rising. Short adjustments may be ignored; use `f` to
correct the position if needed. These timing thresholds can be changed in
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

```sh
cargo run --locked --bin deskeye
```

An optional explicit configuration path can be supplied:

```sh
cargo run --locked --bin deskeye -- --config /path/to/config.toml
```

The dashboard shows motion, desk position, elapsed time, and today's activity.
Press `h` for history, `c` for settings, `d` for diagnostics, `f` to correct the
position, or `q`, Escape, or Ctrl+C to quit. History browses recent days; `x`
clears saved history after confirmation. Diagnostics show camera health and
recent motion evidence. Monitoring continues while settings are open; save
changes to apply them. Changing cameras asks you to set the desk position again.

Settings include an optional sitting reminder. When it triggers, DeskEye shows
an on-screen reminder and can send a desktop notification. On Linux, snoozing
from the notification delays the next notification, not the on-screen reminder;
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
bash tests/share-camera.sh
```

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
