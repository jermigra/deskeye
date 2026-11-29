# DeskEye technical reference

[Back to the README](../README.md)

DeskEye detects desk movement from camera frames processed locally in memory.
It does not save the frames.

## How monitoring works

Choose a camera and set the desk's current position on first launch. DeskEye
checks the scene at 2 FPS by default and confirms a position change after at
least four seconds of vertical motion followed by three seconds of stability.
The camera should be upright and move with the desk: downward image motion means
the desk is rising. Short adjustments may be ignored; use `f` to correct the
position if needed. These timing thresholds can be changed in settings.

Weak visual evidence does not count toward a transition. Longer gaps or camera
interruptions cancel it; camera monitoring reconnects automatically. Diagnostics
show the evidence DeskEye used. Keyboard and pointer inactivity tracking uses
X11; after five idle minutes, the activity timer pauses and resets. Desk
monitoring continues, even if X11 activity detection is unavailable.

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
an on-screen reminder and can send a desktop notification. Snoozing delays the
next notification, not the on-screen reminder.

## Local activity history

History is stored in a local SQLite database at
`$XDG_DATA_HOME/deskeye/history.sqlite3`, or
`~/.local/share/deskeye/history.sqlite3` when unset. It records desk position
and timestamps only. DeskEye does not detect a person's posture; totals pause
when monitoring or activity tracking is unavailable and exclude time while the
app is closed or the computer is suspended. History stays until cleared in the
app. Configuration is stored separately under `$XDG_CONFIG_HOME`.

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

DeskEye is licensed under the [MIT License](../LICENSE).
