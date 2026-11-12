# DeskEye

DeskEye is an experimental Ubuntu application intended to help break up long
periods of sitting at a sit/stand desk. It uses a camera mounted on the desk to
estimate desk position. Detection, calibration, and evaluation tools are being
introduced incrementally. Scheduled sampling and desktop notifications are
planned, not yet implemented.

Runtime camera frames must be processed locally and kept in memory, not saved.
DeskEye tracks desk position, not whether a person is present.

## Current status

The detection library compares two same-sized frames using a known reference
position. For the method, sign conventions, confidence interpretation,
limitations, and evaluation details, see
[Vertical Translation Detection](translation-detection.md).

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
  --reference path/to/sitting-frame.jpg \
  --comparison path/to/other-frame.jpg \
  --reference-position sitting
```

Use `standing` when the reference frame was captured with the desk standing.
The command prints the estimate and per-tile diagnostics. See
[Vertical Translation Detection](translation-detection.md) for how to interpret
the measurements and confidence. Run `cargo run --locked --bin deskeye -- compare --help`
for command options.

## Tests

Run the library, CLI, and report tests in the development shell; no camera or
external image collection is required:

```sh
cargo test --locked
```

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

## License

DeskEye is licensed under the [MIT License](LICENSE).
