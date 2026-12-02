# Fixtures

## Public fixtures

`public/sitting_bg_only.jpg` and `public/standing_bg_only.jpg` are retained
desk-background samples at sitting and standing positions. The current unit tests
use synthetic frames rather than these images; they do not require a camera or
local recordings.

### Synthetic replay videos

`public/synthetic/` contains nine committed MP4/TOML pairs: three backgrounds
crossed with three person distances. Each video is **180 seconds, 640×360,
H.264/yuv420p, 4 FPS (720 frames)**, with no audio. These replace the earlier
one-minute detailed-room and `sparse-` collections.

| Background | Close | Semi-close | Further |
| --- | --- | --- | --- |
| Few features | `few-close` | `few-semi-close` | `few-further` |
| Medium/few features | `medium-close` | `medium-semi-close` | `medium-further` |
| More features | `many-close` | `many-semi-close` | `many-further` |

Each name has matching `.mp4` and `.toml` files. The few-feature background is a
plain wall with a small framed print, clock, and light switch. The medium
background adds one modest bookshelf and a small plant. The detailed room has
window/brickwork, pictures, shelving, and plants. Each background is identical
across its three distance variants; activity and image-noise seeds differ per
video. The close person is smaller than the previous `sparse-` figure, and even
the further person is larger than the original distant figure. Heads remain
fully in frame, and hands remain above the desk edge throughout.

All nine videos start sitting and follow the same continuous round trip:

| Time | Physical desk state |
| --- | --- |
| 0–45s | Sitting |
| 45–57s | Raising |
| 57–120s | Standing |
| 120–132s | Lowering |
| 132–180s | Sitting |

Raising the desk moves background features downward; the desk edge and mug stay
fixed relative to the camera. The person moves independently, with gentle sway,
pauses, intermittent larger sideways leans/reaches, and occasional sharper hand
and body gestures. Activity continues during the desk transitions. After a
seeded 3–5-second delay into each desk movement, the person stands or sits in
about 1–1.6 seconds instead of tracking the desk's slower 12-second movement.
Standing moves their head quickly upward; sitting moves it downward. The camera
continues to move after each quick posture change. Framing bounds keep the head
and hands visible during larger gestures. There are no cuts in the full videos.

`tools/deskeye-replay/fixtures/spec.py` defines the matrix, seeds, format, and
desk timings. The generator creates all artwork under the repository's MIT
license; no photographs, external footage, personal data, or third-party assets
are used. The retained background JPGs are not inputs.

The version-1 TOML sidecars use relative video paths and expect exactly standing
then sitting, rejecting extra transitions during the long stationary intervals.
With default replay settings (four-second minimum motion plus three-second
confirmation), the expected detection windows are **52–61s** and **127–136s**.
The detector also accepts continued directional motion as confirmation, so a
detection can precede the end of desk movement. Windows come from the scripted
desk timings plus low-FPS/weak-evidence allowance, not measured replay output.

From the repository root, replay one committed fixture (no generation needed):

```sh
nix develop -c cargo run --locked -p deskeye-replay -- \
  --scenario tests/fixtures/public/synthetic/medium-semi-close.toml \
  --processing-fps 2 --output-dir tests/fixtures/local/medium-semi-close-report
```

Build and check all nine scenarios at processing rates 1, 2, 3, and 4 FPS:

```sh
nix develop -c cargo build --locked --workspace
nix develop -c nix-shell tools/deskeye-replay/fixtures/shell.nix \
  --run 'python3 tools/deskeye-replay/fixtures/check.py'
```

The checker verifies the complete nine-name matrix, metadata, decoded/sample
counts (including runs with failed transition evaluations), and all 36 labeled
evaluations. It returns nonzero on failure and leaves per-run CSV/JSON reports
in ignored `local/reports/`. At 3 FPS, a 4-FPS source necessarily gives uneven
0.25/0.5-second sampling intervals; replay uses source timestamps rather than
pretending the selected frames are evenly spaced. These are evaluation fixtures,
not promises of reliable detection under foreground motion or weak background
evidence. Detection failures are not skipped or marked as expected successes;
neither labels nor the detector are adjusted to make the suite pass.

Generate a 3×3 still sheet and a 40-second animated montage for visual review:

```sh
nix-shell tools/deskeye-replay/fixtures/shell.nix \
  --run 'python3 tools/deskeye-replay/fixtures/generate.py --preview'
```

Previews go in ignored `local/preview-matrix/`. Rows run from few to more
features; columns run from close to further. The montage has labeled excerpts
from 8–16s, 44–60s, and 119–135s, so only this preview has cuts between excerpts.

Regenerate the committed videos and sidecars, or test the generator:

```sh
nix-shell tools/deskeye-replay/fixtures/shell.nix \
  --run 'python3 tools/deskeye-replay/fixtures/generate.py'
nix-shell tools/deskeye-replay/fixtures/shell.nix \
  --run 'python3 -m unittest discover -s tools/deskeye-replay/fixtures -v'
```

The fixture shell uses the repository's locked Nixpkgs for Python/Pillow and
FFmpeg. Outside Nix, use Python 3.11+, Pillow 10.1+, and FFmpeg/ffprobe with libx264.
Generation replaces only the nine named videos and sidecars; use `--output-dir DIR`
to generate a comparison copy instead. Identical dependencies and the same
generator produce identical files; encoder/library upgrades may change bytes.
These illustrated 2D scenes exercise controlled motion and false positives,
not full perspective/parallax, autofocus, rolling shutter, or real people.
Real-camera validation is still necessary.

## Local fixtures

Keep personal captures and larger evaluation collections in `local/`, which is
ignored by Git. Never rely on local fixtures for the default test suite. To replay
a complete recording through DeskEye's detection pipeline, use `deskeye-replay`
as documented in the technical reference; scenarios can name expected transition
positions and time windows in a TOML sidecar. Personal video recordings and
generated report directories should stay in `local/`; the small, original
synthetic videos above are intentionally committed in `public/`.

Before adding public images, review visible personal information and embedded
metadata, confirm redistribution rights, and document their provenance and any
separate licensing requirements.
