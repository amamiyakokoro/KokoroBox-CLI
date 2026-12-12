"""Exercise the real cron policy without touching the host crontab or the network."""
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import schedule
from kokoro_i18n import KokoroError


class ScheduleTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.history = root / "yamls/.kokoro/sync.json"
        self.history.parent.mkdir(parents=True)
        self.others = "SHELL=/bin/bash\n@daily /bin/echo hello\n0 * * * * /bin/other # kokorobox-sync\n"
        self.cron = self.others
        self.writes = self.syncs = 0
        self.now = schedule.hour_start(1750000000)
        for mock in (patch.object(schedule, "ROOT", root), patch.object(schedule, "RUN", root / "run"),
                     patch("schedule.shutil.which", return_value="/usr/bin/crontab"),
                     patch("schedule.time.time", side_effect=lambda: self.now),
                     patch("schedule.subprocess.run", side_effect=self.execute)):
            mock.start()
            self.addCleanup(mock.stop)

    def execute(self, args, **kwargs):
        if args == ["crontab", "-l"]:
            return subprocess.CompletedProcess(args, 0, stdout=self.cron)
        if args == ["crontab", "-"]:
            self.writes += 1
            self.cron = kwargs["input"]
        else:
            self.assertEqual(args, ["/usr/local/bin/kokorobox", "sync"])
            self.syncs += 1
        return subprocess.CompletedProcess(args, 0)

    def state(self):
        with redirect_stdout(StringIO()) as stream:
            schedule.change("show", as_json=True)
        return json.loads(stream.getvalue())

    def test_default_hourly_and_off_are_idempotent(self):
        for _ in range(2):
            schedule.change("on")
        self.assertEqual(self.writes, 1)
        self.assertEqual(self.cron, self.others + "0 * * * * /usr/local/bin/kokorobox sync # kokorobox-sync\n")
        self.assertEqual(self.state(), dict(enabled=True, mode="fixed", interval_hours=1,
                                            next_sync_at=self.now + 3600))
        for _ in range(2):
            schedule.change("off")
        self.assertEqual(self.writes, 2)
        self.assertEqual(self.cron, self.others)
        self.assertFalse(self.state()["enabled"])

    def test_fixed_interval_waits_for_due_hour_and_ignores_stale_ticks(self):
        schedule.change("on", hours=720)
        self.assertIn("schedule.py run --hours 720", self.cron)
        self.history.write_text(json.dumps(dict(last_success_at=self.now - 719 * 3600 + 10,
                                                interval_hours=1)))
        self.assertEqual(self.state()["next_sync_at"], self.now + 3600)
        schedule.change("run", hours=720)
        self.assertEqual(self.syncs, 0)
        self.now += 3600
        schedule.change("run", hours=720)
        self.assertEqual(self.syncs, 1)
        schedule.change("on", follow=True)
        schedule.change("run", hours=720)
        schedule.change("off")
        schedule.change("run", follow=True)
        self.assertEqual(self.syncs, 1)

    def test_follow_uses_latest_success_and_pauses_without_valid_interval(self):
        schedule.change("on", follow=True)
        self.assertIn("schedule.py run --follow", self.cron)
        self.assertIsNone(self.state()["next_sync_at"])
        for interval in (None, 0, True, 721, "24"):
            self.history.write_text(json.dumps(dict(interval_hours=interval)))
            schedule.change("run", follow=True)
            self.assertIsNone(self.state()["interval_hours"])
        self.assertEqual(self.syncs, 0)
        last = self.now - 3600
        self.history.write_text(json.dumps(dict(interval_hours=24, last_success_at=last)))
        self.assertEqual(self.state(), dict(enabled=True, mode="follow", interval_hours=24,
                                            next_sync_at=last + 24 * 3600))
        schedule.change("run")
        self.assertEqual(self.syncs, 0)
        self.history.write_text(json.dumps(dict(interval_hours=1, last_success_at=last)))
        schedule.change("run", follow=True)
        self.assertEqual(self.syncs, 1)

    def test_follow_waits_for_the_current_generation(self):
        schedule.change("on", follow=True)
        self.history.write_text(json.dumps(dict(generation="profile-old", interval_hours=1)))
        (self.history.parent / "current").symlink_to("profile-new")
        schedule.change("run")
        self.assertIsNone(self.state()["next_sync_at"])
        self.assertEqual(self.syncs, 0)

    def test_invalid_interval_never_modifies_crontab(self):
        for hours in (0, 721):
            with self.assertRaises(KokoroError):
                schedule.change("on", hours=hours)
        self.assertEqual(self.writes, 0)

    def test_migration_preserves_existing_and_stored_times(self):
        legacy = "30 4 * * * /etc/KokoroBox/task/task.sh 104\n"
        self.cron += legacy
        stored = schedule.ROOT / "configs/task/running"
        stored.parent.mkdir(parents=True)
        stored.write_text(legacy + "@daily /etc/KokoroBox/task/task.sh 105\n")
        schedule.change("migrate")
        schedule.change("migrate")
        self.assertEqual(self.writes, 1)
        self.assertEqual(self.state()["mode"], "legacy")
        self.assertEqual(self.cron.count(schedule.SYNC), 2)
        schedule.change("off")
        self.assertEqual(self.cron, self.others)

    def test_missing_cron_and_read_failures(self):
        with patch("schedule.shutil.which", return_value=None):
            self.assertFalse(self.state()["enabled"])
            with self.assertRaises(KokoroError):
                schedule.change("on")
        with patch("schedule.subprocess.run", return_value=subprocess.CompletedProcess([], 1, stderr="denied")):
            with self.assertRaises(KokoroError):
                schedule.change("off")
