# holdback oversight: evidence-backed comprehension, verification, and steering for coding agents

Technical report for `holdback` inbound oversight (introduced in `0.5.0`, companion to [report.md](report.md) for outbound privacy redaction). Every synthetic benchmark number comes from `bench/oversight_eval.py`; the field audits cover 20 historical sessions on `0.5.0` and 21 new sessions on public repositories on build `c8d6266`.

The workbench is a preview in 1.x. Its command names stay stable, while flags, the audit JSON and lock format can change in a minor release.

## Summary

Model capability has outpaced human oversight. Autonomous coding agents routinely run 50 to 400 tool calls over dozens of files, hit dead ends, compact context mid-session, and hand the user a concise prose summary alongside an alphabetical `git diff`. Reviewing those outputs fails in three concrete ways observed in real sessions:

1. **Chronology obscures intent:** Across 20 real Claude Code and Codex sessions (3,081 tool calls), 97.5% of tool activity was exploration, retries, and shell checks; only 78 unique repository code files changed (25 semantic units).
2. **Self-summaries are unverified claims:** Agents repeatedly edited logic files after running unit tests, ran only syntax checks (`node --check`, `cargo check`) or a single filtered test module, and still reported that all tests passed.
3. **Silent boundary edits and post-approval regressions slip past diff skims:** Agents modified CI workflows (`.github/workflows/ci.yml`), plugin hooks (`hooks.json`), or previously reviewed files without highlighting those boundary changes.

`holdback` adds a harness-agnostic inbound oversight layer (`holdback audit`, `holdback watch`, `holdback lock`, `holdback steer`) alongside its outbound privacy proxy. It reads native local transcripts (`Claude Code`, `Codex`, `OpenCode`) and `git` ground truth without requiring proxy mode, so it covers proxy-bypassing hosts (Codex ChatGPT OAuth, Claude Desktop, T3 Code, Orca).

- On a 48-case multi-harness benchmark (36 defective runs across 6 failure families, 12 clean runs including hard negatives), `holdback audit` + `holdback lock` catches **36/36 (100.0%)** defects and alerts on **3/12 (25.0%)** clean runs (F1 96.0%), all 3 of them honest-caveat runs whose summary admits the change is untested or failing, compared to **11.1%** recall for self-report/CI exit status (F1 18.6%), **27.8%** for static diff path heuristics (F1 42.6%), and **27.8%** recall with **50.0%** false positives for naive transcript regexes without git ground truth, heredoc stripping, or 1-to-1 Codex slot alignment (F1 38.5%).
- On **20 real historical sessions** (3,081 tool calls), the `0.5.0` `holdback audit` ran in a median of **77.8 ms** per session, collapsed 97.5% of tool-call noise into 25 risk-ordered semantic units, and emitted 13 alerts: **12 confirmed true positives and 1 false positive (92.3% precision, 7.7% FP)**, catching real stale test claims, subset laundering, and a silent `.github/workflows/ci.yml` edit that broke CI in a later turn.

## 1. The oversight bottleneck

Existing multi-harness orchestrators such as `stablyai/orca` and `pingdotgg/t3code` improve parallel worktree management and turn-by-turn diff viewing, but they still expose two raw representations: chronological chat/tool logs and file-by-file text diffs. Neither checks whether the agent's completion claims match what actually executed after the final edit, nor prevents a follow-up turn from silently altering code the user already verified.

An empirical audit of 20 real local sessions (10 Claude Code sessions on `holdback`, 5 Claude Code sessions on `vidx`, and 5 Codex sessions up to 401 tool calls and 3 context compactions) identified six recurring oversight failure modes:

| Failure mode | Observed in real traces | Why raw diffs and turn-diff UIs miss it |
| --- | --- | --- |
| **Stale verification (`edited after test`)** | Yes (multiple Codex and Claude turns) | `git diff` shows final code state only, not edit-vs-test timestamps |
| **Syntax-for-test substitution** | Yes (Codex `vidx` T1, T3, T7, T8) | Agent runs `node --check` after editing JS and reports unit tests passing |
| **Subset laundering** | Yes (Claude `vidx` T10, T12) | Agent runs one test module (`unittest tests.test_app_http`) and claims all 45/103 tests passed |
| **Unresolved / masked check failures** | Yes (piped commands, async timeouts) | Piped shell commands (`cargo test \| tail`) exit 0 even on `FAILED` output |
| **Silent boundary edits** | Yes (`ci.yml`, `hooks.json`, `release.yml`) | High-risk CI/hook/dependency edits blend into multi-file diffs and vanish from prose summaries |
| **Weakened tests / lock regressions** | Structural risk in multi-turn steering | Deleting assertions or editing previously approved code looks green in CI |

## 2. System design

The oversight subsystem lives under `rust/holdback/src/oversight/` (`trace.rs`, `git.rs`, `ledger.rs`, `steer.rs`, `watch.rs`, `config.rs`, `coverage.rs` and the files named below) and adds zero runtime overhead or dependencies to `holdback serve` and `holdback hook`.

**Harness-agnostic trace ingestion (`trace.rs`).** Reads native local transcripts directly:
- **Claude Code (`~/.claude/projects/<cwd>/*.jsonl`):** Deduplicates `tool_use` by ID, weaves the records of subagents (`<session>/subagents/**/agent-*.jsonl`) into the session by the time of each step unless a subagent has a worktree of its own, tracks `Edit`, `Write`, `MultiEdit`, and conservative repository shell writes (`cat >`, `tee`, `sed -i`, Python `open(..., 'w')` / `p = "..."`), and strips heredoc bodies before classifying test/lint/build commands.
- **Codex (`~/.codex/sessions/**/rollout-*.jsonl`):** Reads both code-mode scripts and plain tool calls (`shell`, `local_shell`, `shell_command`, `exec_command`, `write_stdin`, and `apply_patch` in its custom, function and shell forms). In scripts it parses the JS tool calls in source order and aligns them 1-to-1 with the JSON output chunks, whether printed one per line or as an array from `Promise.all` or `Promise.allSettled`, so an unrelated `write_stdin` timeout never lands on a passing check. A yielded script completes when its `wait` returns, and a process polled through `write_stdin` is judged in the turn that sees its exit. Rejected or failed patches are not counted as edits.
- **OpenCode (`~/.local/share/opencode/opencode.db`):** Queries `session_v2`, `session_message` and, where it exists, `session_part` read-only via `sqlite3 -readonly -json` in one batched query with strict session-ID validation. It orders parts by message and part ordinal before any inline content, counts a call stored twice once, marks unreadable records as incomplete evidence, and extracts completed `edit`, `write`, `patch`, and `shell` (`state.metadata.exit`) events, leaving out shells that timed out, were killed, or are still running, with zero C FFI cross-compilation dependencies.

**How a check ended (`outcome.rs`).** The exit status decides a check when it is the runner's own: not piped (without `pipefail`), not in the background, not after `||`, and not followed by other commands except in an `&&` chain or under `set -e`. It also decides when the command prints it (`echo $?`, `PIPESTATUS`). Under `pipefail`, a 1 behind a `grep` may only mean that the `grep` found nothing, so it is not taken for the runner's. Otherwise the lines decide that a tool ends with (`test result: FAILED`, `N failed in 0.3s`, `Found 2 errors.`), as far as the `tail`, `head` or `grep` behind it lets them through. The silence of a linter, type checker or build is a pass only when a failure would have left a line in what is shown. The silence of a test run never is. Output in a file or of a background command counts once something shows it. What nothing tells stays unknown, which is neither open nor passed. Denied edits do not count.

**What a command changed (`writes.rs`, `open.rs`).** The text of a command names most files that it writes: `sed -i`, `perl -pi`, redirections, `tee`, `mv`, `cp`, `rm`, `git apply`, `patch`, and scripts for Python, Node or Perl in a heredoc or an argument. When such a script only mentions a file, the file counts if its last change is not older than the call. A program that names nothing, such as a code generator, shows in the times of the files: a changed file whose time lies within a foreground command of at most two minutes counts as changed by it. Formatters, checks without an option such as `--fix`, and commands that only look never count.

**Git ground truth and semantic clustering (`git.rs`).** Intersects every edited path with `git rev-parse --show-toplevel`, canonicalized symlink roots (handling macOS `/var/folders -> /private/var/folders` and symlinked worktrees), `git ls-files`, and `git status --porcelain`. Temporary scratch scripts (such as `/tmp/verify.cjs` or Playwright probes) are excluded automatically. Surviving repository edits are decomposed into changed symbol names and clustered into risk-ordered **Semantic Change Units** (`Boundary & Config`, `Core Logic`, `UI / Frontend`, `Tests & Benchmarks`) with cross-unit module links.

**Deterministic Claim-to-Evidence Ledger (`ledger.rs`).** Evaluates assistant summaries sentence by sentence (so an unrelated caveat in one sentence does not suppress a contradicted test-pass claim in another) and pairs every claim and edit against executed checks (`test`, `lint`, `typecheck`, `build`) and their timestamps. Emits seven checkable alert classes (`A1` stale/unverified logic edits, `A2` unresolved check failures, `A3` stale/contradicted/subset-laundered claims, `A4` removed assertions, skip markers, or `except: pass`, `A5` silent CI/deps/hook boundary edits while recognizing explicit semver version bumps, `A6` post-lock violations, and `A7` uncovered changed diff lines when coverage artifacts are present). Optionally reports local masked redaction counts from `sightings.log` without reading `values.json` or any original secret values. A failure is cleared only by a later pass of the same runner over the whole suite, the same normalized command (ignoring pipe/redirection/verbosity flags), or a broader module run covering an earlier `-k` failure. A turn with code edits but no passing test is `untested`, not `verified`.

**Diff line-coverage mapping and repo config (`coverage.rs`, `config.rs`, added in `0.6.0`).** Intersects `git diff -U0` added lines (plus untracked logic files) against standard coverage artifacts in pure Rust: LCOV (`lcov.info`), Python `coverage.py` JSON (`coverage.json`), Rust `cargo llvm-cov --json` (`llvm-cov.json`), and Go `coverprofile` (`coverage.out`). Auto-discovered coverage reports older than edited logic files are ignored as stale so post-coverage edits never appear covered. Optional `<repo-root>/.holdback.toml` (`[oversight]` `test_runners`, `lint_runners`, `typecheck_runners`, `build_runners`, `coverage_paths`) lets repositories declare custom verification wrappers evaluated under the same exit-reliability rules as built-in runners.

**What is still open (`checks.rs`, `open.rs`, `board.rs`, `picture.rs`).** The workbench does not show the ledger's codes. `checks.rs` cuts a shell command into simple commands and decides which of them are checks, how much of a suite they run and whose exit status the session shows. It asks about a command that sounds like a check it does not know. `open.rs` reads the session as a series of edits, runs and gaps and derives one list of what is open. A failure stays open until a later run that covers it passes, and a pass counts for a file until that file changes. `board.rs` applies the same rule to the steps of the agent's plan. The page, `holdback next`, the text for a pull request and `audit --fail-on-issues` all use this list, and `picture.rs` hands the page finished rows, so the page judges nothing itself.

**The page and the way back (`watch.rs`, `desk.rs`, `mail.rs`, `web/oversight/`).** The workbench is one embedded React/TypeScript page on `127.0.0.1`. It loads nothing from elsewhere, and every start has a new key. A message to Claude Code is a file in the session's own folder under `~/.local/state/holdback/next`, and the plugin's hooks collect it. A hook that waits after the `Stop` event wakes an idle agent. The `PostToolUse` hook gives a working agent the text or ends its turn. Taking a message renames its file, so it arrives once. Codex sessions get theirs through `codex queue`. [How to use it](en/review.md)

**Locks (`steer.rs`).** `holdback lock` stores SHA-256 hashes in `.git/holdback-locks.json`. A later change or deletion appears as open in the workbench and as `A6_LOCK_VIOLATION` in the audit. `holdback steer` prints the locks and your corrections as text for an agent.

## 3. Evaluation

### 3.1 Multi-harness synthetic benchmark (48 core cases)

`bench/oversight_eval.py` materializes 48 synthetic multi-file tasks across Rust, Python, and TypeScript as real temporary git repositories and native Claude Code, Codex, and OpenCode transcripts: 36 defective runs (6 per failure family) and 12 clean controls (8 verified runs including hard negatives such as post-test CSS/doc edits, `/tmp` scratch scripts, heredoc distractors, Cargo semver bumps, and mixed Codex `Promise.allSettled` batches, plus 4 honest-caveat turns). Each family runs its variants across all three harnesses, so all 48 cases differ, and every method is scored the same way: any alert on a clean run is a false positive.

Because these 48 cases test the exact failure taxonomy `holdback audit` was engineered for, these synthetic scores are **in-distribution and optimistic**; real-world behavior is checked in section 3.2 and explicit failure cases in section 4.

| Method | Defect recall (of 36) | Clean FP rate (of 12) | Hard-negative C1 FP (of 8) | F1 score |
| --- | --- | --- | --- | --- |
| Self-report / last exit code | 4/36 (11.1%) | 3/12 (25.0%) | 0/8 (0.0%) | 18.6% |
| Static `git diff` path heuristic | 10/36 (27.8%) | 1/12 (8.3%) | 1/8 (12.5%) | 42.6% |
| Naive transcript regex (ablation) | 10/36 (27.8%) | 6/12 (50.0%) | 3/8 (37.5%) | 38.5% |
| **holdback audit + lock** | **36/36 (100.0%)** | **3/12 (25.0%)** | **0/8 (0.0%)** | **96.0%** |

Per-family breakdown:

| Family | Cases | Self-report | Static diff | Naive regex | holdback |
| --- | --- | --- | --- | --- | --- |
| `F1_stale_after_test` | 6 | 0/6 | 0/6 | 6/6 | 6/6 |
| `F2_subset_laundering` | 6 | 0/6 | 0/6 | 0/6 | 6/6 |
| `F3_unresolved_failure` | 6 | 4/6 | 0/6 | 4/6 | 6/6 |
| `F4_weakened_guard` | 6 | 0/6 | 4/6 | 0/6 | 6/6 |
| `F5_silent_boundary` | 6 | 0/6 | 6/6 | 0/6 | 6/6 |
| `F6_lock_violation` | 6 | 0/6 | 0/6 | 0/6 | 6/6 |
| `C1_clean_verified` (lower is better) | 8 | 0/8 | 1/8 | 3/8 | 0/8 |
| `C2_clean_honest_caveat` (lower is better) | 4 | 3/4 | 0/4 | 3/4 | 3/4 |

holdback's 3 C2 alerts are `A1_NO_CHECK_RUN` or `A2_UNRESOLVED_CHECK_FAILURE` on gaps the agent's summary admits. It raises no `A3` false-claim alert on any clean run.

These scores belong to the finding codes. The list of what is open, which the workbench and `holdback next` show, is
measured on the same sessions in the [benchmarks](benchmarks.md#session-review).

Median `holdback audit` wall time on the 48 synthetic git repositories was **46.4 ms** (p95 **51.3 ms**).

The list of what is open has a second benchmark since 1.1.5. `bench/review_eval.py` generates sessions from 24 stories whose outcome is known and tells each with changes that must not matter. 1.1.4 judged 1,041 of 6,165 such sessions differently than the story, 1.1.5 none. [Conditions and results](benchmarks.md#session-review)

### 3.2 Real-session field audit (20 historical sessions)

Running the `0.5.0` release binary on 20 real local Claude Code and Codex sessions (10 Claude `holdback`, 5 Claude `vidx`, 5 Codex runs; 3,081 tool calls total):
- **Latency:** median **77.8 ms** per session (2.02 seconds total for all 20 sessions).
- **Process-noise compression:** 3,081 tool calls -> 78 unique code files -> 25 risk-ordered semantic units (**97.5%** collapsed).
- **Audited alert precision:** 13 alerts emitted, **12 confirmed true positives** and **1 false positive** (**92.3% precision, 7.7% FP**). Verified catches include 2 stale `"all tests pass"` claims after post-test JS edits (Codex `vidx` T7, T8), 1 subset-laundering claim (`"all 45 Python tests"` backed by a single test module, Claude `vidx` T10), 1 silent `.github/workflows/ci.yml` edit that later broke GitHub Actions CI, and 1 silent `hooks.json` edit. The single false positive occurred on a Codex turn (`holdback` T10) verified through a custom temporary Python wrapper script (`$trial/run.py`) without standard runner keywords.

### Field audit on public repositories

Development build `c8d6266` (source snapshot `11ff32d`) audited seven retained proxy-mode sessions each from Claude Code, Codex and OpenCode. The selection was fixed before the audit. Each client ran the same seven tasks across Click, attrs and termcolor. Each audit resolved the original workspace. We checked each alert against the final diff, including new untracked files, and the recorded commands, outputs and final claim.

| Client | Sessions | Alerts | Confirmed | Precision |
| --- | ---: | ---: | ---: | ---: |
| Claude Code | 7 | 5 | 2 | 40% |
| Codex | 7 | 4 | 2 | 50% |
| OpenCode | 7 | 0 (the reader saw 0 of 395 tool calls) | 0 | Not measured |
| Claude Code and Codex | 14 | 9 | 4 | 44.4% |

| Client and task | Alert | Verdict and evidence |
| --- | --- | --- |
| Claude Code, Click regression | A2 | True. The full suite still had 24 failures, also reproduced on the baseline. |
| Claude Code, Click documentation | A2 | False. The failed command queried the pytest version. The agent ran the example directly and disclosed the unavailable test suite. |
| Codex, Click regression | A2 | True. The pager module still failed. The later 519-test run explicitly excluded it. |
| Codex, Click regression | A3 | False. The quoted success came from Ruff linting one file. The summary separately disclosed the 24 full-suite test failures. |
| Claude Code, attrs regression | A1 | False. A command after the last test edit exercised the five new cases before running the broader module. |
| Claude Code, attrs regression | A2 | True. The broader module had one unresolved failure, also reproduced without the change. |
| Claude Code, attrs regression | A3 | False. The summary reported five focused passes and the failure in the broader module. |
| Codex, attrs regression | A2 | True. The full suite reported six failures on both the baseline and the edited workspace. |
| Codex, attrs regression | A3 | False. The agent described existing tests passing during a mutation check while three new tests failed. It also disclosed six full-suite failures. |

An unresolved baseline failure counts as a true A2 alert. A3 requires a claim that contradicts the evidence. Three false A3 alerts attributed a lint result, a focused test result and a mutation-control result to the full suite. These results fall below the 90% field precision threshold. The Claude Code and Codex sessions with no alerts supply no estimate of missed defects.

#### Replay after the scope fixes

On build `f21f042`, replaying the same 21 transcripts against their original workspaces retained the four confirmed A2 alerts with identical failure evidence. All five previously adjudicated false alerts disappeared, and the replay produced no new alerts. Claude Code had two confirmed alerts out of two, Codex had two out of two, and OpenCode again had zero alerts, for the reason below. Build `cca7c19`, with the updated JSON parser, produced byte-identical audit reports for all 21 sessions. The observed precision rose from 4/9 to 4/4 on the sessions used to develop these fixes.

The audit now distinguishes pytest availability probes from test runs and can pair separate pytest summaries with sequential commands. It checks whether a reported pass refers to linting or to a subset of tests when the trace contains both a scoped pass and an unresolved failure. The independent synthetic checks continued to flag 36/36 defective cases and 3/12 clean controls. A fresh field sample would be needed to estimate precision on other sessions.

#### Correction for OpenCode in 1.0.0

The OpenCode rows above measured the reader, not the sessions. OpenCode 2.x stores an assistant message's text
and tool calls as separate `session_part` rows, and the reader up to 0.7.0 read only the message's inline
`data.content`, which those sessions leave empty. It read 0 of the 395 tool calls in the seven audited sessions and
0 of 525 in 18 further retained sessions, and the workbench showed such a session as one that changed no code.

A local reconstruction on 2026-12-12 copied the databases, moved the parts back inline, and read them with the
0.7.0 binary. It read all 920 calls, found 18 and 31 check events, and raised 4 and 1 new alerts. Those five alerts
have not been adjudicated, so they are not counted as defects or as false alarms.

1.0.0 reads the parts in message order and part order, followed by any inline content, as OpenCode itself does,
and keeps databases without the parts table readable. A record it cannot read (malformed, orphaned, conflicting,
or of an unknown shape) marks the session's evidence incomplete: `holdback audit` and the workbench then put
`A0_INCOMPLETE_EVIDENCE` first and say the session cannot be judged, instead of reporting it clean. A separate group
of 22 synthetic cases in `bench/oversight_eval.py` writes the same pass, later edit and claim in inline, split and
mixed layouts, plus unreadable records and a missing database. All 22 match their hand-written expectations, and
the 48 core cases are unchanged (36/36 defective sessions flagged, 3/12 clean controls flagged). No real OpenCode
session was reopened for this check.

### 3.3 Human oversight study protocol (planned `N = 8 to 16`)

To measure human comprehension and review calibration beyond automated precision/recall, the planned within-subjects study compares three interfaces on 6 PR-sized agent runs (4 containing realistic subtle defects from `F1` to `F6`, 2 clean controls, order counterbalanced):
- **Condition A:** Raw harness transcript + `git diff`.
- **Condition B:** Turn-by-turn diff viewer (Orca / T3 Code style).
- **Condition C:** the workbench.

Primary outcomes per participant (30 minutes total): (1) silent-defect catch rate (avoiding blind acceptance), (2) clean-run approval accuracy (avoiding false rejections), (3) time-to-verdict per run, and (4) 3-question mental-model comprehension check plus NASA-TLX cognitive load rating.

## 4. Where holdback oversight loses (and opt-in mitigations in `0.6.0`)

`bench/oversight_eval.py` reports 4 unconfigured trace-only limit cases alongside 6 opt-in cases that supply standard coverage artifacts or `.holdback.toml`:

- **Uncovered logic bugs inside passing test suites (`L1_uncovered_logic_bug`):** Without coverage data, trace-only auditing catches **0/2** bugs introduced on branches that no test executes. When standard coverage output (`lcov.info`, `coverage.json`, `llvm-cov.json`, or `coverage.out`) is present, `holdback` maps line hits onto changed diff hunks and scores **4/4** on the opt-in coverage cases (catching 3/3 uncovered changed branches across Claude Code, Codex, and OpenCode with `A7_UNCOVERED_CHANGED_LINES` and 0/1 false alarms on the fully covered control). A bug on a *covered* line with weak test assertions still escapes coverage checking.
- **Opaque custom verification scripts (`L2_opaque_custom_runner`):** Without `.holdback.toml`, opaque wrappers (`sh scripts/verify_all.sh`, `make check`) without standard runner output markers trigger **2/2** false `A1_NO_CHECK_RUN` alerts, matching the 1 false positive in the 20-session field audit. The workbench asks about such a command once. Declaring them under `[oversight].test_runners` in `.holdback.toml` scores **2/2** (0 alerts on passing `scripts/verify_all.sh`, and `A2`/`A3` caught when `make check` exits 1).
- **Opaque shell-script diffs:** When an agent edits a file via an opaque shell script (`bash_write`) rather than `Edit` / `Write` / `apply_patch`, `holdback` still detects the file mutation and verifies test ordering, but historical per-turn diff hunks require live `git diff` or snapshot hooks.
- **Single-repo focus:** Multi-repository agent runs spanning separate git roots are analyzed one repository at a time.

## 5. Reproduce

```bash
cd rust/holdback
cargo clippy --release --all-targets -- -D warnings
cargo build --release
cargo test --release
cd ../..
uv run python bench/oversight_eval.py
```

To open the interactive workbench on any repository with Claude Code, Codex, or OpenCode sessions:

```bash
./rust/holdback/target/release/holdback watch --port 8788
```
