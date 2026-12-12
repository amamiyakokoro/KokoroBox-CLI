#!/bin/bash
# Run after a fresh install, before importing a profile.
set -euo pipefail
root=/etc/KokoroBox
work=$(mktemp -d)
file=$root/configs/i18n.cfg
if [[ -f "$file" ]]; then cp "$file" "$work/original"; fi
cleanup() {
    if [[ -f "$work/original" ]]; then cp "$work/original" "$file"; else rm -f "$file"; fi
    rm -rf "$work"
}
trap cleanup EXIT

for choice in 2 1 3; do
    case "$choice" in
        1) lang=chs; first='Kokoro 订阅'; second='启动/重启服务'; login='登录 Kokoro'; help='打开交互菜单' ;;
        2) lang=cht; first='Kokoro 訂閱'; second='啟動／重新啟動服務'; login='登入 Kokoro'; help='開啟互動選單' ;;
        3) lang=en; first='Kokoro subscriptions'; second='Start / Restart Service'; login='Sign in to Kokoro'; help='Interactive menu' ;;
    esac
    # Visit subscriptions before switching so its catalog must be reloaded in this process.
    printf '%s\n' 1 0 6 b "$choice" 0 1 w 0 0 | timeout 20 kokorobox -l >"$work/menu" 2>&1
    sed -E 's/\x1b\[[0-9;]*[mG]//g' "$work/menu" >"$work/plain"
    grep -Fq "1) $first" "$work/plain"
    grep -Fq "2) $second" "$work/plain"
    grep -Fq "l) $login" "$work/plain"
    if grep -Eq 'https?://|Telegram Channel|TG频道|TG頻道' "$work/plain"; then exit 1; fi
    [[ $(cat "$root/configs/i18n.cfg") == "$lang" ]]
    kokorobox --help | grep -Fq "$help"
    kokorobox completion bash | bash -n
    kokorobox completion zsh >"$work/completion.zsh"
    kokorobox completion fish >"$work/completion.fish"
    if command -v zsh >/dev/null; then zsh -n "$work/completion.zsh"; fi
    if command -v fish >/dev/null; then fish -n "$work/completion.fish"; fi
    printf '%s\n' 3 0 4 0 5 8 0 6 0 7 5 0 8 0 9 n 0 | timeout 20 kokorobox -l >"$work/sections" 2>&1
    case "$lang" in
        chs) logs=本地日志; doctor=本机诊断; proxy=代理节点; updates=更新; traffic=实时流量; stopped=已停止 ;;
        cht) logs=本機日誌; doctor=本機診斷; proxy=代理節點; updates=更新; traffic=即時流量; stopped=已停止 ;;
        en) logs='Local logs'; doctor='Local diagnostics'; proxy='Proxy nodes'; updates=Updates; traffic='Live traffic'; stopped=stopped ;;
    esac
    grep -Fq "$logs" "$work/sections"
    grep -Fq "2) $doctor" "$work/sections"
    grep -Fq "3) $proxy" "$work/sections"
    grep -Fq "8) $updates" "$work/sections"
    grep -Fq 'kokorobox rules custom' "$work/sections"
    grep -Fq "4) $traffic" "$work/sections"
    # Only an interactive terminal should show the summary on each redraw.
    if grep -Fq '127.0.0.1:' "$work/plain"; then exit 1; fi
    printf '0\n' | timeout 20 script -qec kokorobox /dev/null >"$work/tty"
    grep -Fq "$stopped" "$work/tty"
    grep -Fq '127.0.0.1:7890' "$work/tty"

    if kokorobox status --json >"$work/$lang.status"; then exit 1; else [[ $? == 3 ]]; fi
    if kokorobox doctor --json >"$work/$lang.doctor"; then exit 1; else [[ $? == 1 ]]; fi
    kokorobox status >"$work/status" || [[ $? == 3 ]]
    [[ $(head -n 1 "$work/status") == stopped ]]

    if grep -Eiq 'Telegram|PushDeer|Pushover|VMess|Shadowsocks|\bPAC\b|low-flash|小闪存|小快閃' "$work/sections"; then exit 1; fi
    # Option 2 offers Kokoro setup when there is no profile to start.
    printf '%s\n' 2 0 | timeout 20 kokorobox -l >"$work/start" 2>&1
    grep -Fq "$login" "$work/start"
done
# JSON and exit codes must not depend on terminal language.
for lang in chs cht; do
    cmp "$work/$lang.status" "$work/en.status"
    cmp "$work/$lang.doctor" "$work/en.doctor"
done
python3 - "$work" <<'PYCHECK'
import json, sys
from pathlib import Path
work = Path(sys.argv[1])
status = json.loads((work / "en.status").read_text())
assert status["service"]["running"] is False and status["service"]["ready"] is False
assert status["subscription"]["source"] == "none"
assert status["session"]["state"] == "signed_out"
assert "setup" in json.loads((work / "en.doctor").read_text())["actions"]
assert status["proxy"]["transparent_state"] == "off"
doctor = json.loads((work / "en.doctor").read_text())
assert doctor["healthy"] is False
assert doctor["checks"]["core"] is False and doctor["checks"]["subscription"] is False
PYCHECK
echo 'Menu, localization and offline JSON checks passed.'
