"""Exercise the installed CLI in the disposable test_kokoro.sh fixture."""
import json
import os
from pathlib import Path
import subprocess
import sys

work = Path(sys.argv[1])
store = Path("/etc/KokoroBox/yamls/.kokoro")

# Simulate only the crontab utility. Never alter a root crontab during testing.
cron = work / "crontab"
cron.write_text('#!/bin/sh\ncase "$1" in\n-l) cat "$0.jobs";;\n-) cat >"$0.jobs";;\n*) exit 1;;\nesac\n')
cron.chmod(0o700)
jobs = work / "crontab.jobs"
jobs.write_text("@daily echo sample\n")
os.environ["PATH"] = str(work) + ":" + os.environ["PATH"]


def run(command, code=0, *, output=True):
    result = subprocess.run(["/usr/local/bin/kokorobox", *command.split()],
                            stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=15)
    assert result.returncode == code, (command, result.returncode, result.stderr)
    for token in ("fixture-", "synthetic-fixture", "https://", "proxy_uuid", "account_id"):
        assert token not in result.stdout + result.stderr
    if output:
        return json.loads(result.stdout)
    assert not result.stdout, command


assert run("whoami --json") == {"username": "Fixture User", "osu_id": "123"}
options = run("subscription options --json")
assert options["plans"][1] == {"name": "Premium", "supported_isps": ["ct"]}
assert options["protocols"][0] == {"value": "vmess", "supports_direct": False}
run("subscription set --rule-source origin --json")
current = run("subscription show --json")
assert current["plan"] == "Premium" and current["rule_source"] == "origin"
assert current["mode"] == "direct" and current["profile_update_hours"] == 24
assert current["rule_provider_auto_update"] is False and current["isp"] == "ct"
link = os.readlink(store / "current")
for args in ("--plan Basic --isp ct", "--protocol vmess --mode direct", "--profile-update-hours 73"):
    run("subscription set --json " + args, 2, output=False)
    assert os.readlink(store / "current") == link
assert run("subscription set --rule-source mirror --json")["changed"]
assert not run("subscription set --rule-source mirror --json")["changed"]
link = os.readlink(store / "current")

# Identical YAML may have a newer quota, expiry or suggested refresh interval.
status = run("status --json")
assert status["service"]["ready"] and status["proxy"]["mode"] == "rule"
assert status["service"]["uptime_seconds"] >= 0
assert status["rules"] == {"ready": 1, "total": 1}
assert status["subscription"]["used_bytes"] == 50
assert run("doctor --json")["healthy"]
run("auto-sync on --follow", output=False)
schedule = run("subscription show --json")["schedule"]
assert schedule["mode"] == "follow" and schedule["interval_hours"] == 24 and schedule["next_sync_at"]
(work / "no-interval").touch()
for state, header in (("expired", "upload=10; download=60; total=500; expire=1"),
                      ("exhausted", "upload=10; download=60; total=70")):
    (work / "usage").write_text(header)
    sync = run("subscription sync --json")
    assert sync["state"] == state and sync["changed"] is False
    status = run("status --json")
    assert status["subscription"]["state"] == state and status["subscription"]["used_bytes"] == 70
    health = run("doctor --json", 1)
    assert health["checks"]["subscription"] is False
    assert ("renew" if state == "expired" else "quota") in health["actions"]
    assert os.readlink(store / "current") == link
assert run("auto-sync show --json")["next_sync_at"] is None
run("auto-sync on --hours 12", output=False)
assert run("auto-sync show --json")["interval_hours"] == 12
run("auto-sync off", output=False)
assert jobs.read_text() == "@daily echo sample\n"
(work / "usage").unlink()
(work / "no-interval").unlink()

(work / "mode").write_text("denied")
run("sync --json", 5, output=False)
failed = run("subscription show --json")
assert failed["last_result"] == "failed" and failed["last_success_at"] == sync["last_success_at"]
assert failed["used_bytes"] == 70
(work / "mode").write_text("updated")
assert run("sync --json")["state"] == "active"
assert run("doctor --json")["healthy"]
assert (store / "sync.json").stat().st_mode & 0o777 == 0o600
print("Subscription CLI, account isolation, quotas and doctor passed.")
