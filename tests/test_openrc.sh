#!/bin/bash
# Run inside a disposable Debian container with OpenRC and an init process.
set -euo pipefail
[[ -e /.dockerenv && ! -e /etc/KokoroBox && ! -d /run/systemd/system ]]
mkdir -p /run/openrc
# Containers do not boot through OpenRC's normal sysinit sequence.
touch /run/openrc/softlevel
rc-status -r
KOKOROBOX_LANG=en bash install.sh </dev/null
printf 'rules:\n  - MATCH,DIRECT\n' >/etc/KokoroBox/yamls/config.yaml
kokorobox autostart show --json | grep -Fq '"manager":"openrc"'
kokorobox autostart on
test -L /etc/runlevels/default/kokorobox
timeout 30 kokorobox start
rc-service kokorobox status
kokorobox --core-running
old=$(cat /run/kokorobox/core.pid)
timeout 30 kokorobox restart
[[ $(cat /run/kokorobox/core.pid) != "$old" ]]
kokorobox doctor --json | grep -Fq '"healthy":true'
timeout 30 kokorobox stop
if kokorobox --core-running; then exit 1; fi
kokorobox autostart off
test ! -L /etc/runlevels/default/kokorobox
echo "OpenRC start, restart, status, stop and boot settings passed."
