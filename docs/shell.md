# Use the local proxy from a shell

Start Mihomo once with `sudo kokorobox start`. Run the following commands as your regular user.

## One command

```sh
kokorobox status --json
kokorobox exec -- curl https://example.com
kokorobox exec -- git pull
kokorobox exec -- npm install
```

Pass the executable and its arguments after `--`. The command inherits your current directory, permissions, input and output. Its exit status and signals pass through unchanged. A missing executable returns 127 and a launch failure returns 126. The parent shell stays unchanged.

## Current shell

In Bash or Zsh, enable proxy variables for subsequent commands and then clear them.

```sh
eval "$(kokorobox env)"
eval "$(kokorobox env --unset)"
```

In Fish, use the matching syntax.

```fish
kokorobox env --shell fish | source
kokorobox env --shell fish --unset | source
```

By default `env` uses `$SHELL`. Specify `--shell bash`, `--shell zsh` or `--shell fish` when this differs from your active shell. `--unset` works while stopped. It removes the proxy variables, including values set before you ran `env`. Prefer `exec` when you already have custom settings.

Both commands set lowercase and uppercase variants of `http_proxy`, `https_proxy`, `all_proxy`, `socks_proxy` and `no_proxy`. HTTP and HTTPS use Mihomo’s local HTTP proxy. ALL and SOCKS use SOCKS5 with proxy-side DNS. The bypass list includes localhost and loopback addresses. Each application decides which variables and bypass patterns it supports. No system routing settings are changed.

## Limited status

`kokorobox status` and `status --json` show a limited view to ordinary users. Check for `"limited": true`. When stopped, the proxy field is null and the exit code is 3. Use `sudo kokorobox status` for the full administrative view.

The root-owned file `/run/kokorobox-proxy.json` contains only the core PID, start tick, local port and authentication flag. The CLI checks the running process and loopback listener before setting proxy variables. Restricted access to Linux process information can prevent verification. If the proxy requires authentication, configure credentials in your application. Neither command exports passwords. If no verified listener is available, `exec` does not start the requested command.
