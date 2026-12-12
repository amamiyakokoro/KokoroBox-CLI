<div align="center">

<img src="https://raw.githubusercontent.com/amamiyakokoro/KokoroBox-Desktop/9ab5782f688500f52d5324d28dc596ff0cd77998/images/kokorobox-readme.png" width="128" height="128" alt="KokoroBox">

# KokoroBox-CLI

A GNU/Linux command-line client for Kokoro subscriptions and [Mihomo](https://github.com/MetaCubeX/mihomo).

[Download](https://github.com/amamiyakokoro/KokoroBox-CLI/releases) · [License](LICENSE.txt)

</div>

## Features

- Device-code login over SSH
- Kokoro account subscriptions and external Mihomo links, with manual or scheduled sync
- Local HTTP/SOCKS and optional TUN transparent proxy

## Install v0.3.1

Prebuilt archives support Linux AMD64 and ARM64 on Debian 12+ and Ubuntu 24.04+. Each includes the CLI, installer, and rule data.

```sh
sudo apt-get install bash python3 python3-yaml curl ca-certificates iproute2 util-linux passwd

(
    set -e
    case $(uname -m) in
        x86_64) arch=amd64 ;;
        aarch64|arm64) arch=arm64 ;;
        *) echo "Build from source for this architecture." >&2; exit 1 ;;
    esac
    version=v0.3.1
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

The installer downloads and verifies Mihomo. For offline installation, add `KOKOROBOX_MIHOMO_ARCHIVE=/absolute/path/to/mihomo.gz` to the `sudo env` command and use the official archive for your architecture in the [checksum list](bin/mihomo.sha256). To upgrade, run the installer from the newer release.

## Get started

Run `sudo kokorobox login`, then open the URL shown in the terminal on another device and approve the code.

```sh
sudo kokorobox select   # Choose subscription settings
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

## Commands on the dev branch

[Build v0.6.0 from source](#build-from-source) to use these commands.

```sh
sudo kokorobox subscription options
sudo kokorobox subscription set --protocol anytls --rule-source mirror
sudo kokorobox subscription show --json
sudo kokorobox auto-sync on --follow
sudo kokorobox status --json
sudo kokorobox doctor
```

Run `kokorobox subscription set --help` for all nine settings. This command activates your account subscription and syncs it. It preserves other choices, resetting an incompatible ISP or connection mode when its parent changes. Use `--isp default` to clear an ISP. Import external links through the `subscribe` prompt or stdin.

With cron installed, `auto-sync on` runs hourly. Add `--hours 24` to sync daily (1–720 hours supported), or `--follow` to honor the latest subscription interval. Cron checks at the top of each hour. Follow mode pauses when the subscription supplies no interval. Use `auto-sync off` to disable sync.

`status` reports the last known quota, expiry and sync result. `doctor` checks local health, including the controller, listener, rule providers and TUN. Run `test` separately to check external connectivity.

### Live controls

```sh
sudo kokorobox proxy list
sudo kokorobox proxy select             # Interactive group and node selection
sudo kokorobox proxy delay --group "Proxy"
sudo kokorobox proxy list "Proxy" --sort delay
sudo kokorobox proxy select "Proxy" "Tokyo 01"
sudo kokorobox proxy show
sudo kokorobox mode rule
sudo kokorobox traffic --once --json
sudo kokorobox logs -n 100 -f
sudo kokorobox autostart show
```

Use names from your subscription. Only manual groups support selection. `proxy delay` tests the selected nodes against `https://www.gstatic.com/generate_204`. Pass a node name or `--group NAME` to narrow the test. Listing groups reads cached delays.

`mode rule|global|direct` sets Mihomo routing independently of the subscription's connection mode. Mode and node choices survive syncs and restarts while the selections remain available. `traffic` streams bytes per second until Ctrl+C. `autostart on|off` controls boot startup on systemd or OpenRC.

### Rules

`sudo kokorobox rules list` shows the active rules in order. Inspect sets with `rules providers`, update HTTP sets with `rules refresh [NAME]`, and see which rules current connections matched with `connections`.

Use `rules custom options` and `rules custom list` for your account's default cloud rules. The examples below are alternatives. Replace 7 with the revision you reviewed and use one-based rule numbers.

```sh
sudo kokorobox rules custom add DOMAIN example.org --target DIRECT --revision 7
sudo kokorobox rules custom edit 1 DOMAIN example.org --target REJECT --revision 7
sudo kokorobox rules custom remove 1 --revision 7
```

If the revision has changed, review the latest list before editing again. Run `sudo kokorobox sync` after saving to apply the changes to your account subscription.

### Automation

Use `--json` with `rules`, `connections`, `proxy` subcommands, `mode`, `traffic` (one object per sample), `autostart show`, `status`, `doctor`, `whoami`, `sync`, `auto-sync show`, or `subscription show|options|set|sync`. Timestamps use Unix seconds. A successful sync can still report `expired` or `exhausted`.

| Exit | Meaning |
|---|---|
| 0 | Success |
| 1 | Local or operation failure, or a failed health check |
| 2 | Invalid arguments or selection |
| 3 | Service stopped (`status`) |
| 4 | Sign-in required or session expired |
| 5 | Kokoro transport or HTTP error |

## Build from source

Install the runtime dependencies above and Rust/Cargo 1.85 or newer.

```sh
sudo apt-get install git build-essential pkg-config libcurl4-openssl-dev libssl-dev
git clone --depth 1 --branch dev https://github.com/amamiyakokoro/KokoroBox-CLI.git
cd KokoroBox-CLI
cargo build --release --locked
sudo env KOKOROBOX_CLI_BIN="$PWD/target/release/kokorobox" bash install.sh
```

## License

Derived from [ShellCrash](https://github.com/juewuy/ShellCrash) under [GPLv3](LICENSE.txt). Mihomo and the bundled rule data retain their respective licenses.
