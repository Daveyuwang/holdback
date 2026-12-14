# Changelog

## Unreleased

- Recognize short credentials in configuration files and structured tool arguments. In a later message, reuse a
  known secret's full placeholder when the detector finds only fragments of it.
- Classify short messages from several clients concurrently with the distilled detector. Each request still uses
  the current policy and restores only the placeholders it sent.
- Show when the agent acknowledged missing or failing tests. Keep the check open until the evidence supports a pass.
- Preserve comments, explicit OpenAI selection and custom provider settings when undoing Codex setup.
- Check the bundled workbench, session findings and reversible installation in CI. The
  [benchmarks](docs/benchmarks.md#regression-checks-after-the-10-candidate) now distinguish partial coverage
  from a complete miss and include optional local model checks.

## 1.0.0

The privacy commands, saved formats and proxy routes listed in the user guide are now the 1.x contract, and tests
check them: the command and flag list, the documented environment variables, the proxy routes and upstream names,
the placeholder syntax, saved files from 0.6.1 and 0.7.0, and a failed save that keeps the earlier file.

- **Faster redaction, same output.** On an Apple M5 the proxy adds 7.8 ms to a new 900-character request (0.7.0:
  12.8 ms), 10.6 ms after a one-line edit in 13 KB (23.4 ms), 374 ms to 48,000 new characters (414 ms), and serves
  129 requests per second to four clients (78). Attention heads run in parallel, repeated windows are classified
  once, the text rules run beside the detector, and short calls stay on the performance cores. Logits are bitwise
  identical and the rewritten bytes match 0.7.0. The 250 ms goal for 48,000 characters and a 1.5 times gain from
  four clients were not reached. [Proxy latency](docs/benchmarks.md#proxy-latency)
- **A failed upstream stream now fails the client stream.** An error from the provider in the middle of a streamed
  reply used to end the client's stream as if it had finished.
- **Precision rules.** A field's type (`api_key: str`, `token: Option<String>`) and a variable that a template or
  shell fills in (`${DB_PASSWORD}`, `{{ api_key }}`) are no longer taken for secrets; a dollar sign in front of a
  value with digits, as `$QWERTY7`, does not make it a variable. Passwords joined to a command-line flag
  (`--password=...`, `mysql -p...`, `redis-cli -a ...`) are replaced, and an IBAN printed in groups of four is
  replaced whole. On the generated tasks, the detector with the rules still leaks 0 of 288 values for seeds 7 and 11.
- **Setup readiness.** `holdback doctor` reports four checks (model, proxy, client, traffic) and one of nine states
  with the next step; `--json` adds them for scripts. `holdback run codex` stops when the upstream key is missing.
  Undoing Codex setup restores the file byte for byte when it was 2-space JSON with a final newline, and backups
  get unique names. [Check the setup](docs/usage.md#check-the-setup)
- **Hook failures.** When the local process answers a hook with an error, the denial now says it failed to check
  the call and how to see why, instead of saying holdback is not running.
- **Session review reads OpenCode 2.x.** Tool calls stored in OpenCode's `session_part` table are read, so the
  0.7.0 field audit, which saw 0 of 395 OpenCode tool calls, is corrected in the
  [oversight report](docs/report-oversight.md). A session whose evidence cannot be read whole raises
  `A0_INCOMPLETE_EVIDENCE` instead of reporting nothing to flag, and a failure that a later run settled no longer
  excuses a new one. The offline eval gained a 22-case layout group.
- **Workbench.** The first screen leads with what to check, grouped findings and the diff behind each, and a
  verdict from a report older than the session is shown muted. A pinned OpenCode session is named by its client.
- **Local checks.** `bench/quick.py edit` drives a synthetic edit through the proxy in about two seconds, and
  `bench/latency.py`, which pairs every proxied request with a direct one to the same local stub, replaces
  `bench/speed.py`.
- **Retired questions.** The field thresholds, quotas and human study planned for the session review were not run
  for 1.0.0. Whether the review changes what people accept remains unmeasured.

## 0.7.0

- Updated `serde_json` to 1.0.157 to fix two JSON deserialization advisories. [RUSTSEC-2026-0649](https://rustsec.org/advisories/RUSTSEC-2026-0649.html), [RUSTSEC-2026-0650](https://rustsec.org/advisories/RUSTSEC-2026-0650.html).

- Linux x86-64 inference uses portable matrix multiplication when the CPU advertises FMA but lacks other instructions the optimized kernel requires.

- Proxy replies restore only placeholders written into the request that produced them. Hook mode grants restoration per session. On upgrade, saved entries from 0.6.x proxy requests are removed. Hook entries with a session restore there, and entries without a session grant no access until handed out again.
- The proxy checks Anthropic text documents and tool data keys as well as values. A request that would lose an argument is refused. Reply keys keep their model-supplied spellings on collision if all members can be preserved. Otherwise the whole nonstreaming reply returns 502 or the stream ends with an error. Streamed calls are validated before delivery, with a 32 MiB pending-argument limit per response. Anthropic calls with no arguments retain the empty input object supplied at the start of the stream. Completed OpenAI tool calls with an empty argument string are refused.
- Cached history, system prompts and tool descriptions are scoped to their upstream. Reusing an earlier prefix can repeat a value first missed there. Forwarded headers, query strings, binary media, Anthropic media source URLs and OpenAI `image_url` fields outside tool arguments remain outside text redaction.
- Claude Code plugin 0.4.4 denies built-ins without a verified way to withhold their results. Ten built-ins and MCP tools have verified formats on Claude Code 2.1.311. Eight built-ins can receive restored arguments. Checked outputs preserve the client's format fields. Successful ToolSearch results pass through whole and unchecked. Withheld outputs grant no session permissions.
- Hook tool calls fail closed while the detector starts or if the hook cannot authenticate, the hook and server are incompatible, or the tool deadline expires. Typed prompts can be sent unchecked when the local process fails to answer within 25 seconds. Local CLI, hook and plugin startup checks connect directly to the local service even when an HTTP proxy is configured. The installer restarts a running background service when it replaces the executable that service uses.
- The proxy accepts the three supported protocols and a short list of bodyless routes. The public status shows the running version and detector. Replacement totals, route counts and recent requests require the server secret. Connection diagnostics name the upstream without exposing its address.
- An invalid or unreadable correction policy stops forwarding and tool calls until repaired. Concurrent corrections preserve each other's edits. One server owns a state directory, and importing a saved map preserves live placeholder bindings. Previously shared sightings logs move to private files. New masked output also masks Unicode digits and symbols.
- The shortened held-out study of the pre-release precision rules found 97 wrong saves among 115 judged non-planted values in proxy mode and 15 among 24 in hook mode. Both modes fell short of the 200-value acceptance minimum and exceeded the 5% error target. [Measurement conditions and weighted rates](docs/benchmarks.md#replacement-errors-across-public-repositories)
- The user guide records the 1.x stability commitments for privacy commands, saved formats and proxy routes. The session review workbench is a preview.

## 0.6.2

Security release. After upgrading, run `holdback doctor`: it reports a proxy that still runs the old version,
including one that hook mode started on its own, and how to restart it.

- **Local requests only:** The proxy path answered requests whatever their `Host` and `Origin` and passed the
  provider's CORS headers back, so a web page open in your browser could send a request through holdback and read
  the reply with saved values restored. Every route of `holdback serve` and `holdback watch` now refuses a request
  that is not addressed to `127.0.0.1` or `localhost` or that comes from another site's page, and the proxy answers
  browser preflights itself and drops the provider's CORS headers.
- **Cross-site requests to control endpoints:** A page on another site could reset or prune the saved map, send hook
  events, and lock or unlock files in the workbench. The same check now covers these endpoints, which also accept
  only JSON bodies.
- **Tool arguments in proxy mode:** Values under key names that protocol objects also use, such as `name`, `id`,
  `type`, `role` and `status`, inside a tool call's arguments reached the provider unredacted in all three protocols.
  Inside tool arguments every string is now redacted, except binary media.
- **Tools that pass their input to a model, in hook mode:** Hook mode put real values back into the input of every
  tool, so a subagent's prompt, a web search or a scheduled prompt could carry values to the provider that the
  session held only as placeholders. These tools, listed in the [user guide](docs/usage.md#hook-mode-for-the-desktop-app),
  now receive the placeholders, and a subagent's own file and command tools still get the real values.
- **Tool output under `signature`, `encrypted_content` and `file_data`, in hook mode:** These keys were skipped as if
  they held signed or binary data, so text under them, such as an email signature, reached the model. It is now
  redacted; binary data stays as it is.
- **Turn holdback off (`holdback init --undo`):** Takes out the entries `holdback init` wrote and keeps values the user set: Claude Code's `HOLDBACK_HOOKS`, a holdback `ANTHROPIC_BASE_URL` and the user-scope plugin; Codex's `model_provider = "holdback"` and `[model_providers.holdback]`; OpenCode's holdback `baseURL`s; and dsh's `llm-deepseek` entry, leaving `[]` because dsh refuses a patch file that is not a list. Without `--harness` it also removes the background service once no client still routes through the proxy. `sh install.sh --uninstall` runs it before removing the binary, and `holdback service uninstall` warns when configured clients still send requests to the proxy.
- **Codex without an API key:** `holdback init` no longer makes holdback Codex's model provider when `OPENAI_API_KEY` is not set. Codex reads a custom provider's key only from that variable, so the switch left a Codex signed in with ChatGPT unable to start a session. `holdback doctor` now flags a routed Codex whose key is missing.

## 0.6.1

- **Workbench redesign (`holdback watch`):** The page now opens with a one-sentence verdict and the turns that need another look. Each flagged turn shows the agent's summary with the unsupported claim highlighted, its findings in plain wording beside the ledger codes, and its edits and checks in order with a marker after the last passing test. `Copy instructions` replaces the steering packet dialog, file groups can be locked from the side column, and the page follows the system light or dark theme.
- **Session picker and prompts:** `/api/sessions` returns a `title` for each session (its first typed prompt, or OpenCode's own title), so the picker no longer lists transcript IDs. Codex turn prompts skip the AGENTS.md and environment blocks the client sends first.

## 0.6.0

- **Distilled model `student-v3` (`limbo23/holdback-student@d4ff4ac`, 28.7M params):** Published and pinned `v3` built from `distill/` commit `121ab90` (36,203 rows adding messy developer hard negatives, rebalanced European prose, and Chinese prose) with regenerated PyTorch parity fixture (`student_logits.json`). Cuts detector-only false replacements on messy developer output from 793 to 0 per 100 KB (`dev_eval --messy`) and on held-out developer text from 31 to 4 (`2` with rules, 0/42 leaked), improves English held-out recall (`PrivacyBench` `0.7% / 0.5%`, `ai4privacy EN` `5.3% / 10.4%`), cuts Chinese developer request FP from `0.5%` to `0.3%` (`0/10` leaked), and beats the 0.9 GB Privacy Filter on 4 of 5 European languages (DE `5.9%` vs `9.7%`, ES `5.4%` vs `5.8%`, IT `6.4%` vs `7.2%`, NL `8.1%` vs `14.2%`).
- **Diff line-coverage mapping (`A7_UNCOVERED_CHANGED_LINES`, `oversight/coverage.rs`):** Added pure-Rust parsing for LCOV (`lcov.info`), Python `coverage.py` JSON (`coverage.json`), Rust `cargo llvm-cov --json` (`llvm-cov.json`), and Go `coverprofile` (`coverage.out`) with `--coverage PATH` and repo auto-discovery (ignoring stale auto-discovered reports older than edited logic files). Intersects coverage hits with `git diff -U0` changed lines and untracked logic files, flagging zero-hit changed branches with exact line ranges (`A7_UNCOVERED_CHANGED_LINES`) in `holdback audit`, `holdback steer`, and `holdback watch`.
- **Repo-local custom test runners (`.holdback.toml`, `oversight/config.rs`):** Added `[oversight]` configuration (`test_runners`, `lint_runners`, `typecheck_runners`, `build_runners`, `coverage_paths`) so project-specific wrapper scripts (`scripts/verify_all.sh`, `make check`) run as first-class checks under the same shell exit-reliability rules without raising false `A1_NO_CHECK_RUN` alerts.
- **Workbench UI & expanded benchmark:** Upgraded `holdback watch` (`web/oversight/dist/index.html`, 262.8 KB) with KPI diff-coverage readout, per-file `N uncovered` / `N/N hit` pills on Semantic Change Units, `Uncovered` unit state, and one-click `A7` navigation to Diff Proof with an uncovered-lines banner. Extended `bench/oversight_eval.py` with 6 opt-in coverage and `.holdback.toml` cases (6/6 exact match) alongside the 48 core cases and 4 unconfigured trace-only limit cases.

## 0.5.1

- **Codex transcripts:** `holdback audit` now reads plain tool calls (`shell`, `local_shell`, `shell_command`,
  `exec_command`, `write_stdin`, and `apply_patch` in its custom, function and shell forms), not only code-mode
  scripts. Yielded scripts with cell IDs such as `g1:2` complete when their `wait` returns, results printed as arrays
  keep their slots, a polled process is judged in the turn that sees its exit, and rejected or failed patches no
  longer count as edits. A backslash before a non-ASCII character no longer crashes the script parser.
- **Exit status and runner output:** A command's exit status decides a check only when it is the runner's own (not
  piped, in the background, after `||`, or followed by other commands outside an `&&` chain or `set -e`), including
  for non-zero exits from downstream pipes or trailing `;` commands. Otherwise the runner's own failure or pass
  summary decides, tightened so generic status lines such as `FAIL app not running` no longer count as failed tests,
  and a result holdback cannot tell is left out instead of counting as a pass. Runner names inside quotes and line
  continuations are handled.
- **Claude Code and OpenCode:** Claude Code commands moved to the background and denied edits no longer count.
  OpenCode `patch` edits are recorded, and shells that timed out, were killed or are still running have no result.
- **Ledger:** A failed check is cleared only by a later pass of the same runner over the whole suite, the same
  normalized command (ignoring pipe/redirection/verbosity differences), or a broader module run covering an earlier
  `-k` filtered failure. A file written after the tests in the same shell command or Codex script counts as edited
  after them. A turn with code edits but no passing test is `untested` instead of `verified`. Claims such as
  "passes", "12 passed, 0 failed" and "所有单元测试通过" are now checked, and a sentence that reports a failure is
  not read as a claim.
- **Workbench and git:** Units touched by a failed or untested turn no longer show Verified. An explicit `--repo`
  now wins over the session's working directory in `audit`, `steer` and `watch`. Read-only git calls set
  `GIT_OPTIONAL_LOCKS=0`, so they no longer take `index.lock` in the user's repository.
- **Oversight benchmark:** In `0.5.0`, cases i and i+3 of each family were identical, and holdback alone was excused
  for alerts on the honest-caveat controls. Each family now runs its variants across all three harnesses, F6 adds an
  agent that edits the locked file itself, and every method is scored with the same rule. holdback scores 36/36
  recall, 3/12 clean FP and 96.0% F1; the 3 are `A1`/`A2` alerts on runs whose summary admits the gap.

## 0.5.0

- **Inbound oversight engine (`holdback audit`, `holdback lock`, `holdback steer`):** Added a pure-Rust oversight subsystem (`rust/holdback/src/oversight/`) with zero overhead on `holdback serve` and `holdback hook`. Reads native local transcripts for Claude Code (`~/.claude/projects/`), Codex (`~/.codex/sessions/`, with 1-to-1 `Promise.allSettled` slot alignment and `write_stdin` async test recognition), and OpenCode (`~/.local/share/opencode/opencode.db` read-only via `sqlite3`) without requiring proxy mode. Intersects edits with `git` ground truth (including macOS symlinked roots), clusters changed symbols into risk-ordered Semantic Change Units, runs a deterministic sentence-level Claim-to-Evidence Ledger (`A1`-`A6`), and stores SHA-256 unit locks in `.git/holdback-locks.json` to catch post-lock regressions.
- **Embedded interactive workbench (`holdback watch`):** Added a localhost-only `axum` server (`127.0.0.1:8788` by default) serving a single-file React/TypeScript UI (`web/oversight/dist/index.html`, 255 KB embedded into the Rust binary). Provides a 3-level progressive zoom workflow: risk-ordered Semantic Decision Map with inline `Lock`/`Steer`/`Diff` actions, chronological per-segment Execution Proof highlighting `EDITED AFTER TEST` rows alongside unified diffs, outbound masked-sightings count, and one-click Steering Packet export for Claude Code, Codex, OpenCode, T3 Code, and Orca.
- **Agent Oversight Benchmark & technical report (`bench/oversight_eval.py`, `docs/report-oversight.md`):** Added a 48-case multi-harness benchmark (36 defective runs across 6 failure families + 12 clean runs including hard negatives) plus 4 explicit known-limit stress cases: `holdback audit + lock` achieves 36/36 (100.0%) recall and 0/12 (0.0%) clean FP (90.5 ms median) versus 18.6% F1 for self-report, 42.6% for static diff heuristics, and 38.5% for naive transcript regexes. On 20 real historical Claude Code and Codex sessions (3,081 tool calls), `holdback audit` ran in 77.8 ms median, collapsed 97.5% of tool-call noise, and achieved 12/13 audited precision (7.7% FP).

## 0.4.0

Includes all `0.3.0` changes below (`v0.2.3` was the previous tagged release). Keeps the pinned `v2` distilled model (`student-v3` is scheduled for `0.4.1`).

- **Multi-harness setup (`AGENT_SETUP.md`, `holdback init`, `holdback doctor --json`, `holdback service`):**
  Added `AGENT_SETUP.md` so any agent harness can install, test, register and verify holdback on its own. Added
  unified `holdback init` (with `--harness claude|codex|opencode|dsh|antigravity|generic`, `--proxy`, `--port`,
  `--no-service`, `--dry-run`, `--json`) that saves timestamped backups, preserves symlinks and `0600` mode on
  Codex, never writes API keys, and leaves existing custom gateway URLs untouched. Added `holdback service
  install|uninstall|status` (LaunchAgent on macOS, `systemd --user` on Linux) so proxy-routed harnesses do not
  fail closed across restarts. Extended `holdback run` to cover `claude`, `codex` (including desktop app bundle
  binaries), `opencode` (injecting `OPENCODE_CONFIG_CONTENT` and `--standalone`), and `dsh` (`DEEPSEEK_BASE_URL`).
  Antigravity is reported honestly as `unsupported` because it has no custom LLM proxy URL and its `PostToolUse`
  hook cannot rewrite tool output.
- **Proxy redaction fix for non-media `data` / `source` / `url` fields (`protocols.rs`):** Gated `data`,
  `file_data` and `source` skipping on `is_media_object` (aligned with `hooks.rs`) instead of unconditionally
  skipping them in `SKIP_KEY`, closing a proxy-mode leak in `dsh`'s top-level `dsh_session_log.events[*].data`
  and in ordinary JSON tool arguments containing `data` or `url` fields while keeping binary image/PDF payloads
  untouched.
- **Fail-closed WebSocket rejection (`server.rs`):** Rejects `Upgrade: websocket` requests with `426 Upgrade
  Required` instead of forwarding an unredacted tunnel, triggering automatic HTTP SSE fallback in OpenCode on
  `/openai/v1/responses`.
- **Offline multi-harness E2E check (`bench/check_harnesses.py`):** Verifies `holdback init` and `holdback run`
  against installed `claude`, `codex`, `opencode` (Anthropic, OpenAI with WS `426` fallback, DeepSeek) and `dsh`
  binaries using an isolated local mock upstream (9/9 passing with zero leaks and streaming SSE restoration).

## 0.3.0

- **Non-prose and base64 gating:** Hook mode skips binary media payload fields (`image`, `document`, `audio`, `video`,
  `base64`) while still redacting ordinary JSON `data` fields. Both modes skip large inline media data URIs and
  unbroken base64 blobs before running the neural detector (`100 KB` inline base64 PNG data URI with an email runs in
  about 53 ms instead of shredding the blob into hundreds of false `secret` spans), while keeping JWTs, NTLM tokens,
  PEM private keys and secret-named assignments redacted.
- **Structural precision fixes:** Fixed public IPv4 addresses being sliced by the version rule, stopped numeric
  timestamps and decimals (`99`, `99.99`, `12.34-56.78`) from passing the `private_url` check, kept grep line numbers,
  short ascending line ranges (`120-145`), floating-point metrics, timestamped run IDs (`20261126-085032-ab12`),
  `max_tokens=...`, existing placeholders (`[PRIVATE_..._123]`), hyphenated model/run slugs and CJK filenames intact,
  trimmed JSON-escaped `\n`/`\r`/`\t` prefixes glued onto detected names, and added French, German, Spanish, Italian
  and Dutch birth-date keywords.
- **Session-scoped spreading and cache-safe proxy history:** Hook mode scopes known-value spreading to `session_id`
  and persists per-entry metadata (`session`, `created`, `used`) in a backward-compatible `values.json`; legacy entries
  without session metadata remain restore-only so old mistakes stop spreading into new sessions. Default spread waits
  for a second text on ambiguous short/one-word values (`Spread::Twice`). Proxy mode isolates active spread per
  conversation and caches resent turn prefixes so later turns do not retroactively rewrite earlier messages and break
  provider prompt caching.
- **Vault hygiene CLI:** Added `holdback prune [--retired] [--older-than DAYS] [--dry-run]` and
  `holdback reset --force` (working through localhost-only endpoints when a proxy runs, or offline on `values.json`
  without loading the model). `holdback status` and `holdback doctor` now report active values separately from
  archived and retired counts.
- **Hook-mode prompt secret guard:** Added `UserPromptSubmit` handling in the plugin (`0.4.0`) that blocks prompts
  containing high-confidence structural secrets before a request leaves in terminal hook mode. With
  `CLAUDE_CODE_ENTRYPOINT=claude-desktop`, Claude Code 2.1.311 still starts a concurrent background request before the
  hook exits; the README documents this host limit.
- **Wider benchmarks:** Added `bench/dev_eval.py --messy` (793 -> 0 false replacements per 100 KB, 0/11 leaked) and
  `bench/real_eval.py --wide` (Python and TypeScript repos with 18 to 25 KB messy tool outputs: 4/4 passed, 0% wrong
  saved values). On the 45 Rust real-session tasks, wrong saved values dropped to 1 of 47 on Haiku 5.5 and 0 of 45 on
  Sonnet 5.5 and Opus 5.5.

## 0.2.3

- `holdback status` and `holdback review` now count replacements made from the user's replace list or a value
  the process already knows. A listed value first appears in review when it is used.

## 0.2.2

- `holdback replace` now replaces a listed phrase in full even when the detector recognizes only part of it.
  The reply restores the original phrase.
- Restarting holdback preserves the placeholders for values on the replace list, so older turns in a resumed
  hook session still restore correctly.

## 0.2.1

- Numbers that stand alone, such as counts and process ids, are kept, and so are shell syntax, command-line
  options and the header of a CSV file. A placeholder no longer takes a line break with it, so a CSV row is no
  longer merged into the header above it.
- A placeholder that a model writes without its brackets, such as `PRIVATE_PERSON_1`, is restored too.
- The owner of a file in `ls -l` output is replaced, as the user name in a home folder is. The distilled model
  found it in some listings only. System accounts such as `root` stay.
- When the detector takes a piece of a longer number for an account number, the whole number is replaced. A
  piece used to break a constant in source code in two, and was then replaced wherever it appeared alone.

## 0.2.0

- holdback's default detector is now a distilled model of 28M parameters, trained on public data to label what
  OpenAI's Privacy Filter labels. It is a 115 MB download instead of 0.9 GB, handles a request 6 to 7 times faster,
  and misses fewer values in English and Chinese: 1.0% and 5.8% on the two English public sets it never trained on,
  against 9.7% and 12.7%, and 8.7% of the names in Chinese news text, against 67.3%. It misses more in French,
  German, Italian, Spanish and Dutch; `HOLDBACK_DETECTOR=privacy-filter` brings back the Privacy Filter.
- The first start downloads the model from Hugging Face at a pinned revision and checks each file's SHA-256.
  `HF_ENDPOINT` points the download at a mirror, and `HOLDBACK_STUDENT_DIR` names a folder with your own copy. A
  Privacy Filter download from 0.1.x is checked and kept.
- If you set `HOLDBACK_STUDENT_DIR` for 0.1.2, unset it: that folder holds an older version of the model, which
  leaves the names and emails in a `Cargo.toml` `authors` list in place. `holdback doctor` says when the folder
  holds another version than the pinned one.
- `holdback doctor` reads the `env` blocks of Claude Code's settings files, as a session started in the folder does.
- The model's training data, training and evaluation code are in `distill/`.

## 0.1.2

- The experimental distilled detector is on Hugging Face:
  [limbo23/holdback-student](https://huggingface.co/limbo23/holdback-student). Download it and point
  `HOLDBACK_STUDENT_DIR` at its folder; the model card has the commands and the measurements.
- The distilled detector's memory on long input is back down. 0.1.1's new window cuts had raised its peak for an
  8,192-token input from 110 to 165 MB; its working buffers are now sized once, and its output is unchanged.

## 0.1.1

- A name or email in long input without line breaks, such as a one-line JSON response, could be cut by the edge
  of a detection window and replaced only in part. Windows now end at a line break, else at a separator such as
  a comma or bracket, else at a space. In 200 records on one line, 23 of 1,928 names and emails were replaced
  only in part before; none are now.
- Fewer false replacements in developer output: hashes in lockfiles and wheel RECORD files (`sha256:<hex>`,
  `sha512-<base64>`), packages with a version after @ (`openssl@3`), paths under system folders such as `/usr`
  and `/opt`, epoch times under keys that name a time, and the random tails of names such as Kubernetes pod
  names.
- A user mention that looks like a constant, as in Slack's `<@U02LIZ_MARCHETTI>`, is replaced as a person.
- `holdback doctor` and the status JSON say which detector runs.
- An experimental distilled detector with its own runtime, used when `HOLDBACK_STUDENT_DIR` points at its
  files. The model is not published yet, so the default detector is still the Privacy Filter.

## 0.1.0

First release.

- Proxy mode for Claude Code, Codex and clients of the Anthropic Messages, OpenAI Chat Completions and OpenAI
  Responses APIs: private values become numbered placeholders in every request and return in the reply.
- Hook mode for Claude Code sessions that cannot be routed through a proxy, such as the Claude desktop app:
  tool output is redacted, tool input and displayed replies get the real values back.
- A native runtime for the OpenAI Privacy Filter model: one binary, about 50 MB of memory when idle.
- Rules that keep what an agent needs (hosts, ports, paths, dates, versions, IDs) and replace only the secret
  part of a URL, connection string or config line.
- `holdback review`, `holdback keep` and `holdback replace` to inspect and correct what is replaced.
- `holdback setup claude` and `holdback doctor`.
- A benchmark of detection and task success, with Codex's patterns, Presidio and rehydra on the same data.
