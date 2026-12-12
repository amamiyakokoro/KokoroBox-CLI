"""Run as root on a disposable, fresh install before test_kokoro.sh."""
import json
import os
from pathlib import Path
import pwd
import shutil
import signal
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

root = Path("/etc/KokoroBox")
cli = "/usr/local/bin/kokorobox"
profile = root / "yamls/config.yaml"
settings = root / "configs/client.json"
public = Path("/run/kokorobox-proxy.json")
user = pwd.getpwnam("nobody")
if os.geteuid() != 0 or user.pw_uid == 0 or os.path.lexists(profile) or os.path.lexists(public):
    sys.exit("This test needs a disposable, fresh installation.")
original = settings.read_bytes()
config = json.loads(original)
password = "fixture:credential"
commands = ["/bin/echo", "should-not-run"]


def run(*args, code=0, **environment):
    env = dict(os.environ, HOME="/tmp", KOKOROBOX_LANG="en", **environment)
    result = subprocess.run(
        [cli, *args], capture_output=True, timeout=10, cwd="/tmp",
        user=user.pw_uid, group=user.pw_gid, extra_groups=[], umask=0o027, env=env,
    )
    assert result.returncode == code, (args, result.returncode, result.stderr)
    for secret in [config["secret"], password]:
        assert secret.encode() not in result.stdout + result.stderr
    return result.stdout


def service(op):
    subprocess.run([cli, op], check=True, timeout=30)


def check_shell(shell):
    if not shutil.which(shell):
        return
    script = run("env", "--shell", shell).decode()
    unset = run("env", "--shell", shell, "--unset").decode()
    assert b"private" not in run("env", HTTP_PROXY="private", NO_PROXY="private")
    assert script.encode() == run("env", SHELL="/bin/" + shell)
    for source, enabled in [(script, True), (script + unset, False)]:
        out = subprocess.check_output(
            [shell, "-c", source + "/usr/bin/env"], cwd="/tmp",
            user=user.pw_uid, group=user.pw_gid, extra_groups=[],
            env={"HOME": "/tmp", "PATH": "/usr/bin:/bin"}, timeout=10,
        )
        values = dict(line.split("=", 1) for line in out.decode().splitlines() if "=" in line)
        for key in ["http_proxy", "https_proxy", "all_proxy", "socks_proxy", "no_proxy"]:
            if enabled:
                assert values[key] == values[key.upper()]
            else:
                assert key not in values and key.upper() not in values
        if enabled:
            assert values["https_proxy"] == "http://127.0.0.1:17890"
            assert values["all_proxy"] == "socks5h://127.0.0.1:17890"
            assert "localhost" in values["no_proxy"]


class EchoHost(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(self.headers["Host"].encode())


try:
    assert not json.loads(run("status", "--json", code=3))["service"]["running"]
    assert run("env", "--unset").startswith(b"unset ")
    assert run("env", code=1) == b""
    assert run("exec", "--", *commands, code=1) == b""
    assert run("exec", "echo", code=2) == b""
    assert run("stop", code=1) == b""
    config.update(port=17890, authentication="")
    settings.write_text(json.dumps(config))
    profile.write_text("hosts:\n  shell.kokorobox.invalid: 127.0.0.1\nrules:\n  - MATCH,DIRECT\n")
    service("start")
    assert public.stat().st_uid == 0 and public.stat().st_mode & 0o777 == 0o644
    info = json.loads(public.read_bytes())
    assert set(info) == {"pid", "birth", "port", "authenticated"}
    for private in (root, Path("/run/kokorobox")):
        assert private.stat().st_mode & 0o777 == 0o700
    assert json.loads(run("status", "--json")) == {
        "limited": True, "service": {"running": True},
        "proxy": {"port": 17890, "listening": True, "authenticated": False},
    }
    assert run("status").splitlines()[0] == b"running"
    for shell in ["bash", "zsh", "fish"]:
        check_shell(shell)
    # This hostname is known only to the real Mihomo fixture. A direct
    # connection or an accidentally bypassed proxy cannot resolve it.
    with HTTPServer(("127.0.0.1", 0), EchoHost) as server:
        host = "shell.kokorobox.invalid:%d" % server.server_port
        server.timeout = 6
        thread = threading.Thread(target=server.handle_request, daemon=True)
        thread.start()
        assert run("exec", "--", "curl", "-qfsS", "-m", "5", "http://" + host + "/") == host.encode()
        thread.join(timeout=2)
        assert not thread.is_alive()
    # Child argv is never parsed as a Kokoro URL or piped through shell evaluation.
    args = ["--help", "https://example.org", "two words", "$(id)", ""]
    inspect = (
        "import os,sys,json;print(json.dumps([sys.argv[1:], os.geteuid(), os.getcwd(), "
        "os.umask(0), os.environ['HTTP_PROXY'], os.environ['all_proxy']]))"
    )
    data = run("exec", "--", sys.executable, "-c", inspect, *args, HTTP_PROXY="private")
    assert json.loads(data) == [
        args, user.pw_uid, "/tmp", 0o027, "http://127.0.0.1:17890", "socks5h://127.0.0.1:17890"
    ]
    assert run("exec", "--", "/bin/sh", "-c", "exit 71", code=71) == b""
    assert run("exec", "--", "/bin/sh", "-c", "kill -TERM $$", code=-signal.SIGTERM) == b""
    assert run("exec", "--", "/tmp", code=126) == b""
    assert run("exec", "--", "/nonexistent/kokorobox-test", code=127) == b""
    # Independently invalidate the public record and confirm no child launches.
    public.write_text(json.dumps(dict(info, birth=info["birth"] + 1)))
    assert run("exec", "--", *commands, code=1) == b""
    assert not json.loads(run("status", "--json", code=3))["service"]["running"]
    public.write_text(json.dumps(info))
    public.chmod(0o666)
    assert run("env", code=1) == b""
    public.chmod(0o644)
    config["authentication"] = password
    settings.write_text(json.dumps(config))
    service("restart")
    assert json.loads(run("status", "--json"))["proxy"]["authenticated"]
    assert password.encode() not in public.read_bytes()
    assert run("env", code=1) == b""
    assert run("exec", "--", *commands, code=1) == b""
    assert run("env", "--unset", "--shell", "fish").startswith(b"set -eg ")
finally:
    service("stop")
    settings.write_bytes(original)
    profile.unlink(missing_ok=True)
assert not public.exists()
assert not json.loads(run("status", "--json", code=3))["service"]["running"]
print("Unprivileged proxy environment, direct exec, status and cleanup passed.")
