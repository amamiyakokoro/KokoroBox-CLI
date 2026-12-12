"""Integration checks for a running Mihomo inside test_kokoro.sh's disposable host."""
import json
from pathlib import Path
import subprocess
import time
import os
from select import select
from http.server import BaseHTTPRequestHandler, HTTPServer
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import quote


def run(*args, code=0, answer="", as_json=True):
    cmd = ["kokorobox", *args]
    if as_json:
        cmd.append("--json")
    result = subprocess.run(cmd, input=answer, text=True, capture_output=True, timeout=15)
    assert result.returncode == code, (args, result.returncode, result.stderr)
    for value in ("fixture-secret", "private-test-controller", "proxy_uuid", "Authorization", "uuid=", "password", "48001"):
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

# This endpoint is used only for successful and racing measurements. The
# real Mihomo tests below cover live group selection and unreachable nodes.
class DelayFixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, data):
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        assert self.headers["Authorization"] == "Bearer private-test-controller"
        path = self.path.split("?")[0]
        if path == "/proxies":
            return self.reply({"proxies": {
                "Proxy": {"type": "Selector", "all": ["DIRECT", "Auto", "Slow", fast, "Timeout"], "now": self.server.selected},
                "Auto": {"type": "URLTest", "all": [fast], "now": fast},
                "DIRECT": {"type": "Direct"},
                "Slow": {"type": "Vmess", "history": [{"delay": 33}]},
                "Timeout": {"type": "Vmess", "history": [{"delay": 0}]},
            }})
        if path == "/providers/proxies":
            return self.reply({"providers": {"East / 1": {"proxies": [
                {"name": fast, "type": "Vless", "history": [{"delay": 8}]}
            ]}}})
        if path == "/proxies/Proxy":
            return self.reply({"now": self.server.selected})
        self.server.probed.append(path)
        if self.server.race:
            self.server.selected = "DIRECT"
        if path == "/proxies/Timeout/delay":
            return self.send_error(504)
        return self.reply({"delay": 12 if path == fast_path else 29})

    def do_PUT(self):
        assert self.path == "/proxies/Proxy"
        assert self.headers["Authorization"] == "Bearer private-test-controller"
        choice = json.loads(self.rfile.read(int(self.headers["Content-Length"])))["name"]
        self.server.writes.append(choice)
        self.server.selected = choice
        self.send_response(204)
        self.end_headers()


fast = "東京 / A + #"
fast_path = "/providers/proxies/East%20%2F%201/" + quote(fast, safe="") + "/healthcheck"
config = Path("/etc/KokoroBox/configs/client.json")
with HTTPServer(("127.0.0.1", 0), DelayFixture) as mock, TemporaryDirectory(dir=config.parent) as tmp:
    mock.writes, mock.probed = [], []
    mock.selected, mock.race = "Slow", False
    worker = Thread(target=mock.serve_forever, daemon=True)
    worker.start()
    # Swapping a private fixture file never sends real controller credentials to the mock.
    original_config = Path(tmp) / "original"
    os.link(config, original_config)
    try:
        settings = Path(tmp) / "controller.json"
        settings.write_text(json.dumps({"controller": mock.server_port, "secret": "private-test-controller"}))
        settings.chmod(0o600)
        os.replace(settings, config)
        assert run("proxy", "search", "東京")["nodes"][0]["groups"] == ["Auto", "Proxy"]
        members = run("proxy", "list", "Proxy", "--sort", "delay", "--reachable")["members"]
        assert [n["name"] for n in members] == [fast, "Slow"]
        result = run("proxy", "best")
        assert result == {"group": "Proxy", "node": fast, "delay_ms": 12,
                          "tested": 3, "changed": False, "applied": False}
        assert sorted(mock.probed) == sorted([fast_path, "/proxies/Slow/delay", "/proxies/Timeout/delay"])
        assert not mock.writes and mock.selected == "Slow"
        assert run("proxy", "best", "--group", "Auto")["node"] == fast
        run("proxy", "best", "--group", "Auto", "--apply", code=2)
        assert not mock.writes
        result = run("proxy", "best", "--group", "Proxy", "--apply")
        assert result["changed"] and result["applied"] and mock.writes == [fast]
        assert not run("proxy", "best", "--apply")["changed"] and mock.writes == [fast]
        mock.race = True
        mock.selected = "Slow"
        run("proxy", "best", "--apply", code=1)
        assert mock.selected == "DIRECT" and mock.writes == [fast]
    finally:
        os.replace(original_config, config)
        mock.shutdown()
        worker.join(timeout=2)

groups = run("proxy", "list")["groups"]
assert any(g["name"] == "Group" and g["selectable"] for g in groups)
assert run("proxy", "show", "Group")["selected"] == "fixture"
assert run("proxy", "select", "Group", "not-in-group", code=2) == ""
assert run("proxy", "select", "Group", answer="q\n") == {"cancelled": True}
assert run("proxy", "select", "Group", answer="2\n")["selected"] == "fixture-vmess"
assert not run("proxy", "select", "Group", "fixture-vmess")["changed"]
nodes = run("proxy", "search", "VMESS", "--group", "Group")["nodes"]
assert len(nodes) == 1 and nodes[0]["name"] == "fixture-vmess"
assert not run("proxy", "search", "missing")["nodes"]
assert run("proxy", "favorite", "add", "DIRECT", code=2) == ""
assert run("proxy", "favorite", "add", "Group", code=2) == ""
assert run("proxy", "favorite", "add", "fixture-vmess")["changed"]
assert not run("proxy", "favorite", "add", "fixture-vmess")["changed"]
assert run("proxy", "favorite", "list")["favorites"] == ["fixture-vmess"]
assert run("proxy", "favorites")["favorites"] == ["fixture-vmess"]
assert run("proxy", "search", "fixture", "--favorites")["nodes"][0]["favorite"]
assert [n["name"] for n in run("proxy", "list", "Group", "--favorites")["members"]] == ["fixture-vmess"]
assert run("proxy", "select", "Group", answer="f\n1\n")["selected"] == "fixture-vmess"
assert run("proxy", "select", "Group", answer="/VMESS\n-1\n+1\ns\n1\n")["selected"] == "fixture-vmess"
assert run("proxy", "best", "--group", "Group", "--favorites", "--apply", code=1) == {
    "group": "Group", "tested": 1, "node": None, "delay_ms": None, "changed": False, "applied": False}
assert run("proxy", "favorite", "remove", "fixture-vmess")["changed"]
assert not run("proxy", "favorite", "remove", "fixture-vmess")["changed"]
assert not run("proxy", "favorite", "list")["favorites"]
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
assert run("proxy", "delay", "--group", "Group", "--reachable", code=1) == {"results": []}
assert not run("proxy", "search", "fixture", "--group", "Group", "--reachable")["nodes"]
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
