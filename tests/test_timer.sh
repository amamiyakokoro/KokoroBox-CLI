#!/bin/bash
# Run on a fresh, disposable systemd CI runner before importing any subscription.
set -euo pipefail
trap 'echo "systemd timer test failed at line $LINENO" >&2' ERR
timer=kokorobox-sync.timer
service=kokorobox-sync.service
units=/etc/systemd/system
[[ -d /run/systemd/system && ! -e /etc/KokoroBox/yamls/config.yaml ]]
[[ ! -e "$units/$timer" && ! -e "$units/$service" ]]
work=$(mktemp -d)
cleanup() {
    kokorobox auto-sync off >/dev/null || true
    rm -rf "$work"
}
cat >"$work/crontab" <<'CRON'
#!/bin/sh
case "$1" in
    -l) cat "$0.jobs" ;;
    -) [ ! -e "$0.fail" ] && cat >"$0.jobs" ;;
    *) exit 1 ;;
esac
CRON
chmod 700 "$work/crontab"
echo '@daily /bin/true' >"$work/crontab.jobs"
export PATH="$work:$PATH"
trap cleanup EXIT
kokorobox auto-sync on --hours 12
kokorobox auto-sync show --json | python3 -c 'import json,sys; assert json.load(sys.stdin)["backend"] == "cron"'
kokorobox auto-sync on --backend systemd --follow
kokorobox auto-sync on --backend systemd --follow
[[ $(cat "$work/crontab.jobs") == '@daily /bin/true' ]]
systemctl is-active --quiet "$timer"
systemctl is-enabled --quiet "$timer"
systemd-analyze verify "$units/$service" "$units/$timer"
kokorobox auto-sync show --json | python3 -c 'import json,sys; s=json.load(sys.stdin); assert s["enabled"] and s["backend"]=="systemd" and s["mode"]=="follow" and s["next_sync_at"] is None'
# A follow tick must succeed without contacting Kokoro when no interval exists.
systemctl start "$service"
[[ $(systemctl show -p Result --value "$service") == success ]]
kokorobox auto-sync on --backend systemd --hours 720
grep -Fqx 'ExecStart=/usr/local/bin/kokorobox auto-sync run --backend systemd --hours 720' "$units/$service"
kokorobox subscription show --json | python3 -c 'import json,sys; s=json.load(sys.stdin)["schedule"]; assert s["backend"]=="systemd" and s["interval_hours"]==720 and s["next_sync_at"]'
kokorobox auto-sync run --backend systemd --follow
kokorobox auto-sync run --hours 720
# A failed backend switch must leave the previous timer active.
touch "$work/crontab.fail"
if kokorobox auto-sync on --backend cron --hours 12; then exit 1; fi
systemctl is-active --quiet "$timer"
systemctl is-enabled --quiet "$timer"
rm "$work/crontab.fail"
kokorobox auto-sync on --backend cron --hours 12
[[ ! -e "$units/$timer" && ! -e "$units/$service" ]]
kokorobox auto-sync run --backend systemd --hours 720
grep -Fqx '0 * * * * /usr/local/bin/kokorobox auto-sync run --hours 12 # kokorobox-sync' "$work/crontab.jobs"
kokorobox auto-sync on --backend systemd
kokorobox auto-sync off
[[ ! -e "$units/$timer" && ! -e "$units/$service" ]]
[[ $(cat "$work/crontab.jobs") == '@daily /bin/true' ]]
kokorobox auto-sync show --json | python3 -c 'import json,sys; s=json.load(sys.stdin); assert not s["enabled"] and s["backend"] is None'
echo "Systemd timer activation, stale ticks, backend switch and rollback passed."
