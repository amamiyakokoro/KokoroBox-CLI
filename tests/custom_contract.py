"""Exercise the default cloud rules against test_kokoro.sh's private TLS fixture."""
import json
from pathlib import Path
import subprocess
import sys


work = Path(sys.argv[1])
writes = work / "cloud-writes"


def run(*args, code=0):
    result = subprocess.run(["kokorobox", "rules", "custom", *args, "--json"],
                            timeout=10, capture_output=True, text=True)
    assert result.returncode == code, (args, result.returncode, result.stderr)
    assert "fixture-" not in result.stdout + result.stderr
    if code:
        assert not result.stdout and result.stderr and "cloud.test" not in result.stderr
        return result.stderr
    return json.loads(result.stdout)


def sync():
    subprocess.run(["kokorobox", "sync"], check=True, capture_output=True, timeout=20)
    return Path("/run/kokorobox/config.yaml").read_text()


(work / "cloud-refresh").touch()
match = {"type": "MATCH", "payload": None, "target": "DIRECT"}
assert run() == {"name": "default", "revision": 4, "rules": [match]}
assert not (work / "cloud-refresh").exists()
assert run("options")["rule_providers"] == ["sample"]
assert run("edit", "1", "MATCH", "--target", "DIRECT", "--revision", "4")["changed"] is False
for args in (
        ["add", "DOMAIN", "cloud.test", "--target", "Unknown"],
        ["add", "DOMAIN", "a,b", "--target", "Group"],
        ["add", "DOMAIN", "a" * 21, "--target", "Group"],
        ["add", "DOMAIN", "cloud.test", "--target", "Group", "--at", "2"],
        ["add", "RULE-SET", "ip", "--target", "Group"],
        ["add", "MATCH", "--target", "Group"],
        ["edit", "1", "MATCH", "--target", "REJECT"],
        ["remove", "2"]):
    run(*args, "--revision", "4", code=2)
assert not writes.exists()

assert run("add", "DOMAIN", "cloud.test", "--target", "Group", "--revision", "4") == {
    "count": 2, "revision": 5, "changed": True}
assert run("list")["rules"] == [{"type": "DOMAIN", "payload": "cloud.test", "target": "Group"}, match]
assert "DOMAIN,cloud.test,Group" in sync()
assert run("add", "RULE-SET", "sample", "--at", "1", "--target", "Group", "--revision", "5")["count"] == 3
run("add", "DOMAIN", "extra.test", "--target", "Group", "--revision", "6", code=2)
# The remote editor changed the list between our GET and PUT. Reload without overwriting.
(work / "cloud-conflict").touch()
assert "7" in run("remove", "1", "--revision", "6", code=5)
(work / "cloud-conflict").unlink()
assert "7" in run("remove", "1", "--revision", "6", code=5)
assert run()["rules"][0] == {"type": "RULE-SET", "payload": "sample", "target": "REJECT"}
(work / "cloud-unavailable").touch()
run("remove", "1", "--revision", "7", code=5)
(work / "cloud-unavailable").unlink()
(work / "cloud-lost").touch()
assert run("edit", "1", "DOMAIN", "example.com", "--target", "DIRECT", "--revision", "7")["revision"] == 8
(work / "cloud-lost").unlink()
assert run("remove", "2", "--revision", "8")["revision"] == 9
assert run()["rules"] == [{"type": "DOMAIN", "payload": "example.com", "target": "DIRECT"}, match]
assert run("remove", "1", "--revision", "9")["count"] == 1
assert "DOMAIN,cloud.test,Group" not in sync()
assert writes.read_text().splitlines() == ["4", "5", "6", "7", "7", "8", "9"]
print("Kokoro cloud rule validation, ordering, sync, conflicts and recovery passed.")
