# Correct a replacement

holdback can hide a harmless word or miss a private one. You can correct both, and the next request follows.

## See what was replaced

```bash
holdback review --masked
```

`holdback review` prints real values, replacement counts and first-use context in your terminal. `holdback review --masked` shows character shapes. Unicode numbers become `9`, non-ASCII letters become `文`, and other non-ASCII symbols become `x`. Spaces and ASCII punctuation can still reveal structure. Hook mode writes these shapes to `sightings.log`. Opening an old log readable by others copies its existing lines to a private file before appending. Read older lines before sharing them because they keep their original masking.

## Keep or replace a value

```bash
holdback keep staging-db
holdback replace "Project Nightingale"
```

After `keep`, holdback never replaces this value. After `replace`, it always does. Without a value, `holdback keep` shows both lists.

They are in `~/.config/holdback/lists.json`. `keep_kinds` in the same file names the kinds of values that you [let through](privacy.md#let-something-through), for example `["private_email", "private_phone"]`.

If this file cannot be read, holdback stops: it does not start, forward requests or allow tool calls, and `keep` and `replace` leave the file as it is. Fix its contents or permissions and try again. A running proxy recovers on the next request. Its log and `holdback status` name the error.

## Clean the saved map

Hook mode saves its placeholders in a file that only you can read, because a resumed session needs them. `holdback prune` drops entries that are retired or restore in no session, and `--older-than DAYS` those that were not used for that long. `--dry-run` shows what would go. `holdback reset --force` clears the file, and sessions that you resume later cannot restore their placeholders.

One proxy owns each `HOLDBACK_STATE_DIR`. Give a second one its own port and folder.

## Report a mistake

Report a wrong replacement or a missed value with a made-up example. [Open an issue](https://github.com/Daveyuwang/holdback/issues/new/choose)

Report a failure of the privacy guarantees privately. [Security reporting](../../SECURITY.md)
