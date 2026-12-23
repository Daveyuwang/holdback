# Stability in 1.x

From 1.0.0, every 1.x release keeps what this page lists, and a change that would break it waits for 2.0.0. Anything this page does not list can change in a minor release, and the [changelog](../../CHANGELOG.md) records each such change.

## Commands

| Commands | In 1.x |
| --- | --- |
| `serve`, `run`, `init` and `init --undo`, `setup`, `service`, `doctor`, `status`, `review`, `keep`, `replace`, `prune`, `reset`, `--version` | Kept, with the flags that `holdback --help` lists. Their `--json` output keeps its fields; their other output is for reading and can change. |
| `hook` | Kept as the entry point of the Claude Code plugin. Its answers follow Claude Code's hook format. |
| `holdback` alone, `next`, `board`, `demo`, `audit`, `watch`, `lock`, `steer` | The command names are kept. They are a preview: their flags, `.holdback.toml`, the output of `audit --json` and the lock file (`holdback-locks.json` in the repository's Git folder) can change in a minor release. |
| `spans` | Internal, for holdback's benchmark scripts. It can change or go away. |

## Placeholders

A placeholder is a label in capitals and a number in square brackets, such as `[PRIVATE_EMAIL_2]`. The labels in use are `PRIVATE_PERSON`, `PRIVATE_EMAIL`, `PRIVATE_PHONE`, `PRIVATE_ADDRESS`, `PRIVATE_URL`, `PRIVATE_DATE`, `ACCOUNT_NUMBER` and `SECRET`, and `PRIVATE_VALUE` for a value on the replace list. 1.x keeps this format; a new detector can add labels.

## Variables, files and routes

The tables for [environment variables](configuration.md#environment-variables) and [saved files](configuration.md#saved-files) say what 1.x keeps. The same goes for the [proxy routes](proxy.md#in-1x).

## Free to change in a minor release

- The detector model and the rules: a minor release can replace a value that an earlier one kept, or keep one that it replaced.
- The status page, and the workbench page with its `/api/` routes.
- New fields in `--json` output.
- What holdback restores or refuses, when a security fix needs it. The changelog names the change.
