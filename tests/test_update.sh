#!/bin/bash
# Run only in a disposable Linux VM after test_install_language.sh.
# curl is stubbed at the process boundary. All updates, core/service starts
# and rollbacks use real native binaries and a local package archive.
set -euo pipefail
trap 'echo "Self-update integration failed at line $LINENO" >&2' ERR
cd -- "$(dirname "$0")/.."
root=/etc/KokoroBox
cli=/usr/local/bin/kokorobox
[[ -f $root/install.sh && ! -e "$root/yamls/config.yaml" && ! -e "$root/.rollback" ]]
[[ -f $KOKOROBOX_MIHOMO_ARCHIVE && -x $KOKOROBOX_UPDATE_FIXTURE ]]
if kokorobox --core-running; then exit 1; fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
umask 077
cp -a "$cli" "$work/installed"
installed=$(<version)
next=$("$KOKOROBOX_UPDATE_FIXTURE" --version)
next=${next#kokorobox }
case $(uname -m) in
    x86_64) arch=amd64 ;;
    aarch64|arm64) arch=arm64 ;;
    *) exit 2 ;;
esac
. bin/version
. scripts/libs/check_cpucore.sh
core=mihomo-linux-$(linux_core_arch)-$mihomo_version.gz
cp "$KOKOROBOX_MIHOMO_ARCHIVE" "$work/$core"
unset KOKOROBOX_MIHOMO_ARCHIVE
cat >"$work/curl" <<'STUB'
#!/bin/bash
set -eu
dir=$(dirname "$0")
while [[ $# -gt 1 ]]; do
    if [[ $1 == --output ]]; then shift; output=$1; fi
    shift
done
case $1 in
    https://api.github.com/repos/amamiyakokoro/KokoroBox-CLI/releases/latest)
        cp "$dir/latest" "$output" ;;
    https://github.com/amamiyakokoro/KokoroBox-CLI/releases/download/*|https://github.com/MetaCubeX/mihomo/releases/download/*)
        cp "$dir/${1##*/}" "$output" ;;
    *) exit 22 ;;
esac
STUB
chmod +x "$work/curl"
export PATH="$work:$PATH"
bash tools/package.sh "$KOKOROBOX_UPDATE_FIXTURE" "$work" >"$work/wrong-version" 2>&1 && exit 1
mkdir "$work/src"
cp -R bin docs scripts tools version LICENSE.txt README.md install.sh "$work/src/"
echo "$next" >"$work/src/version"
bash "$work/src/tools/package.sh" "$KOKOROBOX_UPDATE_FIXTURE" "$work"
name=KokoroBox-CLI-v$next-linux-$arch.tar.gz
cp "$work/$name.sha256" "$work/SHA256SUMS"
metadata() {
    python3 - "$work" "$name" "$arch" "$1" <<'PY'
import hashlib,json,pathlib,sys
root,name,arch,version=sys.argv[1:]
def asset(file,label):
    digest=hashlib.sha256((pathlib.Path(root)/file).read_bytes()).hexdigest()
    return {"name":label,"digest":"sha256:"+digest,"state":"uploaded"}
files=[asset(name,f"KokoroBox-CLI-v{version}-linux-{arch}.tar.gz"),asset("SHA256SUMS","SHA256SUMS")]
(pathlib.Path(root)/"latest").write_text(json.dumps(dict(draft=False,prerelease=False,tag_name="v"+version,assets=files)))
PY
}
metadata "0.0.1"
kokorobox update check --json | python3 -c 'import json,sys; assert not json.load(sys.stdin)["cli"]["update_available"]'
kokorobox update --yes
if kokorobox update rollback --yes; then exit 1; fi
metadata "$next"
kokorobox update check --json | python3 -c 'import json,sys; assert json.load(sys.stdin)["cli"]["update_available"]'
if kokorobox update </dev/null; then exit 1; fi
# Package ownership allows checks but blocks every standalone mutation.
for manager in dpkg rpm; do
    touch "$root/.$manager-managed"
    kokorobox update check --json | python3 -c 'import json,sys; data=json.load(sys.stdin); assert data["managed"] and not data["rollback_available"]'
    for action in 'update --yes' 'update core --yes' 'update rollback --yes' uninstall; do
        read -r -a args <<<"$action"
        if kokorobox "${args[@]}" </dev/null >"$work/blocked" 2>&1; then exit 1; fi
        if [[ $manager == rpm ]]; then grep -Fq zypper "$work/blocked"; fi
    done
    other=KOKOROBOX_RPM
    if [[ $manager == rpm ]]; then other=KOKOROBOX_DPKG; fi
    for flag in "$other=1" "$other=0"; do
        if env "$flag" KOKOROBOX_CLI_BIN="$work/installed" KOKOROBOX_MIHOMO_ARCHIVE="$work/$core" \
            bash install.sh </dev/null >"$work/blocked" 2>&1; then exit 1; fi
        grep -iq "$manager" "$work/blocked"
    done
    rm "$root/.$manager-managed"
done

# Reject a corrupt CLI archive and a corrupted pinned core before touching the service.
printf '%s\n' 'rules:' '  - MATCH,DIRECT' >"$root/yamls/config.yaml"
kokorobox start
pid=$(</run/kokorobox/core.pid)
echo tamper >>"$work/$name"
if kokorobox update --yes; then exit 1; fi
truncate -s -7 "$work/$name"
echo tamper >>"$work/$core"
if kokorobox update --yes; then exit 1; fi
truncate -s -7 "$work/$core"
[[ $(</run/kokorobox/core.pid) == "$pid" ]]
cmp "$cli" "$work/installed"
kokorobox stop

# A simulated old version delegates all non-version commands to real Mihomo.
# Upgrade to the genuine pinned core and ensure a stopped service remains stopped.
mv "$root/mihomo" "$work/original-core"
cat >"$root/mihomo" <<'OLD'
#!/bin/bash
if [[ $1 == -v ]]; then echo "Mihomo Meta v0.0.1 linux"; exit; fi
exit 1
OLD
chmod 755 "$root/mihomo"
kokorobox update core --yes
cmp "$cli" "$work/installed"
cmp "$root/mihomo" "$work/original-core"
if kokorobox --core-running; then exit 1; fi
kokorobox update rollback --yes
"$root/mihomo" -v | grep -Fq 'v0.0.1'
mv "$work/original-core" "$root/mihomo"

# Preserve a running core and the latest user settings across upgrade and rollback.
kokorobox start
kokorobox update --yes
cmp "$cli" "$KOKOROBOX_UPDATE_FIXTURE"
kokorobox --core-running
[[ ! -e "$root/.rollback/yamls" && ! -e "$root/.rollback/configs" && ! -e "$root/.rollback/auth" ]]
kokorobox mode global
sha256sum "$root"/{configs/client.json,configs/i18n.cfg,yamls/config.yaml} >"$work/private"
pid=$(</run/kokorobox/core.pid)
echo tamper >>"$root/.rollback/kokorobox"
if kokorobox update rollback --yes; then exit 1; fi
[[ $(</run/kokorobox/core.pid) == "$pid" ]]
truncate -s -7 "$root/.rollback/kokorobox"
kokorobox update rollback --yes
cmp "$cli" "$work/installed"
kokorobox --core-running
sha256sum --check --status "$work/private"
kokorobox mode rule
kokorobox stop
rm "$root/yamls/config.yaml"
echo 'Stable updates, core pinning, digest checks and offline rollback passed.'
