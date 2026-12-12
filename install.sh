#!/bin/bash
# Copyright (C) Juewuy and KokoroBox contributors
set -euo pipefail
archive_source=${KOKOROBOX_MIHOMO_ARCHIVE:-}
if [[ -n $archive_source && $archive_source != /* ]]; then archive_source=$PWD/$archive_source; fi
cd -- "$(dirname -- "$0")"
dest=/etc/KokoroBox
action=install
scripts=scripts
case ${1:-} in
    --rollback|--core)
        # Internal entry points used only from an existing Rust installation.
        [[ $PWD -ef $dest && -n ${KOKOROBOX_UPDATE_FROM:-} ]] || exit 2
        action=${1#--}
        scripts=. ;;
esac
. "$scripts/libs/i18n.sh"
lang_file="$dest/configs/i18n.cfg"
i18n=$(language_code "${KOKOROBOX_LANG:-${LC_ALL:-${LC_MESSAGES:-${LANG:-en}}}}")
if [[ -s "$lang_file" ]]; then
    i18n=$(language_code "$(cat "$lang_file")")
fi
. "$scripts/lang/$i18n/install.lang"
if [[ $(uname -s) != Linux || $(uname -o) != GNU/Linux || -e /etc/openwrt_release ]]; then
    echo "$INSTALL_LINUX" >&2
    exit 1
fi
(( EUID == 0 )) || { echo "$INSTALL_ROOT" >&2; exit 1; }
package=
if [[ ${KOKOROBOX_DPKG:-} == 1 ]]; then package=dpkg; fi
if [[ ${KOKOROBOX_RPM:-} == 1 ]]; then
    [[ -z $package ]] || { echo "$INSTALL_CHANGED" >&2; exit 1; }
    package=rpm
fi
open_menu=false
initial_language=
if [[ -z $package && $action == install && ! -s "$lang_file" && -z ${KOKOROBOX_UPDATE_FROM:-} ]]; then
    if [[ -t 0 && -t 1 ]]; then
        initial_language=$(choose_language) || exit 1
        open_menu=true
    elif [[ -n ${KOKOROBOX_LANG:-} ]]; then
        initial_language=$(language_code "$KOKOROBOX_LANG")
    fi
    if [[ -n "$initial_language" ]]; then
        . "scripts/lang/$initial_language/install.lang"
    fi
fi
required=(ip getent groupadd gzip sha256sum flock)
if [[ $action != rollback && -z $archive_source ]]; then required+=(curl); fi
for tool in "${required[@]}"; do
    command -v "$tool" >/dev/null || { echo "$INSTALL_MISSING: $tool" >&2; exit 1; }
done
. "$scripts/libs/check_cpucore.sh"
arch=$(linux_core_arch) || { echo "$INSTALL_ARCH: $(uname -m)" >&2; exit 1; }
umask 077
install -d -m 700 /run/kokorobox
exec 9>>/run/kokorobox/install.lock
flock -n 9 || { echo "$INSTALL_BUSY" >&2; exit 1; }

# Keep both replacements on their destination filesystems. Never execute a
# package out of /tmp, which can be mounted noexec on hardened hosts.
live=$(readlink -f "$dest")
command_path=/usr/local/bin/kokorobox
# Only a matching package payload may upgrade a package-managed installation.
# Recheck after acquiring the lock, including for internal core and rollback calls.
if [[ ( -e $live/.dpkg-managed || -L $live/.dpkg-managed || -e scripts/.dpkg-managed || -L scripts/.dpkg-managed ) && $package != dpkg ]]; then
    echo "$INSTALL_MANAGED" >&2
    exit 1
fi
if [[ ( -e $live/.rpm-managed || -L $live/.rpm-managed || -e scripts/.rpm-managed || -L scripts/.rpm-managed ) && $package != rpm ]]; then
    echo "$INSTALL_RPM_MANAGED" >&2
    exit 1
fi
if [[ -n $package ]]; then
    [[ $action == install && -z ${KOKOROBOX_UPDATE_FROM:-} &&
       -f scripts/.$package-managed && ! -L scripts/.$package-managed ]] ||
        { echo "$INSTALL_CHANGED" >&2; exit 1; }
fi
if [[ -n ${KOKOROBOX_UPDATE_FROM:-} ]]; then
    [[ $("$command_path" --version) == "kokorobox $KOKOROBOX_UPDATE_FROM" ]] ||
        { echo "$INSTALL_CHANGED" >&2; exit 1; }
fi
if [[ $action == rollback ]]; then
    cd "$live/.rollback"
    # Verify the complete recorded program, and reject unlisted files and links.
    [[ ! -L "$live/.rollback" && -z $(find . ! -type f ! -type d -print -quit) ]] &&
        find . -type f ! -path ./SHA256SUMS -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum |
            cmp -s - SHA256SUMS || { echo "$INSTALL_BACKUP_BAD" >&2; exit 1; }
fi
resume_service=false
switched=false
starting=false
legacy=false
unit=
cli_stage=
cli_build=
transaction=$(mktemp -d "$(dirname "$live")/.kokorobox.XXXXXXXX")

cleanup() {
    rm -rf -- "$transaction" "${cli_stage:-}" "${cli_build:-}"
    flock -u 9
    exec 9>&-
}

rollback() {
    local rc=$? failed=false
    trap - EXIT HUP INT TERM
    set +e
    if "$starting"; then "$command_path" stop 9>&- 8>&- || failed=true; fi
    if "$switched" || [[ -d $transaction/old ]]; then
        # Rename the failed installation out of the way before restoring any
        # previous data. Never overlay a partially installed tree.
        if [[ -e $live ]]; then mv -T "$live" "$transaction/failed" || failed=true; fi
        if [[ -d $transaction/old ]]; then mv -T "$transaction/old" "$live" || failed=true; fi
        if [[ -e $cli_stage/old || -L $cli_stage/old ]]; then
            mv -fT "$cli_stage/old" "$command_path" || failed=true
        else
            rm -f "$command_path" || failed=true
        fi
        if [[ -n $unit ]]; then
            if [[ -e $transaction/unit || -L $transaction/unit ]]; then
                mv -fT "$transaction/unit" "$unit" || failed=true
            else
                rm -f "$unit" || failed=true
            fi
            if [[ -d /run/systemd/system ]]; then systemctl daemon-reload || failed=true; fi
        fi
    fi
    if [[ -f $transaction/restore-cron ]]; then
        crontab - <"$transaction/restore-cron" || failed=true
    fi
    if "$resume_service"; then
        if "$legacy"; then "$live/start.sh" start 9>&- 8>&- || failed=true
        else "$command_path" start 9>&- 8>&- || failed=true; fi
    fi
    if "$failed"; then
        echo "$INSTALL_RECOVERY $transaction $cli_stage" >&2
        rm -rf -- "${cli_build:-}"
    else
        if "$switched" && [[ -d $live ]]; then echo "$INSTALL_ROLLBACK" >&2; fi
        cleanup
    fi
    exit "$rc"
}
trap rollback EXIT
trap 'exit 1' HUP INT TERM

cli_build=$(mktemp -d)
mkdir -p -m 755 /usr/local/bin
cli_stage=$(mktemp -d /usr/local/bin/.kokorobox.XXXXXXXX)
case "$action" in
    install) cli=${KOKOROBOX_CLI_BIN:-} ;;
    rollback) cli=$PWD/kokorobox ;;
    core) cli=$command_path ;;
esac
if [[ -z $cli ]]; then
    command -v cargo >/dev/null || { echo "$INSTALL_MISSING: cargo (or KOKOROBOX_CLI_BIN)" >&2; exit 1; }
    cargo build --locked --release --target-dir "$cli_build"
    cli="$cli_build/release/kokorobox"
fi
install -m 755 "$cli" "$cli_stage/new"
cli="$cli_stage/new"
if ! actual=$("$cli" --version) || [[ $actual != "kokorobox $(cat version)" ]]; then
    echo "$INSTALL_VERSION" >&2
    exit 1
fi
stage=$transaction/mihomo
if [[ $action == rollback ]]; then
    cp -- mihomo "$stage"
else
    if [[ $action == core ]]; then
        [[ $# == 3 && -n $archive_source && $2 =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ && $3 =~ ^[0-9a-f]{64}$ ]] || exit 2
        mihomo_version=$2
    else
        . bin/version
    fi
    asset="mihomo-linux-$arch-$mihomo_version.gz"
    archive="$cli_build/$asset"
    if [[ -n $archive_source ]]; then
        cp -- "$archive_source" "$archive"
    else
        echo "$INSTALL_DOWNLOAD $asset"
        curl --disable --proto '=https' --proto-redir '=https' --fail --silent --show-error --location \
            --retry 2 --connect-timeout 15 --max-time 300 --output "$archive" \
            "https://github.com/MetaCubeX/mihomo/releases/download/$mihomo_version/$asset"
    fi
    # Verify the private copy, including when an archive is supplied offline.
    if [[ $action == core ]]; then
        checksum="$3  $asset"
    else
        checksum=$(awk -v asset="$asset" '$2 == asset { print }' bin/mihomo.sha256)
    fi
    if [[ -z $checksum ]] || ! (cd "$cli_build" && sha256sum --check --status - <<<"$checksum"); then
        echo "$INSTALL_CHECKSUM $asset" >&2
        exit 1
    fi
    gzip -dc -- "$archive" >"$stage"
fi
chmod 755 "$stage"
core_info=$("$stage" -v)
if [[ $action != rollback && " $core_info " != *" $mihomo_version "* ]]; then
    echo "$INSTALL_VERSION" >&2
    exit 1
fi
# Save the files outside the install tree before stopping a working service.
if [[ -e $command_path || -L $command_path ]]; then cp -a "$command_path" "$cli_stage/old"; fi
if [[ -d /run/systemd/system ]]; then
    unit=/etc/systemd/system/kokorobox.service
elif command -v openrc-run >/dev/null; then
    unit=/etc/init.d/kokorobox
fi
if [[ -n $unit && ( -e $unit || -L $unit ) ]]; then cp -a "$unit" "$transaction/unit"; fi
if [[ -d $live/yamls/.kokoro ]]; then
    # Let any in-flight account update finish before copying the profile.
    exec 8>>"$live/yamls/.kokoro/lock"
    flock 8
fi

# The old firewall teardown knows the combined manual and inbound port rules.
if [[ -f "$dest/start.sh" ]]; then
    legacy=true
    if [[ -f "$dest/starts/fw_stop.sh" ]]; then
        if grep -Eq '^firewall_area=[23]$' "$dest/configs/KokoroBox.cfg"; then
            if [[ ! -c /dev/net/tun ]] || ! command -v nft >/dev/null || ! nft list tables >/dev/null; then
                echo "$INSTALL_MISSING: /dev/net/tun, nftables (CAP_NET_ADMIN)" >&2
                exit 1
            fi
        fi
        # Migrate schedules before the old stop path removes running jobs.
        if command -v crontab >/dev/null; then
            if ! LC_ALL=C crontab -l >"$transaction/cron" 2>"$transaction/cron-error"; then
                grep -Fxq 'no crontab for root' "$transaction/cron-error" || exit 1
            fi
            "$cli" auto-sync migrate
            mv "$transaction/cron" "$transaction/restore-cron"
        fi
        if pidof KokoroCore >/dev/null; then
            resume_service=true
            "$dest/start.sh" stop
        elif [[ -f /run/kokorobox/firewall-active ]]; then
            "$dest/starts/fw_stop.sh" || [[ ! -e /run/kokorobox/firewall-active ]]
        fi
    else
        # Only this pre-Rust service requires its original Python stop path.
        command -v python3 >/dev/null || { echo "$INSTALL_MISSING: python3" >&2; exit 1; }
        if python3 "$dest/runtime.py" running; then
            resume_service=true
            "$dest/start.sh" stop
        fi
    fi
    if [[ -f /run/kokorobox/host-route && -x "$dest/starts/host-route.sh" ]]; then
        "$dest/starts/host-route.sh" stop
    fi
elif [[ -f "$dest/mihomo" && -x /usr/local/bin/kokorobox ]]; then
    if /usr/local/bin/kokorobox --core-running; then
        resume_service=true
        /usr/local/bin/kokorobox stop
    fi
    if [[ -f /run/kokorobox/host-route ]]; then
        /usr/local/bin/kokorobox --host-route stop
    fi
fi
# Save one version of the program files only. Never snapshot account data,
# subscriptions, caches, or client settings. A rollback keeps their latest values.
save_program() {
    local backup=$1 path
    install -d -m 700 "$backup"
    cp -a --reflink=auto "$live"/{version,LICENSE.txt,mihomo} "$backup/"
    install -m 755 "$command_path" "$backup/kokorobox"
    # Older 1.0 installations did not retain the installer.
    if [[ -f $live/install.sh ]]; then cp -a "$live/install.sh" "$backup/"; else cp install.sh "$backup/"; fi
    for path in init.sh menu.sh libs/{i18n,check_cpucore}.sh lang/{chs,cht,en}/install.lang starts/kokorobox.{service,openrc}; do
        install -Dm644 "$live/$path" "$backup/scripts/$path"
    done
    install -Dm644 "$live/Country.mmdb" "$backup/bin/geodata/Country.mmdb"
    install -Dm644 "$live/GeoSite.dat" "$backup/bin/geodata/geosite.dat"
    install -Dm644 "$live/ruleset/cn.mrs" "$backup/bin/geodata/mrs_geosite_cn.mrs"
    (cd "$backup" && find . -type f ! -path ./SHA256SUMS -print0 | LC_ALL=C sort -z |
        xargs -0 -r sha256sum >SHA256SUMS)
}

# Work on a private copy so the original remains usable until the swap.
dest=$transaction/new
mkdir "$dest"
if [[ -d $live ]]; then
    (
        shopt -s dotglob nullglob
        for path in "$live"/*; do
            # The new package replaces these large files unconditionally.
            case $path in
                "$live/mihomo"|"$live/.rollback") continue ;;
                "$live/Country.mmdb"|"$live/GeoSite.dat") [[ $action == core ]] || continue ;;
            esac
            cp -a --reflink=auto -- "$path" "$dest/"
        done
    )
    # Preserve lock inodes across the swap, including a pending device login.
    for lock in yamls/.kokoro/{lock,login.lock}; do
        if [[ -f $live/$lock && ! $live/$lock -ef $dest/$lock ]]; then
            ln -f "$live/$lock" "$dest/$lock"
        fi
    done
fi
install -d -o root -g root -m 700 "$dest" "$dest"/{configs,yamls,ruleset}
if [[ -f $dest/configs/client.json && ! -L $dest/configs/client.json ]]; then
    chown root:root "$dest/configs/client.json"
    chmod 600 "$dest/configs/client.json"
fi
if [[ -f "$dest/menus/bot_tg.sh" ]]; then
    # A bot can still be running after a standalone start or a core failure.
    if [[ -f /run/kokorobox/bot_tg.pid ]] && read -r bot_pid </run/kokorobox/bot_tg.pid &&
        [[ $bot_pid =~ ^[1-9][0-9]*$ && -r /proc/$bot_pid/cmdline ]] &&
        grep -Fzxq -- "$live/menus/bot_tg.sh" "/proc/$bot_pid/cmdline"; then
        kill -TERM "$bot_pid" || [[ ! -e /proc/$bot_pid ]]
    fi
    rm -f /run/kokorobox/{bot_tg.pid,tgbot.log,jsons/vmess-in.json,jsons/ss-in.json}
    for cfg in "$dest/configs/"{KokoroBox,gateway}.cfg; do
        [[ -f $cfg ]] || continue
        sed -i -E '/^(TG_(TOKEN|CHATID|menupush)|chat_ID|bot_tg_service|device_name|task_push|push_(TG|Deer(_url)?|bark|Po(_key)?|PP|SynoChat|Gotify|Chat(URL|TOKEN|USERID))|vms_(host|port|service|uuid|ws_path)|sss_(cipher|port|pwd|service))=/d' "$cfg"
    done
fi
if [[ $action != rollback && -z $package ]]; then
    if [[ -f $live/version && -x $command_path && -f $live/mihomo &&
          $(cat "$live/version") =~ ^[1-9][0-9]*\.[0-9]+\.[0-9]+$ ]] &&
          { ! cmp -s "$live/version" version || ! cmp -s "$live/mihomo" "$stage"; }; then
        save_program "$dest/.rollback"
    elif [[ -d $live/.rollback ]]; then
        cp -a --reflink=auto "$live/.rollback" "$dest/"
    fi
fi

install_package_files() {
    install -m 700 install.sh "$dest/install.sh"
    cp -R --remove-destination scripts/. "$dest/"
    install -m 644 version LICENSE.txt "$dest/"
    # Retire packaged modules without touching user profiles, custom lists, or JSON files.
    rm -f "$dest/start.sh" "$dest"/starts/{host-route,run-core}.sh
    for module in kokoro kokoro_auth runtime schedule kokoro_i18n kokoro_selection; do
        rm -f "$dest/$module.py" "$dest/__pycache__/$module".*.pyc
    done
    rm -f "$dest"/libs/{README.md,check_autostart.sh,check_cmd.sh,check_dir_avail.sh,check_target.sh,compare.sh} \
        "$dest"/libs/{core_tools.sh,gen_base64.sh,get_config.sh,get_ecsip.sh,logger.sh,meta_listeners.sh} \
        "$dest"/libs/{sb_endpoints.sh,sb_inbounds.sh,set_config.sh,set_cron.sh,set_proxy.sh,start_wait.sh} \
        "$dest"/libs/{urlencode.sh,web_get.sh,web_get_bin.sh,web_get_curlbar.sh,web_get_lite.sh,web_json.sh} \
        "$dest"/libs/{web_restore.sh,web_save.sh} \
        "$dest"/menus/{1_start.sh,2_settings.sh,4_setboot.sh,5_task.sh,6_core_config.sh,7_gateway.sh} \
        "$dest"/menus/{8_tools.sh,9_upgrade.sh,README.md,bot_tg.sh,bot_tg_bind.sh,bot_tg_service.sh} \
        "$dest"/menus/{check_port.sh,common.sh,dns.sh,fw_filter.sh,override.sh,providers.sh} \
        "$dest"/menus/{providers_clash.sh,providers_singbox.sh,running_status.sh,subconverter.sh,task_cmd.sh,tui_layout.sh} \
        "$dest"/menus/{tui_lite.sh,uninstall.sh,userguide.sh} \
        "$dest"/starts/{README.md,afstart.sh,bfstart.sh,check_cnip.sh,check_core.sh,check_geo.sh} \
        "$dest"/starts/{check_network.sh,clash_check.sh,clash_config_check.sh,clash_modify.sh,core_config.sh,core_exchange.sh} \
        "$dest"/starts/{fw_getlanip.sh,fw_iptables.sh,fw_ipv6_watch.sh,fw_nftables.sh,fw_start.sh,fw_stop.sh} \
        "$dest"/starts/{general_init.sh,singbox_check.sh,singbox_config_check.sh,singbox_modify.sh,start_error.sh,start_legacy.sh} \
        "$dest"/starts/start_legacy_wd.sh \
        "$dest"/task/task.sh \
        "$dest"/ui/pac
    for locale in chs cht en; do
        rm -f "$dest/lang/$locale/menu.lang" "$dest/lang/$locale/kokoro.json"
        for catalog in 1_start 2_settings 5_task 6_core_config 7_gateway 8_tools 9_upgrade bot_tg check_port common dns fw_filter override providers runtime setboot subconverter task_cmd userguide; do
            rm -f "$dest/lang/$locale/$catalog.lang"
        done
    done
    rm -f "$dest"/task/task_{chs,cht,en}.list
    install -m 644 bin/geodata/Country.mmdb "$dest/Country.mmdb"
    install -m 644 bin/geodata/geosite.dat "$dest/GeoSite.dat"
    install -m 644 bin/geodata/mrs_geosite_cn.mrs "$dest/ruleset/cn.mrs"
    # Keep existing core data when upgrading an installation that used external storage.
    if [[ -f "$dest/configs/directories.env" ]]; then
        (
            BINDIR=$(sed -n 's/^BINDIR=//p' "$dest/configs/directories.env" | tail -n 1)
            if [[ $BINDIR = /* && -d $BINDIR && ! $BINDIR -ef $live ]]; then
                for file in Country.mmdb GeoIP.dat GeoSite.dat geoip.db geosite.db cn_ip.txt cn_ipv6.txt cache.db; do
                    [[ -f "$BINDIR/$file" && ! -L "$BINDIR/$file" ]] || continue
                    install -m 600 "$BINDIR/$file" "$dest/$file"
                done
                if [[ -d "$BINDIR/ruleset" ]]; then
                    for file in "$BINDIR"/ruleset/*.{mrs,srs}; do
                        [[ -f $file && ! -L $file ]] || continue
                        install -m 600 "$file" "$dest/ruleset/"
                    done
                fi
                if [[ -f "$BINDIR/ui/pac" ]] && grep -Fq 'isInNet(host, "169.254.0.0", "255.255.0.0")' "$BINDIR/ui/pac" &&
                    grep -Fq '; DIRECT; SOCKS5 ' "$BINDIR/ui/pac"; then
                    rm -f "$BINDIR/ui/pac"
                fi
            fi
            if [[ -n $BINDIR ]]; then sed -i '/^BINDIR=/d' "$dest/configs/directories.env"; fi
        )
    fi
}
if [[ $action != core ]]; then install_package_files; fi
mv -fT "$stage" "$dest/mihomo"
if [[ -n "$initial_language" && ! -s "$dest/configs/i18n.cfg" ]]; then
    save_language "$dest/configs/i18n.cfg" "$initial_language"
fi
if [[ -e $live ]]; then mv -T "$live" "$transaction/old"; fi
switched=true
mv -T "$dest" "$live"
mv -fT "$cli" "$command_path"
bash "$live/init.sh"
if "$resume_service"; then
    starting=true
    "$command_path" start 9>&- 8>&-
fi
# A failed migration leaves the old crontab untouched. No fallible work after
# this commit point should restore a version that needs the Python scheduler.
"$command_path" auto-sync upgrade
trap - EXIT HUP INT TERM
# Publish optional completions only after the installation commits. Private
# originals distinguish our files from local edits without altering #compdef.
install_completion() (
    local shell=$1 path=$2 original=$live/.completions/$1 tmp
    [[ $(readlink -m "$path") == "$path" && ! -L $path && ! -L $live/.completions ]] || return 0
    if [[ -e $path ]]; then
        [[ -f $path && -f $original && ! -L $original ]] && cmp -s "$path" "$original" || return 0
    fi
    mkdir -p -m 700 "$live/.completions" || return 1
    (umask 022; mkdir -p "$(dirname "$path")") || return 1
    tmp=$(mktemp "$path.XXXXXXXX") || return 1
    trap 'rm -f -- "$tmp"' EXIT
    "$command_path" completion "$shell" >"$tmp" && [[ -s $tmp ]] || return 1
    install -m 600 "$tmp" "$transaction/$shell" &&
        chmod 644 "$tmp" &&
        mv -fT "$tmp" "$path" &&
        mv -fT "$transaction/$shell" "$original"
)
if [[ -z $package ]]; then
    install_completion bash /usr/local/share/bash-completion/completions/kokorobox || :
    install_completion zsh /usr/local/share/zsh/site-functions/_kokorobox || :
    install_completion fish /usr/local/share/fish/vendor_completions.d/kokorobox.fish || :
fi
cleanup
exec 8>&-
if [[ -n ${KOKOROBOX_UPDATE_FROM:-} ]]; then
    echo "$INSTALL_UPDATED"
else
    echo "$INSTALL_DONE"
fi
if "$open_menu"; then
    exec "$command_path"
fi
