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
and timestamps, plus achieved daily standing goals with their target and time.
DeskEye does not detect a person's posture; totals pause when monitoring or
activity tracking is unavailable and exclude time while the app is closed or the
computer is suspended. History stays until cleared in the app. Configuration is
stored separately under `$XDG_CONFIG_HOME`.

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

## Sharing a camera

See the [Linux camera-sharing guide](camera-sharing.md) for the optional relay
script, system setup, and troubleshooting.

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

Replay a local video without a camera or X11:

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
behavior still needs testing on a Linux host with a camera.

## Debian packages and releases

Release packages target **Ubuntu 24.04, x86-64 (amd64)** and still require an X11
desktop session and a desk-mounted camera. They use Ubuntu's OpenCV runtime
libraries, installed automatically by APT. Rust, Clang, and Nix are build-time
tools, not requirements for installing the package. Other distributions and CPU
architectures are not supported by these packages.

### Building a package locally

Build on Ubuntu 24.04 amd64, **outside `nix develop`**. A Nix-linked executable
is not a portable Ubuntu package. With [rustup](https://rustup.rs/) installed:

```sh
sudo apt update
sudo apt install --no-install-recommends \
  build-essential clang libclang-dev libopencv-dev pkg-config dpkg-dev liblzma-dev python3
rustup toolchain install 1.100.1 --profile minimal --component clippy --component rustfmt
cargo +1.100.1 install cargo-deb --version 3.8.0 --locked
version=$(python3 scripts/release-version.py)
mkdir -p target/debian
cargo +1.100.1 deb --locked -p deskeye \
  --output "target/debian/deskeye_${version}_ubuntu24.04_amd64.deb"
```

The package includes the executable, MIT license, and documentation. Its runtime
dependencies are generated by `dpkg-shlibdeps`; do not bypass dependency
generation or replace the dependency list with an empty one.

Release-version tests need only Python 3.11 or newer:

```sh
python3 -m unittest discover -s tests -p 'test_*.py'
```

In a Nix development environment without Python, use
`nix shell nixpkgs#python3 -c python3 -m unittest discover -s tests -p 'test_*.py'`.

To smoke-test a package with Docker, run from the repository root:

```sh
docker run --rm --pull always \
  --mount "type=bind,source=$PWD/target/debian,target=/packages,readonly" \
  --mount "type=bind,source=$PWD/scripts/test-deb.sh,target=/test-deb.sh,readonly" \
  ubuntu:24.04 bash -euc 'bash /test-deb.sh /packages/*.deb'
```

Keep only the package being tested in `target/debian`. The smoke test checks
package metadata and dependencies, installs with APT, runs `deskeye --help`,
checks for missing libraries and Nix references, and removes the package. Run
`scripts/test-deb.sh` only inside a disposable environment: it installs and
removes software as root. A headless smoke test cannot validate a real camera,
X11 idle tracking, or desktop notifications.

### Publishing a release

The **Debian package** GitHub Actions workflow validates pull requests and can
also be run manually for validation only. It builds with Rust 1.100.1 and
`cargo-deb` 3.8.0, runs formatting, Clippy, workspace tests, camera-sharing tests,
and release-version tests, and tests the package in a fresh Ubuntu 24.04
container without development tools.

Only a pushed `vX.Y.Z` tag creates a **draft** GitHub Release. The version must
exactly match the root `Cargo.toml`, and the tagged commit must already belong
to `main`. Prerelease/build-suffix versions are not supported yet. The draft
receives `deskeye_X.Y.Z_ubuntu24.04_amd64.deb` and `SHA256SUMS` only after all
checks pass. CI artifacts are retained for one day; downloads attached to a
release are separate and do not expire with those artifacts.

For the first release:

1. Merge the packaging workflow into `main`. For later releases, first update
   the root package version and `Cargo.lock` in a pull request and merge it.
2. From an up-to-date clone, tag the matching version (initially `0.1.0`):

   ```sh
   git switch main
   git pull --ff-only
   git tag -a v0.1.0 -m "DeskEye 0.1.0"
   git push origin v0.1.0
   ```

3. Wait for **Debian package** in the Actions tab to succeed, then open the
   draft in [GitHub Releases](https://github.com/jermigra/deskeye/releases).
4. Download both attached files into the same directory and verify them:

   ```sh
   sha256sum --check SHA256SUMS
   sudo apt install ./deskeye_*_ubuntu24.04_amd64.deb
   deskeye
   ```

   Checksums detect corruption; they are not cryptographic release signatures.
5. On an Ubuntu 24.04 X11 desktop, test camera selection, sit/stand detection,
   history, pausing/resuming activity totals when idle, and sitting reminders
   with desktop notifications. Replace the draft's maintainer checklist with
   release highlights and click **Publish release** when satisfied.

Rerunning the workflow does not overwrite an existing release. Inspect an
existing draft if a run failed after creating it; use a new version for changes
to an already published release. The workflow uses the built-in GitHub token;
no personal access token or publishing secret is required.

The repository must be public for anonymous downloads and free standard
GitHub-hosted Actions runners. Until then, downloads require repository access
and private-repository Actions allowances/billing apply. Review repository
contents before changing visibility; this workflow does not change it.

## License

DeskEye is licensed under the [MIT License](../LICENSE).
