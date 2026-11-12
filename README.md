# DeskEye

<p align="center">
  <img src="assets/logo.svg" alt="Standing Desk Monitor" width="250">
</p>

DeskEye is an experimental Ubuntu application intended to help break up long
periods of sitting at a sit/stand desk. It uses a camera mounted on the desk to
estimate desk position. **The current project implements image comparison,
position calibration, and evaluation tools; scheduled sampling and desktop
notifications are planned, not yet implemented.**

Runtime camera frames must be processed locally and kept in memory, not saved.
DeskEye tracks desk position, not whether a person is present.

## Current status

The detection library compares two same-sized frames using a known reference
position. For the method, sign conventions, confidence interpretation,
limitations, and evaluation details, see
[Vertical Translation Detection](translation-detection.md).

The live command asks for the current desk position, captures 10 frames during a
two-second window, and estimates subsequent samples relative to that calibration.
Captured runtime frames are held in memory and are not saved by the application.

## Product goals and roadmap

### Problem and intended users

The initial goal is to help the creator break up long stretches of sitting while
working at a sit/stand desk on Ubuntu. Future users and supported environments
have not yet been defined.

### Planned experience

1. Sample the camera approximately once every two minutes and estimate desk
   position.
2. Count time in the sitting position even when the user is away from the desk.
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
The command logs the estimate at `info` level and per-tile diagnostics at `debug`
level (set `RUST_LOG=debug` to include them). See
[Vertical Translation Detection](translation-detection.md) for how to interpret
the measurements and confidence. Run `cargo run --locked --bin deskeye -- compare --help`
for command options.

## Calibrate with live camera frames

```sh
cargo run --locked --bin deskeye -- live --device 0
```

Use another device index if the camera is not device `0`. Live capture uses
Linux V4L2. The camera's default negotiated resolution is used, which may be
lower than its maximum. Press any key to capture another sample and estimate
position relative to calibration; press `q`, Escape, or Ctrl+C to quit. See
[Vertical Translation Detection](translation-detection.md) for how to interpret
estimates and confidence.

## Evaluate labeled images

The `dy-report` tool recursively reads JPG, JPEG, or PNG images. Filename stems
must be exactly `sitting` or `standing`, or start with those labels followed by
`_` or `-` (for example, `sitting-001.jpg`). Other image names are skipped;
videos and other file types are ignored. Supply at least two sitting and two
standing images, all with matching dimensions.

```sh
cargo run --locked --bin dy-report -- \
  --frames-dir tests/fixtures/local \
  --response-percentile 40 \
  --output dy-report.csv \
  --filtered-output dy-filtered-report.csv
```

The tool writes pairwise and response-filtered CSV reports. Request per-tile
measurements with `--tile-output path/to/tiles.csv`. For report interpretation
and evaluation limitations, see
[Vertical Translation Detection](translation-detection.md).

`tests/fixtures/local/` is ignored by Git and is not included in the repository;
create it with your own labeled images or supply another directory. Only commit
images after reviewing their contents, metadata, and licensing.

## Tests

Run checks from the repository root in the development shell:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The tests use synthetic images and the two included public fixtures; no camera
or private image collection is required. See [Image fixtures](tests/fixtures/README.md)
for the public/local data layout. Actual camera capture requires a manual test
on an Ubuntu host with an available camera.

## License

DeskEye is licensed under the [MIT License](LICENSE).
