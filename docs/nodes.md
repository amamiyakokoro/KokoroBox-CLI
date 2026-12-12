# Finding and selecting nodes

Run these commands while Mihomo is running. Replace `Proxy` and `Tokyo 01` with names from your subscription. Add `--json` to any example for structured output.

```sh
sudo kokorobox proxy search tokyo
sudo kokorobox proxy search tokyo --group Proxy --reachable --sort delay
sudo kokorobox proxy delay --group Proxy --reachable
sudo kokorobox proxy list Proxy --reachable --sort delay
sudo kokorobox proxy select Proxy "Tokyo 01"
```

Search matches case-insensitive substrings and lists each node once with its visible groups. Search and list use Mihomo's cached measurements. `--reachable` omits failed, timed-out and untested entries. Run `proxy delay` to take fresh measurements. Listing all groups with a filter checks the selected node of each group.

## Find the lowest delay

```sh
sudo kokorobox proxy best
sudo kokorobox proxy best --group Proxy
sudo kokorobox proxy best --group Proxy --apply
```

`best` probes the group's nodes through Mihomo using `https://www.gstatic.com/generate_204`. It skips nested groups, direct routes and blocking actions. In global mode it checks GLOBAL. Otherwise it prefers a manual group called Proxy, then another manual group with eligible nodes, with GLOBAL last. Specify a group for an exact choice.

Only `--apply` changes the selection, and it requires a manual group. Each invocation measures again. Ties favor the current node. If no probe succeeds or the selection changes during the test, the command exits with code 1 and leaves the selection alone. JSON reports the group, winning node, delay in milliseconds, number tested and whether the command applied or changed the selection.

## Local favorites

```sh
sudo kokorobox proxy favorite add "Tokyo 01"
sudo kokorobox proxy favorite list
sudo kokorobox proxy list Proxy --favorites
sudo kokorobox proxy best --group Proxy --favorites
sudo kokorobox proxy favorite remove "Tokyo 01"
```

Favorites store only exact node names in `/etc/KokoroBox/configs/favorites.json`. They survive restarts and profile changes. List or remove saved names even when the service is stopped. Use `--favorites` with `list`, `search` or `best` to restrict results to saved names present in the current profile.

Run `sudo kokorobox proxy select` for the interactive picker. Select a group, then type a node number. Use `/tokyo` to search, `/` to clear the search, `f` for favorites, `r` for reachable nodes and `s` to sort by measured delay. The last three keys toggle their respective settings. Type `+2` or `-2` to save or remove the second displayed node. Favorite edits take effect immediately. Type `0` to leave the current selection unchanged.
