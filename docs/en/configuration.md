# Configuration

A file in your project, environment variables, and the files that holdback saves.

## Project file

`.holdback.toml` at the root of a repository names your checks and your coverage report. Everything in it is optional.

| Key in `[oversight]` | Holds |
| --- | --- |
| `test_runners` | Commands that run tests |
| `lint_runners`, `typecheck_runners`, `build_runners` | Commands that check something else |
| `not_checks` | Commands that sound like a test and are none |
| `coverage_paths` | Coverage reports, from the root of the repository |

[An example](project.md#name-your-checks)

## Environment variables

| Variable | Effect | In 1.x |
| --- | --- | --- |
| `HOLDBACK_PORT` | Proxy port, default 8787 | Kept |
| `HOLDBACK_UPSTREAMS` | Extra upstreams: `name=https://host/base,other=...` | Kept |
| `HOLDBACK_KEY_ENV` | The variable that holds the upstream key for `holdback run codex`, default `OPENAI_API_KEY` | Kept |
| `HOLDBACK_DETECTOR` | `distilled` (default) or `privacy-filter` | Kept; the model behind each name can change |
| `HOLDBACK_STUDENT_DIR` | A folder with the distilled model's files, used instead of the download | Kept; the files it must hold change with the model |
| `HOLDBACK_MODEL_DIR` | The same for the Privacy Filter | Kept; the files it must hold change with the model |
| `HF_ENDPOINT` | A Hugging Face mirror for the model download | Kept |
| `HOLDBACK_HOOKS` | `1` switches hook mode on | Kept |
| `HOLDBACK_STATE_DIR` | Where hook mode saves its map and `holdback serve` the secret that its clients send, default `~/.local/state/holdback` | Kept |
| `HOLDBACK_CONFIG_DIR` | Where `holdback keep` and `holdback replace` store their lists, default `~/.config/holdback` | Kept |
| `HOLDBACK_VERSION`, `HOLDBACK_INSTALL_DIR`, `HOLDBACK_ARCHIVE` | For `install.sh`: the release to install (default: the latest), the folder (default `~/.local/bin`), an archive already on disk | Kept |
| `HOLDBACK_DUMP` | Appends each redacted request to a file, for holdback's own checks | Can change |

Other `HOLDBACK_` variables serve holdback's own tests and can change.

## Saved files

| File | Holds | In 1.x |
| --- | --- | --- |
| `values.json` in `HOLDBACK_STATE_DIR` | Hook mode's saved map: each placeholder with its value, the session where holdback first found the value, the sessions where it restores, who else has it there, and when it was created and last used. Also the private values that you typed in each session | Kept |
| `lists.json` in `HOLDBACK_CONFIG_DIR` | The keep and replace lists, `{"keep": [...], "replace": [...]}`, and optionally `"keep_kinds": [...]`. You can also edit it by hand | Kept |
| `sightings.log` beside `values.json` | Masked value and context, one JSON object per line. Upgrading preserves older lines | Its lines can change |
| `secret-<port>` in `HOLDBACK_STATE_DIR` | The secret of the `holdback serve` on that port, new at each start, which the `holdback` command and hook mode send | Can change |
| `watch-<port>.html` in `HOLDBACK_STATE_DIR` | The page that opens the link of `holdback watch` on that port | Can change |
| `workbench.json` in `HOLDBACK_STATE_DIR` | What you closed on the page, when you last looked at a session and the numbers you follow | Can change |
| `next/` in `HOLDBACK_STATE_DIR` | The messages from the workbench to each session, readable only by you | Can change |

Every 1.x release reads the `values.json` and `lists.json` that 0.6.1 or any later release wrote, and keeps their entries, except the values that releases before 0.7.0 saved from proxy requests: the first start of 0.7.0 or a later release removes them. A release that changes either format says so in the changelog, along with which saved entries still restore after the upgrade. An earlier release may not read a file that a later one wrote.
