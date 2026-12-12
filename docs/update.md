# Updating KokoroBox-CLI

Use these commands for GNU/Linux AMD64 and ARM64 installations made with the installer. For [Debian](debian.md) and [RPM](rpm.md) packages, use APT, DNF or Zypper for changes. `update check` also works with these installations.

| Command | Action |
|---|---|
| `sudo kokorobox update check` | Compare the installed CLI and core with the latest stable release and approved core. |
| `sudo kokorobox update check --json` | Return the architecture, package ownership, available versions and rollback status for scripts. |
| `sudo kokorobox update` | Install the latest stable CLI and its approved core. When the CLI is current, apply an available core update. |
| `sudo kokorobox update core` | Update only Mihomo, keeping the CLI at its installed version. |
| `sudo kokorobox update rollback` | Restore the previous program files offline. |

Changes require confirmation. For unattended use, pass `--yes` after the action, for example `sudo kokorobox update core --yes`. A running service restarts during installation. A stopped service stays stopped.

## What gets downloaded

The updater queries the [latest stable KokoroBox-CLI release](https://github.com/amamiyakokoro/KokoroBox-CLI/releases/latest). When a newer release exists, checking also downloads its architecture-specific archive to inspect the approved Mihomo version. The updater checks the archive and checksum file against GitHub's SHA-256 asset digests, then verifies the archive against `SHA256SUMS` before extraction. It checks the package version and CPU architecture before running the installer.

The core comes from the [Mihomo releases](https://github.com/MetaCubeX/mihomo/releases) at the exact version and checksum approved by KokoroBox. A CLI build at or ahead of the latest release uses its own bundled pins. Checking or updating will not downgrade the CLI.

## Recovery

If the upgrade fails, the installer attempts to restore the previous program, configuration and running state automatically. Follow its recovery message if it cannot complete that step.

For a successful upgrade from v1.0.0 or later, one previous version is retained locally. A manual rollback consumes this snapshot and preserves the latest login, subscription settings and routing preferences. The snapshot excludes subscriptions and credentials. After returning to a release without the update command, use the [current installation instructions](https://github.com/amamiyakokoro/KokoroBox-CLI#readme) to upgrade again.

Before rolling back to a version earlier than 1.3.0, turn off the [systemd timer](timer.md) or switch to cron. Earlier versions cannot manage the timer.
