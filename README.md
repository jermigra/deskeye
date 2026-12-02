<p align="center">
  <img src="assets/logo.svg" alt="DeskEye logo" width="200">
</p>

<h1 align="center">DeskEye</h1>
<p align="center">A little terminal companion for your standing desk.</p>

DeskEye uses a camera mounted on your sit/stand desk to detect when it moves
between sitting and standing. It tracks your time in each position and reminds
you when you've been sitting for a while—all locally, right in your terminal.

## Get started

You'll need **Linux, an X11 session, and a camera that moves with your desk**.
Aim it at a stationary, detailed background—plants, pictures, or shelves give
the camera something to track, and make an excellent excuse for more decorations.

For **Ubuntu 24.04 on x86-64 (amd64)**, check
[GitHub Releases](https://github.com/jermigra/deskeye/releases) for a `.deb`
package. Download it, then run from the download directory:

```sh
sudo apt update
sudo apt install ./deskeye_*_ubuntu24.04_amd64.deb
deskeye
```

Use **`apt install`, not `dpkg -i`**: APT downloads missing runtime libraries,
including OpenCV, while `dpkg` does not. Rust, Nix, and compiler tools are not
needed.
Packages are specific to Ubuntu 24.04, not every Debian/Ubuntu version. If no
package is available yet, build from source instead.

If you already used `dpkg -i` and it reported missing dependencies, finish the
installation with:

```sh
sudo apt --fix-broken install
```

Review APT's proposed changes before confirming.

To build from source with [Nix](https://nixos.org/download/), run from a clone
of this repo:

```sh
nix develop
cargo run --locked --bin deskeye
```

Without Nix, you'll need Rust, OpenCV, pkg-config, and Clang/libclang installed
before running the Cargo command. See the [technical reference](docs/reference.md#development)
for development details.

On first launch, choose your camera and tell DeskEye whether your desk is sitting
or standing. Then leave it running as you work and move your desk as usual.

| Key | Action |
| --- | --- |
| `c` | Settings, including sitting reminders |
| `h` | Daily sitting and standing history |
| `f` | Correct the detected desk position |
| `q` | Quit |

## Privacy

Camera frames are processed in memory and never saved. Only desk position and
timestamps are stored in your local activity history—not keyboard contents or
pointer coordinates. DeskEye detects **desk position**, not whether you're
actually sitting or standing.

## Project status

A personal project under active development, currently targeting Linux/X11.
Detection isn't perfect; short desk adjustments may be ignored, and you can
correct the position with `f`. Feedback and bug reports are welcome through
[GitHub issues](https://github.com/jermigra/deskeye/issues).

## More details

- [Configuration, history, and detection](docs/reference.md)
- [Sharing a webcam with other apps](docs/camera-sharing.md)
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
