from pathlib import Path
import subprocess
import sys
import tomllib
import unittest
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[1]
DESIGNS = ("app", "sitting", "standing", "sitting-away", "standing-away")


class IconTests(unittest.TestCase):
    def test_generated_icons_are_current(self):
        subprocess.run([sys.executable, str(ROOT / "scripts/generate-icons.py"), "--check"], check=True)

    def test_packaged_and_embedded_icons_share_the_same_files(self):
        manifest = ET.parse(ROOT / "assets/icons/icons.gresource.xml")
        for entry in manifest.findall(".//file"):
            self.assertEqual(entry.attrib["alias"], entry.text.removeprefix("hicolor/"))
            self.assertTrue((ROOT / "assets/icons" / entry.text).is_file())
        self.assertEqual(len(manifest.findall(".//file")), 26)
        cargo = tomllib.loads((ROOT / "Cargo.toml").read_text())
        assets = cargo["package"]["metadata"]["deb"]["variants"]["desktop"]["merge-assets"]["append"]
        svg_assets = {source: destination for source, destination, _ in assets if source.endswith(".svg")}
        self.assertEqual(set(svg_assets), {f"assets/icons/source/{name}.svg" for name in DESIGNS})
        for name in DESIGNS:
            suffix = "" if name == "app" else f"-{name}"
            self.assertEqual(svg_assets[f"assets/icons/source/{name}.svg"],
                             f"usr/share/icons/hicolor/scalable/apps/io.github.jermigra.DeskEye{suffix}.svg")
        self.assertFalse(list((ROOT / "assets/icons/hicolor").rglob("*.svg")))

    def test_only_tray_sizes_and_one_large_launcher_fallback_are_generated(self):
        pngs = list((ROOT / "assets/icons/hicolor").rglob("*.png"))
        self.assertEqual(len(pngs), 26)
        for png in pngs:
            size = png.parent.parent.name
            if png.stem == "io.github.jermigra.DeskEye":
                self.assertIn(size, ("16x16", "22x22", "24x24", "32x32", "48x48", "128x128"))
            else:
                self.assertIn(size, ("16x16", "22x22", "24x24", "32x32", "48x48"))
            self.assertNotIn("unknown", png.name)
            self.assertNotIn("warning", png.name)

    def test_masters_keep_approved_pixel_art_compositions_and_terminal_colors(self):
        directory = ROOT / "assets/icons/source"
        self.assertEqual({path.stem for path in directory.glob("*.svg")}, set(DESIGNS))
        for name in DESIGNS:
            tree = ET.parse(directory / f"{name}.svg")
            art = next(element for element in tree.iter() if element.attrib.get("id") == "terminal-art")
            self.assertEqual(art.attrib["shape-rendering"], "crispEdges")
            self.assertTrue(all(element.tag.endswith("rect") and element.attrib["height"] == "1" for element in art))
            fills = {element.attrib.get("fill") for element in art}
            self.assertIn("#e1aa6f", fills)
            if name.endswith("-away"):
                self.assertFalse({"#674135", "#ad6e44", "#3a9d97", "#e8ad7e"} & fills)
            else:
                self.assertTrue({"#674135", "#3a9d97"} <= fills)
            self.assertEqual("#58538d" in fills, name in ("sitting", "sitting-away"))
            self.assertEqual(art.attrib["transform"], "translate(6,8) scale(2)" if name == "app" else "translate(-2.5,0.75) scale(1.25)")
        app = ET.parse(directory / "app.svg")
        self.assertEqual(app.getroot().attrib["viewBox"], "0 0 64 64")
        tile = next(element for element in app.iter() if element.attrib.get("id") == "tile")
        self.assertEqual(tile.attrib["fill"], "#18353e")
        self.assertIn("#ffbf49", {element.attrib.get("fill") for element in app.iter()})
        self.assertEqual(ET.parse(directory / "standing.svg").getroot().attrib["viewBox"], "0 0 24 24")

    def test_tray_framing_does_not_clip_the_character_or_eye(self):
        furniture = {"#b0714b", "#e1aa6f", "#75493e", "#4c5b75", "#788fa4"}
        for name in DESIGNS[1:]:
            tree = ET.parse(ROOT / f"assets/icons/source/{name}.svg")
            art = next(element for element in tree.iter() if element.attrib.get("id") == "terminal-art")
            for rect in art:
                if rect.attrib["fill"] in furniture:
                    continue  # Only the outer desk edges may be trimmed.
                x = float(rect.attrib["x"]) * 1.25 - 2.5
                y = float(rect.attrib["y"]) * 1.25 + 0.75
                self.assertGreaterEqual(x, 0, (name, rect.attrib))
                self.assertGreaterEqual(y, 0, (name, rect.attrib))
                self.assertLessEqual(x + float(rect.attrib["width"]) * 1.25, 24, (name, rect.attrib))
                self.assertLessEqual(y + float(rect.attrib["height"]) * 1.25, 24, (name, rect.attrib))


if __name__ == "__main__":
    unittest.main()
