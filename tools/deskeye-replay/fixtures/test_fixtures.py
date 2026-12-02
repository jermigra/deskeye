from pathlib import Path
import tempfile
import tomllib
import unittest

from PIL import Image, ImageChops, ImageDraw

import check
import generate
from spec import BACKGROUND_SEEDS, DISTANCES, FPS, MOVEMENTS, SCENARIOS, SECONDS, TRAVEL


class FixtureTests(unittest.TestCase):
    def test_matrix_has_all_nine_permutations_and_unique_motion_seeds(self):
        self.assertEqual(len(SCENARIOS), 9)
        self.assertEqual({(scenario.background, scenario.distance) for scenario in SCENARIOS},
                         {(background, distance) for background in BACKGROUND_SEEDS for distance in DISTANCES})
        self.assertEqual(len({scenario.seed for scenario in SCENARIOS}), 9)
        self.assertEqual(len({generate.gestures(scenario.seed) for scenario in SCENARIOS}), 9)
        self.assertGreater(DISTANCES["further"].scale, 1)
        self.assertLess(DISTANCES["close"].scale, 4)

    def test_backgrounds_are_fixed_per_level_and_increasing_in_detail(self):
        occupied = []
        for level in BACKGROUND_SEEDS:
            background = generate.background_image(level)
            blank = Image.new("RGB", background.size, background.getpixel((0, 0)))
            changed = ImageChops.difference(background, blank).convert("L")
            occupied.append(sum(changed.histogram()[1:]) / (background.width * background.height))
            for scenario in SCENARIOS:
                if scenario.background == level:
                    self.assertIs(background, generate.background_image(scenario.background))
        self.assertLess(occupied[0], 0.04)
        self.assertLess(occupied[0], occupied[1])
        self.assertLess(occupied[1], 0.2)
        self.assertLess(occupied[1], occupied[2])
        self.assertGreater(occupied[2], 0.25)

    def test_entire_head_stays_in_frame_at_every_source_timestamp(self):
        for scenario in SCENARIOS:
            for index in range(FPS * SECONDS):
                left, top, right, bottom = generate.head_bounds(scenario, index / FPS)
                with self.subTest(scenario=scenario.name, frame=index):
                    self.assertGreaterEqual(left, 12)
                    self.assertGreaterEqual(top, 12)
                    self.assertLessEqual(right, 628)
                    self.assertLessEqual(bottom, 322)

    def test_person_sizes_are_ordered_and_larger_than_the_original_distant_person(self):
        coverage = {distance: [] for distance in DISTANCES}
        for scenario in SCENARIOS:
            for seconds in (0, 45, 51, 57, 90, 120, 126, 132, 179.75):
                alpha = generate.person_layer(scenario, seconds).getchannel("A").crop((0, 0, 640, 334))
                fraction = sum(alpha.histogram()[128:]) / (640 * 360)
                coverage[scenario.distance].append(fraction)
        self.assertGreater(min(coverage["further"]), 0.06)
        self.assertLess(max(coverage["further"]), min(coverage["semi-close"]))
        self.assertLess(max(coverage["semi-close"]), min(coverage["close"]))
        self.assertLess(max(coverage["close"]), 0.30)

    def test_hands_remain_visible_above_the_desk_even_in_close_views(self):
        for scenario in SCENARIOS:
            for index in range(FPS * SECONDS):
                for left, top, right, bottom in generate.hand_bounds(scenario, index / FPS):
                    with self.subTest(scenario=scenario.name, frame=index):
                        self.assertGreaterEqual(left, 4)
                        self.assertGreaterEqual(top, 4)
                        self.assertLessEqual(right, 636)
                        self.assertLessEqual(bottom, 330)

    def test_gestures_are_seeded_continuous_and_include_sharper_movements(self):
        for scenario in SCENARIOS:
            events = generate.gestures(scenario.seed)
            self.assertTrue(any(event.sharp for event in events))
            self.assertTrue(any(not event.sharp for event in events))
            self.assertTrue(any(event.active and not event.sharp for event in events))
            self.assertTrue(any(not event.active for event in events))
            self.assertEqual(events, generate.gestures(scenario.seed))
            for event in events:
                self.assertEqual(generate.gesture_weight(event, event.start), 0)
                self.assertEqual(generate.gesture_weight(event, event.start + event.duration), 0)
                self.assertLess(generate.gesture_weight(event, event.start + 1e-6), 1e-6)
            for seconds in (0, 46, 52, 121, 127, 150):
                self.assertNotEqual(generate.person_pose(scenario, seconds),
                                    generate.person_pose(scenario, seconds + 0.25))

    def test_larger_movements_are_intermittent_and_visibly_move_the_body(self):
        for scenario in SCENARIOS:
            events = generate.gestures(scenario.seed)
            active = [event for event in events if event.active]
            self.assertTrue(all(abs(event.dx) >= 28 for event in active))
            self.assertLess(sum(event.duration for event in active), SECONDS * 0.6)
            for event in events[:-1]:
                self.assertEqual(generate.gesture_weight(event, event.start + event.duration + 1), 0)

    def test_person_stands_and_sits_quickly_independently_of_the_desk(self):
        for scenario in SCENARIOS:
            self.assertEqual(generate.standing_fraction(scenario, 0), 0)
            self.assertEqual(generate.standing_fraction(scenario, 90), 1)
            self.assertEqual(generate.standing_fraction(scenario, 179.75), 0)
            self.assertAlmostEqual(generate.posture_offset(scenario, 0), 0)
            self.assertAlmostEqual(generate.posture_offset(scenario, 90), 0)
            self.assertAlmostEqual(generate.posture_offset(scenario, 179.75), 0)
            for change, motion in zip(generate.posture_changes(scenario.seed), MOVEMENTS):
                self.assertGreater(change.start, motion.start)
                self.assertLess(change.start + change.duration, motion.end)
                self.assertLessEqual(change.duration, 1.6)
                before = generate.posture_offset(scenario, change.start)
                after = generate.posture_offset(scenario, change.start + change.duration)
                visible_shift = (generate.person_pose(scenario, change.start + change.duration).y
                                 - generate.person_pose(scenario, change.start).y)
                if change.standing:
                    self.assertLess(after - before, -15)
                    self.assertLess(visible_shift, -15)
                else:
                    self.assertGreater(after - before, 15)
                    self.assertGreater(visible_shift, 15)
                # The desk has not finished: the head keeps shifting afterward
                # even though the person has completed their posture change.
                self.assertNotEqual(after, generate.posture_offset(scenario, motion.end))

    def test_motion_direction_endpoints_and_round_trip(self):
        self.assertEqual(generate.desk_height(0), 0)
        for motion, previous, target in zip(MOVEMENTS, (0, TRAVEL), (TRAVEL, 0)):
            self.assertEqual(generate.desk_height(motion.start), previous)
            self.assertEqual(generate.desk_height((motion.start + motion.end) / 2), (previous + target) / 2)
            self.assertEqual(generate.desk_height(motion.end), target)
        self.assertEqual(generate.desk_height(SECONDS), 0)

    def test_sidecars_label_both_transitions_with_shared_timings(self):
        for scenario in SCENARIOS:
            sidecar = tomllib.loads(generate.sidecar(scenario))
            self.assertEqual(sidecar["version"], 1)
            self.assertEqual(sidecar["video"], f"{scenario.name}.mp4")
            self.assertEqual(sidecar["initial_position"], "sitting")
            self.assertEqual(len(sidecar["expected_transition"]), 2)
            for expected, motion in zip(sidecar["expected_transition"], MOVEMENTS):
                self.assertEqual(expected["position"], motion.target)
                self.assertEqual(expected["earliest_seconds"], motion.start + 7)
                self.assertEqual(expected["latest_seconds"], motion.end + 4)

    def test_render_is_reproducible_has_noise_and_does_not_modify_shared_background(self):
        scenario = SCENARIOS[0]
        background = generate.background_image(scenario.background)
        original = background.tobytes()
        first = generate.render(scenario, background, 0)
        self.assertEqual(first.size, (640, 360))
        self.assertEqual(first.mode, "RGB")
        self.assertEqual(first.tobytes(), generate.render(scenario, background, 0).tobytes())
        self.assertIsNotNone(ImageChops.difference(first, generate.render(scenario, background, 1)).getbbox())
        self.assertEqual(background.tobytes(), original)

    def test_raised_camera_moves_background_down_but_not_desk(self):
        scenario = SCENARIOS[0]
        background = Image.new("RGB", (640, 480), "white")
        ImageDraw.Draw(background).rectangle((100, 150, 120, 170), fill="blue")
        sitting = generate.compose(scenario, background, 0)
        standing = generate.compose(scenario, background, 70)
        self.assertEqual(sitting.getpixel((110, 60)), (0, 0, 255))
        self.assertEqual(standing.getpixel((110, 140)), (0, 0, 255))
        self.assertEqual(sitting.crop((0, 334, 640, 360)).tobytes(),
                         standing.crop((0, 334, 640, 360)).tobytes())
        self.assertEqual(sitting.crop((30, 299, 60, 334)).tobytes(),
                         standing.crop((30, 299, 60, 334)).tobytes())

    def test_checker_rejects_missing_permutations_and_obsolete_scenarios(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            with self.assertRaises(ValueError):
                check.find_scenarios(directory)
            for scenario in SCENARIOS:
                (directory / f"{scenario.name}.toml").write_text(generate.sidecar(scenario))
            self.assertEqual(len(check.find_scenarios(directory)), 9)
            (directory / "round-trip.toml").write_text("")
            with self.assertRaisesRegex(ValueError, "unexpected.*round-trip"):
                check.find_scenarios(directory)

    def test_unlabeled_failed_or_incomplete_reports_are_rejected(self):
        report = {"evaluation": {"passed": True}, "decoded_frames": 720,
                  "sampled_frames": 540, "processing_fps": 3, "source_fps": 4}
        check.check_report(report, 3)
        for field, invalid in (("evaluation", None), ("evaluation", {"passed": False}),
                               ("decoded_frames", 719), ("sampled_frames", 539),
                               ("processing_fps", 2), ("source_fps", 30)):
            with self.subTest(field=field, invalid=invalid), self.assertRaises(ValueError):
                check.check_report({**report, field: invalid}, 3)
        with self.assertRaisesRegex(ValueError, "counts"):
            check.check_report({**report, "evaluation": {"passed": False}, "decoded_frames": 719}, 3)

    def test_preview_has_nine_cells_and_40_seconds_of_labeled_excerpts(self):
        self.assertEqual(generate.preview_frame(8).size, (1440, 882))
        self.assertEqual(len(generate.PREVIEW_TIMES), 40 * FPS)
        self.assertIn(45, generate.PREVIEW_TIMES)
        self.assertIn(120, generate.PREVIEW_TIMES)


if __name__ == "__main__":
    unittest.main()
