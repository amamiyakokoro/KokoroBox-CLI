#!/bin/bash
# Package a native release build with its exact pinned Mihomo, without network I/O.
set -euo pipefail
umask 022
cli=$(realpath "${1:?Usage: package-deb.sh CLI MIHOMO.gz [OUT]}")
core=$(realpath "${2:?Supply the verified compressed Mihomo archive}")
out=$(realpath -m "${3:-dist}")
cd -- "$(dirname -- "$0")/.."
version=$(<version)
arch=$(dpkg --print-architecture)
case $arch in
    amd64) variant=amd64-v1 ;;
    arm64) variant=arm64 ;;
    *) echo "Build natively on AMD64 or ARM64." >&2; exit 1 ;;
esac
. bin/version
asset=mihomo-linux-$variant-$mihomo_version.gz
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
root=$work/root
payload=$root/usr/lib/kokorobox-cli
control=$root/DEBIAN
docs=$root/usr/share/doc/kokorobox-cli
mkdir -p "$control" "$payload" "$docs" "$out"
install -m644 "$core" "$payload/mihomo.gz"
digest=$(awk -v name="$asset" '$2 == name {print $1}' bin/mihomo.sha256)
[[ $digest =~ ^[0-9a-f]{64}$ ]]
(cd "$payload" && printf '%s  mihomo.gz\n' "$digest" | sha256sum -c -)
# Reuse the ELF and version checks, installer inputs and documentation of the tar package.
bash tools/package.sh "$cli" "$work"
tar -xzf "$work/KokoroBox-CLI-v$version-linux-$arch.tar.gz" --strip-components=1 -C "$payload"
printf 'kokorobox-cli\n' > "$payload/scripts/.dpkg-managed"
install -m644 "$payload/README.md" docs/*.md "$docs/"
{
    printf 'KokoroBox-CLI and ShellCrash contributors\nhttps://github.com/amamiyakokoro/KokoroBox-CLI\n'
    printf 'Mihomo %s, MetaCubeX contributors\nhttps://github.com/MetaCubeX/mihomo/tree/%s\n\n' "$mihomo_version" "$mihomo_version"
    cat LICENSE.txt
} > "$docs/copyright"

vendor=(/usr/share/bash-completion/completions/kokorobox
        /usr/share/zsh/vendor-completions/_kokorobox
        /usr/share/fish/vendor_completions.d/kokorobox.fish)
shells=(bash zsh fish)
for i in "${!vendor[@]}"; do
    dest="$root${vendor[i]}"
    mkdir -p "$(dirname "$dest")"
    KOKOROBOX_LANG=en "$cli" completion "${shells[i]}" > "$dest"
    test -s "$dest"
done

# Only these files are generated outside the dpkg payload. Derive the script
# list at build time so maintainer scripts can remove them after unpacked files vanish.
managed=(/usr/local/bin/kokorobox /etc/systemd/system/kokorobox.service /etc/init.d/kokorobox
         /etc/KokoroBox/{mihomo,version,install.sh,LICENSE.txt,Country.mmdb,GeoSite.dat,ruleset/cn.mrs})
for file in "$payload"/scripts/{*.sh,libs/*.sh,lang/*/*.lang,starts/kokorobox.*}; do
    managed+=("/etc/KokoroBox/${file#"$payload/scripts/"}")
done
for hook in preinst postinst prerm postrm; do
    {
        printf '#!/bin/bash\nset -euo pipefail\n'
        printf 'managed=('; printf ' %q' "${managed[@]}"; printf ' )\n'
        printf 'vendor=('; printf ' %q' "${vendor[@]}"; printf ' )\n'
        cat packaging/debian/common packaging/debian/"$hook"
    } > "$control/$hook"
    chmod 755 "$control/$hook"
    bash -n "$control/$hook"
done
package=kokorobox-cli_${version}-1_${arch}.deb
cat > "$control/control" <<EOF
Package: kokorobox-cli
Version: $version-1
Section: net
Priority: optional
Architecture: $arch
Maintainer: KokoroBox-CLI <amamiyakokoro@users.noreply.github.com>
Homepage: https://github.com/amamiyakokoro/KokoroBox-CLI
Depends: bash, ca-certificates, curl, gzip, iproute2, libc6 (>= 2.36), libcurl4 | libcurl4t64, libgcc-s1, passwd, util-linux
Suggests: cron, nftables
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Description: Command-line Kokoro subscription and local proxy client
 Manage Kokoro subscriptions, rules and local proxies from a GNU/Linux
 terminal. Includes the verified Mihomo $mihomo_version archive for offline setup.
EOF
(cd "$root" && find usr -type f -print0 | LC_ALL=C sort -z | xargs -0 md5sum > DEBIAN/md5sums)
dpkg-deb --root-owner-group -Zxz -z2 --build "$root" "$work/$package"
mv "$work/$package" "$out/$package"
(cd "$out" && sha256sum "$package" > "$package.sha256")
