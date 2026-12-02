#!/usr/bin/env python3
"""Render small, original synthetic recordings for deskeye-replay."""

import argparse
from dataclasses import dataclass
from functools import lru_cache
import math
from pathlib import Path
import random
import subprocess
import tempfile

from PIL import Image, ImageDraw, ImageEnhance, ImageFont

from spec import (
    BACKGROUND_SEEDS, DISTANCES, FIXTURES, FPS, HEIGHT, MOVEMENTS, ROOT,
    SCENARIOS, SECONDS, TRAVEL, WIDTH, Scenario,
)


def desk_height(seconds: float) -> float:
    height = 0.0
    for movement in MOVEMENTS:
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


def medium_room(seed: int) -> Image.Image:
    canvas = sparse_room(seed)
    draw = ImageDraw.Draw(canvas)
    rng = random.Random(seed)
    # The same plain wall, with one modest shelf and a small plant added.
    draw.rectangle((140, 282, 304, 290), fill=(111, 83, 60))
    for index, x in enumerate(range(149, 294, 24)):
        top = 282 - rng.randrange(26, 47)
        color = ((92, 116, 125), (153, 110, 86), (133, 142, 101))[index % 3]
        draw.rectangle((x, top, x + 15, 281), fill=color)
        draw.line((x + 3, top + 7, x + 12, top + 7), fill=(214, 202, 175), width=2)
    draw.polygon(((451, 320), (457, 349), (483, 349), (489, 320)), fill=(158, 99, 72))
    for x, y in ((444, 299), (461, 281), (480, 292), (498, 307)):
        draw.line((470, 323, x, y), fill=(71, 101, 64), width=3)
        draw.ellipse((x - 9, y - 5, x + 9, y + 5), fill=(83, 119, 74))
    return canvas


@lru_cache(maxsize=3)
def background_image(background: str) -> Image.Image:
    builder = {"few": sparse_room, "medium": medium_room, "many": room}[background]
    return builder(BACKGROUND_SEEDS[background])


@dataclass(frozen=True)
class Gesture:
    start: float
    duration: float
    dx: float
    dy: float
    left_hand: float
    right_hand: float
    sharp: bool
    active: bool


@lru_cache(maxsize=9)
def gestures(seed: int) -> tuple[Gesture, ...]:
    rng = random.Random(seed)
    events = []
    start = rng.uniform(1, 3)
    while start < SECONDS:
        kind = rng.random()
        sharp, active = kind < 0.14, kind < 0.48
        duration = rng.uniform(0.9, 1.6) if sharp else rng.uniform(4, 8) if active else rng.uniform(2, 4)
        # Deliberate sideways leans/reaches interrupt quiet activity. Strong
        # movements cannot randomly collapse to near-zero horizontal amplitude.
        dx = rng.choice((-1, 1)) * rng.uniform(28, 46) if active else rng.uniform(-6, 6)
        dy = rng.uniform(-11, 11) if active else rng.uniform(-2, 2)
        hand_range = 50 if sharp else 40 if active else 10
        events.append(Gesture(start, duration, dx, dy,
                              rng.uniform(-hand_range, hand_range),
                              rng.uniform(-hand_range, hand_range), sharp, active))
        start += duration + rng.uniform(2, 6)
    return tuple(events)


def smoothstep(value: float) -> float:
    value = max(0.0, min(1.0, value))
    return value * value * (3 - 2 * value)


def gesture_weight(event: Gesture, seconds: float) -> float:
    if seconds <= event.start or seconds >= event.start + event.duration:
        return 0.0
    phase = (seconds - event.start) / event.duration
    attack = 0.18 if event.sharp else 0.4
    return smoothstep(phase / attack) * smoothstep((1 - phase) / 0.4)


@dataclass(frozen=True)
class PostureChange:
    start: float
    duration: float
    standing: float


@lru_cache(maxsize=9)
def posture_changes(seed: int) -> tuple[PostureChange, ...]:
    rng = random.Random(seed + 7919)
    return tuple(PostureChange(movement.start + rng.uniform(3, 5), rng.uniform(1, 1.6),
                               float(movement.target == "standing"))
                 for movement in MOVEMENTS)


def standing_fraction(scenario: Scenario, seconds: float) -> float:
    standing = 0.0
    for change in posture_changes(scenario.seed):
        if seconds <= change.start:
            break
        fraction = smoothstep((seconds - change.start) / change.duration)
        standing += (change.standing - standing) * fraction
        if fraction < 1:
            break
    return standing


def posture_offset(scenario: Scenario, seconds: float) -> float:
    # Camera elevation changes over 12 seconds, but the person stands/sits in
    # about 1 second, independently. They move UP quickly while standing and
    # DOWN quickly while sitting; the camera keeps moving afterward. At the
    # endpoints the two effects cancel, restoring the approved head framing.
    scale = DISTANCES[scenario.distance].scale / DISTANCES["close"].scale
    return 40 * scale * (desk_height(seconds) / TRAVEL - standing_fraction(scenario, seconds))


@dataclass(frozen=True)
class Pose:
    x: float
    y: float
    left_hand: float
    right_hand: float


def person_pose(scenario: Scenario, seconds: float) -> Pose:
    distance = DISTANCES[scenario.distance]
    scale = distance.scale / DISTANCES["close"].scale
    phase = (scenario.seed % 997) / 997 * math.tau
    dx = 3 * math.sin(seconds * 0.43 + phase) + 2 * math.sin(seconds * 0.19 + phase * 2)
    dy = 1.6 * math.sin(seconds * 0.57 + phase) + 0.8 * math.sin(seconds * 0.29)
    left_hand = 2 * math.sin(seconds * 0.7 + phase)
    right_hand = 2 * math.sin(seconds * 0.6 - phase)
    for event in gestures(scenario.seed):
        weight = gesture_weight(event, seconds)
        dx += event.dx * weight
        dy += event.dy * weight
        left_hand += event.left_hand * weight
        right_hand += event.right_hand * weight
    y = distance.head_y + posture_offset(scenario, seconds) + dy * scale
    # Bound poses, not the background/camera, to retain the approved framing
    # during larger leans. Hands can gesture broadly without disappearing
    # below the foreground desk edge.
    y = max(13 + 28 * distance.scale, min(321 - 28 * distance.scale, y))
    hand_min = 5 + HAND_RADIUS * distance.scale - y - HAND_Y * distance.scale
    hand_max = 329 - HAND_RADIUS * distance.scale - y - HAND_Y * distance.scale
    return Pose(340 + dx * scale, y,
                max(hand_min, min(hand_max, left_hand * scale)),
                max(hand_min, min(hand_max, right_hand * scale)))


def head_bounds(scenario: Scenario, seconds: float) -> tuple[float, float, float, float]:
    pose = person_pose(scenario, seconds)
    scale = DISTANCES[scenario.distance].scale
    return (pose.x - 23 * scale, pose.y - 28 * scale,
            pose.x + 23 * scale, pose.y + 28 * scale)


HAND_X, HAND_Y, HAND_RADIUS = 53, 48, 6


def hand_bounds(scenario: Scenario, seconds: float) -> tuple:
    pose = person_pose(scenario, seconds)
    scale = DISTANCES[scenario.distance].scale
    radius = HAND_RADIUS * scale
    return tuple((pose.x + side * HAND_X * scale - radius, pose.y + HAND_Y * scale + hand - radius,
                  pose.x + side * HAND_X * scale + radius, pose.y + HAND_Y * scale + hand + radius)
                 for side, hand in ((-1, pose.left_hand), (1, pose.right_hand)))


def person_layer(scenario: Scenario, seconds: float) -> Image.Image:
    pose = person_pose(scenario, seconds)
    scale = DISTANCES[scenario.distance].scale
    # Draw at twice the original sprite resolution for smoother large faces.
    sprite = Image.new("RGBA", (400, 360))
    draw = ImageDraw.Draw(sprite)

    def point(x: float, y: float) -> tuple[float, float]:
        return 200 + x * 2, 60 + y * 2

    def box(left: float, top: float, right: float, bottom: float) -> tuple:
        return point(left, top), point(right, bottom)

    skin, shirt = (187, 132, 98), (54, 84, 119)
    draw.rectangle(box(-9, 20, 9, 40), fill=skin)
    draw.polygon([point(x, y) for x, y in ((-34, 32), (34, 32), (48, 126), (-48, 126))], fill=shirt)
    for y in (52, 72, 92, 112):
        draw.line((point(-31, y), point(31, y)), fill=(69, 100, 134), width=3)
    for side, hand in ((-1, pose.left_hand), (1, pose.right_hand)):
        wrist_x, wrist_y = side * HAND_X, HAND_Y + hand / scale
        draw.line((point(side * 28, 44), point(side * 44, 69), point(wrist_x, wrist_y)),
                  fill=shirt, width=25)
        draw.ellipse(box(wrist_x - HAND_RADIUS, wrist_y - HAND_RADIUS,
                         wrist_x + HAND_RADIUS, wrist_y + HAND_RADIUS), fill=skin)
    draw.ellipse(box(-22, -24, 22, 28), fill=skin)
    draw.pieslice(box(-23, -28, 23, 17), 180, 360, fill=(49, 40, 34))
    for x in (-8, 8):
        draw.ellipse(box(x - 1.4, -1, x + 1.4, 2), fill=(42, 38, 33))
    draw.arc(box(-7, 8, 7, 18), 10, 170, fill=(119, 74, 55), width=2)
    sprite = sprite.resize((round(200 * scale), round(180 * scale)), Image.Resampling.LANCZOS)
    foreground = Image.new("RGBA", (WIDTH, HEIGHT))
    foreground.paste(sprite, (round(pose.x - 100 * scale), round(pose.y - 30 * scale)))
    return foreground


def compose(scenario: Scenario, background: Image.Image, seconds: float) -> Image.Image:
    height = desk_height(seconds)
    # A raised camera sees higher into the room, so fixed features move DOWN.
    top = 100 - height
    frame = background.transform((WIDTH, HEIGHT), Image.Transform.AFFINE,
                                 (1, 0, 0, 0, 1, top), Image.Resampling.BILINEAR)
    person = person_layer(scenario, seconds)
    frame.paste(person, (0, 0), person)
    draw = ImageDraw.Draw(frame)
    # The desk edge and mug move WITH the camera: they must not pan with the room.
    draw.rectangle((0, 334, WIDTH, HEIGHT), fill=(138, 102, 67))
    draw.line((0, 335, WIDTH, 335), fill=(198, 159, 106), width=3)
    for y in (345, 356):
        draw.line((0, y, WIDTH, y), fill=(129, 92, 60))
    draw.ellipse((54, 311, 74, 330), outline=(210, 204, 185), width=4)
    draw.rectangle((30, 302, 59, 333), fill=(216, 211, 192))
    draw.ellipse((30, 299, 59, 307), fill=(85, 67, 51))
    return frame


def render(scenario: Scenario, background: Image.Image, frame_index: int) -> Image.Image:
    seconds = frame_index / FPS
    frame = compose(scenario, background, seconds)
    exposure = 1 + 0.006 * math.sin(seconds * 0.4)
    exposure += 0.012 * math.sin(seconds * 0.17 + scenario.seed)
    frame = ImageEnhance.Brightness(frame).enhance(exposure)
    rng = random.Random(scenario.seed * 1000 + frame_index)
    noise = Image.frombytes("L", frame.size, rng.randbytes(WIDTH * HEIGHT)).convert("RGB")
    return Image.blend(frame, noise, 0.012)


def sidecar(scenario: Scenario) -> str:
    lines = [
        "# Generated by tools/deskeye-replay/fixtures/generate.py; original MIT-licensed artwork.",
        f"# Background: {scenario.background}; distance: {scenario.distance}; motion seed: {scenario.seed}.",
        "# 180s at 4 FPS. Raise at 45-57s; lower at 120-132s; independent foreground activity throughout.",
        "# Intermittent larger movements; person stands/sits quickly during the slower desk transitions.",
        "# Default replay settings: 4s minimum motion + 3s confirmation.",
        "# Continued directional motion can provide confirmation before the desk stops.",
        "# Windows allow 1-4 FPS sampling latency and brief weak foreground evidence.",
        "version = 1", f'video = "{scenario.name}.mp4"',
        'initial_position = "sitting"',
    ]
    for movement in MOVEMENTS:
        # Seven seconds of evidence, with up to four seconds for sampling and
        # brief weak observations. These windows are NOT fitted to replay output.
        lines.extend(("", f"# Physical desk motion: {movement.start}-{movement.end}s.",
                      "[[expected_transition]]", f'position = "{movement.target}"',
                      f"earliest_seconds = {movement.start + 7}.0",
                      f"latest_seconds = {movement.end + 4}.0"))
    return "\n".join(lines) + "\n"


def encode(video: Path, frames, size: tuple[int, int]) -> None:
    command = [
        "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
        "-f", "rawvideo", "-pixel_format", "rgb24", "-video_size", f"{size[0]}x{size[1]}",
        "-framerate", str(FPS), "-i", "pipe:0", "-an", "-c:v", "libx264",
        "-preset", "slow", "-crf", "25", "-pix_fmt", "yuv420p", "-threads", "1",
        "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:v", "+bitexact",
        "-movflags", "+faststart", str(video),
    ]
    with subprocess.Popen(command, stdin=subprocess.PIPE) as encoder:
        try:
            for frame in frames:
                if frame.mode != "RGB" or frame.size != size:
                    raise ValueError("encoder needs RGB frames of the declared size")
                encoder.stdin.write(frame.tobytes())
        finally:
            encoder.stdin.close()
        if encoder.wait() != 0:
            raise RuntimeError(f"ffmpeg failed for {video}")


def generate(scenario: Scenario, output: Path) -> None:
    background = background_image(scenario.background)
    # Publish only complete encodings; do not leave a truncated committed MP4
    # behind if ffmpeg fails or generation is interrupted.
    with tempfile.TemporaryDirectory(prefix=".render-", dir=output) as temporary:
        video = Path(temporary) / f"{scenario.name}.mp4"
        encode(video, (render(scenario, background, index) for index in range(FPS * SECONDS)),
               (WIDTH, HEIGHT))
        video.replace(output / video.name)
    (output / f"{scenario.name}.toml").write_text(sidecar(scenario))
    print(f"Generated {scenario.name}", flush=True)


PREVIEW_SIZE = (1440, 882)
# Preview-only excerpts have labeled source timestamps; the full fixtures have
# no cuts and use every frame from 0 to 179.75s.
PREVIEW_TIMES = tuple(index / FPS for start, end in ((8, 16), (44, 60), (119, 135))
                      for index in range(start * FPS, end * FPS))


def preview_frame(seconds: float) -> Image.Image:
    sheet = Image.new("RGB", PREVIEW_SIZE, (243, 240, 232))
    labels = ImageDraw.Draw(sheet)
    font = ImageFont.load_default(size=16)
    for index, scenario in enumerate(SCENARIOS):
        row, column = divmod(index, 3)
        x, y = column * 480, row * 294
        frame = render(scenario, background_image(scenario.background), round(seconds * FPS))
        sheet.paste(frame.resize((480, 270), Image.Resampling.LANCZOS), (x, y + 24))
        labels.text((x + 6, y + 3), f"{scenario.background} features / {scenario.distance} / {seconds:.2f}s",
                    font=font, fill=(38, 38, 38))
    return sheet


def preview(output: Path) -> None:
    sheet = output / "contact-sheet.png"
    preview_frame(8).save(sheet)
    print(f"Still preview: {sheet}", flush=True)
    with tempfile.TemporaryDirectory(prefix=".preview-", dir=output) as temporary:
        video = Path(temporary) / "motion-preview.mp4"
        encode(video, (preview_frame(seconds) for seconds in PREVIEW_TIMES), PREVIEW_SIZE)
        video.replace(output / video.name)
    print(f"Animated preview: {output / 'motion-preview.mp4'} (40s; idle, raise, lower excerpts)", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path)
    parser.add_argument("--preview", action="store_true", help="Only render a still sheet and animated montage")
    args = parser.parse_args()
    output = args.output_dir or (ROOT / "tests/fixtures/local/preview-matrix" if args.preview else FIXTURES)
    output.mkdir(parents=True, exist_ok=True)
    if args.preview:
        preview(output)
        return
    for scenario in SCENARIOS:
        generate(scenario, output)


if __name__ == "__main__":
    main()
