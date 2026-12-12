"""Integration checks for a running Mihomo inside test_kokoro.sh's disposable host."""
import json
from pathlib import Path
import subprocess
import time
import os
from select import select


def run(*args, code=0, answer="", as_json=True):
    cmd = ["kokorobox", *args]
    if as_json:
        cmd.append("--json")
    result = subprocess.run(cmd, input=answer, text=True, capture_output=True, timeout=15)
    assert result.returncode == code, (args, result.returncode, result.stderr)
    for value in ("fixture-secret", "proxy_uuid", "Authorization", "uuid=", "password", "48001"):
        assert value not in result.stdout + result.stderr
    if as_json and result.stdout:
        return json.loads(result.stdout)
    return result.stdout


profile = Path("/etc/KokoroBox/yamls/config.yaml")
original = profile.read_bytes()
pid = Path("/run/kokorobox/core.pid").read_bytes()
boot = run("autostart", "show")
if boot["manager"] == "direct":
    assert not boot["supported"] and boot["enabled"] is None
    run("autostart", "on", code=1, as_json=False)

groups = run("proxy", "list")["groups"]
assert any(g["name"] == "Group" and g["selectable"] for g in groups)
assert run("proxy", "show", "Group")["selected"] == "fixture"
assert run("proxy", "select", "Group", "not-in-group", code=2) == ""
assert run("proxy", "select", "Group", answer="q\n") == {"cancelled": True}
assert run("proxy", "select", "Group", answer="2\n")["selected"] == "fixture-vmess"
assert not run("proxy", "select", "Group", "fixture-vmess")["changed"]
special = "出口 / #1 + 台北"
assert run("proxy", "select", special, "Group") == {"group": special, "selected": "Group", "changed": True}
assert run("proxy", "list", special, "--sort", "delay")["selected"] == "Group"
summary = run("proxy", "show", special)
assert summary["node"] == "fixture-vmess" and "members" not in summary
# Both fixtures use closed loopback ports. Failed probes must never reselect.
result = run("proxy", "delay", "--group", "Group", code=1)["results"]
assert {row["name"] for row in result} == {"fixture", "fixture-vmess"}
assert all(row["delay_ms"] is None and row["status"] in ("failed", "timeout") for row in result)
assert run("proxy", "show", "Group")["selected"] == "fixture-vmess"
for mode in ("global", "rule", "direct"):
    assert run("mode", mode) == {"mode": mode, "running": True, "configured": mode}
    status = run("status")
    assert status["proxy"]["mode"] == mode and status["proxy"]["configured_mode"] == mode
    assert status["subscription"]["mode"] == "direct"
    if mode == "global":
        assert status["proxy"]["group"] == "GLOBAL"
    if mode == "direct":
        assert status["proxy"]["group"] is None
sample = run("traffic", "--once")
assert set(sample) == {"up", "down"} and all(type(n) is int and n >= 0 for n in sample.values())
assert not run("logs", "-n", "0", as_json=False)
assert len(run("logs", "--lines", "2", as_json=False).splitlines()) <= 2
# Verify that follow mode stays attached while new entries arrive.
with Path("/run/kokorobox/core.log").open("ab", buffering=0) as log:
    log.write(b"kokorobox-before-follow\n")
    with subprocess.Popen(["kokorobox", "logs", "-n", "1", "-f"], stdout=subprocess.PIPE) as logs:
        try:
            assert select([logs.stdout], [], [], 5)[0] and os.read(logs.stdout.fileno(), 4096)
            log.write(b"kokorobox-follow-test\n")
            deadline = time.monotonic() + 5
            output = b""
            while b"kokorobox-follow-test" not in output:
                timeout = max(0, deadline - time.monotonic())
                assert timeout and select([logs.stdout], [], [], timeout)[0]
                chunk = os.read(logs.stdout.fileno(), 4096)
                assert chunk
                output = (output + chunk)[-8192:]
        finally:
            logs.terminate()
assert Path("/run/kokorobox/core.pid").read_bytes() == pid
assert profile.read_bytes() == original
print("Proxy groups, routing modes, traffic, logs and service continuity passed.")
