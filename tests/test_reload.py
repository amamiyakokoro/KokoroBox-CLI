"""A failed live reload must leave the previous selection and rules reachable."""
from pathlib import Path
import os
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import yaml

import runtime
from kokoro_i18n import KokoroError


class ReloadTest(unittest.TestCase):
    def test_render_preserves_other_profile_options_and_only_uses_local_mode(self):
        local = dict(port=7890, controller=9999, secret="test", transparent=False)
        raw = b"mode: direct\nprofile: {store-selected: false, store-fake-ip: true}\n"
        cfg = yaml.safe_load(runtime.render(raw, local))
        self.assertEqual(cfg["mode"], "rule")
        self.assertEqual(cfg["profile"], {"store-selected": True, "store-fake-ip": True})
        self.assertEqual(yaml.safe_load(runtime.render(raw, dict(local, mode="global")))["mode"], "global")
        with self.assertRaises(KokoroError):
            runtime.render(raw, dict(local, mode="relay"))

    def test_failed_reload_restores_live_and_saved_profile(self):
        self.check_rollback({}, b"previous runtime", b"previous runtime")

    def test_failed_reload_keeps_live_mode_change(self):
        self.check_rollback({"mode": "direct"}, b"mode: rule\nrules: []\n", b"mode: direct\nrules: []\n")

    def check_rollback(self, prefs, before, expected):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            store = root / "yamls/.kokoro"
            old = store / "profile-old"
            old.mkdir(parents=True)
            (old / "config.yaml").write_bytes(b"rules: [MATCH,DIRECT]")
            (store / "current").symlink_to(old.name)
            raw = root / "yamls/config.yaml"
            raw.symlink_to(".kokoro/current/config.yaml")
            runtime_file = root / "running.yaml"
            runtime_file.write_bytes(before)
            stage = store / "profile-new"
            stage.mkdir()
            (stage / "config.yaml").write_bytes(b"rules: []")
            with (patch.object(runtime, "ROOT", root), patch.object(runtime, "RUN", root),
                  patch.object(runtime, "CONFIG", runtime_file),
                  patch.object(runtime, "settings", return_value={"port": 7890, "controller": 9999,
                                                                "secret": "test", "transparent": False, **prefs}),
                  patch.object(runtime, "validate"), patch.object(runtime, "running", return_value=True),
                  patch.object(runtime, "reload_config", side_effect=[OSError(), None]) as reload):
                with self.assertRaises(KokoroError):
                    runtime.apply_profile(stage)
            self.assertEqual(reload.call_args_list[-1].args, (expected,))
            self.assertEqual(os.readlink(store / "current"), old.name)
            self.assertEqual(raw.read_bytes(), b"rules: [MATCH,DIRECT]")
            self.assertEqual(runtime_file.read_bytes(), expected)

    def test_failed_link_publication_can_reuse_staging_link_for_rollback(self):
        with tempfile.TemporaryDirectory() as tmp:
            stage = Path(tmp)
            current = stage / "current"
            current.symlink_to("old")
            occupied = stage / "directory"
            occupied.mkdir()
            runtime.replace_link(current, "new", stage)
            with self.assertRaises(OSError):
                runtime.replace_link(occupied, "current/config.yaml", stage)
            runtime.replace_link(current, "old", stage)
            self.assertEqual(os.readlink(current), "old")


if __name__ == "__main__":
    unittest.main()
