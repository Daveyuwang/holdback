# holdback agent guide

holdback shows what a coding agent left open and keeps private data on the computer. The workbench reads agent
transcripts, Git changes and test evidence. The proxy redacts requests and restores values in replies.

## Project rules

- Keep milestone plans, internal review notes and outreach drafts in ignored local files.
- Keep each commit message to one line and fewer than eight words. A one-word message such as `update` is fine.
- Keep the English and Simplified Chinese READMEs in sync. Lead with what holdback does, a runnable first example
  and a real product demo. Use descriptive headings and link badges to the release, check or license they represent.
- Everything that a user has to know is in the guide, in [English](docs/en) and [Chinese](docs/zh), one page for each
  subject with the same headings in both. The documentation site shows it, together with the benchmarks, the reports,
  the security page and the changelog. Keep full result tables, measurement conditions and reproduction commands in the
  [benchmarks](docs/benchmarks.md) and technical reports. Update the corresponding Chinese page when editing a
  bilingual one.
- Use the [changelog](CHANGELOG.md) for release history, [model pins](rust/holdback/src/models.rs) for the shipped
  detector and the [privacy](docs/report.md) and [oversight](docs/report-oversight.md) reports for measured results.

## Layout

| Path | Contents |
| --- | --- |
| `rust/holdback/src/main.rs` | CLI: `serve`, `run claude\|codex\|opencode\|dsh`, `init`, `setup`, `service`, `doctor`, `status`, `review`, `keep`, `replace`, `prune`, `reset`, `next`, `board`, `demo`, `audit`, `watch`, `lock`, `steer`, `hook`, `spans <json>`. Without a command it opens the workbench |
| `rust/holdback/src/oversight/` | Session review. `trace.rs` reads Claude Code, Codex and OpenCode transcripts, `checks.rs` recognizes the checks in a shell command, `outcome.rs` tells how each of them ended, `writes.rs` which files a command changes, `git.rs` and `coverage.rs` read the repository, `config.rs` reads `.holdback.toml` |
| `oversight/open.rs`, `board.rs`, `picture.rs` | What is still open, the steps of a long task, and the rows that the page draws. The page, `next`, `audit --fail-on-issues` and the PR text share the list from `open.rs` |
| `oversight/desk.rs`, `mail.rs`, `watch.rs`, `guard.rs` | The sessions of a project, messages on their way to an agent, the workbench server, and the values and switches on the page about private data |
| `oversight/live.rs`, `around.rs` | What Claude Code notes about the sessions that are open, and all projects of this computer in a few words: who works, who waits for the user, how much is open |
| `oversight/scribe.rs`, `example.rs` | Writes transcripts for tests and for the made-up project of `holdback demo` |
| `oversight/ledger.rs`, `steer.rs` | The finding codes `A0` to `A7` of `holdback audit`, and locks |
| `rust/holdback/tests/failed.rs` | What a failed Bash command printed, from the line that the plugin puts before each command to the file that Claude Code reads |
| `rust/holdback/tests/next.rs` | The built program and the plugin's scripts with a pretend client |
| `rust/holdback/src/odd.rs` | Test-only: texts with characters of several bytes. `any_text_comes_back_as_it_was` and `any_session_can_be_drawn` send thousands of them through the rules, the vault and the page |
| `web/oversight/` | The workbench page in React and TypeScript, embedded as one file (`dist/index.html`). `src/motion.ts` and `styles.css` show what just changed, within 0.3 s. `src/logo.tsx` draws the logo; `docs/logo.svg` and `docs/logo-dark.svg` are the same shapes. `tests/` drives it in Chrome, and `record.mjs` makes the pictures in `docs/` |
| `rust/holdback/src/models.rs` | The two detectors' models: pinned revisions and SHA-256 sums, the choice by `HOLDBACK_DETECTOR`, the download and the cache's revision marker |
| `rust/holdback/src/native.rs` | The Privacy Filter runtime: memory-mapped q4 weights, Accelerate on macOS, `gemm` elsewhere |
| `rust/holdback/src/detect.rs` | The Privacy Filter's tokenizing, 128-token windows that end at a line break, separator or space where they can, Viterbi decoding into spans; `Detector` is either detector |
| `rust/holdback/src/student.rs`, `pieces.rs` | The distilled model, the default detector: a 6-layer BERT encoder run from its memory-mapped safetensors file, 254-token windows, short ones together, BIO labels into spans, each word judged as a whole. `pieces.rs` holds its vocabulary in 1 MB and cuts words into pieces as the `tokenizers` crate does |
| `rust/holdback/src/precision.rs` | Rules that keep hosts, ports, paths, dates and IDs and replace only the secret part |
| `rust/holdback/src/credentials.rs` | Rules that find credentials by the place where they are written, and tell names, types and stand-ins in code from values. `testdata/secret_forms.json` has the ways to write one |
| `rust/holdback/src/vault.rs` | Placeholder assignment, the known-values pass, the user's keep and replace lists, restore, the saved map for hook mode |
| `rust/holdback/src/hooks.rs` | Hook mode: Claude Code hook events in, hook answers out |
| `rust/holdback/src/service.rs` | Background proxy service (`holdback service install\|uninstall\|status`): LaunchAgent on macOS, `systemd --user` on Linux |
| `rust/holdback/src/upgrade.rs` | What an upgrade does to a proxy that keeps running: where the program lies through upgrades, and how a new one takes over once nobody has needed the proxy for an hour |
| `rust/holdback/src/setup.rs` | Multi-harness `holdback init`, `holdback setup`, and `holdback doctor [--json]` across Claude Code, Codex, OpenCode, `dsh`, Antigravity (unsupported), and generic |
| `install.sh`, `.github/workflows/release.yml` | The install script; the tag-triggered build, clean-machine check and draft release, whose notes are the section of the version in `CHANGELOG.md` |
| `rust/holdback/src/protocols.rs` | Anthropic Messages, OpenAI Chat Completions and Responses payload walking |
| `rust/holdback/src/server.rs` | axum proxy, streaming rewrite, status page at `/_holdback` |
| `plugins/claude-code` | Claude Code plugin: starts the proxy, runs hook mode, shows holdback each request before Claude Code sends it (`hooks/module.ts`), carries messages from the workbench (`hooks/next.sh`), and adds `/holdback:status`, `/holdback:next` and `/holdback:board` |
| `docs/en`, `docs/zh` | The guide. `contract::the_guide_matches_the_program` compares its commands, flags and variables with the program |
| `website` | The [documentation site](https://daveyuwang.github.io/holdback/), built by `build.py`. A new page needs a place in its `GROUPS`. `demo.mjs` records `holdback demo`, and `demo.js` plays the record on the start page. CI publishes the site from `main` |
| `bench` | Benchmarks and checks that need no provider key. They call the `holdback` binary. `latency.py` times the proxy and the hooks and `speed.mjs` the workbench; CI runs both beside the last release. `scorecard.py` measures two programs with all of them and writes the tables of the benchmarks page. `credential_eval.py` writes made-up secrets in all these ways and draws lines of public code that hold none. `review_eval.py` plays stories whose open items are known, with real shell commands and the recorded output in `tool_output.json`, and `sessions.py` writes them as each client does |
| `bench/manual` | Checks that call a model or need a signed-in client. Run them when the detector, a rule or a client changes |
| `distill` | The distilled student's training data from pinned public sources, its training, and test sets beyond the benchmarks; see `distill/README.md` |

The redaction rules exist only in Rust. The bench scripts get detector and rule output from `holdback spans`.

## Build and test

```bash
cd rust/holdback
cargo clippy --release --all-targets -- -D warnings
cargo build --release
cargo test --release
```

The tests run both detectors, so download both once: `holdback serve` fetches the distilled model (about 115 MB)
to `~/.cache/holdback/holdback-student`, and `HOLDBACK_DETECTOR=privacy-filter holdback serve` the Privacy Filter
(about 0.9 GB) to `~/.cache/holdback/privacy-filter-q4`. The parity tests read these caches even when
`HOLDBACK_STUDENT_DIR` or `HOLDBACK_MODEL_DIR` is set, because their fixtures belong to the pinned files.
`models.rs` pins both models' revisions and SHA-256 sums; a new published model means new pins there and a new
fixture from `distill/fixture.py`. CI runs the same steps on
Linux for every pull request. The release workflow builds all four targets and checks macOS
and Linux on clean runners; it runs on a tag and on request, because macOS minutes cost more. Check macOS
locally before a normal push.

## Invariants

- **Fail closed.** If a request cannot be redacted, holdback does not send it.
- **Original values stay in memory.** They never appear on the status page, in `holdback status`, in logs or
  in error messages. Three exceptions: `holdback review` prints them in the user's terminal, the workbench shows one
  value while the user holds it down, and hook mode saves the placeholder map to a file only the user can read,
  because its placeholders stay in the conversation. Beside it, `sightings.log` records the shape of each new value
  and of the text around it, never the value. The endpoints that handle real values answer only requests addressed to
  `127.0.0.1` or `localhost`.
- **Hook mode fails closed.** Claude Code sends no request that holdback could not check, and runs no tool when
  `holdback hook` cannot answer. What tools return is replaced as well: the session keeps it, and not every Claude Code
  shows a plugin its requests. Where it does not, the user is told, and what reaches the model without a hook holds no
  restored value.
- **The user decides what to type.** Hook mode sends it as it was typed, but for keys, passwords, the numbers of cards, bank
  accounts and identity documents, and the replace list. What a client marks as pasted, and the prompt of a program, is checked
  like a file.
- **A value from this computer stays on it.** In hook mode a tool that works elsewhere, such as one of an MCP server, gets the
  value of a placeholder only if the user or that same server gave it to the session.
- **Withheld output fits the tool's format.** Claude Code drops a replacement that does not and sends the original. So each
  fixed text in `withheld.tsv` is checked with the real client, and a tool without one ends the turn when its result cannot
  be checked.
- **The workbench speaks only for the user.** It sends the text in the box when the user presses, and only to the session
  on the page. It never accepts a suggestion, approves a permission or answers a question by itself. When a
  message does not arrive, the page says so.
- **One list of what is open.** All judgement is in Rust, and the page only draws. What holdback cannot tell, it shows as
  unknown or asks about.
- **A bug stays where it is.** It stops one request or one session, never the others. The log names the place in the
  source and never the text at hand, so no panic message goes to a log or an answer.
- **Stable placeholders.** A value keeps its placeholder for the life of the process, so resent history is
  byte-identical and prompt caching keeps working.
- **Thinking blocks pass through untouched.** Providers sign them.
- **Runtime parity.** `native::tests::matches_onnx_runtime` compares logits with ONNX Runtime's reference output
  in `src/testdata/logits.json`, and `student::tests::matches_pytorch` compares the distilled model's with
  PyTorch's in `src/testdata/student_logits.json`. A runtime change that fails them changes model output; do not
  loosen the tolerance to make them pass.
- **Tests use synthetic values.** No real names, emails or keys in code, tests or fixtures.

## Checking a change

Run the checks that cover what changed.

| Change | Checks |
| --- | --- |
| `native.rs`, `detect.rs` | `cargo test`; a runtime change must not move benchmark numbers, a change to the windows is checked like a rule change |
| `student.rs` | `cargo test --release`, then the benchmarks |
| `distill/` | Rebuild the data and train; then the benchmarks with `HOLDBACK_STUDENT_DIR` set to the new model (`bench/dev_eval.py --authors` among them) and `distill/heldout.py`, against the model card's numbers |
| `people()` or the crate lists in `bench/dev_eval.py` | They also decide the distilled model's training labels and the crates it leaves out: rebuild the data and look at the rows that changed |
| `precision.rs`, `credentials.rs` | `bench/credential_eval.py --check`, then `bench/detect_eval.py` (also `--seed 11`), `bench/public_eval.py` and `bench/dev_eval.py` (also `--held-out`), for the default detector and with `HOLDBACK_DETECTOR=privacy-filter` |
| A pattern of the rules | A search looks for a match only where a simpler pattern without look-around finds one. So begin with `\b` or with a character that the match takes and a group leaves out, not with a look-behind before an unbounded repeat, and give each look-ahead a limit. `cargo test --release a_search_by_places a_long_line` shows a pattern that misses something or takes time out of proportion |
| `vault.rs`, the known-values pass | `bench/public_eval.py --sequence`, which runs each set through one map in order |
| `protocols.rs`, `server.rs` | `bench/latency.py --bin OLD --bin NEW --check`, `bench/check_harnesses.py`, `bench/manual/check_proxy.py`, then `bench/manual/check_agents.py` with Claude Code, Codex, OpenCode and `dsh` |
| `setup.rs`, `service.rs` | `cargo test --release`, `bench/check_harnesses.py`, and clean-HOME `install.sh` + `init` + `doctor` verification (with `HOLDBACK_NO_SERVICE_CTL=1` and isolated port) |
| `oversight/`, `web/oversight/` | `(cd web/oversight && npm run build)` if the page changed, then `cargo clippy --release --all-targets -- -D warnings`, `cargo build --release`, `cargo test --release`, `(cd web/oversight && npm test)`, `uv run python bench/oversight_eval.py --check`, `uv run python bench/review_eval.py --check` and `node bench/speed.mjs --check`. When a command or its output is read differently, also try other seeds: `--seed 2`. A new shape of command goes into `FORMS` of `review_eval.py`. To compare with an earlier program, pass `--bin OLD --bin NEW`. `PAGE=dist/index.html npm test` tests a page that is not in the binary yet. When the page looks different, run `node record.mjs` in `web/oversight` |
| `docs/`, `website/`, a README | `cargo test --release the_guide_matches`, `uv run website/build.py`, which stops at a link that leads nowhere, and `node --test website/site.test.mjs`. `python3 -m http.server -d website/dist` shows the site |
| `hooks.rs`, `hook_failed` in `main.rs`, `hook.sh`, `module.ts`, `hooks.json`, `session_start.sh`, `withheld.tsv`, or a new version of Claude Code | `bench/check_hook_tools.py`, which needs `claude` but no account, then `bench/manual/check_hooks.py` and `bench/manual/real_eval.py`, on more than one model |
| `mail.rs`, `next.sh` | `cargo test --release --test next`. After a change of the client's hook format, also try it in a real session |
| A rule that changes what hook mode saves | `bench/manual/real_eval.py`: tasks passed with hook mode on and off, and the wrong share of saved values |
| A rule tuned for one case | Add the case to the test in `precision.rs`, which runs the real detector, and a text that must stay as it is to `src/testdata/unchanged.json`. A new task family in `bench/families.py` needs the task tables rerun on every model |

```bash
uv run python bench/detect_eval.py [--seed 11]
uv run python bench/public_eval.py
uv run python bench/manual/task_eval.py --runs 1          # calls model APIs
```

`check_hooks.py` needs a logged-in `claude` command and starts what it needs.
`check_proxy.py` and `check_agents.py` need a running proxy with `HOLDBACK_DUMP` set; each docstring has the
command. The bench scripts run the release binary, so run `cargo build --release` after a change; `cargo test` does not
rebuild it. Results go to `bench/results/`, which is ignored by git. holdback's spans are cached there per
detector and computed again when the texts, the release binary or the model file change. The rules were tuned on
the generated tasks, so the public sets are the held-out check: report both.

## Configuration

| Variable | Effect |
| --- | --- |
| `HOLDBACK_PORT` | Proxy port, default 8787 |
| `HOLDBACK_UPSTREAMS` | Extra upstreams, `name=https://host/base,other=...` |
| `HOLDBACK_KEY_ENV` | Variable that holds the upstream key for `run codex`, default `OPENAI_API_KEY` |
| `HOLDBACK_DETECTOR` | `distilled` (default) or `privacy-filter` |
| `HOLDBACK_STUDENT_DIR` | The distilled model's directory instead of the cache: `config.json`, `model.safetensors` (f32) and `tokenizer.json`. holdback only reads it and stops with an error when a file is missing. The published model is [limbo23/holdback-student](https://huggingface.co/limbo23/holdback-student); `distill/` trains it |
| `HOLDBACK_MODEL_DIR` | The Privacy Filter's directory instead of the cache, read the same way |
| `HF_ENDPOINT` | A Hugging Face mirror to download the models from |
| `HOLDBACK_DUMP` | Append each redacted upstream request to this file, for the checks |
| `HOLDBACK_HOOKS` | `1` switches hook mode on for sessions that are not routed through the proxy |
| `HOLDBACK_STATE_DIR` | Where hook mode saves its placeholder map, default `~/.local/state/holdback` |
| `HOLDBACK_CONFIG_DIR` | Where `holdback keep` and `holdback replace` store their lists, default `~/.config/holdback` |

## Code changes

- Delete superseded code instead of keeping it for reference.
