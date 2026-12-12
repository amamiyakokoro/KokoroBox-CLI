"""Exercise the default cloud rules against test_kokoro.sh's private TLS fixture."""
import fcntl
import json
import os
import select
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


editor = ["kokorobox", "rules", "custom", "interactive"]
store = Path("/etc/KokoroBox/yamls/.kokoro")
active = Path("/run/kokorobox/config.yaml")
language = Path("/etc/KokoroBox/configs/i18n.cfg").read_text().strip()
catalogs = Path(__file__).resolve().parents[1] / "scripts/lang"
catalog = catalogs / language / "kokoro.json"
messages = json.loads(catalog.read_text()) if catalog.exists() else {}
save_question = messages.get("Save cloud rules? [y/N] ", "Save cloud rules? [y/N] ")
sync_question = messages.get("Sync the active account subscription now? [y/N] ",
                             "Sync the active account subscription now? [y/N] ")


def interact(*answers):
    result = subprocess.run(editor, input="\n".join([*answers, ""]), timeout=20,
                            capture_output=True, text=True)
    assert result.returncode == 0, result.stderr
    assert "fixture-" not in result.stdout + result.stderr
    return result.stdout


def interrupt(answers, question, change, code):
    """Change state from another terminal while the editor waits for confirmation."""
    with subprocess.Popen(editor, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as proc:
        try:
            proc.stdin.write(answers.encode())
            proc.stdin.flush()
            out = b""
            while question.encode() not in out:
                assert select.select([proc.stdout], [], [], 5)[0], out
                chunk = os.read(proc.stdout.fileno(), 4096)
                assert chunk, out
                out += chunk
            with (store / "lock").open() as lock:
                fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            change()
            before = writes.read_text()
            stdout, stderr = proc.communicate(b"y\n0\n", timeout=10)
            assert proc.returncode == code and stderr, (stdout, stderr)
            assert writes.read_text() == before
            assert b"fixture-" not in out + stdout + stderr
            return stdout.decode()
        finally:
            if proc.poll() is None:
                proc.kill()


# Invalid inputs, EOF, cancellation and unchanged edits never submit a write.
run("interactive", code=2)
before = writes.read_text()
# Return through both menu levels without prefetching another command's input.
lang_file = Path("/etc/KokoroBox/configs/i18n.cfg")
original = lang_file.read_bytes()
try:
    for lang in ("en", "chs", "cht"):
        lang_file.write_text(lang + "\n")
        labels = json.loads((catalogs / lang / "kokoro.json").read_text()) if lang != "en" else {}
        result = subprocess.run(["kokorobox", "-l"], input="5\n7\n3\n1\nn\n0\n0\n0\n",
                                capture_output=True, text=True, timeout=20, check=True)
        for label in ("Edit cloud rules interactively", "Insert a cloud rule", "Save cloud rules? [y/N] "):
            assert labels.get(label, label) in result.stdout
        assert not result.stderr and writes.read_text() == before
finally:
    lang_file.write_bytes(original)
assert save_question in interact("3", "1")
assert save_question in interact("3", "1", "n", "0")
assert save_question not in interact("2", "1", "", "", "0")
interact("abc", "1", "4", "1", "a,b", "x" * 21, "q", "5", "0")
assert writes.read_text() == before
assert sync_question in interact("1", "1", "draft.test", "3", "y", "y", "0")
assert run()["rules"] == [{"type": "DOMAIN", "payload": "draft.test", "target": "Group"}, match]
assert "DOMAIN,draft.test,Group" in active.read_text()
assert sync_question in interact("2", "1", "", "", "1", "y", "n", "0")
assert run()["rules"][0]["target"] == "DIRECT"
assert "DOMAIN,draft.test,Group" in active.read_text()

# A real stale revision during review cannot be applied to a different row.
def concurrent_edit():
    run("edit", "1", "DOMAIN", "concurrent.test", "--target", "Group", "--revision", "12")


assert "concurrent.test" in interrupt("3\n1\n", save_question, concurrent_edit, 0)
other = work / "other-account"
try:
    interrupt("3\n1\n", save_question, other.touch, 1)
finally:
    other.unlink(missing_ok=True)
assert run()["rules"][0]["payload"] == "concurrent.test"

# A concurrent server-side write after preflight also discards the draft.
conflict = work / "cloud-conflict"
before = writes.read_text()
conflict.touch()
try:
    assert "concurrent.test → REJECT" in interact("3", "1", "y", "0")
finally:
    conflict.unlink()
assert writes.read_text() == before + "13\n"

# Insert a provider, move it and remove it. MATCH always stays last.
output = interact("1", "3", "1", "3", "1", "y", "n", "4", "1", "2", "y", "n", "0")
assert "RULE-SET sample → Group" in output and output.count(save_question) == 2
assert [row["type"] for row in run()["rules"]] == ["DOMAIN", "RULE-SET", "MATCH"]
assert save_question not in interact("1", "0")  # set is full

# External profiles never get refreshed by the editor, even after a switch during review.
url = store / "current/url"
assert not url.exists()
try:
    interrupt("3\n2\ny\n", sync_question, url.touch, 1)
    assert sync_question not in interact("2", "1", "", "", "1", "y", "0")
    assert "DOMAIN,draft.test,Group" in active.read_text()
finally:
    url.unlink(missing_ok=True)
assert sync_question in interact("3", "1", "y", "y", "0")
assert run()["rules"] == [match] and "draft.test" not in active.read_text()
print("Interactive cloud rule editing, confirmation, conflict and guarded sync passed.")
