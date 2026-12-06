"""Release validation tests; require only Python 3.11 or newer."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "release-version.py"


class ReleaseVersionTests(unittest.TestCase):
    def run_version(self, version="0.1.0", tag=None):
        with tempfile.TemporaryDirectory() as directory:
            manifest = Path(directory) / "Cargo.toml"
            manifest.write_text(f'[package]\nversion = "{version}"\n')
            command = [sys.executable, str(SCRIPT), "--manifest", str(manifest)]
            if tag is not None:
                command.extend(["--tag", tag])
            return subprocess.run(command, capture_output=True, text=True, check=False)

    def test_reads_version_without_a_tag(self):
        result = self.run_version()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "0.1.0\n")

    def test_accepts_matching_tag(self):
        result = self.run_version(tag="v0.1.0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "0.1.0\n")

    def test_rejects_mismatched_tag(self):
        result = self.run_version(tag="v0.2.0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not match", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_rejects_missing_tag_prefix(self):
        result = self.run_version(tag="0.1.0")
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_empty_tag(self):
        result = self.run_version(tag="")
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_nonstable_or_invalid_versions(self):
        for version in ["0.1.0-rc.1", "0.1.0+build.1", "01.1.0", "1.2", "1.2.3/other"]:
            with self.subTest(version=version):
                result = self.run_version(version=version)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")

    def test_accepts_multidigit_versions(self):
        result = self.run_version(version="12.34.56", tag="v12.34.56")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "12.34.56\n")


if __name__ == "__main__":
    unittest.main()
