#!/bin/bash
set -eu
cd /etc/KokoroBox
umask 077
getent group kokorobox >/dev/null || groupadd --system kokorobox
/usr/local/bin/kokorobox --init
chmod 755 menu.sh
if [[ -d /run/systemd/system ]]; then
    install -m 644 starts/kokorobox.service /etc/systemd/system/kokorobox.service
    systemctl daemon-reload
elif command -v openrc-run >/dev/null; then
    install -m 755 starts/kokorobox.openrc /etc/init.d/kokorobox
fi
