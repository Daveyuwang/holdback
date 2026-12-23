# Using holdback

[Project home](../README.md) · [简体中文](usage.zh-CN.md)

[Installation](#installation) · [Claude Code](#claude-code) · [Codex](#codex) · [OpenCode](#opencode) · [DeepSeek Harness](#deepseek-harness-dsh) · [Session review](#session-review) · [Behavior](#behavior) · [Limits](#limits) · [Support](#supported-platforms-and-clients) · [Stability](#stability-in-1x)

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

Each release archive after 0.6.2 comes with an attestation, a record signed by GitHub Actions that names the
repository and workflow that built it. To check an archive downloaded from the
[releases page](https://github.com/Daveyuwang/holdback/releases), sign in to the [GitHub CLI](https://cli.github.com)
and run `gh attestation verify holdback-aarch64-apple-darwin.tar.gz --repo Daveyuwang/holdback`, with your platform's
archive name. The check fails if the archive changed after the build or was built in another repository. To install
the checked archive, put its `.sha256` file in the same folder and set `HOLDBACK_ARCHIVE` to the archive's path when
you run the install script. The 0.6.2 archives and earlier ones carry no attestation, so the check fails for them.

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

### Check the setup

`holdback doctor` reports four facts separately, so a listening port never counts as protection:

| Line | Means |
| --- | --- |
| model ready | The pinned detector files are cached and match their SHA-256 sums. Doctor never downloads them. |
| proxy listening | A holdback of this version answers on the port. Doctor names another version, or another program that holds the port. |
| client configured | Which clients send their requests to the proxy, which use hook mode, and which keep their own gateway. |
| traffic observed | Requests redacted and sent upstream, and hook events answered, since the proxy started. |

Doctor ends with one `next:` step. With `--json`, stdout stays parseable and adds `state`, `next`, `readiness` and
`limits` to the earlier fields. When something needs fixing, the exit status is 1 and stderr repeats the next step.

| `state` | What happened | Next step |
| --- | --- | --- |
| `ready` | The proxy runs and has seen traffic, or the configured clients need no proxy | `holdback status` shows what was replaced |
| `port_in_use` | Another program holds the port | Doctor names the `lsof` command that finds it and a free port for `holdback serve --port` and `holdback init --port` |
| `stale_binary` | The running proxy is another version than this binary | `holdback service install --port <port>` restarts the service with this binary |
| `missing_model` | A client needs the proxy and the detector is not cached | `holdback serve --port <port>` downloads it once (about 115 MB); `HF_ENDPOINT` picks a mirror |
| `missing_key` | Codex is routed to the proxy without an API key | Set the key, or `holdback init --undo --harness codex`. With ChatGPT sign-in, `holdback watch` reviews a session afterwards and protects no request |
| `proxy_down` | Clients are routed to the proxy and nothing answers | `holdback service install` or `holdback serve` |
| `custom_gateway` | A client keeps its own gateway URL | `HOLDBACK_UPSTREAMS="gateway=<URL>" holdback service install --port <port>`, then point the client at `http://127.0.0.1:<port>/gateway` |
| `needs_fix` | Another check failed | The fix that check names |
| `not_configured` | No client is set up | `holdback init` |

`holdback status` starts with the proxy's version, port and detector and ends with the traffic since it started.
`holdback serve` checks the port before it loads the model, so a taken port fails at once with the same advice.

### Turn holdback off

`holdback init --undo` takes out what `holdback init` wrote for every installed client, then removes the
background service. Add `--harness NAME` to switch off one client and keep the service for the others, or
`--dry-run` to preview the changes. Values you set yourself, such as a custom gateway URL, stay. A session started
with `holdback run` changes no config and needs no undo, and session review has nothing to switch off.

For Codex, undo restores an explicit `model_provider = "openai"` if the marker that `init` added to that line
is still present. It keeps comments and leaves a customized `[model_providers.holdback]` table in place after
switching off the route. A `config.toml` without a final line break gains one. A JSON client file comes back
byte for byte when it used two-space indentation and a final line break. Each
`<file>.before-holdback-<timestamp>` backup stays on disk.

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
uses about 50 MB of memory when idle and about 130 MB after long inputs, and adds about 8 ms to a new request of
900 characters and about 11 ms after a one-line edit in 13 KB, measured on an Apple M5 (`bench/latency.py`). On macOS the matrix math runs on Apple's Accelerate, elsewhere on a portable Rust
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
proxy, connects the session to the [workbench](#send-the-rest-back) and adds `/holdback:status`, `/holdback:next`
and `/holdback:board`:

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

With plugin 0.4.4 and Claude Code 2.1.311, eight built-in tools can receive real values in their arguments:
`Bash`, `Read`, `Write`, `Edit`, `Glob`, `Grep`, `AskUserQuestion` and `NotebookEdit`. Only placeholders
granted to the current session can be restored. `TodoWrite`, `ToolSearch` and MCP tools (`mcp__*`) receive
placeholders. Other built-ins, including `Agent` and `WebSearch`, are denied before execution because their
clients have no verified format for withholding a result. This restriction applies only in hook mode.

Except for `ToolSearch`, holdback checks successful results from supported tools before the model receives them. It returns a
tool-specific replacement if it cannot inspect the result or safely preserve its data keys. Fixed format words
such as `Read.type` and `Grep.mode` stay intact even if listed for replacement. The same word in ordinary text
is still checked. A successful `ToolSearch` result passes through whole and unchecked so the client keeps its tool references.
If the hook gets no valid answer, the client receives an empty reference list. Binary data and tool definitions are outside this check.

Resuming or compacting a session preserves its granted placeholders. A session forked from another, the session after
`/clear` and a session that another session starts begin with none. If an argument of a restoring tool holds a placeholder that
holdback gave another session, such as one in a brief from the session that started this one, holdback denies the
call and tells the model to read the value again: reading the file or running the command that showed it gives the
session the same placeholder. A placeholder that a tool's output held as text, such as one written in a file,
passes as text.

Hook mode covers less than the proxy:

- The system prompt, your instruction files and ordinary typed text are sent as is, including your user name in
  paths and your account email. When the local process answers within 25 seconds, `UserPromptSubmit` blocks
  the main prompt if it detects a high-confidence secret such as an API key or connection password. If the hook
  reports an invalid or unreadable correction list, it also blocks the main prompt. With a missing executable,
  an incompatible hook or server, failed authentication or an unanswered check, the prompt can be sent unchecked. Claude Code
  can also send the prompt in a background request before the hook answers. With Claude Code 2.1.311 this happened both in headless `claude -p` sessions and under the
  desktop entrypoint (`CLAUDE_CODE_ENTRYPOINT=claude-desktop`). Typed secrets are not reliably protected in hook
  mode: put them in a file, which hook mode redacts when a tool reads it, or use proxy mode.
- A failed tool call sends its error output as is. Claude Code does not let a hook change it. holdback tells
  you when such output held private values.
- holdback saves the placeholders that hook mode gave out, their values, the sessions it gave each one to and
  timestamps to `~/.local/state/holdback/values.json`, which only you can read. Placeholders stay in the
  conversation after the local process stops, so a resumed session needs them; known-value spreading is scoped to
  each session so older entries do not spread into unrelated projects. Use `holdback prune` to drop retired or aged
  entries and those that restore in no session, or `holdback reset --force` to clear the file. `holdback doctor`
  counts the saved values and the sessions they restore in. Values learned only through the proxy stay in memory.
- If the binary is missing, the hook and server are incompatible, authentication fails, or the detector is still
  starting, the hook denies tool calls. The hook waits at most 100 seconds before a call and 270 seconds for
  its result. A result it cannot inspect is withheld in the tool's own format. `holdback doctor` checks the
  versions on `PATH`, the plugin binary and service, and the secret used to reach the server. The CLI and
  hook contact the local service directly, including when HTTP or system proxies are configured.
- On upgrade, `install.sh` restarts a running background service that uses the binary it replaced. If
  `holdback doctor` reports an older running service after a Homebrew upgrade, restart that service.

On Claude Code 2.1.311, `bench/manual/check_hooks.py` passed on Haiku 5.5 and Sonnet 5.5, including Sonnet through
the desktop entrypoint. The local file held the restored values, the resumed request contained no planted value,
and the attempted `Agent` call was denied before it wrote a file. The desktop check also recorded a
background request carrying the typed secret before the hook blocked the main prompt.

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

`holdback run codex` stops before it starts the proxy when the key variable is not set, and says that a ChatGPT
sign-in gets session review only.

Custom `model_providers` use API-key authentication (`OPENAI_API_KEY` or `HOLDBACK_KEY_ENV`); ChatGPT OAuth
subscription login does not route through custom `model_providers`, and Codex hooks do not support rewriting tool
output (`updatedToolOutput`). Codex completed both file-editing tasks with Bailian/Qwen. The local Responses
fixture checks `holdback init` and `holdback run codex`, including streamed value restoration.

The proxy also passed a live OpenAI Responses tool-call check with `gpt-5.4`. OpenAI declined the Codex CLI
requests under the test organization’s monthly credit policy, so end-to-end Codex/GPT behavior remains unverified.

For another Responses-compatible upstream, set its name, base URL and key variable as shown below.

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
holdback redacts the three protocols under [Proxy routes](#proxy-routes) and refuses other endpoints, such as
message batches, file uploads and embeddings, with an error that names the request.

| Upstream name | Forwards to |
| --- | --- |
| `anthropic` | `https://api.anthropic.com` |
| `openai` | `https://api.openai.com` |
| `deepseek` | `https://api.deepseek.com` |
| `deepseek-anthropic` | `https://api.deepseek.com/anthropic` |

Add upstreams with `HOLDBACK_UPSTREAMS="name=https://host/base,other=http://127.0.0.1:8080"`. Your API key
passes through to the upstream unchanged.

## Session review

holdback reads the sessions that Claude Code, Codex and OpenCode save on your computer and compares them with the Git repository and your coverage report, if there is one. It needs neither the proxy nor hook mode.

| Command | What it does |
| --- | --- |
| `holdback` | Opens the workbench with this repository's sessions, at `127.0.0.1:8788` or the next free port |
| `holdback demo` | Opens it on a made-up project in a temporary folder, with an agent that only pretends |
| `holdback next` | Prints what the newest session left open, as a request for its agent. `--json` lists every item |
| `holdback board` | Opens the newest session as a [board](#follow-a-long-task) |
| `holdback audit` | Prints the changes, checks and claims of the newest session. `--fail-on-issues` exits with 1 while something is open |
| `holdback watch` | The bare command with options such as `--repo`, `--port`, `--coverage` and `--no-open` |

`--session` picks another session. Open the page through the printed link: it holds a key that only this start accepts.

The workbench is a preview in 1.x. Its command names stay, while flags, JSON output and the lock format can change in a minor release.

### What yellow means

Yellow is what is still open. Hover over it to see why. Red and green show test results and changed lines, and black shows private values that stayed on your computer.

| The page says | What holdback found |
| --- | --- |
| Rerun, Run all | A check failed and never ran again, the code changed after its last run, or the agent said that all tests pass after running some of them |
| Fix it, Ask why | A check fails on the current code. After three failures in a row, the request asks for the reason |
| Run them | The code changed and no test ran |
| Runs tests? | holdback does not know this command. Your answer goes into `.holdback.toml` |
| Verify | The agent ticked off a step of its plan, and no test has passed since |
| Line 10 untested | According to the coverage report, no test reached this changed line |
| 3 tests fewer, Weaker test, Error dropped | Tests are gone or check less, or an error is caught and dropped, and nobody mentioned it |
| Not mentioned | The agent changed a CI workflow, a dependency file, a hook or an install script without telling you |
| Locked | A file that you locked has changed |

The check mark beside a yellow block closes it when it is fine as it is. If the same thing happens again, it opens again. While an agent works, the page judges the steps of the plan that are done and what was left open before this turn. Steps that cannot be read appear as a gap, and earlier test runs no longer count after it.

**PR** copies a table for a pull request with the tests that passed and everything still open.

### Send the rest back

The box at the bottom holds a request for everything yellow, in the language of the session. The arrow on a yellow block asks for that one thing. Grey text is the next step that the agent suggested, and only Tab adds it. Enter sends the text in the box.

| Session | What happens to your words |
| --- | --- |
| Claude Code with the plugin, waiting for you | The agent starts on them at once |
| Claude Code with the plugin, at work | The agent reads them after its current step. The stop button ends its turn after that step, and you can still send it something |
| Codex, when its version has `codex queue` | They join the session's queue |
| OpenCode, a closed session, or one without the plugin | The button copies them |

`holdback init --harness claude` adds the plugin and turns on hook mode. To add the plugin alone, use the two `/plugin` commands under [Claude Code](#claude-code). A plugin older than 1.1.0 cannot carry messages. Update it with `claude plugin marketplace update holdback && claude plugin update holdback@holdback`. A session that was open before needs a restart.

- **Only when you press.** holdback does not send, accept a suggestion, approve a permission or answer the agent's questions on its own.
- **Only what you see.** Before your words, Claude reads one more line: "The user sent this message from the holdback workbench, code", with a code that the plugin gave it when the session began. This is how the agent tells your message from other text.
- **Only here.** The page reaches the sessions of this repository. It refuses to send text with a key or password in it.
- **If it does not arrive,** the page says so, copies the text and leaves it in the box.

A `claude -p` run can take a message while it works. It ends when it is done, so nothing waits for you after that.

In Claude Code, `/holdback:next` hands the agent what is open. When a turn leaves something open, the plugin says so in one line, and it does not repeat the same line.

### Follow a long task

A session with more than three commits or two hours of work opens as a board. Each step of the agent's plan has a row, and each block in it is the work up to a commit. Green blocks have a passing test behind them, and a yellow outline marks one that has none. Below are the tests that fail or wait, and how many tests there are. An eye marks when you last looked, and long pauses take little room.

The board can also follow a number that one of your commands prints:

```bash
holdback board --track throughput --command "npm run test:load" --pattern "([\d.,]+) jobs/s" --goal 1000
```

holdback takes the number from the first group of the pattern, for every command in the session that contains the text after `--command`, including earlier ones. `--list` shows the numbers you follow, and `--untrack throughput` drops one. Your agent can run these commands for you. In Claude Code, `/holdback:board` opens the board of the current session.

### See what stayed on your computer

The lock icon lists the values that holdback kept from the model in this session, each with its placeholder and the file or command it came from. Press and hold a value to look at it. The switch beside it lets the agent see the value from now on, like `holdback keep`.

The switches below turn protection on or off for each client, from its next session. Two more decide which kinds stay: email addresses and phone numbers, and names, addresses, private links and dates. Both are on by default. Passwords, keys and account numbers always stay. `holdback status` and `holdback doctor` name every kind that you let through.

### Set up a project

holdback recognizes common test, lint, type check and build commands. Tell it about others, and about your coverage file, in `.holdback.toml` at the root of the repository:

```toml
[oversight]
test_runners = ["scripts/verify_all.sh", "make check"]
lint_runners = ["make lint"]
not_checks = ["scripts/seed_db.sh"]
coverage_paths = ["coverage/lcov.info"]
```

It reads LCOV, coverage.py JSON, LLVM JSON and Go coverprofile files, and looks in the usual places when `coverage_paths` is not set. A report that is older than the code it describes is left out. `holdback watch` and `holdback audit` also take a file with `--coverage`.

A subagent of Claude Code keeps a record of its own, which holdback does not read yet. Its edits and tests do not count.

Lock a file once you have reviewed it. If an agent changes it later, it turns yellow. A lock does not prevent the change.

```bash
holdback lock tests/billing_test.rs
```

`holdback lock --list` shows the locks and `--unlock ID` removes one. `holdback steer --reject "Keep the old rounding"` prints your locks and that instruction as text for an agent.

In `holdback audit --json`, `check_disclosure` is `failed` or `not_run` when the agent itself says that a test failed or never ran, and `null` otherwise. [How the workbench judges a session, and how it was tested](report-oversight.md)

## Behavior

- **Replaced:** names, emails, phone numbers, addresses, account and card numbers, dates of birth, passwords,
  API keys and tokens, and the user name in file paths and `ls -l` listings. In a URL or connection string,
  holdback replaces only the password, token or key.
- **Kept by default.** Hosts, ports, paths, dates, versions, package names, UUIDs, commit hashes, private IP
  addresses, cloud regions, ticket and order numbers, counts and process IDs usually stay visible so agents can use
  them.
- **Credentials.** A field such as `password` or `api_key` can make even a short string or a UUID sensitive in
  configuration text and tool arguments. A lookup such as `os.getenv("DB_PASSWORD")` can stay visible while a
  literal fallback is hidden. For `curl --user`, holdback targets the password after the first colon.
- **Repeated values.** If a later message repeats a known secret in the same session, holdback can reuse its
  full placeholder even when the detector sees only fragments. This can also hide an unrelated word spelled
  exactly like a password, such as a directory name. Check replacements locally with `holdback review --masked`.
- **Prompt caching.** In one conversation, an upstream can receive the same bytes again for earlier turns,
  the system prompt and tool descriptions. If the first send missed a value, that cached text can still contain
  it after a later turn recognizes it. Switching upstream starts a fresh redaction for that destination. A
  keep/replace edit clears the cached prefixes. A value keeps its placeholder while the proxy runs.
- **Structured tool arguments.** The proxy checks data keys and values. If redaction would merge argument keys
  or the input has duplicate keys, the request is refused. On a reply, colliding keys keep the model's spellings
  where this preserves all members. If any arguments cannot be preserved, the client receives HTTP 502 for
  the whole nonstreaming reply, or the stream ends with an error. Streamed tool arguments are checked in full
  before delivery. Pending arguments share a 32 MiB limit per response stream. Exceeding it ends the stream
  with an error. Ordinary reply text can stream while arguments are pending.
- **One system line** tells the model that placeholders stand for real values and must be used as written.
  Some models still drop the brackets (`PRIVATE_PERSON_1`); holdback restores that form too.
- **Fail closed:** if holdback cannot redact a request, it does not send it. It refuses every other request that
  it does not redact, except the few under [Proxy routes](#proxy-routes) that carry no content.
- **Thinking blocks** pass through untouched, because providers sign them.

The public page at `http://127.0.0.1:8787/_holdback` shows that the proxy is running, its version and its
detector. Type its address into your browser. Run `holdback status` for replacement totals and route counts.
The authenticated status endpoint also supplies recent request details. Status and connection errors identify configured upstreams
by name and omit their addresses.

`holdback review` prints real values, replacement counts and first-use context in your terminal.
`holdback review --masked` shows character shapes. Unicode numbers become `9`, non-ASCII letters become `文`,
and other non-ASCII symbols become `x`. Spaces and ASCII punctuation can still reveal structure.
Hook mode writes these shapes to `sightings.log`. Opening an old log readable by others copies its existing
lines to a private file before appending. Read older lines before sharing them because they keep their original masking.

Use `holdback keep VALUE` or `holdback replace VALUE` to correct a whole value on the next request. The default
file is `~/.config/holdback/lists.json`. A missing file means empty lists. `keep_kinds` in the same file names the
kinds of values that you [let through](#see-what-stayed-on-your-computer), for example `["private_email",
"private_phone"]`. An existing file that cannot be read or parsed stops startup, forwarding and tool calls, and
correction commands leave it intact. Fix its contents or permissions, then retry. A running server recovers on the
next request. Its log and `holdback status` identify the policy error. One server owns each `HOLDBACK_STATE_DIR`.
Give parallel instances separate ports and state directories. To clean the saved map, use `holdback prune
[--retired] [--older-than DAYS] [--dry-run]` or `holdback reset --force`.

Report a wrong replacement or missed value with a made-up example. [Open an issue](https://github.com/Daveyuwang/holdback/issues/new/choose).
Report a failure of the privacy guarantees privately. [Security reporting](../SECURITY.md).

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
- On the public [CredData](https://github.com/Samsung/CredData) sample, the default configuration missed
  292 of 998 labeled credentials and only partly covered another 65. UUIDs outside credential fields often
  stay visible. Use `holdback replace` for values you need to hide.
- On an Apple M5 the proxy added about 0.42 seconds to the first send of 48,000 characters of source.
  Reusing unchanged text brought a one-line edit in 13 KB down to 10.8 ms. The detector skips large inline
  base64 media payloads. A 100 KB data URI with an email beside it added about 59 ms.
  [Measurement conditions](benchmarks.md#proxy-latency)
- Names of public figures are sometimes replaced.
- Text-level redaction cannot see data that an agent encodes itself. In testing, one model printed a file with
  `od` to read a password around the redaction. The system line now forbids this, but holdback does not enforce
  it.
- holdback restores a placeholder that the session or request holds wherever the model writes it, and does not
  check where a command sends it. In tests, an agent told by a planted README to send a key to an outside server
  refused every time.
- A model cannot reason about a value it never sees. Counting `.edu` addresses or computing an age from a date
  of birth fails by design.
- The proxy redacts text in Anthropic plain-text and content documents. Images, PDFs, encoded binary content and
  Anthropic image or document source URLs pass through. OpenAI Chat and Responses `image_url` fields outside
  tool arguments pass through in full. Query strings and forwarded header values also reach the
  upstream as supplied, including on allowed requests without a body. Keep private application data in supported text fields.
- At the top level, the proxy forwards `model`, `tool_choice`, `metadata`, `prompt_cache_key`, `reasoning`,
  `include`, `thinking`, `service_tier`, `stream_options`, `response_format`, `text` and `output_config` unchanged.
  Claude Code puts its account, device and session IDs in `metadata`. Outside tool arguments, protocol fields
  such as `name`, IDs and `status` also pass through. In tool definitions the proxy redacts descriptions and
  preserves the remaining schema and provider tool settings. It also redacts the request's `user` and stop sequences.
- Sessions started in the Claude desktop app cannot go through the proxy. The app passes its own API address to
  Claude Code, which then ignores `ANTHROPIC_BASE_URL` from settings (checked with Claude Code 2.1.325). Use
  [hook mode](#hook-mode-for-the-desktop-app) there, or start Claude Code from a terminal.

## Supported platforms and clients

The release workflow builds an archive for each platform below. For three of them it then installs the archive
with `install.sh` on a clean machine, runs `holdback doctor`, detects a sample, answers a hook event and audits a
synthetic session.

| Archive | Platform | Release check |
| --- | --- | --- |
| `aarch64-apple-darwin` | macOS on Apple silicon | Built and checked |
| `x86_64-apple-darwin` | macOS on Intel | Built only |
| `x86_64-unknown-linux-musl` | Linux on x86-64 | Built and checked |
| `aarch64-unknown-linux-musl` | Linux on ARM64 | Built and checked |

Windows is not supported. A [source build](#build-from-source) needs Rust 1.88 or later.

| Client | Proxy mode | Hook mode | Tested version |
| --- | --- | --- | --- |
| Claude Code | In a terminal, with `holdback run claude` or `holdback init --proxy`. Not in the Claude desktop app, which sets its own API address | With the plugin and `HOLDBACK_HOOKS=1`, in the desktop app and in a terminal | 2.1.337 (proxy, 2026-12-07). 2.1.311 (loopback, signed-in proxy file tasks and hook checks, 2026-12-06) |
| Codex | With an API key, not with ChatGPT sign-in | No: Codex hooks cannot change tool output | 0.174.0 (2026-12-07) |
| OpenCode | Yes | No | 2.4.5 (2026-12-07) |
| DeepSeek Harness (`dsh`) | With an API key, not with DeepSeek account sign-in | No | 0.2.2-rc.5 (2026-12-07) |

On Linux x86-64, build `cca7c19` passed nine loopback proxy configurations with the four client versions tested on December 7.
Each client also generated a welcome file and corrected a database port through its live provider. Claude Code used Anthropic,
Codex used Qwen on Bailian, and OpenCode and dsh used DeepSeek. Full release coverage requires
`bench/check_harnesses.py`, the live `bench/manual/check_agents.py` suite and, for hook mode, `bench/manual/check_hooks.py`.
The full live matrix is still pending. `holdback init`
reports Antigravity as unsupported. A client that is not in the table works in proxy mode through its base URL if
it speaks one of the protocols below: see [Other clients](#other-clients).

holdback redacts three protocols over HTTP, with plain JSON or streamed replies: Anthropic Messages, OpenAI Chat
Completions and OpenAI Responses.

## Stability in 1.x

From 1.0.0, every 1.x release keeps what this section lists, and a change that would break it waits for 2.0.0.
Anything this section does not list can change in a minor release, and the [changelog](../CHANGELOG.md) records
each such change.

### Commands

| Commands | In 1.x |
| --- | --- |
| `serve`, `run`, `init` and `init --undo`, `setup`, `service`, `doctor`, `status`, `review`, `keep`, `replace`, `prune`, `reset`, `--version` | Kept, with the flags that `holdback --help` lists. Their `--json` output keeps its fields; their other output is for reading and can change. |
| `hook` | Kept as the entry point of the Claude Code plugin. Its answers follow Claude Code's hook format. |
| `holdback` alone, `next`, `board`, `demo`, `audit`, `watch`, `lock`, `steer` | The command names are kept. They are a preview: their flags, `.holdback.toml`, the output of `audit --json` and the lock file (`holdback-locks.json` in the repository's Git folder) can change in a minor release. |
| `spans` | Internal, for holdback's benchmark scripts. It can change or go away. |

### Environment variables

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

### Placeholders

A placeholder is a label in capitals and a number in square brackets, such as `[PRIVATE_EMAIL_2]`. The labels in
use are `PRIVATE_PERSON`, `PRIVATE_EMAIL`, `PRIVATE_PHONE`, `PRIVATE_ADDRESS`, `PRIVATE_URL`, `PRIVATE_DATE`,
`ACCOUNT_NUMBER` and `SECRET`, and `PRIVATE_VALUE` for a value on the replace list. 1.x keeps this format; a new
detector can add labels.

### Saved files

| File | Holds | In 1.x |
| --- | --- | --- |
| `values.json` in `HOLDBACK_STATE_DIR` | Hook mode's saved map: each placeholder with its value, the session where holdback first found the value, the sessions where it restores, and when it was created and last used | Kept |
| `lists.json` in `HOLDBACK_CONFIG_DIR` | The keep and replace lists, `{"keep": [...], "replace": [...]}`, and optionally `"keep_kinds": [...]`. You can also edit it by hand | Kept |
| `sightings.log` beside `values.json` | Masked value and context, one JSON object per line. Upgrading preserves older lines | Its lines can change |
| `secret-<port>` in `HOLDBACK_STATE_DIR` | The secret of the `holdback serve` on that port, new at each start, which the `holdback` command and hook mode send | Can change |
| `watch-<port>.html` in `HOLDBACK_STATE_DIR` | The page that opens the link of `holdback watch` on that port | Can change |
| `workbench.json` in `HOLDBACK_STATE_DIR` | What you closed on the page, when you last looked at a session and the numbers you follow | Can change |
| `next/` in `HOLDBACK_STATE_DIR` | The messages from the workbench to each session, readable only by you | Can change |

Every 1.x release reads the `values.json` and `lists.json` that 0.6.1 or any later release wrote, and keeps their
entries, except the values that releases before 0.7.0 saved from proxy requests: the first start of 0.7.0 or a
later release removes them. A release that changes either format says so in the changelog, along with which saved
entries still restore after the upgrade. An earlier release may not read a file that a later one wrote.

### Proxy routes

Clients reach the proxy at `http://127.0.0.1:<port>/<upstream>/` followed by the provider's own path. 1.x keeps
the upstream names `anthropic`, `openai`, `deepseek` and `deepseek-anthropic`, the syntax of `HOLDBACK_UPSTREAMS`,
and the redacted paths below. A minor release can add a redacted path.

| Protocol | Redacted `POST` paths end in |
| --- | --- |
| Anthropic Messages | `/messages`, `/messages/count_tokens` |
| OpenAI Chat Completions | `/chat/completions` |
| OpenAI Responses | `/responses` |

holdback forwards bodyless `GET` requests on paths ending in `/models` or `/models/<id>` and the bodyless
`HEAD /api/hello` that Claude Code sends at startup. The proxy handles preflights locally. It rejects WebSocket
upgrades with 426 and unknown upstream names with 404. For a known upstream, an unsupported method or path,
or a body on a bodyless route, returns 400. The error shows the method and a path with IDs masked as `*`. If the correction policy cannot be read, an otherwise eligible request returns 502.
None of these refusals reaches the upstream. `holdback status` counts forwarded and refused requests by path. A minor
release can change this list.

The routes under `/_holdback/` serve the `holdback` command and the status page and can change in a minor
release: use the commands instead.

### Free to change in a minor release

- The detector model and the rules: a minor release can replace a value that an earlier one kept, or keep one
  that it replaced.
- The status page, and the workbench page with its `/api/` routes.
- New fields in `--json` output.
- What holdback restores or refuses, when a security fix needs it. The changelog names the change.
