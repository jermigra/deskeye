<p align="center">
  <img src="assets/logo.svg" alt="DeskEye logo" width="200">
</p>

<h1 align="center">DeskEye</h1>
<p align="center">A little terminal companion for your standing desk.</p>

If you bought a standing desk to move more but still find yourself sitting most of the day, DeskEye is for you. It uses your camera to track how long your desk stays in sitting and standing positions, and reminds you when you have been sitting for a while. It also checks for recent keyboard or mouse activity, pausing the timer when your computer has been idle for a while. Everything runs locally in your terminal.

<p align="center">
  <img src="assets/deskeye-tui.png" alt="DeskEye's terminal dashboard showing desk position and standing goal" width="550">
</p>

## Installation

### Ubuntu 24.04 (amd64)

Download the `.deb` from [GitHub Releases](https://github.com/jermigra/deskeye/releases),
then run from the download directory:

```sh
sudo apt install ./deskeye_*_ubuntu24.04_amd64.deb
```

### Windows 11 (x64)

Download and extract the Windows ZIP from
[GitHub Releases](https://github.com/jermigra/deskeye/releases), then run
`deskeye.exe` in Windows Terminal. The ZIP includes the runtime dependencies;
no installer or administrator access is needed. Windows desktop notifications
are not included, but terminal reminders are available.

### From source

With [Nix](https://nixos.org/download/) installed, run from a clone of this repo:

```sh
nix develop
cargo build --release --locked --bin deskeye
```

Without Nix, install Rust, OpenCV, pkg-config, and Clang/libclang first.
See the [technical reference](docs/reference.md#development) for development details.

## Get started

DeskEye supports **Linux (X11 or Wayland), macOS, and Windows 11 x64**; you'll
need a camera that moves with your desk. On macOS, allow your terminal app to use
the camera when asked. On Windows, allow desktop apps to access the camera in
Windows Privacy & security settings.
Aim it at a stationary, detailed background—plants, pictures, or shelves give
the camera something to track, and make an excellent excuse for more decorations.

Run `deskeye` (`deskeye.exe` on Windows, or `./target/release/deskeye` from
source). Choose your camera and tell DeskEye whether your desk is sitting or
standing, then leave it running as you work and move your desk as usual.

| Key | Action |
| --- | --- |
| `c` | Settings, including sitting reminders |
| `h` | Daily sitting and standing history |
| `f` | Correct the detected desk position |
| `q` | Quit |

## Privacy

Camera frames are processed in memory and never saved. Activity tracking queries
the desktop's idle status; DeskEye does not read keyboard contents or pointer
coordinates. Only desk position and timestamps are stored in your local activity
history. DeskEye detects **desk position**, not whether you're actually sitting
or standing.

## Project status

A personal project under active development, currently targeting Linux with X11
and Wayland sessions, macOS, and Windows 11 x64.
Detection isn't perfect; short desk adjustments may be ignored, and you can
correct the position with `f`. Feedback and bug reports are welcome through
[GitHub issues](https://github.com/jermigra/deskeye/issues).

## More details

- [Configuration, history, and detection](docs/reference.md)
- [Sharing a webcam with other apps on Linux](docs/camera-sharing.md)
- [Development and video replay](docs/reference.md#development)

To test motion detection without a live camera, replay a scenario:

```sh
cargo run --locked -p deskeye-replay -- \
  --scenario tests/fixtures/public/synthetic/medium-semi-close.toml \
  --processing-fps 2 --output-dir tests/fixtures/local/replay-report
```

You can also replay your own videos from the ignored `tests/fixtures/local/`
directory with `--video PATH --initial-position sitting`, or use a local scenario
file with `--scenario PATH`.

## License

[MIT](LICENSE).
