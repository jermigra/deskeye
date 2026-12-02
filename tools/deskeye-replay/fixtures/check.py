#!/usr/bin/env python3
"""Check fixture metadata and replay every scenario at 1, 2, 3, and 4 FPS."""

import argparse
from fractions import Fraction
import json
from pathlib import Path
import subprocess
import sys
import tomllib

from spec import FIXTURES, FPS, HEIGHT, ROOT, SCENARIOS, SECONDS, WIDTH


def find_scenarios(directory: Path) -> list[Path]:
    scenarios = sorted(directory.glob("*.toml"))
    expected = {scenario.name for scenario in SCENARIOS}
    found = {path.stem for path in scenarios}
    if found != expected:
        raise ValueError(f"fixture matrix mismatch: missing {sorted(expected - found)}, "
                         f"unexpected {sorted(found - expected)}")
    return scenarios


def check_metadata(video: Path) -> None:
    result = subprocess.run(
        ["ffprobe", "-v", "error", "-count_frames", "-show_streams", "-of", "json", str(video)],
        check=True, capture_output=True, text=True,
    )
    streams = json.loads(result.stdout)["streams"]
    if len(streams) != 1 or streams[0]["codec_type"] != "video":
        raise ValueError(f"{video}: expected exactly one video stream and no audio")
    stream = streams[0]
    expected = {"codec_name": "h264", "pix_fmt": "yuv420p", "width": WIDTH, "height": HEIGHT}
    for field, value in expected.items():
        if stream[field] != value:
            raise ValueError(f"{video}: {field} should be {value}, got {stream[field]}")
    if (Fraction(stream["avg_frame_rate"]) != FPS
            or Fraction(stream["r_frame_rate"]) != FPS
            or int(stream["nb_read_frames"]) != FPS * SECONDS
            or abs(float(stream["duration"]) - SECONDS) > 0.001):
        raise ValueError(f"{video}: expected {FPS * SECONDS} frames at {FPS} FPS over {SECONDS} seconds")


def check_report(report: dict, fps: int) -> None:
    # Validate counts even when a stress case fails its transition evaluation.
    if (report["decoded_frames"] != FPS * SECONDS
            or report["sampled_frames"] != SECONDS * fps
            or report["processing_fps"] != fps
            or report["source_fps"] != FPS):
        raise ValueError("unexpected replay counts or sampling rate")
    if report["evaluation"] is None:
        raise ValueError("scenario was not evaluated")
    if not report["evaluation"]["passed"]:
        raise ValueError("; ".join(report["evaluation"].get("failures", ["transition evaluation failed"])))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixtures-dir", type=Path, default=FIXTURES)
    parser.add_argument("--replay-bin", type=Path, default=ROOT / "target/debug/deskeye-replay")
    parser.add_argument("--output-dir", type=Path, default=ROOT / "tests/fixtures/local/reports")
    args = parser.parse_args()
    try:
        scenarios = find_scenarios(args.fixtures_dir)
    except ValueError as error:
        parser.error(str(error))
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
                result = subprocess.run(
                    [str(args.replay_bin.resolve()), "--scenario", str(scenario.resolve()),
                     "--processing-fps", str(fps), "--minimum-motion-duration", "4",
                     "--stability-duration", "3", "--output-dir", str(output.resolve())],
                    capture_output=True, text=True,
                )
                if result.returncode not in (0, 1):
                    raise subprocess.CalledProcessError(result.returncode, result.args, stderr=result.stderr)
                check_report(json.loads((output / "summary.json").read_text()), fps)
                if result.returncode != 0:
                    raise ValueError("replay returned failure despite a passing report")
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
