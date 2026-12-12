#!/bin/bash
# Build natively on the target distribution using offline release inputs.
set -euo pipefail
umask 022
cli=$(realpath "${1:?Usage: package-rpm.sh CLI MIHOMO.gz [OUT]}")
core=$(realpath "${2:?Supply the compressed Mihomo archive}")
out=$(realpath -m "${3:-dist}")
cd -- "$(dirname -- "$0")/.."
version=$(<version)
revision=${KOKOROBOX_RPM_RELEASE:-1}
[[ $revision =~ ^[0-9]+$ ]] || { echo "Invalid RPM release number" >&2; exit 1; }
. /etc/os-release
case "$ID:${VERSION_ID%%.*}" in
    rocky:[89]|rocky:10) dist=el${VERSION_ID%%.*} ;;
    opensuse-tumbleweed:*) dist=tumbleweed ;;
    *) echo "Build on Rocky Linux 8, 9 or 10 or openSUSE Tumbleweed." >&2; exit 1 ;;
esac
arch=$(rpm --eval '%{_arch}')
case $arch in
    x86_64) platform=amd64; variant=amd64-v1 ;;
    aarch64) platform=arm64; variant=arm64 ;;
    *) echo "Build natively on x86_64 or aarch64." >&2; exit 1 ;;
esac
. bin/version
asset=mihomo-linux-$variant-$mihomo_version.gz
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
root=$work/stage
payload=$root/usr/lib/kokorobox-cli
docs=$root/usr/share/doc/kokorobox-cli
mkdir -p "$work"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS} "$payload" "$root/usr/bin" "$docs" "$out"
install -m644 "$core" "$payload/mihomo.gz"
digest=$(awk -v asset="$asset" '$2 == asset {print $1}' bin/mihomo.sha256)
[[ $digest =~ ^[0-9a-f]{64}$ ]]
(cd "$payload" && printf '%s  mihomo.gz\n' "$digest" | sha256sum -c -)

# Share ELF, version and package contents checks with the standalone archive.
bash tools/package.sh "$cli" "$work"
tar -xzf "$work/KokoroBox-CLI-v$version-linux-$platform.tar.gz" --strip-components=1 -C "$payload"
printf 'kokorobox-cli\n' > "$payload/scripts/.rpm-managed"
chmod 600 "$payload/scripts/.rpm-managed"
ln -s ../lib/kokorobox-cli/kokorobox "$root/usr/bin/kokorobox"
mv "$payload/README.md" "$payload"/docs/*.md "$docs/"
rmdir "$payload/docs"
{
    printf 'KokoroBox-CLI and ShellCrash contributors\nhttps://github.com/amamiyakokoro/KokoroBox-CLI\n'
    printf 'Mihomo %s, MetaCubeX contributors\nhttps://github.com/MetaCubeX/mihomo/tree/%s\n\n' "$mihomo_version" "$mihomo_version"
    cat LICENSE.txt
} > "$docs/copyright"

vendor=(/usr/share/bash-completion/completions/kokorobox
        /usr/share/zsh/site-functions/_kokorobox
        /usr/share/fish/vendor_completions.d/kokorobox.fish)
shells=(bash zsh fish)
for i in "${!vendor[@]}"; do
    file=$root${vendor[i]}
    mkdir -p "$(dirname "$file")"
    KOKOROBOX_LANG=en "$cli" completion "${shells[i]}" > "$file"
    test -s "$file"
done

# The runtime installer copies these files outside the package-owned payload.
managed=(/usr/local/bin/kokorobox /etc/systemd/system/kokorobox.service /etc/init.d/kokorobox
         /etc/KokoroBox/{mihomo,version,install.sh,LICENSE.txt,Country.mmdb,GeoSite.dat,ruleset/cn.mrs})
for file in "$payload"/scripts/{*.sh,libs/*.sh,lang/*/*.lang,starts/kokorobox.*}; do
    managed+=("/etc/KokoroBox/${file#"$payload/scripts/"}")
done
for hook in pre post preun; do
    {
        printf 'set -euo pipefail\n'
        printf 'managed=('; printf ' %q' "${managed[@]}"; printf ' )\n'
        printf 'vendor=('; printf ' %q' "${vendor[@]}"; printf ' )\n'
        cat packaging/rpm/common packaging/rpm/"$hook"
    } > "$work/SOURCES/$hook.sh"
    bash -n "$work/SOURCES/$hook.sh"
done
tar --sort=name --mtime="@${SOURCE_DATE_EPOCH:-0}" --owner=0 --group=0 --numeric-owner \
    -C "$root" -cf "$work/SOURCES/payload.tar" usr
rpmbuild -bb --define "_topdir $work" --define "kbox_dist $dist" \
    --define "kbox_version $version" --define "kbox_revision $revision" \
    packaging/rpm/kokorobox-cli.spec
package=kokorobox-cli-$version-$revision.$dist.$arch.rpm
mv "$work/RPMS/$arch/$package" "$out/$package"
(cd "$out" && sha256sum "$package" > "$package.sha256")
