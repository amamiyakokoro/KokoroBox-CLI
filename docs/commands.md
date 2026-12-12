# KokoroBox-CLI command guide

Use `kokorobox help COMMAND` for local help in the selected language. All examples assume the default installation and a signed-in Kokoro account. Run `sudo kokorobox` for the interactive menu.

## Subscriptions and health

On a fresh installation, interactive login offers to select a subscription and start Mihomo. Both steps are optional. Login never switches an existing profile. Scripts can use `login` followed by `subscription set` and `start`.

`status --json` reports `session.state` separately from the subscription. A saved session is a local observation. Use `whoami` to verify it with Kokoro. Logging out revokes the session but leaves the local profile and service intact. Account sync requires another login. `doctor --json` returns language-independent recovery actions alongside its checks.

```sh
sudo kokorobox subscription options
sudo kokorobox subscription set --protocol anytls --rule-source mirror
sudo kokorobox subscription show --json
sudo kokorobox auto-sync on --follow
sudo kokorobox status --json
sudo kokorobox doctor
```

Run `kokorobox subscription set --help` for all nine settings. This command activates your account subscription and syncs it. It preserves other choices, resetting an incompatible ISP or connection mode when its parent changes. Use `--isp default` to clear an ISP. Import Kokoro links through the `subscribe` prompt or stdin.

See [Automatic sync](timer.md) for the optional systemd timer and switching schedulers. With cron installed, `auto-sync on` runs hourly. Add `--hours 24` to sync daily (1–720 hours supported), or `--follow` to honor the latest subscription interval. Cron checks at the top of each hour. Follow mode pauses when the subscription supplies no interval. Use `auto-sync off` to disable sync.

`status` reports the last known quota, expiry and sync result. `doctor` checks local health, including the controller, listener, rule providers and TUN. Run `test` separately to check external connectivity.

## Live controls

See [Finding and selecting nodes](nodes.md) for search, favorites, latency filters and explicit switching.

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

Use names from your subscription. In rule mode, status shows the group named Proxy or the first available manual group. Use connections to inspect the route for a specific connection. Only manual groups support selection. `proxy delay` tests the selected nodes against `https://www.gstatic.com/generate_204`. Pass a node name or `--group NAME` to narrow the test. Listing groups reads cached delays.

`mode rule|global|direct` sets Mihomo routing independently of the subscription's connection mode. Mode and node choices survive syncs and restarts while the selections remain available. `traffic` streams bytes per second until Ctrl+C. `autostart on|off` controls boot startup on systemd or OpenRC.

## Rules

`sudo kokorobox rules list` shows the active rules in order. Inspect sets with `rules providers`, update HTTP sets with `rules refresh [NAME]`, and see which rules current connections matched with `connections`.

Choose **5 → 7** in the main menu or run `sudo kokorobox rules custom interactive` to [edit cloud rules](rules.md). The editor fetches the revision, previews the proposed order and asks for confirmation. A conflict discards the draft and reloads the current rules.

Use `rules custom options` and `rules custom list` for your account's default cloud rules. The examples below are alternatives. Replace 7 with the revision you reviewed and use one-based rule numbers.

```sh
sudo kokorobox rules custom add DOMAIN example.org --target DIRECT --revision 7
sudo kokorobox rules custom edit 1 DOMAIN example.org --target REJECT --revision 7
sudo kokorobox rules custom remove 1 --revision 7
```

If the revision has changed, review the latest list before editing again. Run `sudo kokorobox sync` after saving to apply the changes to your account subscription.

## Automation

Use `--json` with `rules`, `connections`, `proxy` subcommands, `mode`, `traffic` (one object per sample), `autostart show`, `status`, `doctor`, `whoami`, `sync`, `auto-sync show`, or `subscription show|options|set|sync`. Quota, service and sync timestamps use Unix seconds. Provider update times use the timestamp strings supplied by Mihomo. A successful sync can still report `expired` or `exhausted`.

| Exit | Meaning |
|---|---|
| 0 | Success |
| 1 | Local or operation failure, or a failed health check |
| 2 | Invalid arguments or selection |
| 3 | Service stopped (`status`) |
| 4 | Sign-in required or session expired |
| 5 | Kokoro transport, HTTP or rule revision error |

## Shell integration

Run `kokorobox exec -- curl https://example.com` as an ordinary user to set proxy variables for one process. Use `kokorobox env` for a shell session. Unprivileged `status` shows only the local listener and service state. See [Shell integration](shell.md) for Bash, Zsh and Fish examples and exit codes.

## Shell completion

Starting with v1.3.0, the installers place Bash, Zsh and Fish completions in their standard directories. Open a new shell with completion enabled. The standalone installer preserves local edits. To load a completion manually, run the matching command in your current shell as a regular user.

| Shell | Command |
|---|---|
| Bash | `source <(kokorobox completion bash)` |
| Zsh | `autoload -Uz compinit && compinit && source <(kokorobox completion zsh)` |
| Fish | `kokorobox completion fish \| source` |

## Install and upgrade

See [Debian packages](debian.md) for APT or [RPM packages](rpm.md) for DNF and Zypper. See [Updates and rollback](update.md) for the update commands available from v1.1.0.

The installer verifies Mihomo before stopping an existing service. It preserves your language, credentials, profile, routing mode and scheduled sync. If the replacement fails, it attempts to restore the previous installation and running state. Keep any recovery files listed by the installer if automatic recovery fails.

Version 1.0 uses Rust for the CLI and Bash for setup. An older installation that still relies on Python to stop its own service needs its original runtime during that upgrade. For offline installation, supply `KOKOROBOX_MIHOMO_ARCHIVE=/path/to/mihomo.gz` alongside `KOKOROBOX_CLI_BIN`. Use the [pinned checksums](../bin/mihomo.sha256) from the version being installed.

To package a native build, run `bash tools/package.sh` after `cargo build --release --locked`. A matching version tag runs the AMD64 and ARM64 test jobs before publishing the tested archives, Debian packages and a combined `SHA256SUMS` file.
