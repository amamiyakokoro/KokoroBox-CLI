"""Manage only KokoroBox-owned subscription entries in the installing user's crontab."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

from kokoro_i18n import KokoroError, tr
from runtime import RUN, lock

ROOT = Path("/etc/KokoroBox")

TAG = "# kokorobox-sync"
SYNC = "/usr/local/bin/kokorobox sync"
HOURLY = "0 * * * * "
TICK = HOURLY + "python3 /etc/KokoroBox/schedule.py run "
TASK = re.escape(str(ROOT / "task/task.sh"))
WHEN = r"(?!#)(?P<when>(?:\S+\s+){5}|@\w+\s+)"
JOB = re.compile("^" + WHEN + TASK + r"\s+(?P<id>\d+)(?:\s|$)")
WATCH = str(ROOT / "starts/start_legacy_wd.sh")
DIRECT = re.compile("^" + WHEN + re.escape(SYNC + " " + TAG) + "$")
TIMED = re.compile(re.escape(TICK) + r"(?:--follow|--hours (?P<hours>[0-9]{1,3})) " + re.escape(TAG))


def entry(hours, follow):
    if follow:
        command = TICK + "--follow"
    elif hours is not None:
        if not 1 <= hours <= 720:
            raise KokoroError(tr("Choose an interval of 1 to 720 hours."))
        command = TICK + f"--hours {hours}"
    else:
        command = HOURLY + SYNC
    return command + " " + TAG


def hour_start(stamp):
    # Anchor to local cron ticks. A sync finishing at 12:00:05 must not skip the next 12:00 tick.
    local = time.localtime(stamp)
    return stamp - local.tm_min * 60 - local.tm_sec


def due_at(job, now):
    store = ROOT / "yamls/.kokoro"
    try:
        record = json.loads((store / "sync.json").read_text())
        if not isinstance(record, dict):
            raise KokoroError(tr("Invalid sync history."))
        # A newly published profile may not yet have recorded its first successful sync.
        if record.get("generation") is not None and record["generation"] != os.readlink(store / "current"):
            record = {}
    except FileNotFoundError:
        record = {}
    hours = int(job["hours"]) if job["hours"] else record.get("interval_hours")
    if type(hours) is not int or not 1 <= hours <= 720:
        return None, None
    last = record.get("last_success_at")
    if type(last) is not int or not 0 < last <= now:
        return hours, 0
    return hours, hour_start(last) + hours * 3600


def show(entries, as_json):
    mode, hours, next_at = "off", None, None
    text = tr("Off")
    now = int(time.time())
    next_tick = hour_start(now) + 3600
    if entries == [entry(None, False)]:
        mode, hours, next_at = "fixed", 1, next_tick
        text = HOURLY.strip()
    elif len(entries) == 1 and (job := TIMED.fullmatch(entries[0])):
        mode = "fixed" if job["hours"] else "follow"
        hours, due = due_at(job, now)
        if due is None:
            text = tr("Paused until a subscription interval is available.")
        else:
            next_at = max(next_tick, due)
            text = tr("Every {hours} h") if mode == "fixed" else tr("Follow subscription (every {hours} h)")
            text = text.format(hours=hours)
    elif entries:
        mode = "legacy"
        text = "\n".join(s.split(SYNC)[0].strip() if DIRECT.match(s) else HOURLY.strip() for s in entries)
    if as_json:
        print(json.dumps(dict(enabled=bool(entries), mode=mode, interval_hours=hours, next_sync_at=next_at)))
    else:
        print(text)


def migrate(old):
    # Stored running jobs may not be installed while the old core is stopped.
    lines = []
    for s in old:
        job = JOB.match(s)
        if job and job["id"] in ("104", "105"):
            s = job["when"] + SYNC + " " + TAG
        elif job or re.match(r"^\* \* \* \* \* /bin/sh " + re.escape(WATCH) + r" (kokorobox|bot_tg)( |$)", s):
            continue
        if not DIRECT.match(s) or s not in lines:
            lines.append(s)
    for name in ("cron", "running"):
        path = ROOT / "configs/task" / name
        if path.is_file():
            for s in path.read_text().splitlines():
                job = JOB.match(s)
                if job and job["id"] in ("104", "105"):
                    line = job["when"] + SYNC + " " + TAG
                    if line not in lines:
                        lines.append(line)
    return lines


def ready(entries, hours, follow):
    # Ignore ticks queued before off or a policy change.
    expected = entry(hours, follow) if hours is not None or follow else None
    now = int(time.time())
    for s in entries:
        job = TIMED.fullmatch(s)
        if job and (expected is None or expected == s):
            _, due = due_at(job, now)
            if due is not None and now >= due:
                return True
    return False


def change(action, hours=None, follow=False, as_json=False):
    if not shutil.which("crontab"):
        if action == "show":
            return show([], as_json)
        if action in ("off", "migrate", "run"):
            return
        raise KokoroError(tr("Install cron to enable automatic sync."))
    RUN.mkdir(mode=0o700, exist_ok=True)
    with lock(RUN / "schedule.lock"):
        current = subprocess.run(["crontab", "-l"], env={**os.environ, "LC_ALL": "C"},
                                 text=True, capture_output=True)
        if current.returncode and not (current.returncode == 1 and current.stderr.strip() == "no crontab for root"):
            raise KokoroError(tr("Unable to read crontab."))
        old = current.stdout.splitlines()
        entries = [s for s in old if DIRECT.match(s) or TIMED.fullmatch(s)]
        if action == "show":
            return show(entries, as_json)
        if action == "run":
            if not ready(entries, hours, follow):
                return
        else:
            if action == "migrate":
                lines = migrate(old)
            else:
                lines = [s for s in old if s not in entries]
                if action == "on":
                    lines.append(entry(hours, follow))
            if lines != old:
                subprocess.run(["crontab", "-"], input="".join(s + "\n" for s in lines), text=True, check=True)
            return
    # Do not hold the schedule lock across a network request or profile reload.
    return subprocess.run(SYNC.split()).returncode


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    actions = parser.add_subparsers(dest="action", required=True)
    for name in ("on", "run"):
        options = actions.add_parser(name).add_mutually_exclusive_group()
        options.add_argument("--hours", type=int)
        options.add_argument("--follow", action="store_true")
    actions.add_parser("show").add_argument("--json", dest="as_json", action="store_true")
    actions.add_parser("off")
    actions.add_parser("migrate")
    try:
        sys.exit(change(**vars(parser.parse_args())))
    except (KokoroError, OSError, ValueError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
