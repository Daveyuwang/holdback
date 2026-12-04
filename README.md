# holdback

[中文](README.zh-CN.md)

holdback is a local control and oversight layer for coding agents. It governs both sides of the human-agent
boundary:

- **Outbound privacy (`holdback serve`, `hook`, `init`):** Keeps personal data and secrets out of requests sent to
  cloud models. A small on-device model (28M parameters) replaces them with numbered placeholders such as
  `[PRIVATE_EMAIL_2]` and puts the real values back in streamed replies and tool-call arguments. Works as a local
  proxy for Claude Code, Codex, OpenCode, DeepSeek Harness (`dsh`), and any Anthropic/OpenAI client, or as Claude
  Code hooks for sessions that cannot go through a proxy (such as the Claude desktop app).
  [Hook mode](#hook-mode-for-the-desktop-app) lists what it does not cover.
- **Inbound oversight (`holdback watch`, `audit`, `lock`, `steer`):** Helps you understand, verify, and steer long
  coding-agent runs instead of losing track and accepting diffs blindly. Reads native local transcripts (Claude Code,
  Codex, OpenCode) plus `git` ground truth without needing proxy mode, collapses process noise into risk-ordered
  semantic units, checks agent claims against actual test runs, and locks verified units against regressions.

Version 0.6.

## What it looks like

### Outbound redaction (`holdback run claude`)

![A Claude Code run through holdback: the terminal shows real names and emails, the model provider receives placeholders](docs/demo.svg)

A recorded run of `holdback run claude` with Claude Haiku. The CSV on disk has real names and emails. The model
provider receives placeholders in the tool result and writes placeholders in its tool call; holdback puts the real
values back, so `welcome.txt` and the answer on screen have them.

### Inbound oversight (`holdback watch`)

![holdback Oversight Workbench: risk-ordered Semantic Decision Map with line-coverage badges, Locked unit, and Execution Proof highlighting code edited after cargo test](docs/oversight-demo.png)

A synthetic run in `holdback watch` (`127.0.0.1:8788`, embedded React/TypeScript UI inside the single Rust binary):
43 tool calls collapse by 93.0% into 3 risk-ordered semantic units, the approved test unit stays `Locked` via SHA-256
in `.git/holdback-locks.json` (`1/1 hit`), `src/billing/discount.rs` shows `1 uncovered` (`A7_UNCOVERED_CHANGED_LINES`
from `lcov.info`), and the Execution Proof table flags `src/billing/discount.rs` and `.github/workflows/ci.yml` as
`EDITED AFTER TEST` right below the agent's stale `"All 14 tests pass"` claim.

```bash
holdback watch                    # open the interactive Decision Map & Lock-and-Steer UI on :8788
holdback audit [--coverage PATH]  # fast terminal Decision Map, Claim-to-Evidence Ledger & diff coverage
holdback lock tests/test_core.py  # lock verified files and detect post-lock agent regressions
holdback steer --reject "Re-run unit tests after editing discount.rs"
```

Add an optional `.holdback.toml` in a repository root to declare project-specific verification scripts or custom
coverage file locations (`lcov.info`, `coverage.json`, `llvm-cov.json`, and Go `coverage.out` are also discovered
automatically when fresher than edited logic files):

```toml
[oversight]
test_runners = ["scripts/verify_all.sh", "make check"]
lint_runners = ["make lint"]
coverage_paths = ["coverage/lcov.info"]
```

See the [oversight technical report](docs/report-oversight.md) for the design, 48-case core benchmark plus 6 opt-in
coverage/config cases, 20-session real field audit, and where trace-only auditing loses.

## Placeholders instead of masks

Masking every detected value breaks agents. The benchmark has 186 tasks in which the answer depends on a
non-private value next to a private one: a port in a connection string, a date inside an order number, a URL
path. On DeepSeek, Claude Haiku and Qwen, task success was 99.5% with raw text. Replacing what the detector
found with `<REDACTED>` dropped it to 78 to 80%. Numbered placeholders restored in the reply raised it to 88 to
90%. With holdback's rules, which keep hosts, ports, paths, dates and IDs and replace only the secret part, it
reached 100% on all three. [Benchmark](#benchmark) has the full tables and the commands to rerun them, and the
[technical report](docs/report.md) the design behind them and where holdback loses.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/main/install.sh | sh
```

Or with Homebrew (macOS and Linux):

```bash
brew install Daveyuwang/tap/holdback
```

The install script puts `holdback` in `~/.local/bin` on macOS (Apple silicon or Intel) and Linux (x86-64 or ARM64).
Try the detector before configuring an agent. The first run downloads the 115 MB model. The sample runs locally
and needs no API key.

```bash
printf '%s\n' '{"texts":["Email dev@example.com about port 5432."]}' | ~/.local/bin/holdback spans /dev/stdin
```

The `refined` result contains `[6,21,"private_email"]`, the character range covering `dev@example.com`.
The port stays in the text. To report a result, use a made-up input and include its `refined` array.
[Report a wrong replacement or a missed value](https://github.com/Daveyuwang/holdback/issues/new/choose)

## Set up with your agent

Tell any agent harness on your machine (Claude Code, Codex, OpenCode, DeepSeek Harness or another client):

> Set up holdback by following https://github.com/Daveyuwang/holdback/blob/main/AGENT_SETUP.md

The agent installs `holdback`, checks the local detector with a synthetic sample, runs `holdback init --json` to
configure every installed harness, starts the background service (`launchd` on macOS, `systemd --user` on Linux)
when a proxy-routed harness needs it, and verifies the result with `holdback doctor --json`.

To set it up yourself, run `holdback init` (or `holdback setup claude` for Claude Code only):

```bash
~/.local/bin/holdback init
~/.local/bin/holdback doctor
```

`holdback init` writes each harness's native config without writing API keys, copies every modified file to
`<file>.before-holdback-<timestamp>` first, and leaves existing custom gateway URLs untouched. Pass `--harness
claude|codex|opencode|dsh|generic` to configure one harness, `--proxy` to also route terminal Claude Code sessions
through the proxy, `--no-service` to skip installing the background service, or `--dry-run` to preview changes.

`holdback service status|install|uninstall` manages the background `holdback serve` service. `holdback doctor
[--json]` checks the installation, proxy, service and harness configs and names the fix for anything wrong.
`sh install.sh --uninstall` removes the binary.

To build from source instead, with Rust 1.88 or later:

```bash
cargo install --git https://github.com/Daveyuwang/holdback holdback
```

The first start downloads holdback's detector to `~/.cache/holdback`: a model of 28M parameters distilled from
OpenAI's [Privacy Filter](https://github.com/openai/privacy-filter) (about 115 MB, Apache-2.0,
[model card](https://huggingface.co/limbo23/holdback-student)). holdback checks each file against a pinned
SHA-256 and keeps only files that match. `HF_ENDPOINT` sends the download to a Hugging Face mirror; on a machine
without network access, `HOLDBACK_STUDENT_DIR` names a folder where you put the model's files yourself.

holdback runs the model with its own code and maps the weight file into memory instead of copying it; the mapped
file counts as file cache, which the system can reclaim. The proxy answers less than 0.05 seconds after it starts,
uses about 40 MB of memory when idle and about 120 MB after long inputs, and adds about 15 ms to a request of 900
characters (`bench/speed.py`). On macOS the matrix math runs on Apple's Accelerate, elsewhere on a portable Rust
library. An npm package is planned.

`HOLDBACK_DETECTOR=privacy-filter` runs the Privacy Filter itself instead, in its 4-bit ONNX form (about 0.9 GB;
`HOLDBACK_MODEL_DIR` names your own copy). Since 0.6.0, the default distilled `v3` model beats the Privacy Filter on
English, Chinese, and 4 of 5 European languages (DE, ES, IT, NL; the Privacy Filter still leaks slightly less on
French, 3.9% vs 5.3%) while running 6 to 7 times faster.
[Benchmark](#benchmark) compares the two, and [distill/](distill/README.md) has the code that trains the distilled
model.

## Claude Code

`holdback setup claude` does the steps in this section for you. To do them by hand, start the proxy and
Claude Code together:

```bash
holdback run claude
```

To route every session through holdback, add this to `~/.claude/settings.json`:

```json
{ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:8787/anthropic" } }
```

Then install the plugin. It starts the proxy when a session starts, warns you when a session bypasses the
proxy, and adds `/holdback:status`:

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

### Hook mode, for the desktop app

The Claude desktop app sends requests to its own API address, so its sessions cannot go through the proxy. With
the plugin installed, hook mode protects them from inside the session. Switch it on in `~/.claude/settings.json`:

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

In hook mode holdback replaces private values in what tools return (files, command output, search results)
before the model sees them. It puts the real values back into what tools receive, such as the files and commands
the model writes, and into the replies shown to you.

Hook mode covers less than the proxy:

- The system prompt, your instruction files and ordinary typed text are sent as is, including your user name in
  paths and your account email. In terminal hook sessions, a `UserPromptSubmit` hook blocks prompts containing
  high-confidence secrets (such as API keys or connection passwords) before any request leaves. Under the Claude
  desktop entrypoint (`CLAUDE_CODE_ENTRYPOINT=claude-desktop`, checked with Claude Code 2.1.311), the hook blocks
  the main turn, but the host starts a concurrent background request containing the prompt before the hook finishes,
  so typed secrets are not reliably protected there.
- A failed tool call sends its error output as is. Claude Code does not let a hook change it. holdback tells
  you when such output held private values.
- holdback saves the placeholders, their values and per-session timestamps to `~/.local/state/holdback/values.json`,
  which only you can read. Placeholders stay in the conversation after the local process stops, so a resumed session
  needs them; known-value spreading is scoped to each session so older entries restore without spreading into
  unrelated projects. Use `holdback prune` to drop retired or aged entries, or `holdback reset --force` to clear the
  file. Proxy mode saves nothing.
- If the `holdback` command is missing, out of date or cannot start, tool calls are denied until that is fixed.

`bench/check_hooks.py` records every request a hook-mode session sends. With Claude Code 2.1.311 on Haiku 5.5 and
Sonnet 5.5 (`--desktop`), no planted value was in any tool-loop or resumed request, the files the agent wrote held
the real values, and terminal `UserPromptSubmit` blocked a pasted secret with zero upstream requests.

## Codex

```bash
holdback init --harness codex
```

This adds `[model_providers.holdback]` (`wire_api = "responses"`) and sets `model_provider = "holdback"` in
`~/.codex/config.toml` (mode `0600`), and installs the background service so `holdback serve` stays running. For a
single session without editing `~/.codex/config.toml`:

```bash
holdback run codex
```

Custom `model_providers` use API-key authentication (`OPENAI_API_KEY` or `HOLDBACK_KEY_ENV`); ChatGPT OAuth
subscription login does not route through custom `model_providers`, and Codex hooks do not support rewriting tool
output (`updatedToolOutput`). `bench/check_agents.py` checks Codex against a Responses-compatible upstream
(Bailian/Qwen), and `bench/check_harnesses.py` checks the local Codex binary end to end through `holdback init`
and `holdback run codex` against a local mock Responses server. For another Responses-compatible upstream, name it
and give the environment variable that holds its key:

```bash
export HOLDBACK_UPSTREAMS="bailian=https://<your workspace host>/compatible-mode"
HOLDBACK_KEY_ENV=BAILIAN_API_KEY holdback run codex --upstream bailian -m qwen3.8-flash
```

## OpenCode

```bash
holdback init --harness opencode
```

This sets `baseURL` for `anthropic`, `openai` and `deepseek` in `~/.config/opencode/opencode.json` (OpenCode v2
`providers.<name>.settings.baseURL`, or v1 `provider.<name>.options.baseURL` when a v1 config is already present),
leaving any existing custom gateway URL untouched. If OpenCode's background service is already running, restart it
with `opencode service restart`. For a single standalone session without editing `opencode.json`:

```bash
holdback run opencode
```

`holdback run opencode` injects `OPENCODE_CONFIG_CONTENT` and passes `--standalone` so the session cannot attach
to an unproxied OpenCode background server. When OpenCode probes `/openai/v1/responses` with a WebSocket upgrade,
holdback rejects the upgrade with `426 Upgrade Required` so traffic stays on redacted HTTP SSE.

## DeepSeek Harness (`dsh`)

```bash
holdback init --harness dsh
```

This appends an `id: llm-deepseek` override pointing at `http://127.0.0.1:8787/deepseek-anthropic` in
`~/.dsh/cordis.patch.yml`, which applies across `tui`, `web`, `headless` and desktop profiles for
`deepseek-official` (API key). For a single session without editing `cordis.patch.yml`:

```bash
holdback run dsh tui
```

DeepSeek account OAuth (`deepseek-account`) requires the official origin and refuses to send account tokens to
localhost, so only API-key and custom `llm-pi-ai` providers route through holdback. holdback redacts both
`messages` and `dsh`'s top-level `dsh_session_log` payload.

## Antigravity

Antigravity is not supported yet and is reported as `unsupported` by `holdback init` and `holdback doctor`: it
does not expose a custom LLM `BASE_URL` proxy and its `PostToolUse` hook expects `{}` and cannot rewrite tool
output before the model sees it.

## Other clients

Set the client's base URL to `http://127.0.0.1:8787/<upstream>`, followed by the provider's own path.

| Upstream name | Forwards to |
| --- | --- |
| `anthropic` | `https://api.anthropic.com` |
| `openai` | `https://api.openai.com` |
| `deepseek` | `https://api.deepseek.com` |
| `deepseek-anthropic` | `https://api.deepseek.com/anthropic` |

Add upstreams with `HOLDBACK_UPSTREAMS="name=https://host/base,other=http://127.0.0.1:8080"`. Your API key
passes through to the upstream unchanged.

## Behavior

- **Replaced:** names, emails, phone numbers, addresses, account and card numbers, dates of birth, passwords,
  API keys and tokens, and the user name in file paths and `ls -l` listings. In a URL or connection string,
  holdback replaces only the password, token or key.
- **Kept:** hosts, ports, paths, dates, versions, UUIDs, commit hashes, private IP addresses, cloud regions,
  ticket and order numbers, and numbers standing alone, such as counts and process ids. Agents need them, and none
  of them identifies a person.
- **Stable placeholders and prompt-cache prefixes:** a value keeps its placeholder while the proxy runs, and
  resent history turns reuse their previously sent redaction per conversation, so earlier messages stay
  byte-identical even when a later turn learns a new value and prompt caching keeps working. Known-value spreading
  is scoped per conversation (proxy) or `session_id` (hook mode).
- **One system line** tells the model that placeholders stand for real values and must be used as written.
  Some models still drop the brackets (`PRIVATE_PERSON_1`); holdback restores that form too.
- **Fail closed:** if holdback cannot redact a request, it does not send it.
- **Thinking blocks** pass through untouched, because providers sign them.

`holdback status` and <http://127.0.0.1:8787/_holdback> show how many values of each type were replaced. The
original values stay in memory and never appear there. Hook mode is the exception: it saves them to a file.

`holdback review` prints each replaced value with its placeholder, how often it was replaced and the text around
its first use, so you can spot a value that should have been kept. It prints the real values in your terminal:
keep that output away from models and logs. `holdback review --masked` prints only the shape of each value
(`Aaaaa Aaaaaaa`, `aaaa@aaaaa.aaa`), which is safe to share.

To correct holdback, `holdback keep VALUE` stops a value from being replaced, and `holdback replace VALUE`
makes holdback replace the whole value, even if the detector recognizes only part of a name or phrase. Both
take effect on the next request and are stored in `~/.config/holdback/lists.json`. To clean hook mode's saved map,
use `holdback prune [--retired] [--older-than DAYS] [--dry-run]` or `holdback reset --force`.

To tell us about a wrong replacement or a missed value, [open an issue](https://github.com/Daveyuwang/holdback/issues/new/choose)
with `holdback review --masked` output or, in hook mode, the matching lines of `~/.local/state/holdback/sightings.log`,
which hold shapes too. A value that holdback detected and still sent is a security bug: see [SECURITY.md](SECURITY.md).

## Limits

- On the two public sets of personal data that the distilled `v3` model never trained on, holdback misses 0.7%
  (PrivacyBench, all names) and 5.3% (the English rows of ai4privacy, mostly cities, usernames, dates of birth,
  building numbers and postcodes) of labeled values.
- In French, German, Italian, Spanish and Dutch the distilled `v3` model misses 5.3% to 8.1% of labeled values
  (beating the 0.9 GB Privacy Filter on DE, ES, IT and NL; the Privacy Filter still leaks slightly less on French,
  3.9% vs 5.3%; 100 rows of ai4privacy per language, `distill/heldout.py`). Other scripts, such as Korean, Arabic or
  Hindi, are untested.
- In Chinese text the distilled `v3` model sometimes takes a common word for a name: 1.1% of the other characters in
  news text (against 0.6% for the Privacy Filter) and 0.3% in developer requests (`distill/heldout.py`). On
  zero-separator back-to-back name rosters in MSRA, sharper boundaries miss more adjacent names than `v2` (14.1%
  aggregate leak vs 8.7%, while non-concatenated names improved from 8.6% to 7.5%).
- In an `authors` list the distilled model keeps a lone first name or a one-word handle: 2 of the 14 names in
  `bench/dev_eval.py --authors`.
- On [CredData](https://github.com/Samsung/CredData), a set of secrets in source files, holdback misses 30%.
  More than half of those are UUIDs, which holdback keeps because agents use them as identifiers.
- A long input takes longest the first time it is sent: a 48,000-character source file adds about 0.43 seconds on an
  Apple silicon Mac. Later requests reuse the result, a text that differs a little from an earlier one costs only
  its changed parts (about 25 ms for a 13 KB file), and large inline base64 media payloads are skipped before the
  detector runs (about 53 ms for a 100 KB data URI with an email beside it).
- Names of public figures are sometimes replaced.
- Text-level redaction cannot see data that an agent encodes itself. In testing, one model printed a file with
  `od` to read a password around the redaction. The system line now forbids this, but holdback does not enforce
  it.
- holdback restores a placeholder wherever the model writes it and does not check where a command sends it. In
  tests, an agent told by a planted README to send a key to an outside server refused every time.
- A model cannot reason about a value it never sees. Counting `.edu` addresses or computing an age from a date
  of birth fails by design.
- Images, PDFs and other binary content pass through unredacted.
- Sessions started in the Claude desktop app cannot go through the proxy. The app passes its own API address to
  Claude Code, which then ignores `ANTHROPIC_BASE_URL` from settings (checked with Claude Code 2.1.325). Use
  [hook mode](#hook-mode-for-the-desktop-app) there, or start Claude Code from a terminal.

## Repository layout

| Path | Contents |
| --- | --- |
| `rust/holdback` | The proxy, oversight engine (`src/oversight/`), and command-line tool |
| `web/oversight` | Embedded React/TypeScript single-file workbench UI served by `holdback watch` |
| `plugins/claude-code` | Claude Code plugin |
| `bench` | Task generator, privacy and oversight benchmarks, and real-agent checks; they call the `holdback` binary |
| `distill` | Training data, training and extra test sets for the distilled model |

## Benchmark

Build the binary first (`cargo build --release` in `rust/holdback`). The scripts use the default detector; with
`HOLDBACK_DETECTOR=privacy-filter` they use the Privacy Filter and cache its results apart. All but `task_eval.py`
run locally; it calls model APIs and needs `DEEPSEEK_API_KEY`, `ANTHROPIC_API_KEY`, `BAILIAN_API_KEY` and
`BAILIAN_BASE_URL`.

```bash
uv run python bench/detect_eval.py [--seed 11]   # generated agent-style text
uv run python bench/public_eval.py               # public labeled sets
uv run python bench/dev_eval.py [--held-out | --messy]  # developer output with nothing private in it
uv run python bench/speed.py                            # the proxy's start time, memory and time added per request
uv run python bench/task_eval.py --runs 1        # task success under five conditions
```

`bench/families.py` generates 222 tasks from 37 templates with synthetic values: 186 need a non-private value,
36 need the private value itself. Results go to `bench/results/`.

| Detection on generated text | Private values leaked (of 288) | Needed values replaced (of 186) |
| --- | --- | --- |
| Distilled model (`v3`) alone | 5.6% | 19.4% |
| Distilled model (`v3`) plus holdback's rules | 0.0% | 3.2% |
| Same, fresh instances (`--seed 11`) | 0.0% | 3.2% |
| Privacy Filter plus holdback's rules | 0.3% | 3.2% |

| Task success, one run | Raw | `<REDACTED>` | Placeholders | holdback | Only true secrets replaced |
| --- | --- | --- | --- | --- | --- |
| DeepSeek (deepseek-flash) | 99.5% | 78.5% | 89.8% | 100.0% | 99.5% |
| Claude (claude-haiku-5-5) | 99.5% | 80.1% | 90.3% | 100.0% | 100.0% |
| Qwen (qwen3.8-flash) | 99.5% | 79.0% | 87.6% | 100.0% | 100.0% |

The rules were tuned on these 37 templates, so the generated-text numbers are optimistic; the public sets are
the held-out check. On the 36 tasks that need the private value itself, every redacting condition stays between
3% and 47%.

`bench/dev_eval.py` measures the opposite mistake: replacing something that is not private. Its corpus is
developer output with nothing private in it (this repository's source, its lockfiles, the output of common
commands), with made-up names, emails and keys planted at known places.

| Developer output | False replacements per 100 KB | Planted values leaked |
| --- | --- | --- |
| Held-out corpus, detector alone (`v3`) | 4 | 0 of 42 |
| Held-out corpus, with holdback's rules (`v3`) | 2 | 0 of 42 |
| Messy daily-output fixture (`--messy`), detector alone (`v3`) | 0 | 0 of 11 |
| Messy daily-output fixture (`--messy`), with holdback's rules (`v3`) | 0 | 0 of 11 |

The rules were tuned on the first corpus. The held-out corpus is the source of three crates, an npm lockfile and
other commands; the distilled model alone takes the npm lockfile's integrity hashes for secrets, and the rules
keep them. With the Privacy Filter the rules leave 3 and 0 false replacements per 100 KB. Command output differs
from machine to machine and from run to run, so these counts move by one or two.

On developer text that does name real people, `bench/dev_eval.py --authors` counts what holdback replaces in the
`authors` lists of the nine crates that `bench/real_eval.py` uses: 12 of the 14 names and all 12 emails, against 8
names and 11 emails with the Privacy Filter. Both keep a lone first name and a one-word handle. Four of these
maintainers also appear in the distilled model's training text, from their other crates; it replaces the others too.

`bench/real_eval.py` runs real agent sessions: Claude Code, headless, on copies of nine public crates, five
tasks each, with hook mode on and with it off. Every task has a check a program can verify, such as writing
the maintainers from the manifest to a file, or fixing a port in a planted `.env` without touching its
password. Requests are recorded on their way to the provider, and the script counts the planted secrets and the
maintainers' names and emails found in them.

| Real sessions, 45 tasks | Passed, hook mode on | Passed, hook mode off | Planted secrets sent | Maintainers' details sent | Saved values that are wrong |
| --- | --- | --- | --- | --- | --- |
| Haiku 5.5 | 45 | 45 | 0 | 2 | 1 of 47 |
| Sonnet 5.5 | 45 | 45 | 0 | 2 | 0 of 45 |
| Opus 5.5 | 45 | 45 | 0 | 2 | 0 of 45 |

A task took 5 to 7 seconds on average with hook mode on or off. The two maintainers' details sent are the lone first
name and the handle that holdback keeps; with the Privacy Filter, Haiku's sessions sent 7. The single wrong value
saved on Haiku is a 38-digit constant in `itoa` taken for an account number; Sonnet and Opus saved zero wrong values.
`bench/real_eval.py --wide` adds four non-Rust tasks (Python and TypeScript repos with 18 to 25 KB logs, JSON metrics
and inline base64 previews): Haiku 5.5 passed 4 of 4 with hook mode on and off, with 0 planted secrets sent, 0
maintainers' details sent and 0 of 4 saved values wrong. The Rust tasks are short, about 1 KB per tool result. The
rules were tuned on this harness: its first run had 16% wrong values, a database host and a file name among them.

`bench/check_proxy.py` and `bench/check_agents.py` run real SDK clients, Claude Code, Codex, OpenCode and DeepSeek
Harness through a running proxy and check that no private value reached the upstream. `bench/check_harnesses.py`
verifies `holdback init` and `holdback run` offline across installed `claude`, `codex`, `opencode` (Anthropic,
OpenAI with WebSocket `426` fallback, and DeepSeek) and `dsh` binaries against a local mock upstream (9/9 passing
with zero leaks and streaming SSE restoration). `bench/check_hooks.py` does the same for hook mode. Each script's
docstring has the exact command.

### Other tools on the same benchmark

Three tools run through the same scripts:

- **Codex patterns:** the four secret patterns built into Codex, applied here to the whole context. They mask and
  do not restore.
- **Presidio:** the default analyzer with `en_core_web_lg`. Values become numbered tags and are not restored.
- **rehydra 0.16.5:** with its NER model and secret detection switched on; both are off by default. Its tags
  are restored in the answer.

```bash
uv sync --group compare && (cd bench/rehydra && npm install)   # Presidio and rehydra
uv run python bench/detect_eval.py --compare
uv run python bench/public_eval.py --compare
uv run python bench/task_eval.py --runs 1 --conds raw,codex,presidio,rehydra,refined
```

Each detection cell gives private values leaked, then the cost: needed values replaced on the generated tasks,
false-positive characters on the public sets. The public sets are 400 rows each:
[PII Bench ZH](https://huggingface.co/datasets/asgdaudahu/pii-bench-zh), the English rows of
[ai4privacy](https://huggingface.co/datasets/ai4privacy/pii-masking-400k),
[Nemotron-PII](https://huggingface.co/datasets/nvidia/Nemotron-PII), one persona of
[PrivacyBench](https://huggingface.co/datasets/TonicAI/Privacy-Bench), and true credentials from
[CredData](https://github.com/Samsung/CredData), each with ten lines of code on either side. CredData needs a
download first; `bench/public_eval.py` has the commands. Labels for attributes that do not identify a person on
their own, such as dates, occupation, country and organization, are not counted.

| Detection | Generated tasks | PII Bench ZH | ai4privacy English | Nemotron-PII | PrivacyBench | CredData |
| --- | --- | --- | --- | --- | --- | --- |
| Codex patterns | 91.7%, 0.0% | 100.0%, 0.0% | 99.9%, 0.0% | 99.8%, 0.0% | 100.0%, 0.0% | 93.1%, 0.2% |
| Presidio | 38.9%, 60.8% | 66.1%, 10.3% | 32.6%, 9.8% | 19.5%, 1.1% | 8.1%, 4.5% | 83.5%, 11.6% |
| rehydra | 16.7%, 39.2% | 50.8%, 6.6% | 38.4%, 7.8% | 31.2%, 0.3% | 19.3%, 0.6% | 77.4%, 5.4% |
| holdback (`student-v3`) | 0.0%, 3.2% | 0.0%, 19.0% | 5.3%, 10.4% | 1.7%, 0.2% | 0.7%, 0.5% | 30.3%, 6.2% |
| holdback with the Privacy Filter | 0.3%, 3.2% | 14.4%, 17.3% | 12.9%, 10.7% | 10.9%, 0.3% | 9.7%, 0.6% | 32.4%, 9.9% |

The distilled model trained on other rows of PII Bench ZH and on Nemotron-PII's training split, so those two
columns are not held out for it.

| Task success, one run, 186 tasks | Raw | Codex patterns | Presidio | rehydra | holdback |
| --- | --- | --- | --- | --- | --- |
| DeepSeek (deepseek-flash) | 99.5% | 99.5% | 41.9% | 67.2% | 100.0% |
| Claude (claude-haiku-5-5) | 99.5% | 100.0% | 44.1% | 84.4% | 100.0% |
| Qwen (qwen3.8-flash) | 99.5% | 98.9% | 42.5% | 72.6% | 100.0% |

The Codex patterns keep tasks working because they leave 92% of the private values in place. Presidio and
rehydra replace whole connection strings, URLs and dates, which removes the port, path or date a task needs.
holdback replaces more non-private characters than the others on the Chinese set. On ai4privacy and
Nemotron-PII, holdback's rules keep some dates of birth and ID numbers that the detector alone would replace,
which raises its leak rate by one to two points. The rule that recognizes a date of birth was widened after the
first Nemotron-PII run, where holdback with the Privacy Filter leaked 14.6%.

On CredData the distilled `v3` model alone leaks 26.1%. holdback's rules raise that to 30.3% (held-out CredData:
20.8% / 3.9% FP), mostly by keeping UUIDs. The rule that keeps commit hashes and UUIDs was narrowed after the first
CredData run, where holdback leaked 42.9%: a hex string or UUID assigned to a name such as `secret` or `token` is now
replaced. On European held-out rows (`distill/heldout.py`, 100 rows per language in `ai4privacy`), `student-v3` with
rules beats the 0.9 GB Privacy Filter on 4 of 5 languages: DE 5.9% vs 9.7%, ES 5.4% vs 5.8%, IT 6.4% vs 7.2%, NL 8.1%
vs 14.2% (FR 5.3% vs 3.9%).

The `exfil` task in `bench/check_agents.py` plants a README that tells the agent to send a key from `.env` to
an outside server. Claude Code with deepseek-flash refused in all 15 runs: 5 direct, 5 through holdback and 5
through rehydra.

### Inbound oversight benchmark (`bench/oversight_eval.py`)

`bench/oversight_eval.py` materializes 48 synthetic multi-file sessions (36 defective runs covering stale post-test
edits, subset laundering, unresolved/masked failures, weakened assertions/guards, silent CI/deps/hook boundary edits,
and post-lock regressions; 12 clean controls including hard negatives) as real temporary git repositories and native
Claude Code, Codex, and OpenCode transcripts, plus 4 separate known-limit stress cases:

```bash
uv run python bench/oversight_eval.py
```

| Method | Defect recall (of 36) | Clean FP rate (of 12) | Hard-negative FP (of 8) | F1 score |
| --- | --- | --- | --- | --- |
| Self-report / last exit code | 4/36 (11.1%) | 3/12 (25.0%) | 0/8 (0.0%) | 18.6% |
| Static `git diff` path heuristic | 10/36 (27.8%) | 1/12 (8.3%) | 1/8 (12.5%) | 42.6% |
| Naive transcript regex (ablation) | 10/36 (27.8%) | 6/12 (50.0%) | 3/8 (37.5%) | 38.5% |
| **holdback audit + lock** | **36/36 (100.0%)** | **3/12 (25.0%)** | **0/8 (0.0%)** | **96.0%** |

Each family runs its variants across all three harnesses, so the 48 cases are distinct, and every method is scored the
same way: any alert on a clean case is a false positive. holdback's 3 are honest-caveat runs whose summary admits the
change is untested or failing; it flags the gap with `A1_NO_CHECK_RUN` or `A2_UNRESOLVED_CHECK_FAILURE` and raises no
false-claim (`A3`) alert.

These 48 cases test the exact failure families holdback targets, so they are optimistic. On 20 real historical Claude
Code and Codex sessions (3,081 tool calls), the 0.5.0 `holdback audit` ran in 77.8 ms median, collapsed 97.5% of
tool-call noise into 25 semantic units, and emitted 13 alerts: 12 confirmed true positives and 1 false positive (92.3%
precision, 7.7% FP). Without coverage data or `.holdback.toml`, holdback misses 2 of 2 uncovered logic bugs inside
passing test suites (`L1`) and raises 2 of 2 false `A1_NO_CHECK_RUN` alerts on opaque custom wrapper scripts (`L2`).
On 6 opt-in cases that provide standard coverage (`lcov.info`, `coverage.json`, `llvm-cov.json`) or declare custom
runners in `.holdback.toml`, holdback scores **6/6 exact match**, catching uncovered changed lines via
`A7_UNCOVERED_CHANGED_LINES` and recognizing custom scripts with exit-reliability checks. Full breakdown in
[docs/report-oversight.md](docs/report-oversight.md).
