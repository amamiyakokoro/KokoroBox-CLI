#!/bin/bash
# Installs on a fresh GNU/Linux test host and leaves the installation for subsequent tests.
set -euo pipefail
cd "$(dirname "$0")/.."
file=/etc/KokoroBox/configs/i18n.cfg
[[ ! -e /etc/KokoroBox ]] || { echo "This test requires a fresh installation." >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# Fail if a fresh install, migration, or native CLI invokes Python.
printf '#!/bin/sh\ntouch "$0.used"\nexit 1\n' >"$work/python3"
chmod 700 "$work/python3"
export PATH="$work:$PATH"
completions=(/usr/local/share/bash-completion/completions/kokorobox
             /usr/local/share/zsh/site-functions/_kokorobox
             /usr/local/share/fish/vendor_completions.d/kokorobox.fish)
shells=(bash zsh fish)
for path in "${completions[@]}"; do [[ ! -e $path && ! -L $path ]]; done
originals=/etc/KokoroBox/.completions
# A preexisting completion is not ours, even if no ownership record exists yet.
(umask 022; mkdir -p "$(dirname "${completions[2]}")")
echo custom >"${completions[2]}"
prompt='Choose a language'
# Supply a different host preference to ensure the install waits for the user's choice.
printf '%s\n' x 3 0 | KOKOROBOX_LANG=cht timeout 45 script -qec 'bash install.sh' /dev/null >"$work/install"
grep -Fq "$prompt" "$work/install"
grep -Fq "KokoroBox-CLI installed." "$work/install"
grep -Fq 'Enter 1–3' "$work/install"
grep -Fq 'Kokoro subscriptions' "$work/install"
[[ $(cat "$file") == en ]]
[[ $(<"${completions[2]}") == custom && ! -e $originals/fish ]]
rm "${completions[2]}"
grep -q '^#compdef kokorobox' "${completions[1]}"
echo '# local change' >>"${completions[1]}"
# Simulate a previously installed generator with different output.
echo '# old version' >"${completions[0]}"
cp "${completions[0]}" "$originals/bash"
printf '0\n' | timeout 15 script -qec kokorobox /dev/null >"$work/menu"
grep -Fq 'Kokoro subscriptions' "$work/menu"
if grep -Fq "$prompt" "$work/menu"; then exit 1; fi
KOKOROBOX_LANG=cht timeout 45 script -qec 'bash install.sh' /dev/null </dev/null >"$work/upgrade"
if grep -Fq "$prompt" "$work/upgrade"; then exit 1; fi
[[ $(cat "$file") == en ]]
grep -Fxq '# local change' "${completions[1]}"
cp "$originals/zsh" "${completions[1]}"
for i in "${!completions[@]}"; do
    path=${completions[i]}
    [[ $(stat -c '%u:%a' "$path") == 0:644 ]]
    cmp "$path" "$originals/${shells[i]}"
    cmp "$path" <(kokorobox completion "${shells[i]}")
    while [[ $path != /usr/local ]]; do
        path=$(dirname "$path")
        (( 8#$(stat -c '%a' "$path") & 1 ))
    done
done
sha256sum "${completions[@]}" >"$work/completions"
echo 'First install, shell completions, main menu handoff and saved language on upgrade passed.'

[[ $(stat -c '%u:%g:%a' /etc/KokoroBox) == 0:0:700 ]]
[[ $(stat -c '%u:%g:%a' /etc/KokoroBox/configs/client.json) == 0:0:600 ]]
[[ $(stat -c '%u:%g:%a' /usr/local/bin/kokorobox) == 0:0:755 ]]

# Only toggle the freshly installed unit in the disposable test environment.
if [[ -d /run/systemd/system ]]; then
    kokorobox autostart on
    kokorobox autostart on
    systemctl is-enabled --quiet kokorobox.service
    kokorobox autostart show --json | grep -q '"enabled":true'
    kokorobox autostart off
    if systemctl is-enabled --quiet kokorobox.service || kokorobox --core-running; then exit 1; fi
fi

# Simulate different installed files to prove rollback really restores the CLI
# and packaged scripts. Trailing bytes do not affect ELF execution.
sha256sum /usr/local/bin/kokorobox >"$work/native"
printf 'old package\n' >>/usr/local/bin/kokorobox
printf '# old package\n' >>/etc/KokoroBox/init.sh
mkdir -p /etc/KokoroBox/{yamls/.kokoro,__pycache__}
printf 'private test data\n' >/etc/KokoroBox/yamls/.kokoro/saved
chmod 600 /etc/KokoroBox/yamls/.kokoro/saved
for module in runtime schedule kokoro_i18n kokoro_selection; do
    touch "/etc/KokoroBox/$module.py" "/etc/KokoroBox/__pycache__/$module.cpython-311.pyc"
done

# Recompress the genuine core. It still executes and reports the expected version,
# but the package bytes no longer match the pinned upstream release digest.
printf '%s\n' 'rules:' '  - MATCH,DIRECT' >/etc/KokoroBox/yamls/config.yaml
kokorobox start
pid=$(cat /run/kokorobox/core.pid)
sha256sum "$file" /etc/KokoroBox/{configs/client.json,yamls/config.yaml,yamls/.kokoro/saved} >"$work/private"
sha256sum /etc/KokoroBox/{mihomo,init.sh,runtime.py,schedule.py} /usr/local/bin/kokorobox >"$work/before"
. scripts/lang/en/install.lang
if KOKOROBOX_CLI_BIN=/bin/true bash install.sh </dev/null >"$work/wrong-cli" 2>&1; then exit 1; fi
grep -Fq "$INSTALL_VERSION" "$work/wrong-cli"
[[ $(cat /run/kokorobox/core.pid) == "$pid" ]]
gzip -n -1 -c /etc/KokoroBox/mihomo >"$work/repacked.gz"
if KOKOROBOX_MIHOMO_ARCHIVE="$work/repacked.gz" bash install.sh </dev/null >"$work/rejected" 2>&1; then
    echo 'Installer accepted a repacked Mihomo archive' >&2
    exit 1
fi
grep -Fq "$INSTALL_CHECKSUM" "$work/rejected"
sha256sum --check --status "$work/before"
[[ $(cat /run/kokorobox/core.pid) == "$pid" ]]
kokorobox status | grep -qx running
echo 'Failed preflight checks left installed files and the running core intact.'

# Exercise the final commit step after swapping files and restarting the core.
# All cron writes here go to a private fake crontab, never the host's jobs.
cat >"$work/crontab" <<'SH'
#!/bin/sh
set -eu
case "$1" in
    -l) cat "$0.jobs" ;;
    -)
        cat >"$0.new"
        if [ -e "$0.fail" ]; then
            [ ! -e /etc/KokoroBox/runtime.py ]
            /usr/local/bin/kokorobox --core-running
            touch "$0.failed"
            exit 1
        fi
        mv "$0.new" "$0.jobs" ;;
    *) exit 1 ;;
esac
SH
chmod 700 "$work/crontab"
echo '@daily /bin/true' >"$work/crontab.jobs"
echo '0 * * * * python3 /etc/KokoroBox/schedule.py run --hours 12 # kokorobox-sync' >>"$work/crontab.jobs"
cp "$work/crontab.jobs" "$work/original"
touch "$work/crontab.fail"
export PATH="$work:$PATH"
if bash install.sh </dev/null >"$work/rollback" 2>&1; then exit 1; fi
[[ -f $work/crontab.failed ]]
grep -Fq "$INSTALL_ROLLBACK" "$work/rollback"
sha256sum --check --status "$work/completions"
cmp "$work/original" "$work/crontab.jobs"
sha256sum --check --status "$work/before"
sha256sum --check --status "$work/private"
[[ $(cat /run/kokorobox/core.pid) != "$pid" ]]
kokorobox --core-running
rm "$work/crontab.fail"
bash install.sh </dev/null >"$work/retry"
sha256sum --check --status "$work/native"
sha256sum --check --status "$work/private"
kokorobox --core-running
[[ $(stat -c '%a' /etc/KokoroBox/yamls/.kokoro/saved) == 600 ]]
for module in runtime schedule kokoro_i18n kokoro_selection; do
    [[ ! -e /etc/KokoroBox/$module.py && ! -e /etc/KokoroBox/__pycache__/$module.cpython-311.pyc ]]
done
grep -Fxq '@daily /bin/true' "$work/crontab.jobs"
grep -Fxq '0 * * * * /usr/local/bin/kokorobox auto-sync run --hours 12 # kokorobox-sync' "$work/crontab.jobs"
kokorobox stop
rm /etc/KokoroBox/yamls/{config.yaml,.kokoro/saved}
[[ ! -e "$work/python3.used" ]]
echo 'Upgrade failure restored files, credentials, cron and the service. Retry succeeded.'
