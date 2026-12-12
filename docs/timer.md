# Automatic subscription sync

Use one scheduler at a time. Cron remains the default. Use the systemd backend on hosts with a running systemd manager to schedule syncs without installing cron.

```sh
sudo kokorobox auto-sync on --backend systemd --hours 12
sudo kokorobox auto-sync on --backend systemd --follow
sudo kokorobox auto-sync show --json
sudo systemctl list-timers kokorobox-sync.timer
sudo journalctl -u kokorobox-sync.service
sudo kokorobox auto-sync on --backend cron --hours 24
sudo kokorobox auto-sync off
```

Each `on` command replaces the previous policy. Both schedulers check at the top of each local hour. The default interval is one hour. Use `--hours 1..720` for a fixed interval or `--follow` for the active subscription's latest suggestion. Follow mode pauses while the interval is absent. An overdue sync runs at the next scheduled check. A failed sync is eligible for retry at the next check.

`auto-sync show --json` and the schedule in `status --json` report `backend` (`cron`, `systemd`, or `null` when off), `mode`, `enabled`, `interval_hours`, and `next_sync_at` in Unix seconds. A manually stopped or disabled timer reports `enabled=false`. Reapply your preferred policy to activate it again.

The CLI manages only its tagged crontab entries and its own `kokorobox-sync.timer` and `kokorobox-sync.service` in `/etc/systemd/system`. A backend switch removes the previous scheduler. If a switch fails, the CLI attempts to restore it. Use `auto-sync off` before downgrading to a version without timer support.
