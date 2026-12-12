#!/bin/bash
# Run only on a fresh disposable Debian or Ubuntu instance.
set -euo pipefail
trap 'echo "Debian package test failed at line $LINENO" >&2' ERR
[[ ${KOKOROBOX_TEST_DISPOSABLE:-} == 1 && $EUID == 0 ]] || {
    echo "Set KOKOROBOX_TEST_DISPOSABLE=1 inside a fresh disposable test instance." >&2; exit 1;
}
deb=$(realpath "${1:?Expected the path to the native KokoroBox .deb}")
name=kokorobox-cli
root=/etc/KokoroBox
payload=/usr/lib/kokorobox-cli
cli=/usr/local/bin/kokorobox
vendor=(/usr/share/bash-completion/completions/kokorobox /usr/share/zsh/vendor-completions/_kokorobox /usr/share/fish/vendor_completions.d/kokorobox.fish)
for path in "$root" "$payload" "$cli" "${vendor[@]}" /etc/systemd/system/kokorobox{.service,-sync.service,-sync.timer} /etc/init.d/kokorobox /run/kokorobox /run/kokorobox-proxy.json; do
    [[ ! -e $path && ! -L $path ]] || { echo "Existing path: $path" >&2; exit 1; }
done
if dpkg-query -W "$name" >/dev/null 2>&1; then exit 1; fi
[[ $(dpkg-deb -f "$deb" Package) == "$name" && $(dpkg-deb -f "$deb" Architecture) == "$(dpkg --print-architecture)" ]]
# The read-only update check uses the curl executable, including on minimal hosts.
dpkg-deb -f "$deb" Depends | grep -Eq '(^|, )curl(,|$)'
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
umask 077
# An unmanaged profile must survive a refused conversion and its abort-install hook.
mkdir "$root"
echo local >"$root/manual"
if dpkg -i "$deb" >"$work/unmanaged" 2>&1; then exit 1; fi
grep -Fq 'refusing to overwrite' "$work/unmanaged"
[[ $(<"$root/manual") == local && ! -e $payload && ! -e $cli ]]
rm "$root/manual"
rmdir "$root"

# Exercise a real version transition through dpkg using a lower local package revision.
version=$(dpkg-deb -f "$deb" Version)
dpkg-deb -R "$deb" "$work/stage"
sed -i "s/^Version: .*/Version: ${version%-*}-0/" "$work/stage/DEBIAN/control"
completion="$work/stage${vendor[0]}"
cp "$completion" "$work/new-completion"
cp "$work/stage/DEBIAN/md5sums" "$work/new-hashes"
echo '# previous release' >> "$completion"
(cd "$work/stage" && find usr -type f -print0 | xargs -0 md5sum > DEBIAN/md5sums)
dpkg-deb -Znone --build "$work/stage" "$work/previous.deb"
dpkg -i "$work/previous.deb"
[[ -f $root/.dpkg-managed && -x $cli && -x $root/mihomo && ! -e $root/.completions ]]
if "$cli" update --yes; then exit 1; fi
if "$cli" uninstall </dev/null; then exit 1; fi
[[ $(stat -c '%u:%a' "$root") == 0:700 ]]
for path in "${vendor[@]}"; do [[ -s $path ]]; done
# Package-manager hooks stay non-interactive. The first actual menu picks the language.
[[ ! -s $root/configs/i18n.cfg ]]
printf '3\n0\n' | timeout 15 script -qec "$cli" /dev/null >"$work/first"
grep -Fq 'Choose a language' "$work/first"
grep -Fq 'Kokoro subscriptions' "$work/first"
[[ $(<"$root/configs/i18n.cfg") == en ]]
printf 'custom\n' >"$root/configs/site-local"
mkdir -p "$root/auth" "$root/yamls/.kokoro/profile-test"
echo '{}' >"$root/auth/session.json"
printf 'rules:\n  - MATCH,DIRECT\n' > "$root/yamls/.kokoro/profile-test/config.yaml"
ln -s profile-test "$root/yamls/.kokoro/current"
ln -s .kokoro/current/config.yaml "$root/yamls/config.yaml"
sha256sum "$root"/{configs/{client.json,i18n.cfg,site-local},auth/session.json,yamls/config.yaml} > "$work/saved"
"$cli" start
pid=$(cat /run/kokorobox/core.pid)
# Refuse to replace administrator edits before unpacking anything.
for file in "$root/menu.sh" "${vendor[0]}"; do
    cp "$file" "$work/original"
    echo '# local changes' >> "$file"
    if dpkg -i "$deb" >"$work/conflict" 2>&1; then exit 1; fi
    grep -Fq "refusing to overwrite an unmanaged or modified path: $file" "$work/conflict"
    grep -Fq '# local changes' "$file"
    cat "$work/original" > "$file"
done
# Tampering between package build and installation must fail before stopping the service.
sed -i "s/^Version: .*/Version: $version/" "$work/stage/DEBIAN/control"
cp "$work/new-completion" "$completion"
cp "$work/new-hashes" "$work/stage/DEBIAN/md5sums"
printf 'corrupt' >> "$work/stage$payload/mihomo.gz"
dpkg-deb -Znone --build "$work/stage" "$work/damaged.deb"
if dpkg -i "$work/damaged.deb" >"$work/damaged" 2>&1; then exit 1; fi
grep -q 'SHA-256' "$work/damaged"
[[ $(cat /run/kokorobox/core.pid) == "$pid" ]]
"$cli" --core-running
sha256sum --check --status "$work/saved"
dpkg -i "$deb"
[[ $(dpkg-query -W -f='${Version}' "$name") == "$version" ]]
"$cli" --core-running
sha256sum --check --status "$work/saved"
# Removal preserves local data, and reinstall restores access without reinitializing it.
dpkg --remove "$name"
sha256sum --check --status "$work/saved"
for path in "$cli" "$payload" "$root/mihomo" "${vendor[@]}" /run/kokorobox-proxy.json; do [[ ! -e $path ]]; done
dpkg -i "$deb"
sha256sum --check --status "$work/saved"
printf 'preserve\n' >"$root/yamls/other.yaml"
echo '# local changes' >> "$root/menu.sh"
dpkg --purge "$name"
for path in "$cli" "$payload" "$root"/{.dpkg-managed,configs/client.json,auth/session.json,yamls/config.yaml,yamls/.kokoro/profile-test/config.yaml}; do
    [[ ! -e $path && ! -L $path ]]
done
[[ $(<"$root/configs/site-local") == custom && $(<"$root/yamls/other.yaml") == preserve ]]
grep -Fq '# local changes' "$root/menu.sh"
rm "$root/menu.sh" "$root/configs/site-local" "$root/yamls/other.yaml"
rmdir "$root/configs" "$root/yamls" "$root"
echo 'Debian install, upgrade failure recovery, removal, reinstall and purge passed.'
