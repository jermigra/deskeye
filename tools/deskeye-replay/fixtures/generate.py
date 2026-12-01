#!/usr/bin/env python3
"""Render small, original synthetic recordings for deskeye-replay."""

import argparse
from dataclasses import dataclass, replace
import math
from pathlib import Path
import random
import subprocess
import tempfile

from PIL import Image, ImageDraw, ImageEnhance


ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "tests/fixtures/public/synthetic"
WIDTH, HEIGHT, FPS, SECONDS = 640, 360, 4, 60
TRAVEL = 80


@dataclass(frozen=True)
class Movement:
    start: int
    end: int
    target: str


@dataclass(frozen=True)
class Scenario:
    name: str
    initial: str
    seed: int
    activity: str
    description: str
    movements: tuple[Movement, ...] = ()
    sparse: bool = False


DETAILED_SCENARIOS = (
    Scenario("quiet-sitting", "sitting", 101, "none",
             "Stationary sitting desk; mild sensor noise and exposure drift."),
    Scenario("foreground-activity", "sitting", 202, "busy",
             "Stationary desk; a person leans, gestures, and crosses the view."),
    Scenario("raise-desk", "sitting", 303, "light",
             "Desk rises at 15-25s; light independent foreground activity.",
             (Movement(15, 25, "standing"),)),
    Scenario("lower-desk", "standing", 404, "busy",
             "Desk lowers at 15-25s; foreground movement and partial occlusion.",
             (Movement(15, 25, "sitting"),)),
    Scenario("round-trip", "sitting", 505, "busy",
             "Desk rises at 10-20s and lowers at 35-45s; foreground activity.",
             (Movement(10, 20, "standing"), Movement(35, 45, "sitting"))),
)

SCENARIOS = DETAILED_SCENARIOS + tuple(
    replace(scenario, name=f"sparse-{scenario.name}", seed=scenario.seed + 1000,
            activity="still" if scenario.activity == "none" else scenario.activity,
            description=(f"{scenario.description} Mostly blank wall with three landmarks; "
                         "large nearby foreground person."), sparse=True)
    for scenario in DETAILED_SCENARIOS
)


def desk_height(scenario: Scenario, seconds: float) -> float:
    height = float(TRAVEL if scenario.initial == "standing" else 0)
    for movement in scenario.movements:
        if seconds <= movement.start:
            break
        target = float(TRAVEL if movement.target == "standing" else 0)
        fraction = min(1.0, (seconds - movement.start) / (movement.end - movement.start))
        height += (target - height) * fraction
        if fraction < 1.0:
            break
    return height


def room(seed: int) -> Image.Image:
    """A tall room canvas allows panning without black or reflected borders."""
    rng = random.Random(seed)
    canvas = Image.new("RGB", (WIDTH, HEIGHT + TRAVEL + 40), (209, 202, 185))
    draw = ImageDraw.Draw(canvas)
    # Small plaster flecks provide non-periodic texture even on the blank wall.
    for _ in range(2600):
        x, y = rng.randrange(WIDTH), rng.randrange(canvas.height)
        shade = rng.randrange(178, 220)
        draw.rectangle((x, y, x + 1, y + 1), fill=(shade, shade - 5, shade - 15))

    # Window looking onto irregular brickwork, with fixed room/window frames.
    draw.rectangle((18, 30, 190, 385), fill=(80, 91, 90))
    for row, y in enumerate(range(37, 380, 19)):
        for x in range(25 - (row % 2) * 24, 185, 48):
            shade = rng.randrange(110, 158)
            draw.rectangle((max(25, x), y, min(183, x + 43), y + 14),
                           fill=(shade, shade - 37, shade - 48))
    for x in (20, 99, 184):
        draw.rectangle((x, 30, x + 6, 385), fill=(229, 229, 216))
    for y in (30, 205, 380):
        draw.rectangle((18, y, 190, y + 6), fill=(229, 229, 216))

    # Two framed pictures with original abstract shapes (no external assets).
    for left, top in ((232, 78), (385, 45)):
        draw.rectangle((left, top, left + 119, top + 103), fill=(63, 56, 48))
        draw.rectangle((left + 6, top + 6, left + 113, top + 97), fill=(160, 184, 180))
        for _ in range(28):
            x, y = left + rng.randrange(12, 95), top + rng.randrange(12, 80)
            color = rng.choice(((56, 99, 106), (202, 159, 89), (99, 128, 104)))
            draw.ellipse((x, y, x + rng.randrange(4, 19), y + rng.randrange(4, 16)), fill=color)

    # Bookshelves, books, and a plant spread trackable details across the view.
    for y in (270, 358):
        draw.rectangle((222, y, 608, y + 9), fill=(96, 69, 48))
        x = 231
        while x < 592:
            width = rng.randrange(10, 23)
            top = y - rng.randrange(37, 70)
            color = rng.choice(((72, 99, 116), (151, 81, 65), (170, 147, 94), (81, 113, 84)))
            draw.rectangle((x, top, x + width, y - 1), fill=color)
            draw.line((x + 3, top + 8, x + width - 2, top + 8), fill=(215, 202, 169), width=2)
            x += width + 3
    draw.rectangle((0, 427, WIDTH, canvas.height), fill=(126, 107, 84))
    for x in range(0, WIDTH, 53):
        draw.line((x, 427, x - 40, canvas.height), fill=(103, 86, 68), width=2)
    draw.rectangle((0, 417, WIDTH, 426), fill=(231, 224, 200))
    draw.polygon(((542, 412), (550, 456), (589, 456), (599, 412)), fill=(161, 92, 62))
    for _ in range(19):
        x, y = rng.randrange(515, 625), rng.randrange(327, 412)
        draw.line((570, 421, x, y), fill=(56, 91, 54), width=3)
        draw.ellipse((x - 9, y - 5, x + 9, y + 5), fill=(69, 111, 65))
    return canvas


def sparse_room(seed: int) -> Image.Image:
    """Only three small wall objects; no plaster texture, shelves, or brickwork."""
    rng = random.Random(seed)
    shade = rng.randrange(198, 213)
    canvas = Image.new("RGB", (WIDTH, HEIGHT + TRAVEL + 40), (shade, shade - 7, shade - 18))
    draw = ImageDraw.Draw(canvas)
    # A small framed print, a plain clock, and a light switch. Everything else
    # is featureless wall, including the parts revealed by camera travel.
    draw.rectangle((32, 145, 100, 207), fill=(94, 82, 69))
    draw.rectangle((37, 150, 95, 202), fill=(176, 188, 174))
    draw.polygon(((44, 192), (64, 165), (88, 192)), fill=(100, 128, 116))
    draw.ellipse((539, 95, 593, 149), fill=(234, 229, 212), outline=(104, 99, 86), width=3)
    draw.line((566, 105, 566, 122, 580, 129), fill=(86, 82, 73), width=3)
    draw.rectangle((553, 290, 577, 320), fill=(229, 223, 206), outline=(164, 157, 141), width=2)
    draw.rectangle((562, 298, 569, 312), fill=(181, 176, 160))
    return canvas


def draw_person(frame: Image.Image, seconds: float, activity: str, height: float) -> None:
    if activity == "none":
        return
    # A near-desk person moves independently, rather than translating with the
    # background. Their modest apparent y shift also models camera elevation.
    x = 476 + 17 * math.sin(seconds * 0.65)
    y = 196 + 10 * math.sin(seconds * 1.1) + height * 0.25
    if activity == "busy":
        # Walk across part of the view at 5-9s, 19-23s, 39-43s, and 51-55s.
        for start in (5, 19, 39, 51):
            if start <= seconds < start + 4:
                x = 710 - 210 * (seconds - start)
                y -= 24
                break
        y += 13 * math.sin(seconds * 1.9)
    draw_person_shape(frame, x, y, seconds)


def draw_person_shape(frame: Image.Image, x: float, y: float, seconds: float) -> None:
    draw = ImageDraw.Draw(frame)
    skin, shirt = (187, 132, 98), (54, 84, 119)
    draw.polygon(((x - 34, y + 32), (x + 34, y + 32),
                  (x + 48, y + 126), (x - 48, y + 126)), fill=shirt)
    for dy in range(47, 119, 12):
        draw.line((x - 31, y + dy, x + 31, y + dy), fill=(69, 100, 134), width=2)
    draw.ellipse((x - 22, y - 24, x + 22, y + 28), fill=skin)
    draw.pieslice((x - 23, y - 28, x + 23, y + 17), 180, 360, fill=(49, 40, 34))
    draw.ellipse((x + 7, y - 1, x + 10, y + 2), fill=(42, 38, 33))
    wave = 20 * math.sin(seconds * 2.4)
    draw.line((x - 28, y + 45, x - 55, y + 76, x - 78, y + 62 + wave), fill=shirt, width=14)
    draw.ellipse((x - 85, y + 55 + wave, x - 71, y + 69 + wave), fill=skin)


def near_person(seconds: float, activity: str, height: float) -> Image.Image:
    """A four-times larger bust, cropped naturally by the camera's field of view."""
    if activity == "still":
        seconds = 0
    x = 340 + 24 * math.sin(seconds * 0.65)
    y = 45 + 6 * math.sin(seconds * 1.1) + height * 0.25
    if activity == "busy":
        # Lean to one side and back, continuously (no teleporting/cuts). The
        # larger body intermittently hides the few wall landmarks.
        for start in (5, 19, 39, 51):
            if start <= seconds < start + 4:
                x += 90 * math.sin(math.pi * (seconds - start) / 4)
                break
        y += 8 * math.sin(seconds * 1.9)
    person = Image.new("RGBA", (200, 180))
    draw_person_shape(person, 100, 30, seconds)
    person = person.resize((800, 720), Image.Resampling.BILINEAR)
    foreground = Image.new("RGBA", (WIDTH, HEIGHT))
    foreground.paste(person, (round(x - 400), round(y - 120)))
    return foreground


def render(scenario: Scenario, background: Image.Image, frame_index: int) -> Image.Image:
    seconds = frame_index / FPS
    height = desk_height(scenario, seconds)
    # A raised camera sees higher into the room, so fixed features move DOWN.
    top = 100 - height
    frame = background.transform((WIDTH, HEIGHT), Image.Transform.AFFINE,
                                 (1, 0, 0, 0, 1, top), Image.Resampling.BILINEAR)
    if scenario.sparse:
        person = near_person(seconds, scenario.activity, height)
        frame.paste(person, (0, 0), person)
    else:
        draw_person(frame, seconds, scenario.activity, height)
    draw = ImageDraw.Draw(frame)
    # The desk edge and mug move WITH the camera: they must not pan with the room.
    draw.rectangle((0, 334, WIDTH, HEIGHT), fill=(138, 102, 67))
    draw.line((0, 335, WIDTH, 335), fill=(198, 159, 106), width=3)
    for y in (345, 356):
        draw.line((0, y, WIDTH, y), fill=(129, 92, 60))
    draw.ellipse((54, 311, 74, 330), outline=(210, 204, 185), width=4)
    draw.rectangle((30, 302, 59, 333), fill=(216, 211, 192))
    draw.ellipse((30, 299, 59, 307), fill=(85, 67, 51))
    exposure = 1 + 0.006 * math.sin(seconds * 0.4)
    if scenario.activity == "busy":
        exposure += 0.025 * math.sin(seconds * 0.17)
    frame = ImageEnhance.Brightness(frame).enhance(exposure)
    rng = random.Random(scenario.seed * 1000 + frame_index)
    noise = Image.frombytes("L", frame.size, rng.randbytes(WIDTH * HEIGHT)).convert("RGB")
    return Image.blend(frame, noise, 0.012)


def sidecar(scenario: Scenario) -> str:
    lines = [
        "# Generated by tools/deskeye-replay/fixtures/generate.py; original MIT-licensed artwork.",
        f"# {scenario.description}",
        "# Default replay settings: 4s minimum motion + 3s confirmation.",
        "# Continued directional motion can provide confirmation before the desk stops.",
        "# Windows allow 1-4 FPS sampling latency and brief weak foreground evidence.",
        "version = 1", f'video = "{scenario.name}.mp4"',
        f'initial_position = "{scenario.initial}"',
    ]
    if not scenario.movements:
        lines.append("expected_transition = []")
    for movement in scenario.movements:
        # Seven seconds of evidence, with up to four seconds for sampling and
        # brief weak observations. These windows are NOT fitted to replay output.
        lines.extend(("", f"# Physical desk motion: {movement.start}-{movement.end}s.",
                      "[[expected_transition]]", f'position = "{movement.target}"',
                      f"earliest_seconds = {movement.start + 7}.0",
                      f"latest_seconds = {movement.end + 4}.0"))
    return "\n".join(lines) + "\n"


def generate(scenario: Scenario, output: Path) -> None:
    background = sparse_room(scenario.seed) if scenario.sparse else room(scenario.seed)
    # Publish only complete encodings; do not leave a truncated committed MP4
    # behind if ffmpeg fails or generation is interrupted.
    with tempfile.TemporaryDirectory(prefix=".render-", dir=output) as temporary:
        video = Path(temporary) / f"{scenario.name}.mp4"
        command = [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "rawvideo", "-pixel_format", "rgb24", "-video_size", f"{WIDTH}x{HEIGHT}",
            "-framerate", str(FPS), "-i", "pipe:0", "-an", "-c:v", "libx264",
            "-preset", "slow", "-crf", "25", "-pix_fmt", "yuv420p", "-threads", "1",
            "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:v", "+bitexact",
            "-movflags", "+faststart", str(video),
        ]
        with subprocess.Popen(command, stdin=subprocess.PIPE) as encoder:
            try:
                for index in range(FPS * SECONDS):
                    encoder.stdin.write(render(scenario, background, index).tobytes())
            finally:
                encoder.stdin.close()
            if encoder.wait() != 0:
                raise RuntimeError(f"ffmpeg failed for {scenario.name}")
        video.replace(output / video.name)
    (output / f"{scenario.name}.toml").write_text(sidecar(scenario))
    print(f"Generated {scenario.name}", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, default=FIXTURES)
    args = parser.parse_args()
    args.output_dir.mkdir(parents=True, exist_ok=True)
    for scenario in SCENARIOS:
        generate(scenario, args.output_dir)


if __name__ == "__main__":
    main()
