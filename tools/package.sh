#!/bin/bash
# Run on the target GNU/Linux architecture after cargo build --release --locked.
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
umask 022
cli=${1:-target/release/kokorobox}
out=${2:-dist}
version=$(<version)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Invalid release version" >&2; exit 1; }
case "$(uname -sm)" in
    "Linux x86_64") arch=amd64; machine=62 ;;
    "Linux aarch64"|"Linux arm64") arch=arm64; machine=183 ;;
    *) echo "Package on Linux AMD64 or ARM64" >&2; exit 1 ;;
esac
# Check ELF e_machine too, since binfmt_misc may run a foreign binary transparently.
if [[ $(od -An -tu2 -j18 -N2 "$cli") -ne $machine || $("$cli" --version) != "kokorobox $version" ]]; then
    echo "Expected a Linux $arch kokorobox $version executable" >&2
    exit 1
fi

name="KokoroBox-CLI-v$version-linux-$arch"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root="$work/$name"
install -Dm755 "$cli" "$root/kokorobox"
install -m755 install.sh "$root/"
install -m644 version README.md LICENSE.txt "$root/"
install -d "$root/docs"
install -m644 docs/*.md "$root/docs/"
# Only ship installer inputs. The installed CLI embeds its translation catalogs.
for file in scripts/*.sh scripts/libs/*.sh scripts/lang/*/*.lang \
            scripts/starts/kokorobox.{service,openrc} bin/version bin/mihomo.sha256 \
            bin/geodata/{Country.mmdb,geosite.dat,mrs_geosite_cn.mrs}; do
    install -Dm644 "$file" "$root/$file"
done
mkdir -p "$out"
archive=$name.tar.gz
tar --sort=name --mtime="@${SOURCE_DATE_EPOCH:-0}" --owner=0 --group=0 --numeric-owner \
    -C "$work" -cf - "$name" | gzip -n >"$work/$archive"
mv "$work/$archive" "$out/$archive"
(cd "$out" && sha256sum "$archive" >"$archive.sha256")
