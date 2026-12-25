# Correct a replacement

holdback can hide a harmless word or miss a private one. You can correct both, and the next request follows.

## See what was replaced

```bash
holdback review --masked
```

This lists each replaced value by its shape, with its count and the text around it: digits show as `9`, and letters and signs of other scripts as `文` and `x`. Spaces and punctuation stay, so read the list before you share it. Without `--masked`, it prints the real values.

Hook mode also writes these shapes to `sightings.log`. Lines from older releases keep the masking of their time.

## Keep or replace a value

```bash
holdback keep staging-db
holdback replace "Project Nightingale"
```

After `keep`, holdback never replaces this value. After `replace`, it always does. Without a value, `holdback keep` shows both lists.

The lists are in `~/.config/holdback/lists.json`. `keep_kinds` in the same file names the kinds that you [let through](privacy.md#let-something-through), for example `["private_email", "private_phone"]`.

If holdback cannot read this file, it forwards nothing and allows no tool calls. Fix the contents or permissions, and the next request works again. `holdback status` names the error.

## Clean the saved map

Hook mode saves its placeholders in a file that only you can read, because a resumed session needs them.

| Command | What it drops |
| --- | --- |
| `holdback prune` | Values that no session needs any more |
| `holdback prune --older-than DAYS` | Values not used for that long |
| `holdback reset --force` | Everything. Sessions that you resume later cannot restore their placeholders |

Add `--dry-run` to `holdback prune` to see what would go. Each `HOLDBACK_STATE_DIR` belongs to one proxy. Give a second one its own port and folder.

## Report a mistake

Report a wrong replacement or a missed value with a made-up example. [Open an issue](https://github.com/Daveyuwang/holdback/issues/new/choose)

Report a failure of the privacy guarantees privately. [Security reporting](../../SECURITY.md)
