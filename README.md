# DeskEye

<p align="center">
  <img src="assets/logo.svg" alt="Standing Desk Monitor" width="250">
</p>

DeskEye is a terminal application that estimates whether a sit/stand desk is
sitting or standing. It continuously analyzes frames from a desk-mounted camera
using local sparse optical flow with a spatial-consensus phase-correlation
fallback for larger shifts between low-rate frames. Frames remain in memory and
are never saved.

## How monitoring works

At startup, choose a camera if one has not already been saved, then identify the
desk's current position. DeskEye uses that answer as its initial state; it does
not capture or retain position reference images.

By default, the camera is processed at 2 FPS. A transition is recognized after
at least four seconds of consistent vertical scene motion, followed by three
seconds of stable observations. With the expected upright, desk-mounted camera,
downward image motion means the desk is rising (standing), and upward image
motion means it is lowering (sitting). These time thresholds are configurable.
Short adjustments are intentionally ignored, though motion duration is a
heuristic: a slow small adjustment can look like a full transition. Press `f`
to correct the displayed position if needed.

Insufficient visual evidence does not count toward motion. Brief uncertain gaps
of up to two seconds bridge the stability timer to prevent intermittent weak
frames from making confirmation take much longer; longer gaps discard the
in-progress transition. Camera interruptions discard a transition and monitoring
reconnects automatically. Capture diagnostics report frame
receipt timing and do not claim sensor exposure timestamps when the camera
backend does not provide them. Testing with a real camera is recommended,
especially at the default frame rate.

DeskEye tracks keyboard/pointer idle time through X11. After five minutes idle,
the position timer resets and pauses; it resumes from zero when activity returns.
Desk monitoring continues while the timer is paused. If X11 activity detection is
unavailable, monitoring continues and reports a warning without inactivity
resets. Activity detection is isolated behind a provider interface for future
platform implementations.

## Run

```sh
cargo run --locked --bin deskeye
```

An optional explicit configuration path can be supplied:

```sh
cargo run --locked --bin deskeye -- --config /path/to/config.toml
```

The main view shows motion status, position, elapsed time, and a posture drawing.
The displayed motion label is smoothed by a two-of-three capture majority;
camera disconnection is shown immediately. Raw per-capture evidence remains
available in diagnostics.
Keys: `h` opens daily activity history, `c` opens settings, `d` opens diagnostics,
`f` flips/corrects position, and `q`, Escape, or Ctrl+C quits. The dashboard
includes today's sitting and standing totals, standing percentage, and average
sitting/standing session lengths. In history, use Up/Down to browse the most
recent 365 days and `x` to clear all saved history after confirmation; older
records remain stored. In diagnostics, `p` freezes/unfreezes the displayed
snapshot without pausing monitoring; arrows and Page Up/Page Down scroll the
bounded recent observation history, and Escape or `d` returns to the dashboard.
Diagnostics show a rolling 30-second sample history (sample count follows the
configured processing rate), capture health, measured receipt intervals,
analysis timing, motion support/rejection details, and transition progress.
Settings are divided into Camera, Detection, and Activity tabs.
Monitoring continues while settings are open; edits are applied only when
saved. Changing cameras asks for the initial desk position again.
The User settings tab includes a sitting reminder interval and snooze duration.
When sitting exceeds the configured interval, DeskEye keeps a bold reminder on
the dashboard and sends an Ubuntu desktop notification with a Snooze action.
Snoozing delays the next desktop notification but does not hide the dashboard
reminder. Standing, inactivity, a camera disconnect, or disabling the reminder
clears it. Desktop notifications require a compatible notification service and
action support; the dashboard reminder works independently.

## Local activity history

DeskEye stores posture intervals locally in
`$XDG_DATA_HOME/deskeye/history.sqlite3`, falling back to
`~/.local/share/deskeye/history.sqlite3`. The SQLite database is created and
managed by DeskEye; no database server is needed. History is retained until you
clear it from the History screen. Configuration remains separate under
`$XDG_CONFIG_HOME`.

Statistics describe detected desk position while the camera and keyboard/pointer
activity tracking are available; DeskEye does not detect whether a person is
actually sitting or standing. When the configured inactivity timeout is reached,
DeskEye removes time back to the last keyboard or pointer input. This can make
today's totals decrease when inactivity is recognized. If activity tracking is
unavailable, or the camera disconnects, statistics pause. Time while DeskEye is
closed or the computer is suspended is not counted. Open intervals are saved
periodically, so an unexpected crash can lose a few seconds but will not count
the gap until the next launch. Daily totals and session averages use local
calendar days; a session crossing midnight contributes its portion to each day.

Only desk position and timestamps are saved. Camera frames, keyboard contents,
and pointer coordinates are never stored in the history database.

## Configuration

The default location is `$XDG_CONFIG_HOME/deskeye/config.toml`, falling back to
`~/.config/deskeye/config.toml`. Missing values use defaults. The schema is new
and versioned; legacy configuration files are rejected rather than migrated or
overwritten. The application writes configuration atomically.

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

## Sharing a camera on Ubuntu

To let multiple applications share a physical camera, relay it through a virtual
V4L2 camera using `v4l2loopback`. Install the tools and kernel module on the Ubuntu
host that has the camera:

```sh
sudo apt update
sudo apt install linux-headers-$(uname -r) v4l2loopback-dkms v4l-utils ffmpeg
```

List cameras and supported capture formats. In the commands below, replace
`/dev/video0` with your physical camera and choose a resolution and frame rate it
supports:

```sh
v4l2-ctl --list-devices
v4l2-ctl --device=/dev/video0 --list-formats-ext
```

Check that no old relay is holding either device, then create `/dev/video10` as
the virtual camera. Close applications using the physical camera before starting
FFmpeg. Use an input format and mode listed for your physical camera; if it
supports MJPEG at 1280x720/30, for example:

```sh
fuser -v /dev/video0 /dev/video10
sudo modprobe v4l2loopback devices=1 video_nr=10 card_label="Shared Webcam" exclusive_caps=1
ffmpeg -f v4l2 -input_format mjpeg -framerate 30 -video_size 1280x720 \
  -i /dev/video0 -an -vf format=yuyv422 -c:v rawvideo -f v4l2 /dev/video10
```

Keep FFmpeg running while using the cameras. Select **Shared Webcam** (camera
index `10`) in DeskEye and in the other application. With `exclusive_caps=1`, the
virtual camera may only appear in camera selectors after FFmpeg starts feeding
it. Stop the relay with Ctrl+C.

### Reduce relay CPU and check latency

MJPEG input must be decoded and converted for the virtual camera, which can use
significant CPU. If the physical camera supports YUYV at 640x480/30, stop the
current relay and try passing those raw frames through without conversion:

```sh
ffmpeg -f v4l2 -input_format yuyv422 -framerate 30 -video_size 640x480 \
  -i /dev/video0 -an -c:v copy -f v4l2 /dev/video10
```

This uses less CPU but more USB bandwidth than MJPEG, and reduces image
resolution. Only use a format and mode listed by `v4l2-ctl --list-formats-ext`;
if the camera does not offer YUYV at that mode, keep using a supported MJPEG mode.

To test the virtual feed itself, stop Teams and DeskEye, then preview it with
`ffplay`:

```sh
ffplay -f v4l2 -fflags nobuffer -flags low_delay -framedrop -i /dev/video10
```

If the preview is responsive but Teams looks delayed, the remaining buffering
may be in Teams. Delay in the preview too points to the camera/relay path. A laggy
self-preview does not by itself mean that other call participants receive
delayed video or that video and audio are out of sync.

If FFmpeg fails to initialize `/dev/video10` with `VIDIOC_G_FMT: Invalid
argument`, confirm that the device belongs to `v4l2loopback` with
`v4l2-ctl --list-devices`. Stop FFmpeg and close applications using the virtual
camera, then reload the module and retry:

```sh
sudo modprobe -r v4l2loopback
sudo modprobe v4l2loopback devices=1 video_nr=10 card_label="Shared Webcam" exclusive_caps=1
```

Unloading the module removes all virtual cameras it created; do not do this if
other virtual-camera users need them. If unloading reports that the module is in
use, check `fuser -v /dev/video0 /dev/video10` and stop the listed users rather
than forcing the unload. If the error persists, inspect the virtual device with
`v4l2-ctl --device=/dev/video10 --all`.

## Development

The repository is a Cargo workspace: the application is the root package,
`crates/deskeye-engine` contains the motion tracker, and `tools/deskeye-replay`
replays videos through the same detection pipeline as the application. The engine
crate is an internal implementation boundary, not a supported public API. The app
currently uses Linux V4L2 camera capture and X11 activity detection.

### Platform boundaries

Platform integration stays in Rust modules in the application crate; there is
no separate OS abstraction crate. Only the current Linux/X11 backends are
implemented. This separation does not add Windows, macOS, or Wayland support.

| Boundary | Shared contract / entry point | Current backend |
| --- | --- | --- |
| Desktop activity | `src/activity/mod.rs`: `ActivitySource`, `default_source()` | `src/activity/x11.rs` |
| Cameras | `src/camera/mod.rs`: `CameraBackend`, `FrameSource`, `default_backend()` | `src/camera/v4l2.rs` |
| Application paths | `src/paths/mod.rs`: default configuration and history paths | `src/paths/linux.rs` |
| Desktop notifications | `src/notifications/mod.rs`: `Notifier`, reminder requests and actions | `src/notifications/linux.rs` |
| Suspend detection | `src/suspend/mod.rs`: `SuspendDetector`, `default_detector()` | `src/suspend/linux.rs` |

To add a backend later, implement the relevant contract in a sibling module and
update that boundary's default factory or path delegation. Paths use functions,
not a service trait. Existing configuration and history default-path functions
forward to this module; an explicit `--config` path still takes precedence.

The shared camera worker owns each stream on its capture thread and keeps only
the newest frame. OpenCV matrices and motion analysis remain shared. Device
indices retain their existing Linux meaning; portable device identifiers are
not part of this refactor. Shutdown is cooperative and cannot interrupt a
blocked native camera read.

Notification backends deliver asynchronously and report optional generic
actions. The shared facade translates Snooze into a tokenized runtime command;
delivery failure never disables the dashboard reminder. Suspend detection keeps
the existing Linux clock-comparison heuristic (a wall/monotonic discrepancy
greater than ten seconds), not native power events. Wall-clock adjustments can
also trigger it. History still closes at its last durable checkpoint on a gap.

Runtime tests inject fake providers and use disabled or in-memory history,
without requiring an X server, a camera, a notification service, or access to
the user's real history database. On a Linux/X11 host, manually check camera
selection/recovery, inactivity/resumption, configuration replacement, history,
notification Snooze, and suspend/resume before release.

With Nix installed, enter the development environment with:

```sh
nix develop
```

Entering the Nix shell (also through direnv) automatically installs the Git
pre-commit hook. For commits that change Rust files, `Cargo.toml`, or `Cargo.lock`,
it runs `cargo clippy --locked --workspace --all-targets -- -D warnings`;
warnings block the commit. Commit from inside the development environment so
Clippy can use the OpenCV and libclang dependencies.

The pre-commit configuration is generated by Nix and ignored by Git. To run the
hook on all files manually:

```sh
nix develop -c pre-commit run --all-files
```

Run checks with:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Replay a local video without a camera or X11. Without a scenario, DeskEye prints
detected transitions and marks evaluation as not evaluated:

```sh
cargo run --locked -p deskeye-replay -- \
  --video tests/fixtures/local/raise-desk.mp4 \
  --initial-position sitting \
  --output-dir tests/fixtures/local/raise-desk-report
```

To assert expected outputs, create a TOML scenario next to the video:

```toml
version = 1
video = "raise-desk.mp4"
initial_position = "sitting"

[[expected_transition]]
position = "standing"
earliest_seconds = 15.0
latest_seconds = 17.0
```

Run it with:

```sh
cargo run --locked -p deskeye-replay -- \
  --scenario tests/fixtures/local/raise-desk.toml \
  --processing-fps 2 \
  --minimum-motion-duration 4 \
  --stability-duration 3 \
  --output-dir tests/fixtures/local/raise-desk-report
```

Replay settings are CLI options for both `--video` and `--scenario`, so they
can be varied without editing scenario files. Defaults are 2 processing FPS,
4 seconds minimum motion, and 3 seconds stability. `--source-fps` optionally
overrides the video's FPS metadata.

An empty `expected_transition = []` checks that no position changes are
detected. Results include `samples.csv` and `summary.json`; exit status is 0 for
success, 1 for expectation mismatches, and 2 for invalid input or processing
errors. Replay samples source video timestamps and does not add frames after the
video ends. If the video's FPS metadata is missing or inaccurate, pass
`--source-fps` on the command line.

`tests/fixtures/local/` is ignored by Git. Camera behavior requires manual
testing on a Linux host with an available camera.

## License

DeskEye is licensed under the [MIT License](LICENSE).
