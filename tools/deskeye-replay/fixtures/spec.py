"""Shared, dependency-free specification of the nine replay fixtures."""

from dataclasses import dataclass
from pathlib import Path


ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "tests/fixtures/public/synthetic"
WIDTH, HEIGHT, FPS, SECONDS = 640, 360, 4, 180
TRAVEL = 80
BACKGROUND_SEEDS = {"few": 1101, "medium": 2202, "many": 3303}


@dataclass(frozen=True)
class Distance:
    scale: float
    head_y: float


DISTANCES = {
    "close": Distance(3.0, 112),
    "semi-close": Distance(2.35, 132),
    "further": Distance(1.8, 156),
}


@dataclass(frozen=True)
class Movement:
    start: int
    end: int
    target: str


MOVEMENTS = (Movement(45, 57, "standing"), Movement(120, 132, "sitting"))


@dataclass(frozen=True)
class Scenario:
    background: str
    distance: str
    seed: int

    @property
    def name(self) -> str:
        return f"{self.background}-{self.distance}"


SCENARIOS = tuple(
    Scenario(background, distance, 41001 + row * 1000 + column * 101)
    for row, background in enumerate(BACKGROUND_SEEDS)
    for column, distance in enumerate(DISTANCES)
)
