# holdback benchmarks

[Project home](../README.md) · [简体中文](benchmarks.zh-CN.md) · [Privacy report](report.md) · [Oversight report](report-oversight.md)

## Reproduce the results

Run the commands from the repository root. The default detector is `student-v3`. Set
`HOLDBACK_DETECTOR=privacy-filter` to compare the teacher. Each detector has its own results cache.

```bash
cargo build --release --manifest-path rust/holdback/Cargo.toml
```

Detection, developer-output and speed tests run locally after the datasets are available.
The task-success benchmark calls model APIs and needs `DEEPSEEK_API_KEY`, `ANTHROPIC_API_KEY`,
`BAILIAN_API_KEY` and `BAILIAN_BASE_URL`.

```bash
uv run python bench/detect_eval.py
uv run python bench/detect_eval.py --seed 11
uv run python bench/public_eval.py
uv run python bench/dev_eval.py --held-out
uv run python bench/dev_eval.py --messy
python3 bench/latency.py
uv run python bench/task_eval.py --runs 1
```

## Privacy detection and task success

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

## Developer output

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

## Proxy latency

`bench/latency.py` measures what the proxy adds on a successful request. A loopback stub answers every Anthropic
Messages request with the same short stream; each input goes once straight to the stub and once through
`holdback serve` to it, in alternating order, and the table gives the median per-pair difference in time to the
end of the reply. A reply that differs from the direct one, or any non-200 answer, counts as a failure; every run
below had none. Inputs are synthetic from seed 7. The proxy starts with empty state and settings folders.

| Distilled detector (Apple M5, three alternating runs) | 0.7.0 | 1.0.0 |
| --- | --- | --- |
| Start until the status page answers | 44-48 ms | 44-46 ms |
| First request after start | 26.4 ms | 15.5 ms |
| New request of about 900 characters, median of 40 | 12.8 ms | 7.8 ms |
| Same, 95th percentile | 13.8 ms | 8.1-8.5 ms |
| Exact resend | 0.16 ms | 0.16 ms |
| One-line edit in 13 KB of source, median of 5 | 23.4 ms | 10.6 ms |
| New 48,000 characters of source, median of 3 | 414 ms | 374 ms |
| 100 KB inline base64 data URI with an email, median of 3 | 51 ms | 56 ms |
| Four clients, requests per second (sequential) | 78 (77) | 129 (126) |
| Slowest request with four clients | 90 ms | 54 ms |
| Memory, idle and after the workload | 50 and 127 MB | 51-53 and 126-127 MB |

The 1.0.0 gains come from running the attention heads in parallel, reusing repeated windows, computing the text
rules beside detection, and keeping short calls on the performance cores. Logits stay bitwise identical, and the
spans and rewritten bytes match 0.7.0. Three targets were missed: a new 48,000-character input still costs 374 ms
against a 250 ms goal, because its matrix products alone take about 250 ms at about 1.4 TFLOPS; four clients reach
only 1.03 times the sequential throughput, because the matrix unit is already saturated and the placeholder map
is shared; idle memory is 1 to 3 MB above 0.7.0's. The data URI row comes from a fourth run of each build, added after the
other three, and moves by a few ms from run to run.

With `HOLDBACK_DETECTOR=privacy-filter`, 1.0.0 adds 96 ms to a new 900-character request (0.7.0: 102 ms), 85 ms
to a one-line edit (97 ms), 2.7 s to 48,000 characters (2.8 s) and 57 ms to the data URI (76 ms), and serves
about 10 requests per second.

```bash
python3 bench/latency.py                                   # this build
python3 bench/latency.py --bin path/to/holdback-0.7.0 --label v0.7.0
```

## Real agent sessions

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

### Replacement errors across public repositories

On `c8d6266`, proxy mode ran 84 sessions across seven repositories, 21 each with Claude Code, Codex, OpenCode and dsh. Hook mode ran 129 Claude Code sessions across 43 repositories, including the same seven. Each mode kept one map across its sessions. Tasks covered tests, documentation and a synthetic configuration edit. These development data informed subsequent rule changes.

| Mode and population | Wrong saved values | Wrong replacements | Undecided saved values |
| --- | --- | --- | --- |
| Proxy, excluding plants | 208/232 · 89.7% (85.1–92.9%) | 2,152/3,113 · 69.1% (67.5–70.7%) | 1,561/1,793 · 87.1% |
| Proxy, including plants | 221/279 · 79.2% (74.1–83.6%) | 5,810/6,855 · 84.8% (83.9–85.6%) | 1,617/1,896 · 85.3% |
| Hook, excluding plants | 147/208 · 70.7% (64.2–76.4%) | 2,954/3,123 · 94.6% (93.7–95.3%) | 95/303 · 31.4% |
| Hook, including plants | 150/293 · 51.2% (45.5–56.9%) | 3,810/4,371 · 87.2% (86.1–88.1%) | 106/399 · 26.6% |

Both error rates use values judged right or wrong. Parentheses give 95% Wilson intervals. Repeated replacements of one value are correlated, so the weighted interval is descriptive. Claude Sonnet 5.5 judged entries whose value and context could be traced to the public checkout or the synthetic fixtures. GPT-5.4 independently reviewed a seeded 20% sample of eligible entries per mode. Among non-planted entries, 1,495 in proxy mode and 78 in hook mode stayed local because their source could not be verified. Another 66 and 17 remained undecided after judging. The most frequent errors by replacement count were ordinary words in proxy mode (1,184) and file or package names in hook mode (2,372).

**Held-out sample on the fixed build (2026-12-07)**

Collection stopped before the first verdict to limit runtime. Build `27914e0` completed 75 proxy sessions and 18 hook sessions. Both modes covered tomli, packaging, ryu, tomli-w, indoc and priority. Proxy mode also completed three Claude Code sessions on once_cell. One Codex session was still running at the cutoff. Its values and replacements are excluded.

| Mode and population | Wrong saved values | Wrong replacements | Undecided saved values |
| --- | --- | --- | --- |
| Proxy, excluding plants | 97/115 · 84.3% (76.6–89.9%) | 1,099/1,742 · 63.1% (60.8–65.3%) | 906/1,021 · 88.7% |
| Proxy, including plants | 105/172 · 61.0% (53.6–68.0%) | 1,980/2,826 · 70.1% (68.3–71.7%) | 948/1,120 · 84.6% |
| Hook, excluding plants | 15/24 · 62.5% (42.7–78.8%) | 97/123 · 78.9% (70.8–85.1%) | 20/44 · 45.5% |
| Hook, including plants | 18/38 · 47.4% (32.5–62.7%) | 162/239 · 67.8% (61.6–73.4%) | 22/60 · 36.7% |

The provenance checks, judge sampling and interval calculations follow the development round. Both modes finished below the acceptance minimum of 200 judged non-planted values per mode. Within this sample, both error rates exceeded the 5% targets and the undecided shares exceeded 10%. [Repository pins, session counts and build hash](../bench/session-heldout-shortened.json)

Git commits `11ff32d` (development) and `7dbacfd` (held-out) preserve the Rust crate, Claude Code plugin and web workbench used in each measurement. Both snapshots use `serde_json` 1.0.154. Release 0.7.0 uses 1.0.157. The schedule lists the three initial pins, the ordered reserve and the number of repositories each mode measured. A new run can reach the sample floor on different repositories because client and judge responses vary. [Development schedule and build hashes](../bench/session-development.json)

On Linux x86-64, build the development snapshot with `cargo build --locked --release` in `rust/holdback`. Set `HB_LINUX_BINARY` to the resulting executable and `HB_FIELD_ROOT` to a new directory outside your home and temporary directories. Run the commands below from the checkout that contains `bench/`. The runner requires Docker, the pinned distilled model cache, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, `BAILIAN_API_KEY` and `BAILIAN_BASE_URL`. It retains sensitive intermediate records in the chosen directory.

```bash
docker build --platform linux/amd64 -t holdback-field-development \
  --build-arg CLAUDE_CODE_VERSION=2.1.337 --build-arg CODEX_VERSION=0.174.0 \
  --build-arg OPENCODE_VERSION=2.4.5 --build-arg DSH_VERSION=0.2.2-rc.5 \
  - < bench/session-clients.Dockerfile

uv run python bench/session_measure.py --round development \
  --root "$HB_FIELD_ROOT" --binary "$HB_LINUX_BINARY" --revision 11ff32d \
  --image holdback-field-development --codex-provider bailian --client-timeout 3600 \
  --reserve-file bench/session-development.json --judges claude-sonnet-5-5 gpt-5.4
```

## Other tools on the same benchmark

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

## Session review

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
[oversight report](report-oversight.md).

On build `c8d6266`, a separate audit covered 21 agent sessions on three public repositories, seven per client. Claude Code had 2 confirmed alerts out of 5 (40%), Codex had 2 out of 4 (50%), and OpenCode had zero alerts because the reader saw none of its 395 tool calls, so OpenCode was not measured. Overall, 4 of 9 alerts were correct (44.4%). Three false alerts attributed a lint result, a focused test result and a mutation-control result to the full suite. [Field audit and individual verdicts](report-oversight.md#field-audit-on-public-repositories).

On `cca7c19`, replaying the same 21 sessions after the scope fixes produced four alerts. Claude Code and Codex each retained two previously confirmed alerts out of two. OpenCode again produced zero alerts. All five previously identified false alerts disappeared. The synthetic benchmark still flagged 36/36 defective cases and 3/12 clean controls. [Replay conditions](report-oversight.md#replay-after-the-scope-fixes).

OpenCode 2.x keeps tool calls in `session_part` rows, which readers up to 0.7.0 did not read. 1.0.0 reads them in OpenCode's own order and marks a session it cannot fully read as incomplete instead of clean. A separate group of 22 synthetic cases writes the same session in inline, split and mixed layouts, with unreadable records and a missing database; all 22 match their hand-written expectations, and the 48 core results above are unchanged. Five alerts from a local reconstruction of 25 historical OpenCode sessions have not been adjudicated. [Correction for OpenCode](report-oversight.md#correction-for-opencode-in-100).
