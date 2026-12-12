# Kokoro cloud rules

Run `sudo kokorobox rules custom interactive` after signing in. The editor shows your account ID, the current revision of the default rule set, and rules in execution order.

1. Choose **Insert**, **Replace**, **Delete**, or **Move**. Numbers start at 1. Choose **Reload** to fetch the latest list and available options.
2. Pick a rule type and target offered by Kokoro. Enter the match value when requested. For `RULE-SET`, select a domain provider from the list. A single optional `MATCH` rule goes last, takes no value and cannot target `REJECT`.
3. Review the entire proposed order. Type `y` to save this change to your account. Enter accepts a bracketed default. At selection prompts, `0` or `q` cancels. Press `0` in the editor menu to exit.
4. If this account's subscription is active, type `y` at the separate sync prompt to update the local profile. You can also run `sudo kokorobox sync` later when that account subscription is active. External URLs and other accounts are never synced by the editor.

The editor releases the local lock while waiting for input. It verifies the account, rule set, revision and current limits again before saving. If the rules changed elsewhere, it discards the draft and reloads the latest list. Review it and make a fresh edit. If the signed-in account changed, reopen the editor. If sync fails after a successful save, the cloud change remains in place.

## Scripts

Use the existing commands for automation. Read the current revision and available options before each change. This example assumes revision 7 and an available `DIRECT` target.

```sh
sudo kokorobox rules custom list --json
sudo kokorobox rules custom options --json
sudo kokorobox rules custom add DOMAIN example.org --target DIRECT --revision 7
```

Use `edit INDEX TYPE [PAYLOAD] --target TARGET --revision REV` to replace a row or `remove INDEX --revision REV` to delete one. Use `add ... --at INDEX` to choose an insertion point. The default position is immediately before a trailing `MATCH`. Read the list again after any conflict or uncertain response before deciding whether to retry. The interactive editor does not accept `--json`.
