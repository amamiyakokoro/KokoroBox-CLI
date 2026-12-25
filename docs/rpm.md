# RPM packages

Choose a package matching both the distribution and `uname -m`. Each build links against its target distribution's libraries and includes the verified Mihomo archive, rule data and shell completions.

| System | RPM release suffix | Architectures |
|---|---|---|
| Rocky Linux 8 | `el8` | `x86_64`, `aarch64` |
| Rocky Linux 9 | `el9` | `x86_64`, `aarch64` |
| Rocky Linux 10 | `el10` | `x86_64`, `aarch64` |
| openSUSE Tumbleweed | `tumbleweed` | `x86_64`, `aarch64` |

## Install or upgrade

Use one installation method per host. The RPM refuses to overwrite a standalone installation. If you installed with `install.sh`, follow the [standalone upgrade guide](update.md).

The commands below select the native v1.4.1 RPM, check its SHA-256 against the release manifest and verify RPM's internal digests. These RPMs are unsigned. The checksum detects corruption but does not authenticate the publisher independently of GitHub. The openSUSE command permits the unsigned local package while retaining repository signature checks.

```bash
(
    set -eu
    . /etc/os-release
    case "$ID:${VERSION_ID%%.*}" in
        rocky:8|rocky:9|rocky:10) dist=el${VERSION_ID%%.*} ;;
        opensuse-tumbleweed:*) dist=tumbleweed ;;
        *) echo "Unsupported distribution" >&2; exit 1 ;;
    esac
    arch=$(uname -m)
    case "$arch" in x86_64|aarch64) ;; *) exit 1 ;; esac
    version=1.4.1
    package="kokorobox-cli-$version-1.$dist.$arch.rpm"
    release="https://github.com/amamiyakokoro/KokoroBox-CLI/releases/download/v$version"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    cd "$work"
    curl -fsSLO "$release/$package"
    curl -fsSLO "$release/SHA256SUMS-RPM"
    awk -v file="$package" '$2 == file' SHA256SUMS-RPM | sha256sum --check
    rpm --checksig --nosignature "$package"
    if [ "$dist" = tumbleweed ]; then
        sudo zypper install --allow-unsigned-rpm "./$package"
    else
        sudo dnf install "./$package"
    fi
)
```

Run `rpm -V kokorobox-cli` to check installed package files, then `sudo kokorobox` to choose a language and sign in. For a newer release, update `version` above. Package upgrades preserve local settings and resume a previously running service. Use DNF or Zypper for changes. `sudo kokorobox update check` can still check for newer releases.

## Remove

Use `sudo dnf remove kokorobox-cli` on Rocky Linux or `sudo zypper remove kokorobox-cli` on openSUSE. Removal stops the service and disables scheduled sync. It retains local credentials, settings, subscriptions and the ownership marker in `/etc/KokoroBox` for reinstallation. Run `sudo kokorobox logout` before removal if you want to revoke the device session.

## Build and test

Build on the target distribution with Rust 1.85 or newer, rpmbuild and the dependencies listed in [the builder image](../packaging/rpm/Dockerfile). Supply the pinned compressed Mihomo release for the native architecture.

```sh
cargo build --locked --release
bash tools/package-rpm.sh target/release/kokorobox /path/to/mihomo.gz dist
```

The [RPM workflow](../.github/workflows/rpm.yml) builds two local revisions per target and tests dependency resolution, installation, live upgrade, service shutdown, file ownership and reinstallation in fresh containers. Only revision 1 is published.
