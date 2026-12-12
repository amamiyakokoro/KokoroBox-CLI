#!/bin/bash
set -u
umask 077
cd -- "$(dirname "$(readlink -f "$0")")"
export CRASHDIR=$PWD
. libs/i18n.sh
lang_file=$PWD/configs/i18n.cfg
if [[ $EUID == 0 && -t 0 && -t 1 && ! -s $lang_file && ( $# == 0 || $1 == -l ) ]]; then
    picked=$(choose_language) && save_language "$lang_file" "$picked" || exit 1
fi
catalog() { load_lang menu; export KOKOROBOX_UI_LANG=$i18n; }
catalog
(( EUID == 0 )) || { echo "$MENU_NEED_ROOT" >&2; exit 1; }
case ${1:-} in
    -u|uninstall)
        read -rp "$MENU_CONFIRM_UNINSTALL" reply
        [[ $reply == y ]] || exit 0
        /usr/local/bin/kokorobox stop && python3 schedule.py off || exit 1
        if [[ -d /run/systemd/system ]]; then systemctl disable kokorobox.service; fi
        if command -v rc-update >/dev/null; then rc-update del kokorobox default; fi
        rm -f /etc/systemd/system/kokorobox.service /etc/init.d/kokorobox /usr/local/bin/kokorobox
        rm -rf /etc/KokoroBox /run/kokorobox
        if [[ -d /run/systemd/system ]]; then systemctl daemon-reload; fi
        exit ;;
    ""|-l) ;;
    *) exec /usr/local/bin/kokorobox "$@" ;;
esac
cli() { /usr/local/bin/kokorobox "$@"; }
subscriptions() {
    while true; do
        printf '%s\n' "" "$MENU_MAIN_1" \
            "l) $LOGIN" "w) $WHO" "o) $LOGOUT" \
            "v) $SHOW_SUBSCRIPTION" "p) $SELECT" "k) $IMPORT" "s) $SYNC" "0) $BACK"
        read -rp '> ' choice || return
        case $choice in
            l) cli login ;;
            w) cli whoami ;;
            o) cli logout ;;
            v) cli subscription show ;;
            p) cli select ;;
            k) cli subscribe ;;
            s) cli sync ;;
            0|"") return ;;
        esac
    done
}
proxy_menu() {
    local group
    while true; do
        printf '%s\n' "" "$PROXY"
        cli mode
        printf '%s\n' "1) $GROUPS_LIST" "2) $SELECT_NODE" "3) $DELAY" "4) $GROUP_DELAY" \
            "5) $MODE_RULE" "6) $MODE_GLOBAL" "7) $MODE_DIRECT" \
            "8) $TRAFFIC" "9) $FOLLOW_LOGS" "0) $BACK"
        read -rp '> ' choice || return
        case $choice in
            1) cli proxy list ;;
            2) cli proxy select ;;
            3) cli proxy delay ;;
            4) cli proxy list || continue
               read -rp "$GROUP_NAME > " group || return
               [[ -z $group ]] || cli proxy delay --group "$group" ;;
            5) cli mode rule ;;
            6) cli mode global ;;
            7) cli mode direct ;;
            8|9)
                trap 'printf "\\n"' INT
                if [[ $choice == 8 ]]; then cli traffic; else cli logs -f; fi
                trap - INT ;;
            0|"") return ;;
        esac
    done
}
rules_menu() {
    local choice
    while true; do
        printf '%s\n' "" "$RULES" "1) $ACTIVE_RULES" "2) $PROVIDERS" "3) $REFRESH" \
            "4) $CONNECTIONS" "5) $CUSTOM" "6) $OPTIONS" "7) $EDIT_RULES" "0) $BACK"
        read -rp '> ' choice || return
        case $choice in
            1) cli rules list ;;
            2) cli rules providers ;;
            3) cli rules refresh ;;
            4) cli connections ;;
            5) cli rules custom list ;;
            6) cli rules custom options ;;
            7) cli rules custom --help ;;
            0|"") return ;;
        esac
    done
}
settings_menu() {
    local hours
    while true; do
        printf '%s\n' "" "$SETTINGS" \
            "1) $HOST_MODE ($ON)" "2) $HOST_MODE ($OFF)" \
            "3) $AUTO_HOURLY" "4) $AUTO_OFF" "5) $AUTO_FOLLOW" "6) $AUTO_CUSTOM" \
            "7) $BOOT ($ON)" "8) $BOOT ($OFF)" "b) $LANGUAGE" "0) $BACK"
        read -rp '> ' choice || return
        case $choice in
            1) cli transparent on ;;
            2) cli transparent off ;;
            3) cli auto-sync on ;;
            4) cli auto-sync off ;;
            5) cli auto-sync on --follow ;;
            6) read -rp "$HOURS > " hours || return
               [[ -z $hours ]] || cli auto-sync on --hours "$hours" ;;
            7) cli autostart on ;;
            8) cli autostart off ;;
            b) picked=$(choose_language "$BACK") && save_language "$lang_file" "$picked" && catalog ;;
            0|"") return ;;
        esac
    done
}
while true; do
    printf '\nKokoroBox-CLI v%s\n' "$(<version)"
    if [[ -t 0 && -t 1 ]]; then
        cli --summary
    fi
    printf '%s\n' "" "1) $MENU_MAIN_1" "2) $MENU_MAIN_2" "3) $SETTINGS" "4) $STOP" \
        "5) $STATUS" "6) $LOGS" "7) $TEST" "8) $DOCTOR" "9) $PROXY" "r) $RULES" "0) $EXIT"
    read -rp '> ' choice || exit 0
    case $choice in
        1) subscriptions ;;
        2) if [[ -s yamls/config.yaml ]]; then cli restart; else subscriptions; fi ;;
        3) settings_menu ;;
        4) cli stop ;;
        5) cli status ;;
        6) cli logs ;;
        7) cli test ;;
        8) cli doctor ;;
        9) proxy_menu ;;
        r) rules_menu ;;
        0|"") exit 0 ;;
    esac
done
