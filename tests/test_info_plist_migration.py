import json
from pathlib import Path
import plistlib
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import bump_release


class InfoPlistMigrationTests(unittest.TestCase):
    def setUp(self):
        self.config = json.loads((ROOT / "template.json").read_text(encoding="utf-8"))
        self.repository = "miyako/" + self.config["repository"]

    def test_authoritative_plist_is_synchronized(self):
        info = plistlib.loads((ROOT / "Info.plist").read_bytes())
        package = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))
        self.assertEqual(info["CFBundleShortVersionString"], self.config["version"])
        self.assertEqual(info["CFBundleVersion"], self.config["version"])
        self.assertEqual(package["version"], self.config["version"])
        _, updates = bump_release.plan(ROOT, self.config["version"], self.repository)
        self.assertEqual(updates, {})

    def test_next_plan_updates_plist_without_writing(self):
        before = (ROOT / "Info.plist").read_bytes()
        planned = bump_release.next_version(ROOT, "patch", self.repository, tags=[])
        target = planned["version"]
        self.assertEqual(planned, {"version": target, "tag": target})
        self.assertNotEqual(target, self.config["version"])
        _, updates = bump_release.plan(ROOT, target, self.repository)
        self.assertIn("Info.plist", updates)
        info = plistlib.loads(updates["Info.plist"].encode("utf-8"))
        self.assertEqual(info["CFBundleShortVersionString"], target)
        self.assertEqual(info["CFBundleVersion"], target)
        self.assertEqual((ROOT / "Info.plist").read_bytes(), before)


if __name__ == "__main__":
    unittest.main()
