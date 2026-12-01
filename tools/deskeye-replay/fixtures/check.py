#!/usr/bin/env python3
"""Check fixture metadata and replay every scenario at 1, 2, 3, and 4 FPS."""

import argparse
from fractions import Fraction
import json
from pathlib import Path
import subprocess
import sys
import tomllib


ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "tests/fixtures/public/synthetic"


def check_metadata(video: Path) -> None:
    result = subprocess.run(
        ["ffprobe", "-v", "error", "-count_frames", "-show_streams", "-of", "json", str(video)],
        check=True, capture_output=True, text=True,
    )
    streams = json.loads(result.stdout)["streams"]
    if len(streams) != 1 or streams[0]["codec_type"] != "video":
        raise ValueError(f"{video}: expected exactly one video stream and no audio")
    stream = streams[0]
    expected = {"codec_name": "h264", "pix_fmt": "yuv420p", "width": 640, "height": 360}
    for field, value in expected.items():
        if stream[field] != value:
            raise ValueError(f"{video}: {field} should be {value}, got {stream[field]}")
    if (Fraction(stream["avg_frame_rate"]) != 4
            or Fraction(stream["r_frame_rate"]) != 4
            or int(stream["nb_read_frames"]) != 240
            or abs(float(stream["duration"]) - 60) > 0.001):
        raise ValueError(f"{video}: expected 240 frames at 4 FPS over 60 seconds")


def check_report(report: dict, fps: int) -> None:
    # In particular, never treat an unlabeled replay as a successful evaluation.
    if (report["evaluation"] is None or not report["evaluation"]["passed"]
            or report["decoded_frames"] != 240
            or report["sampled_frames"] != 60 * fps
            or report["processing_fps"] != fps
            or report["source_fps"] != 4):
        raise ValueError("unexpected replay counts, sampling rate, or evaluation result")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixtures-dir", type=Path, default=FIXTURES)
    parser.add_argument("--replay-bin", type=Path, default=ROOT / "target/debug/deskeye-replay")
    parser.add_argument("--output-dir", type=Path, default=ROOT / "tests/fixtures/local/reports")
    args = parser.parse_args()
    scenarios = sorted(args.fixtures_dir.glob("*.toml"))
    if len(scenarios) != 10:
        parser.error(f"expected ten scenarios in {args.fixtures_dir}, found {len(scenarios)}")
    if not args.replay_bin.is_file():
        parser.error("build deskeye-replay first, or provide --replay-bin")
    failures = []
    for scenario in scenarios:
        try:
            description = tomllib.loads(scenario.read_text())
            if "expected_transition" not in description:
                raise ValueError(f"{scenario}: missing transition expectations")
            check_metadata(scenario.parent / description["video"])
        except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
            failures.append(f"{scenario.stem}: {error}")
            continue
        for fps in range(1, 5):
            output = args.output_dir / scenario.stem / f"{fps}fps"
            try:
                subprocess.run(
                    [str(args.replay_bin.resolve()), "--scenario", str(scenario.resolve()),
                     "--processing-fps", str(fps), "--minimum-motion-duration", "4",
                     "--stability-duration", "3", "--output-dir", str(output.resolve())],
                    check=True, capture_output=True, text=True,
                )
                check_report(json.loads((output / "summary.json").read_text()), fps)
                print(f"PASS {scenario.stem} at {fps} FPS", flush=True)
            except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
                detail = error.stderr if isinstance(error, subprocess.CalledProcessError) else str(error)
                failures.append(f"{scenario.stem} at {fps} FPS: {detail}")
    for failure in failures:
        print(f"FAIL {failure}", file=sys.stderr)
    print(f"{len(failures)} failure(s). Reports: {args.output_dir}")
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
