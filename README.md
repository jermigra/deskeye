# DeskEye

<p align="center">
  <img src="assets/logo.svg" alt="Standing Desk Monitor" width="250">
</p>

DeskEye is an experimental Ubuntu application intended to help break up long
periods of sitting at a sit/stand desk. It uses a camera mounted on the desk to
estimate desk position. The CLI currently supports calibration and scheduled
sampling; desktop frontends and reminders are planned, not yet implemented.

Runtime camera frames must be processed locally and kept in memory, not saved.
DeskEye tracks keyboard and pointer activity to pause the position timer when the
user is away; it does not record keystrokes or track whether a person is present.
Hybrid monitoring keeps the selected camera open while monitoring is active, so
the camera's activity indicator may remain on; periodic mode closes it between
samples.

## Current status

The detection library compares two same-sized frames using a known reference
position.

The live command asks for the current desk position and captures 10 frames during
a two-second window. By default it estimates subsequent position samples relative
to that calibration every two minutes, and also supports manual sampling. An
optional hybrid mode keeps the camera open, tracks low-resolution sparse optical
flow, and compares stable endpoints with calibrated references. Uncertain
observations never interrupt monitoring or ask the user to identify a position:
DeskEye keeps the last confirmed position and retries on later samples. A new
endpoint is learned only after repeated stable matches against a temporary
candidate.
Calibration must be repeated each time the process starts: sitting and standing
reference frames are held in memory and are not persisted. The first position is
calibrated at startup; the other position's reference is learned after two
consecutive samples agree. Captured runtime frames are never saved by the
application.

## Product goals and roadmap

### Problem and intended users

The initial goal is to help the creator break up long stretches of sitting while
working at a sit/stand desk on Ubuntu. Future users and supported environments
have not yet been defined.

### Experience roadmap

1. **Implemented in the live CLI:** sample the camera approximately once every
   two minutes and estimate desk position.
2. Count time in the sitting position while the user is active; after five
   minutes without keyboard or pointer input, reset and pause the counter until
   activity resumes.
3. After 45 minutes sitting, send an Ubuntu notification, repeating every five
   minutes while the desk remains in that position.
4. Stop reminders when standing is detected; a later sitting period starts a
   new timer.

Detection and reminders may lag position changes by about one sampling interval.

## Development setup

The development shell provides Rust, OpenCV, and native build dependencies. With
Nix installed, enter it from the repository root:

```sh
nix develop
```

The root package provides a shared Rust library for monitoring and runtime
orchestration, with the command-line interface as its first frontend. Camera
capture currently uses Linux V4L2; other frontends and platform camera backends
have not yet been implemented. There is no background service, so each running
frontend owns its monitoring runtime.

The repository is a Cargo workspace: the root package is the application,
`crates/deskeye-engine` is its unpublished implementation crate, and
`tools/dy-report` is a standalone developer utility. The engine's Rust API is
an internal workspace boundary, not a supported public DeskEye API.

The project targets Ubuntu Linux. The Nix development shell is currently defined
for `x86_64-linux` and `aarch64-linux`.

Optional automatic shell activation uses `.envrc` with direnv and nix-direnv;
review it before running `direnv allow`.

## Compare two frames

Provide two same-sized image files and the known position of the reference frame:

```sh
cargo run --locked --bin deskeye -- compare \
  --reference tests/fixtures/public/sitting_bg_only.jpg \
  --comparison tests/fixtures/public/standing_bg_only.jpg \
  --reference-position sitting
```

Use `standing` when the reference frame was captured with the desk standing.
The command logs the estimate at `info` level. To write a self-contained report
with tile votes, influence, profile strips, and embedded crops, add
`--html-report target/pair-diagnostics/compare.html`:

```sh
cargo run --locked --bin deskeye -- compare \
  --reference tests/fixtures/local/small-set/standing-video-frame-008.jpg \
  --comparison tests/fixtures/local/small-set/standing-video-frame-011.jpg \
  --reference-position standing \
  --html-report target/pair-diagnostics/standing-008-to-011.html
```

The report is a single HTML file and can be opened in a browser; image crops are
embedded. It renders the diagnostic measurements returned by the engine. See
[Vertical Translation Detection](translation-detection.md) for how to interpret
the measurements and confidence. Run `cargo run --locked --bin deskeye -- compare --help`
for command options.

## Calibrate with live camera frames

```sh
cargo run --locked --bin deskeye -- live
```

At startup, choose a camera from the available Linux V4L2 devices. DeskEye
remembers the selected device index in its configuration and preselects it on
subsequent starts; use the startup list to switch cameras. The camera's default
negotiated resolution is used, which may be
lower than its maximum. After calibration, DeskEye samples automatically every
two minutes. Press any key to request an immediate sample, or press `f` to flip
the current position and relabel the corresponding reference without a camera capture;
press `q`, Escape, or Ctrl+C to quit. Live monitoring uses a fixed terminal dashboard with a person-only
pose illustration for the last known desk position; uncertain estimates and
sampling errors do not clear that position. Calibration is not saved, so a new
process start asks for the current desk position again. See
[Vertical Translation Detection](translation-detection.md) for how to interpret
estimates and confidence. Press `c` in the dashboard or from the initial
calibration prompt to configure live settings. The settings screen has **General**,
**Periodic**, **Hybrid**, and **Image matching** tabs (switch with Tab). Periodic
and Hybrid tabs are marked active or inactive for the selected mode. Image
matching settings apply to image snapshots in both modes; optical-flow tracking
settings are separate. Each setting includes its applicability. Inactivity pauses
the position timer, not automatic sampling.
Use Up/Down to select, Left/Right or `+`/`-` to adjust, and Enter to type a number
directly. Press `s` to save and apply, `d` to reset after confirmation, and
Escape to cancel (with confirmation if there are unsaved changes). Camera
selection happens before calibration; changing devices requires a new
calibration on the next process start.

Live monitoring reads optional TOML settings from
`$XDG_CONFIG_HOME/deskeye/config.toml` (or `~/.config/deskeye/config.toml`). A
missing default file uses the built-in defaults. Pass `--config PATH` to select
an explicit file. The selected camera is stored in the `[camera]` section along
with the capture settings. For example:

```toml
[camera]
device_index = 0
capture_duration_ms = 2000
sample_count = 10

[runtime]
sample_interval_secs = 120
activity_poll_interval_ms = 1000
inactivity_timeout_secs = 300
monitoring_mode = "periodic" # or "hybrid"
tracking_fps = 2
settle_duration_secs = 3

[monitor]
minimum_position_confidence_percent = 60.0
minimum_reference_confidence_percent = 70.0
minimum_reference_agreement_percent = 90.0

[algorithm]
base_tile_columns = 4
base_tile_rows = 2
tile_stride_divisor = 2
profile_strips_per_tile = 4
min_meaningful_vertical_shift_px = 3.0
```

All sections and keys are optional; omitted values use defaults. Durations must
be positive, sample count must be positive, and confidence must be between 0 and
100. Each position has its own in-memory reference. Same-position references are
refreshed only if the median confidence of votes for that position meets
`minimum_reference_confidence_percent` and at least
`minimum_reference_agreement_percent` of all frame-pair comparisons agree
(unavailable comparisons count against agreement). A position change, including
learning the second reference, is reflected in the detected position as soon as
the configured agreement threshold is met. The first agreeing batch is held as
a temporary reference candidate; a later batch must still agree on position and
match that candidate at the configured confidence and agreement thresholds
before it replaces the reference. If the candidate is unstable, it is restarted
or discarded without replacing either reference. If the two reference analyses
conflict, the current position and both references are retained. The dashboard
shows reference-candidate progress and the age of each position's reference. Its
analysis report identifies each pair's reference position and one-based
reference/sample frame numbers. **Image matching** settings cover endpoint
confidence thresholds, tile layout, profile matching, vote weights, and evidence
quality. Unknown keys are rejected to catch
typos. The `compare` command and developer reports continue to use engine defaults
unless they explicitly provide an `AnalysisConfig` through the Rust API.

On X11, the live command checks desktop-wide keyboard/pointer idle time once per
second through the XScreenSaver extension. After five minutes idle, the position
timer resets to zero and remains paused until input resumes. Activity detection
is isolated behind a provider interface for a future Wayland implementation; if
the X11 display or extension is unavailable, DeskEye reports a warning and
continues monitoring without inactivity resets.

## Evaluate labeled images

The `dy-report` tool recursively reads JPG, JPEG, or PNG images. Filename stems
must be exactly `sitting` or `standing`, or start with those labels followed by
`_` or `-` (for example, `sitting-001.jpg`). Other image names are skipped;
videos and other file types are ignored. Supply at least two sitting and two
standing images, all with matching dimensions.

```sh
cargo run --locked -p dy-report -- \
  --frames-dir tests/fixtures/local \
  --output dy-report.csv
```

The tool evaluates both reference directions for every non-identical frame pair
because direction-aware voting makes pair order relevant. The pair-level CSV
includes the signed displacement, relative confidence, and outcome. Report
classification uses the default 3 px shift threshold. Engine diagnostics expose its
tile, profile-strip, phase, and vote measurements; the application renders them
in the optional HTML report. Horizontal-motion weighting always accounts for phase-correlation
reliability: weak phase responses reduce the influence of the horizontal-motion
penalty, while strong responses retain the full penalty. For report interpretation
and evaluation limitations, see
[Vertical Translation Detection](translation-detection.md).

`tests/fixtures/local/` is ignored by Git and is not included in the repository;
create it with your own labeled images or supply another directory. Only commit
images after reviewing their contents, metadata, and licensing.

## Tests

Run checks from the repository root in the development shell. The workspace
check includes the DeskEye application, internal engine, and developer tools:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The tests use synthetic images and the two included public fixtures; no camera
or private image collection is required. See [Image fixtures](tests/fixtures/README.md)
for the public/local data layout. Actual camera capture requires a manual test
on an Ubuntu host with an available camera.

## License

DeskEye is licensed under the [MIT License](LICENSE).
