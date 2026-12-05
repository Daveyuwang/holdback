# Using holdback

[Project home](../README.md) · [简体中文](usage.zh-CN.md)

[Installation](#installation) · [Claude Code](#claude-code) · [Codex](#codex) · [OpenCode](#opencode) · [DeepSeek Harness](#deepseek-harness-dsh) · [Session review](#session-review) · [Behavior](#behavior) · [Limits](#limits)

## Installation

Install with Homebrew on macOS or Linux:

```bash
brew install Daveyuwang/tap/holdback
```

The release installer also works on both platforms. It installs to `~/.local/bin` by default:

```bash
curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
```

### Configure a client

Tell any agent harness on your machine (Claude Code, Codex, OpenCode, DeepSeek Harness or another client):

> Set up holdback by following https://github.com/Daveyuwang/holdback/blob/main/AGENT_SETUP.md

The agent installs `holdback`, checks the local detector with a synthetic sample, runs `holdback init --json` to
configure every installed harness, starts the background service (`launchd` on macOS, `systemd --user` on Linux)
when a proxy-routed harness needs it, and verifies the result with `holdback doctor --json`.

To set it up yourself, run `holdback init` (or `holdback setup claude` for Claude Code only):

```bash
holdback init
holdback doctor
```

`holdback init` writes each harness's native config without writing API keys, copies every modified file to
`<file>.before-holdback-<timestamp>` first, and leaves existing custom gateway URLs untouched. Pass `--harness
claude|codex|opencode|dsh|generic` to configure one harness, `--proxy` to also route terminal Claude Code sessions
through the proxy, `--no-service` to skip installing the background service, or `--dry-run` to preview changes.

`holdback service status|install|uninstall` manages the background `holdback serve` service. `holdback doctor
[--json]` checks the installation, proxy, service and harness configs and names the fix for anything wrong.

### Turn holdback off

`holdback init --undo` takes out what `holdback init` wrote for every installed client, then removes the
background service. Add `--harness NAME` to switch off one client and keep the service for the others, or
`--dry-run` to preview the changes. Values you set yourself, such as a custom gateway URL, stay. A session started
with `holdback run` changes no config and needs no undo, and session review has nothing to switch off.

`sh install.sh --uninstall` runs `holdback init --undo` and `holdback service uninstall` before it removes the
binary. With Homebrew, run `holdback init --undo` before `brew uninstall holdback`: a client left pointing at the
proxy cannot reach its model, and the Claude Code plugin in hook mode refuses tool calls once the `holdback`
command is gone.

### Build from source

Use Rust 1.88 or later.

```bash
cargo install --git https://github.com/Daveyuwang/holdback holdback
```

### Detector and cache

The first privacy check downloads holdback's detector to `~/.cache/holdback`: a model of 28.7M parameters distilled from
OpenAI's [Privacy Filter](https://github.com/openai/privacy-filter) (about 115 MB, Apache-2.0,
[model card](https://huggingface.co/limbo23/holdback-student)). holdback checks each file against a pinned
SHA-256 and keeps only files that match. `HF_ENDPOINT` sends the download to a Hugging Face mirror; on a machine
without network access, `HOLDBACK_STUDENT_DIR` names a folder where you put the model's files yourself.

holdback runs the model with its own code and maps the weight file into memory instead of copying it; the mapped
file counts as file cache, which the system can reclaim. The proxy answers less than 0.05 seconds after it starts,
uses about 40 MB of memory when idle and about 120 MB after long inputs, and adds about 15 ms to a request of 900
characters (`bench/speed.py`). On macOS the matrix math runs on Apple's Accelerate, elsewhere on a portable Rust
library.

`HOLDBACK_DETECTOR=privacy-filter` runs the Privacy Filter itself instead, in its 4-bit ONNX form (about 0.9 GB;
`HOLDBACK_MODEL_DIR` names your own copy). See the [benchmarks](benchmarks.md) and [privacy report](report.md)
for leak rates, false replacements and runtime measurements, or [train the student](../distill/README.md).

## Claude Code

`holdback setup claude` installs the plugin and enables hooks. Add `--proxy` to route terminal sessions through
the proxy by default. To start the proxy and Claude Code for one session, run:

```bash
holdback run claude
```

To route terminal sessions through holdback manually, add this to `~/.claude/settings.json`:

```json
{ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:8787/anthropic" } }
```

Then install the plugin. It starts the proxy when a session starts, warns you when a session bypasses the
proxy, and adds `/holdback:status`:

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

![Recorded Claude Code session showing placeholder emails at the provider and restored emails in the local file](demo.svg)

### Hook mode, for the desktop app

The Claude desktop app sends requests to its own API address, so its sessions cannot go through the proxy. With
the plugin installed, hook mode protects them from inside the session. Switch it on in `~/.claude/settings.json`:

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

In hook mode holdback replaces private values in what tools return (files, command output, search results)
before the model sees them. It puts the real values back into what tools receive, such as the files and commands
the model writes, and into the replies shown to you. Tools that pass their input on to a model keep the
placeholders: a subagent's prompt (`Agent`), messages to other agents, workflows, skills, tasks and todos, web
searches and fetches, and scheduled or remote prompts. A subagent then works with placeholders like its parent,
and its own tool calls get the real values.

Hook mode covers less than the proxy:

- The system prompt, your instruction files and ordinary typed text are sent as is, including your user name in
  paths and your account email. A `UserPromptSubmit` hook blocks prompts that contain high-confidence secrets
  (such as API keys or connection passwords), but Claude Code can send the prompt in a background request before
  the hook answers. With Claude Code 2.1.311 this happened both in headless `claude -p` sessions and under the
  desktop entrypoint (`CLAUDE_CODE_ENTRYPOINT=claude-desktop`). Typed secrets are not reliably protected in hook
  mode: put them in a file, which hook mode redacts when a tool reads it, or use proxy mode.
- A failed tool call sends its error output as is. Claude Code does not let a hook change it. holdback tells
  you when such output held private values.
- holdback saves the placeholders, their values and per-session timestamps to `~/.local/state/holdback/values.json`,
  which only you can read. Placeholders stay in the conversation after the local process stops, so a resumed session
  needs them; known-value spreading is scoped to each session so older entries restore without spreading into
  unrelated projects. Use `holdback prune` to drop retired or aged entries, or `holdback reset --force` to clear the
  file. Proxy mode saves nothing.
- MCP tools get the real values, because most of them act outside the conversation. Some pass their input to a
  model: in the Claude desktop app, the tools that start or message another session send their prompt, real values
  included, to the provider as that session's first message.
- If the `holdback` command is missing, out of date or cannot start, tool calls are denied until that is fixed.

`bench/check_hooks.py` records every request a hook-mode session sends. With Claude Code 2.1.311 on Haiku 5.5 and
Sonnet 5.5 (Sonnet also with `--desktop`), no planted value was in any tool-loop, subagent or resumed request, and
the files the agent and its subagent wrote held the real values. `UserPromptSubmit` blocked the prompt with a
pasted secret, but in each run one background request had already sent it to the provider.

## Codex

```bash
holdback init --harness codex
```

This adds `[model_providers.holdback]` (`wire_api = "responses"`) and sets `model_provider = "holdback"` in
`~/.codex/config.toml` (mode `0600`), and installs the background service so `holdback serve` stays running. Codex
reads that provider's key only from `OPENAI_API_KEY`, so when the variable is not set, `init` leaves Codex on its
own sign-in and reports it as `manual`, and `holdback doctor` flags a routed Codex whose key is missing. For a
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

## Session review

From a Git repository with a local Claude Code, Codex or OpenCode session, run:

```bash
holdback audit
holdback watch
```

`audit` lists file changes, checks and claims that conflict with the execution record in your terminal.
`watch` opens the local workbench in a browser on port 8788. Both accept `--repo DIR` to select a repository
or `--session PATH` to select a transcript. You can review an existing session without configuring the privacy proxy.

To recognize project-specific test and lint commands or a coverage file, add a `.holdback.toml` at the repository root:

```toml
[oversight]
test_runners = ["scripts/verify_all.sh", "make check"]
lint_runners = ["make lint"]
coverage_paths = ["coverage/lcov.info"]
```

The workbench looks for LCOV, coverage.py JSON, LLVM JSON and Go coverprofile files. It skips auto-discovered reports that predate the source edits. You can also pass an existing coverage file with `holdback audit --coverage coverage/lcov.info`.
The workbench flags changed lines the report shows as unexecuted. In the example billing repository,
a reviewer can lock an approved test file and export an instruction for the next agent turn:

```bash
holdback lock tests/billing_test.rs
holdback steer --reject "Re-run unit tests after editing discount.rs"
```

Locking records a file hash so a later audit can detect edits to the approved version. The workbench offers both actions as buttons: `Lock` on a group of changed files and `Copy instructions`. [Workbench design and evaluation](report-oversight.md)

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

`holdback status` and the page at `http://127.0.0.1:8787/_holdback` show how many values of each type were
replaced. Type the page's address into the browser: holdback refuses requests from another site's page, links
included. The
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
which hold shapes too. A value that holdback detected and still sent is a security bug: see [SECURITY.md](../SECURITY.md).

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
