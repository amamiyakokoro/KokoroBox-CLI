<div align="center">

<img src="https://raw.githubusercontent.com/amamiyakokoro/KokoroBox-Desktop/9ab5782f688500f52d5324d28dc596ff0cd77998/images/kokorobox-readme.png" width="128" height="128" alt="KokoroBox">

# KokoroBox-CLI

A GNU/Linux command-line client for Kokoro subscriptions and [Mihomo](https://github.com/MetaCubeX/mihomo).

[Download](https://github.com/amamiyakokoro/KokoroBox-CLI/releases) · [License](LICENSE.txt)

</div>

## Features

- Device-code login over SSH
- Kokoro account subscriptions and Kokoro Mihomo links, with manual or scheduled sync
- Local HTTP/SOCKS and optional TUN transparent proxy

## Install v1.4.1

Linux AMD64 and ARM64 packages are available for the following distributions.

- **Debian 12+ and Ubuntu 24.04+** — [Install the Debian package](docs/debian.md) with APT.
- **Rocky Linux 8, 9, 10 and openSUSE Tumbleweed** — [Install and verify the RPM](docs/rpm.md) with DNF or Zypper.
- **Standalone installations**, including v1.0.0 on Debian or Ubuntu, use the archive below for installation or upgrade. It preserves your settings and restarts a previously running service.

```sh
sudo apt-get install bash curl ca-certificates iproute2 util-linux passwd

(
    set -e
    case $(uname -m) in
        x86_64) arch=amd64 ;;
        aarch64|arm64) arch=arm64 ;;
        *) echo "Build from source for this architecture." >&2; exit 1 ;;
    esac
    version=v1.4.1
    archive="KokoroBox-CLI-$version-linux-$arch.tar.gz"
    release="https://github.com/amamiyakokoro/KokoroBox-CLI/releases/download/$version"
    curl -fLO "$release/$archive"
    curl -fLO "$release/SHA256SUMS"
    grep -F "  $archive" SHA256SUMS | sha256sum --check
    tar -xzf "$archive"
    cd "${archive%.tar.gz}"
    sudo env KOKOROBOX_CLI_BIN="$PWD/kokorobox" bash install.sh
)
```

The installer downloads and verifies Mihomo. For an offline install, supply `KOKOROBOX_MIHOMO_ARCHIVE=/path/to/mihomo.gz` using the checksums inside the downloaded package.

## Get started

Run `sudo kokorobox login`, open the displayed URL on another device and approve the code. On first login, you can select a subscription and start Mihomo at the prompts or run these commands later.

```sh
sudo kokorobox select   # Choose or change subscription settings
sudo kokorobox start    # Start Mihomo
sudo kokorobox status   # Check service and subscription status
```

The HTTP/SOCKS proxy listens on `127.0.0.1:7890`. Run `sudo kokorobox` for the interactive menu, or pass a subcommand.

| Subcommand | Purpose |
|---|---|
| `whoami`, `logout` | Check the signed-in account or sign out |
| `subscribe`, `sync` | Import a Kokoro link or refresh the active subscription |
| `auto-sync on` | Enable hourly sync through cron |
| `transparent on` | Enable local transparent proxying with nftables and TUN |
| `stop`, `restart`, `logs`, `test` | Manage and diagnose the service |

## Guides

- [Commands, shell completion and JSON output](docs/commands.md)
- [CLI updates and rollback](docs/update.md)
- [Node search, favorites and latency tests](docs/nodes.md)
- [Shell integration](docs/shell.md) and [systemd timers](docs/timer.md)
- [Interactive cloud rule editor](docs/rules.md)

## Build v1.4.1 from source

Use Rust/Cargo 1.85 or newer. Python is no longer required for a fresh installation.

```sh
sudo apt-get install bash curl ca-certificates iproute2 util-linux passwd
sudo apt-get install git build-essential pkg-config libcurl4-openssl-dev libssl-dev
git clone --depth 1 --branch v1.4.1 https://github.com/amamiyakokoro/KokoroBox-CLI.git
cd KokoroBox-CLI
cargo build --release --locked
sudo env KOKOROBOX_CLI_BIN="$PWD/target/release/kokorobox" bash install.sh
```

## License

Derived from [ShellCrash](https://github.com/juewuy/ShellCrash) under [GPLv3](LICENSE.txt). Mihomo and the bundled rule data retain their respective licenses.
