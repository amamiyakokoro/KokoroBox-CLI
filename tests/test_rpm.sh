#!/bin/bash
# Run as root in a fresh target distro container with --init. The native package
# manager resolves dependencies on the first install. Later operations use local files.
# Usage: KOKOROBOX_TEST_DISPOSABLE=1 bash tests/test_rpm.sh NEW.rpm [OLDER.rpm]
set -euo pipefail
trap 'echo "RPM package test failed at line $LINENO" >&2' ERR
[[ ${KOKOROBOX_TEST_DISPOSABLE:-} == 1 && $EUID == 0 && ! -d /run/systemd/system ]] || {
    echo "Use a fresh disposable direct-mode container with KOKOROBOX_TEST_DISPOSABLE=1." >&2
    exit 1
}
[[ $# == 1 || $# == 2 ]]
[[ -e /.dockerenv || -e /run/.containerenv ]]
pkg=$(readlink -f "$1")
name=kokorobox-cli
root=/etc/KokoroBox
payload=/usr/lib/kokorobox-cli
cli=/usr/local/bin/kokorobox
vendor=(/usr/share/bash-completion/completions/kokorobox /usr/share/zsh/site-functions/_kokorobox /usr/share/fish/vendor_completions.d/kokorobox.fish)
for path in "$root" "$payload" "$cli" /usr/bin/kokorobox "${vendor[@]}" /etc/systemd/system/kokorobox{.service,-sync.service,-sync.timer} /etc/init.d/kokorobox /run/kokorobox /run/kokorobox-proxy.json; do
    [[ ! -e $path && ! -L $path ]] || { echo "Existing path: $path" >&2; exit 1; }
done
if rpm -q "$name" >/dev/null 2>&1; then exit 1; fi
. /etc/os-release
case "$ID" in
    rocky) dist=el${VERSION_ID%%.*} ;;
    opensuse-tumbleweed) dist=tumbleweed ;;
    *) echo "Unexpected target: $ID" >&2; exit 1 ;;
esac
arch=$(rpm --eval '%{_arch}')
format='%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}'
check_package() {
    local file=$1 base=${1##*/}
    (cd "$(dirname "$file")" && sha256sum --check "$base.sha256" && grep -Fxq -- "$(sha256sum "$base")" "$base.sha256")
    rpm --checksig --nosignature "$file"
    [[ $(rpm -qp --qf "$format" "$file").rpm == "$base" && $base == "$name-"*".$dist.$arch.rpm" ]]
}
check_package "$pkg"
first=$pkg
upgrade=(rpm -Uvh --replacepkgs)
if [[ $# == 2 ]]; then
    first=$(readlink -f "$2")
    check_package "$first"
    [[ $first != "$pkg" && ${first##*/} != "${pkg##*/}" ]]
    upgrade=(rpm -Uvh)
fi

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
umask 077
export KOKOROBOX_LANG=en
verify_install() {
    local file=$1 path
    [[ $(rpm -q --qf "$format" "$name").rpm == "${file##*/}" ]]
    rpm -V "$name"
    [[ -x $cli && -x $root/mihomo && ! -e $root/.completions ]]
    [[ $(stat -c '%u:%a' "$root") == 0:700 && $(stat -c '%u:%a' "$root/.rpm-managed") == 0:600 ]]
    [[ $(<"$root/.rpm-managed") == "$name" && ! -e $root/.dpkg-managed ]]
    [[ $(readlink -f /usr/bin/kokorobox) == "$payload/kokorobox" ]]
    [[ $("$cli" --version) == "kokorobox $(rpm -q --qf '%{VERSION}' "$name")" ]]
    [[ $(/usr/bin/kokorobox --version) == "$("$cli" --version)" ]]
    for path in "${vendor[@]}"; do [[ -s $path ]]; done
}
# Exercise dependency resolution on an unmodified base image. Permit our
# local unsigned build only. Distribution repository verification stays on.
if [[ $dist == tumbleweed ]]; then
    zypper --non-interactive install --allow-unsigned-rpm --no-recommends "$first"
else
    dnf -y --setopt=install_weak_deps=False install "$first"
fi
verify_install "$first"
[[ ! -s $root/configs/i18n.cfg ]]
for command in 'update --yes' 'update core --yes' 'update rollback --yes' uninstall; do
    read -ra args <<<"$command"
    if "$cli" "${args[@]}" </dev/null >"$work/blocked" 2>&1; then exit 1; fi
    grep -Eiq 'rpm|dnf remove|zypper remove' "$work/blocked"
done

echo en >"$root/configs/i18n.cfg"
echo custom >"$root/configs/site-local"
mkdir -p "$root/auth" "$root/yamls/.kokoro/profile-test"
echo '{}' >"$root/auth/session.json"
printf 'rules:\n  - MATCH,DIRECT\n' >"$root/yamls/.kokoro/profile-test/config.yaml"
ln -s profile-test "$root/yamls/.kokoro/current"
ln -s .kokoro/current/config.yaml "$root/yamls/config.yaml"
sha256sum "$root"/{configs/{client.json,i18n.cfg,site-local},auth/session.json,yamls/config.yaml} >"$work/saved"
"$cli" start
"$cli" --core-running
pid=$(</run/kokorobox/core.pid)
# Refuse changes to both copied runtime files and files owned directly by RPM.
for file in "$root/menu.sh" "${vendor[0]}"; do
    cp -p "$file" "$work/original"
    echo '# local changes' >>"$file"
    if "${upgrade[@]}" "$pkg" >"$work/conflict" 2>&1; then exit 1; fi
    grep -Fq "refusing to overwrite an unmanaged or modified path: $file" "$work/conflict"
    grep -Fq '# local changes' "$file"
    cp -p "$work/original" "$file"
    [[ $(</run/kokorobox/core.pid) == "$pid" ]]
    "$cli" --core-running
done
"${upgrade[@]}" "$pkg"
verify_install "$pkg"
sha256sum --check --status "$work/saved"
"$cli" --core-running
"$cli" stop
if "$cli" --core-running; then exit 1; fi
"$cli" start
pid=$(</run/kokorobox/core.pid)
rpm -e "$name"
if kill -0 "${pid%% *}" 2>/dev/null; then exit 1; fi
sha256sum --check --status "$work/saved"
[[ $(<"$root/.rpm-managed") == "$name" ]]
for path in "$cli" /usr/bin/kokorobox "$payload" "$root/mihomo" "${vendor[@]}" /run/kokorobox-proxy.json; do
    [[ ! -e $path && ! -L $path ]]
done

rpm -Uvh "$pkg"
verify_install "$pkg"
sha256sum --check --status "$work/saved"
if "$cli" --core-running; then exit 1; fi
echo '# local changes' >>"$root/menu.sh"
rpm -e "$name"
grep -Fq '# local changes' "$root/menu.sh"
sha256sum --check --status "$work/saved"
if rpm -q "$name" >/dev/null 2>&1; then exit 1; fi
# Simulate a standalone installation after removing the disposable RPM fixture.
mv "$root" "$work/retained"
# A failed %pre must not take ownership of an existing manual installation.
mkdir "$root"
echo local >"$root/manual"
if rpm -Uvh "$first" >"$work/unmanaged" 2>&1; then exit 1; fi
grep -Fq 'refusing to overwrite' "$work/unmanaged"
[[ $(<"$root/manual") == local && ! -e $payload && ! -e $cli && ! -e $root/.rpm-managed ]]
rm "$root/manual"
rmdir "$root"

echo "RPM install, upgrade, conflict protection, service, erase and reinstall passed ($dist $arch)."
