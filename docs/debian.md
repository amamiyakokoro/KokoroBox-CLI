# Debian packages

Use the native AMD64 or ARM64 package on Debian 12+ or Ubuntu 24.04+. Choose either a Debian package or the standalone installer per host. The package refuses to overwrite a standalone KokoroBox installation or a conflicting CLI, service unit or completion file.

## Install and upgrade

Run `dpkg --print-architecture` to choose the [AMD64](https://github.com/amamiyakokoro/KokoroBox-CLI/releases/download/v1.4.1/kokorobox-cli_1.4.1-1_amd64.deb) or [ARM64](https://github.com/amamiyakokoro/KokoroBox-CLI/releases/download/v1.4.1/kokorobox-cli_1.4.1-1_arm64.deb) package. Download [SHA256SUMS](https://github.com/amamiyakokoro/KokoroBox-CLI/releases/download/v1.4.1/SHA256SUMS) from the same release. Run these commands in the directory containing both files.

```sh
deb="kokorobox-cli_1.4.1-1_$(dpkg --print-architecture).deb"
awk -v file="$deb" '$2 == file' SHA256SUMS | sha256sum --check && sudo apt install "./$deb"
sudo kokorobox
```

To upgrade, repeat those steps with the newer release. The package includes the CLI and the verified, pinned Mihomo archive. Setup doesn't download a core or build from source. APT may still need to fetch missing system dependencies. Bash, Zsh and Fish completions go in their vendor directories. Use APT for updates and removal.

## Remove

`sudo apt remove kokorobox-cli` stops the service, disables scheduled sync, and keeps credentials, subscription profiles and settings for reinstallation.

`sudo apt purge kokorobox-cli` also deletes managed settings, local credentials and generated subscription profiles. Sign out before removal if you want to revoke the remote device session. User-supplied local YAML and unrelated files remain. Do not delete the ownership marker in `/etc/KokoroBox`. If an upgrade reports a conflicting file, inspect and back it up before resolving the conflict.

## Build locally

On the target architecture, build a release binary and supply the compressed Mihomo archive matching `bin/mihomo.sha256`.

```sh
cargo build --locked --release
bash tools/package-deb.sh target/release/kokorobox /path/to/mihomo.gz dist
```

The build verifies the binary version, ELF architecture and Mihomo checksum. It writes the package and its individual SHA-256 file to `dist/`. The installer retains the standard `/usr/local/bin/kokorobox` command and `/etc/KokoroBox` data directory. The private package payload is under `/usr/lib/kokorobox-cli`.
