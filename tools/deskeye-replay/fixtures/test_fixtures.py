from dataclasses import replace
import tomllib
import unittest

from PIL import Image, ImageChops, ImageDraw

import check
import generate


class FixtureTests(unittest.TestCase):
    def test_motion_direction_endpoints_and_round_trip(self):
        for scenario in generate.SCENARIOS:
            previous = 80 if scenario.initial == "standing" else 0
            self.assertEqual(generate.desk_height(scenario, 0), previous)
            for motion in scenario.movements:
                target = 80 if motion.target == "standing" else 0
                self.assertEqual(generate.desk_height(scenario, motion.start), previous)
                self.assertEqual(generate.desk_height(scenario, (motion.start + motion.end) / 2),
                                 (previous + target) / 2)
                self.assertEqual(generate.desk_height(scenario, motion.end), target)
                previous = target
            self.assertEqual(generate.desk_height(scenario, 60), previous)

    def test_sidecars_are_labeled_even_without_transitions(self):
        for scenario in generate.SCENARIOS:
            sidecar = tomllib.loads(generate.sidecar(scenario))
            self.assertEqual(sidecar["version"], 1)
            self.assertEqual(sidecar["video"], f"{scenario.name}.mp4")
            self.assertEqual(sidecar["initial_position"], scenario.initial)
            self.assertEqual(len(sidecar["expected_transition"]), len(scenario.movements))
            for expected, motion in zip(sidecar["expected_transition"], scenario.movements):
                self.assertEqual(expected["position"], motion.target)
                self.assertEqual(expected["earliest_seconds"], motion.start + 7)
                self.assertEqual(expected["latest_seconds"], motion.end + 4)

    def test_render_is_reproducible_and_noise_changes_frames(self):
        scenario = generate.SCENARIOS[0]
        room = generate.room(scenario.seed)
        first = generate.render(scenario, room, 0)
        self.assertEqual(first.size, (640, 360))
        self.assertEqual(first.mode, "RGB")
        self.assertEqual(first.tobytes(), generate.render(scenario, room, 0).tobytes())
        self.assertIsNotNone(ImageChops.difference(first, generate.render(scenario, room, 1)).getbbox())

    def test_raised_camera_moves_background_down_but_not_desk(self):
        scenario = generate.SCENARIOS[0]
        background = Image.new("RGB", (640, 480), "white")
        ImageDraw.Draw(background).rectangle((100, 150, 120, 170), fill="blue")
        sitting = generate.render(scenario, background, 0)
        standing = generate.render(replace(scenario, initial="standing"), background, 0)
        # The same wall marker moves down by the scripted 80px travel.
        for frame, point in ((sitting, (110, 60)), (standing, (110, 140))):
            red, green, blue = frame.getpixel(point)
            self.assertLess(red, 4)
            self.assertLess(green, 4)
            self.assertGreater(blue, 250)
        self.assertEqual(sitting.crop((0, 334, 640, 360)).tobytes(),
                         standing.crop((0, 334, 640, 360)).tobytes())
        self.assertEqual(sitting.crop((30, 299, 60, 334)).tobytes(),
                         standing.crop((30, 299, 60, 334)).tobytes())

    def test_unlabeled_or_incomplete_reports_are_rejected(self):
        report = {"evaluation": {"passed": True}, "decoded_frames": 240,
                  "sampled_frames": 180, "processing_fps": 3, "source_fps": 4}
        check.check_report(report, 3)
        for field, invalid in (("evaluation", None), ("evaluation", {"passed": False}),
                               ("decoded_frames", 239), ("sampled_frames", 179),
                               ("processing_fps", 2), ("source_fps", 30)):
            with self.subTest(field=field, invalid=invalid), self.assertRaises(ValueError):
                check.check_report({**report, field: invalid}, 3)


if __name__ == "__main__":
    unittest.main()
