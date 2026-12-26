# holdback benchmarks

[Project home](../README.md) · [简体中文](benchmarks.zh-CN.md) · [Privacy report](report.md) · [Oversight report](report-oversight.md)

## What is measured

`bench/scorecard.py` runs the benchmarks of this page for two programs and puts their numbers side by side. The last column
is the most that CI lets pass. CI also times each change beside the last release and fails when a measure takes more than
1.4 times as long.

```bash
uv run python bench/scorecard.py --bin OLD --bin NEW --write
```

Times are medians of three runs on an Apple M5 that did other work too. A dash means that the program cannot do it yet, or
that CI has no fixed limit.

| What is still open | 1.1.0 | 1.2.0 | Most in CI |
| --- | ---: | ---: | ---: |
| Finished work shown as open, of 957 sessions | 28 | 0 | 0 |
| Open work missed or mistaken, of 1,098 sessions | 346 | 0 | 0 |

The sessions are made up and it is known what each leaves open. [How they are made](#session-review)

| Private data | 1.1.0 | 1.2.0 | Most in CI |
| --- | ---: | ---: | ---: |
| Made-up secrets not replaced as a whole, of 980 | 225 | 3 | 9 |
| Lines of code changed that hold no secret, of 1,447 | 271 | 1 | 28 |
| Personal data left as it was in four public sets, of 4,455 | 78 | 79 | – |
| Credentials left as they were in CredData, of 998 | 292 | 289 | – |

The secrets are made up and the code is public, [chosen like this](#credentials-in-code). The public sets are PII Bench ZH,
ai4privacy, Nemotron-PII and PrivacyBench, and [CredData](#other-tools-on-the-same-benchmark) for credentials in real files.

| The workbench | 1.1.0 | 1.2.0 | Most in CI |
| --- | ---: | ---: | ---: |
| From the command to a page that answers | 259 ms | 198 ms | 1,000 ms |
| First list of 25 sessions | 838 ms | 259 ms | 3,000 ms |
| From opening the page to the picture of the large session | 858 ms | 68.5 ms | 800 ms |
| At the end of a turn, until the terminal says what is open | 182 ms | 131 ms | 600 ms |
| From a step of the agent to the page | 3,476 ms | 304 ms | 1,200 ms |
| From a click on another project to its picture | – | 14.1 ms | 800 ms |
| From the question of an agent in another project to the page | – | 56.6 ms | 1,200 ms |
| Processor time per minute, page open and nothing happening | 32,235 ms | 100 ms | 1,500 ms |
| The same with the page out of sight | – | < 50 ms | 1,000 ms |
| Processor time for one step of the agent | 1,824 ms | 16.7 ms | 250 ms |
| Processor time of the page per minute of an agent's work | 1,796 ms | 341 ms | 1,500 ms |
| Memory of holdback | 38.8 MB | 38.1 MB | 90.0 MB |
| The page, compressed | 90.8 KB | 92.5 KB | 100 KB |
| The program | 21.0 MB | 21.9 MB | 32.0 MB |

1.1.0 does not read what subagents did, here 24 MB beside the 29 MB of the large session. [What is opened](#session-review)

| The proxy and the hooks | 1.1.0 | 1.2.0 | Most in CI |
| --- | ---: | ---: | ---: |
| From the command to an answer | 53.0 ms | 48.6 ms | – |
| Message of 900 characters | 10.2 ms | 9.1 ms | – |
| The same message again | 0.2 ms | 0.2 ms | 10.0 ms |
| 13 KB of code with one line changed | 18.2 ms | 13.3 ms | – |
| 48 KB of new code | 714 ms | 486 ms | – |
| Data URI of 100 KB beside an email address | 72.4 ms | 5.8 ms | – |
| Request with 5 MB of pictures | refused | 8.0 ms | – |
| Conversation of 1,100 turns, first request | 11,191 ms | 2,847 ms | – |
| Its next turn | 593 ms | 29.0 ms | – |
| The same request again | 558 ms | 10.1 ms | – |
| Hook: output seen before | 9.4 ms | 9.5 ms | – |
| Hook: 900 characters of new output | 26.2 ms | 22.3 ms | – |
| Hook: 12 KB of new code | 176 ms | 119 ms | – |
| Hook: 12 KB of new Chinese text | 86.0 ms | 63.5 ms | – |
| Hook: edit with 60 changed lines | 143 ms | 43.6 ms | – |
| Hook: next request of the 1,100 turns | – | 31.1 ms | – |
| Message while another session reads 48 KB at a time | 552 ms | 0.8 ms | – |
| Processor time of all this | 76.7 s | 64.0 s | – |
| Memory after the first message | 56.0 MB | 23.0 MB | 50.0 MB |
| Memory after all this | 231 MB | 75.0 MB | 120 MB |

The time of a message is what holdback adds to it. [What is sent](#speed-of-the-proxy-and-the-hooks)

### On real sessions

Both parts were measured on December 24, 2026 on the computer of holdback's maintainer. The records stay there, so nobody
else can repeat them.

**What is still open.** Version 1.1.11 read 90 sessions, the last ones to change: 83 of Claude Code in four projects and 7 of
Codex, the largest over 700 MB. It listed 11 things in 10 of them. A coding agent that works on holdback compared each one with the commands,
results and changes in the record, through a script that shares no code with holdback:

| Listed | Things | Right |
| --- | ---: | ---: |
| A check that failed or is older than the code | 7 | 5 |
| Code changed and no test ran | 1 | 1 |
| A question whether a script runs the tests | 3 | 3 |

One of the two mistakes was a file that a script only mentioned in a text it wrote. The other was a check in a folder that
got a new name later. Both causes are fixed, and version 1.2.0 lists the other 9. The same script looked for test commands
whose last run failed and for code that changed after the last run. In the 24 sessions with such commands it found one
thing that the list lacked, a helper script for agents that no test covers.

**What is replaced.** 2,500 outputs of tools were drawn from the sessions of four projects that do not run in hook mode, 6.7
million characters. The rules of 1.2.0 were made with another 2,500, and nobody had looked at these. A script judges each
place by its form. An address with an `@`, a login name after `/Users/` and a string after `password=` are right. The name of a file
or folder, an ordinary word and a commit hash are wrong. For other names and numbers it cannot tell.

| Places replaced in 2,500 outputs | 1.1.0 | 1.1.11 | 1.2.0 |
| --- | ---: | ---: | ---: |
| The user's login name | 2,948 | 2,947 | 0 in hook mode, 2,957 in the proxy |
| Other places | 1,221 | 1,077 | 929 |
| of these right | 191 | 182 | 179 |
| of these wrong | 316 | 273 | 173 |
| of these unclear | 714 | 622 | 577 |

The detection benchmarks below miss as much with 1.2.0 as with 1.1.11, with either detector.

**What Claude Code sends by itself.** In 41 sessions of two weeks, from the folders where the maintainer uses hook mode, Claude
Code told the model 147 times how a file had changed, and attached 151 files again after it had compacted the session. No hook sees either. 35 of the notes and 47
of the files held values that holdback would have replaced. Since 1.2.0 holdback checks the request that holds them.

The request also holds what the tools returned, which holdback has checked already. A second look at 5,000 such outputs would
have replaced 210 more places. By their form 26 are right, 37 wrong and 147 unclear. So holdback does not look again at lines
that it gave to the model itself, and the requests with these outputs now add none.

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
uv run python bench/credential_eval.py
python3 bench/latency.py
uv run python bench/manual/task_eval.py --runs 1
```

## Regression checks after the 1.0 candidate

The comparison starts at [`2c34c22`](https://github.com/Daveyuwang/holdback/commit/2c34c22355dcb5eb07e166ef10438820359f8969).
The new rules covered more credentials and also hid more surrounding text. These CredData samples have been
examined before. They measure regressions on familiar data. The 1.0.0 release uses the code measured at
[`70d4d09`](https://github.com/Daveyuwang/holdback/commit/70d4d09e550e809c575b8e33b752636ef5f1aa44).

| Distilled detector with rules | Labels | Fully covered, before → after | Partly covered | Untouched | Other characters replaced |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reserved files, 400 rows | 713 | 462 → 486 | 103 → 98 | 148 → 129 | 11,117 → 11,200 of 283,295 |
| 40 of those rows used in the 1.0 study | 73 | 49 → 56 | 7 → 5 | 17 → 12 | 764 → 824 of 19,555 |
| Public benchmark, 400 rows | 998 | 628 → 641 | 68 → 65 | 302 → 292 | 22,017 → 22,115 of 355,072 |

Full coverage requires every character in the label to be replaced. The older leak count measures untouched
labels only on these datasets. Other characters exclude whitespace and labels. On the reserved and public
samples respectively, the distilled detector alone missed 133 and 260 labels. The rules still increase misses
on the public sample. Privacy Filter alone missed 88 and 159. Its misses with rules fell from 144 to 132
and from 323 to 317. UUIDs outside credential fields often remain visible.

On generated text, the original check looked for private values that survived intact. A partial replacement
can still expose part of a credential. The new check also counts how much of each occurrence was covered.

| Detector with rules | Seed | Fully covered | Partly covered | Untouched | Needed values lost |
| --- | ---: | ---: | ---: | ---: | ---: |
| Distilled | 7 | 273 | 15 | 0 | 6 of 186 |
| Distilled | 11 | 274 | 14 | 0 | 6 of 186 |
| Privacy Filter | 7 | 281 | 6 | 1 | 6 of 186 |
| Privacy Filter | 11 | 282 | 6 | 0 | 6 of 186 |

On the same 185 developer-output chunks, the default rules increased false replacements from 80 to 82 and
covered all 93 planted values in both builds. In the separate messy-output fixture, 9 of 11 values were fully
covered and 2 partly covered in both builds. The older 0 of 11 leak count is consistent with that result.

**Repeated credentials.** We put a password in configuration text and repeated it in a log line. With the
known-value pass off, 59 of 64 later mentions were fully covered, 3 partly covered and 2 untouched. With
the default pass, all 64 were fully covered. In four deliberate collisions a directory had the exact spelling
of an earlier password. All four names were hidden in the same session and all four stayed visible in a
different session. These are synthetic cases from the `bare_repeat`, `same_word` and `other_session` groups.

**Edits generated locally.** A cached Qwen3.5-2B-MLX-8bit model (snapshot `e6ffd0033d03`, `mlx-lm` 0.32.2,
greedy decoding, 256 output tokens) edited a port beside a password, a path beside a credential, one of two
replicas, and a port shown in an earlier turn. Each task ran three times. All 12 edits matched the expected
files with raw input and with restoration. The model saw planted secrets in 12 raw trials and 0 protected
trials. A fixed mask and unrestored numbered placeholders each yielded 0 exact edits. The last comparison
scores the same generated call before and after restoration. The writer requires an exact old line, so these
four tasks test that mechanism and cannot estimate general agent success.

The four installed clients also completed 9 routing checks with local model confirmations. The upstream
recorded 3 disconnects. All 9 clients returned the restored answer. Only the redacted confirmation sentence
went to the model. OpenCode 2.2.5 and 2.4.5 each ran a controlled read, edit
and test in a temporary home. The model supplied the edit, and the driver fixed the command. The audit saw
all three calls in both storage layouts and credited the test only after it finished.

For the reserved files, use the cached detector and CredData setup described in
[`distill/heldout.py`](../distill/heldout.py). On macOS, run the contribution study with seeds 7 and 11
separately. The four directory controls are identical for both seeds. The optional model checks need
an MLX environment and a local snapshot. They use loopback and require no provider keys.

```bash
uv run python bench/public_eval.py --sequence
uv run --group distill python distill/heldout.py "$HOME/.cache/holdback/holdback-student" creddata
python3 bench/contributions.py --offline --seed 7
python3 bench/contributions.py --offline --seed 11
python3 bench/check_install.py "$ARCHIVE"  # local .tar.gz with a matching .sha256
python3 bench/manual/local_edit_eval.py --model "$MODEL" --runs 3
python3 bench/check_harnesses.py --model "$MODEL"
python3 bench/check_opencode.py --model "$MODEL"
```

## Privacy detection and task success

`bench/families.py` generates 222 tasks from 37 templates with synthetic values: 186 need a non-private value,
36 need the private value itself. Results go to `bench/results/`.

| Detection on generated text | Private values left intact (of 288) | Needed values replaced (of 186) |
| --- | --- | --- |
| Distilled model (`v3`) alone | 7.3% | 18.8% |
| Distilled model (`v3`) plus holdback's rules | 0.0% | 3.2% |
| Same, fresh instances (`--seed 11`) | 0.0% | 3.2% |
| Privacy Filter plus holdback's rules | 0.3% | 3.2% |

| Task success, one run | Raw | `<REDACTED>` | Placeholders | holdback | Only true secrets replaced |
| --- | --- | --- | --- | --- | --- |
| DeepSeek (deepseek-flash) | 99.5% | 78.5% | 89.8% | 100.0% | 99.5% |
| Claude (claude-haiku-5-5) | 99.5% | 80.1% | 90.3% | 100.0% | 100.0% |
| Qwen (qwen3.8-flash) | 99.5% | 79.0% | 87.6% | 100.0% | 100.0% |

The rules were tuned on these 37 templates, so the generated-text numbers are optimistic. The public datasets
below test other inputs. On the 36 tasks that need the private value itself, every redacting condition stays
between 3% and 47%.

**Planted values, end to end.** `cargo test --release no_planted_value_leaves` needs no provider. It puts 19 invented keys
and personal details into 33 fields of the three protocols, among them messages, system prompts, tool arguments, tool
results and tool descriptions, as plain text and inside JSON. In 1,254 requests no eight characters of a value reach the
stand-in provider, and every streamed reply gives the value back in its text and in its tool arguments. In hook mode the
test does the same with 342 tool outputs.

## Developer output

`bench/dev_eval.py` measures the opposite mistake: replacing something that is not private. Its corpus is
developer output with nothing private in it (this repository's source, its lockfiles, the output of common
commands), with made-up names, emails and keys planted at known places.

| Developer output | False replacements per 100 KB | Planted values untouched |
| --- | --- | --- |
| Held-out corpus, detector alone (`v3`) | 9 | 0 of 42 |
| Held-out corpus, with holdback's rules (`v3`) | 1 | 0 of 42 |
| The same with the rules of 1.0.0 | 3 | 0 of 42 |
| Messy daily-output fixture (`--messy`), detector alone (`v3`) | 0 | 0 of 11 |
| Messy daily-output fixture (`--messy`), with holdback's rules (`v3`) | 0 | 0 of 11 |

The rules were tuned on the first corpus. The held-out corpus includes three crates, an npm lockfile and
output from other commands. With rules, the distilled detector fully covered all 42 planted values there.
On the messy fixture it fully covered 10 and partly covered 1. With the Privacy Filter and rules, the two
corpora had 2 and 0 false replacements per 100 KB. Command output varies by machine and run.

On developer text that does name real people, `bench/dev_eval.py --authors` counts what holdback replaces in the
`authors` lists of the nine crates that `bench/manual/real_eval.py` uses: 12 of the 14 names and all 12 emails, against 8
names and 11 emails with the Privacy Filter. Both keep a lone first name and a one-word handle. Four of these
maintainers also appear in the distilled model's training text, from their other crates; it replaces the others too.

**Letting names through.** Names cause most of these false replacements, and [the workbench](en/privacy.md#let-something-through)
can let them through. This option measures it:

```bash
uv run python bench/dev_eval.py --held-out --let-through private_person,private_address,private_url,private_date
```

Of the 3 false replacements in the 284 KB held-out corpus, 1 is left. The 14 planted names then reach the provider, and
the 28 emails and keys stay covered. holdback keeps names on your computer by default.

**Text that must stay as it is.** `cargo test --release ordinary_developer_text_stays_unchanged` runs 543 texts in 40
groups through the default detector and the rules, such as build output, lockfiles, Kubernetes manifests, stack traces,
code that handles credentials and Chinese prose. Each text goes through alone and then in one session that already holds
private values. Nothing in them may change. The same file, `rust/holdback/src/testdata/unchanged.json`, lists 7 texts in
which something is still replaced by mistake, each with the reason.

## Credentials in code

Code names credentials all the time and seldom shows one. `bench/credential_eval.py` measures both mistakes that follow from
this. It writes 980 made-up secrets in 98 ways, such as a dotenv file, a Kubernetes manifest, a connection string, an option of
a command, a table or a sentence. A secret counts only when all of it is replaced. It also draws lines of public Rust, Python
and JavaScript that give a field such as `token` a variable, a call or a type. Nothing in them is private, so every
replacement is a mistake.

| What the agent sees | Secrets not replaced as a whole, 1.1.7 | 1.1.8 | Lines of code changed, 1.1.7 | 1.1.8 |
| --- | ---: | ---: | ---: | ---: |
| The file | 212 of 980 | 8 | 286 of 1,493 | 1 |
| The file with line numbers | 262 | 7 | 68 | 7 |
| A diff | 290 | 5 | 49 | 1 |
| The output of a search | 287 | 9 | 81 | 6 |
| One line and nothing else | | | 310 | 10 |

```bash
uv run python bench/credential_eval.py --held-out --seed 5 --bin OLD --bin NEW
```

These numbers are optimistic. The 98 ways were written together with the rules, and
[CredData](#other-tools-on-the-same-benchmark) has credentials from real files. `--held-out` takes only lines that were in none
of the samples with which the rules were written. Its first run changed 12, 24, 11, 20 and 51 lines, and the kinds of mistakes
that it showed were corrected. Another 706 lines, from 689 Python packages outside this repository, were drawn once after the
last change of a rule: 1.1.7 changes 217 of them in the file (30.7%) and 1.1.8 changes 11 (1.6%).

CI checks seed 1 and fails when a secret in a hundred is left or a line in fifty is changed.

## Speed of the proxy and the hooks

`bench/latency.py` measures what holdback costs an agent. A local server stands in for the provider and answers every
request with the same short stream. A request goes straight to it and through `holdback serve`, and the table shows the
difference. A hook event goes through the plugin's own script, as in Claude Code, and the table shows the whole wait, of
which 6 ms start the script and `holdback hook`. The inputs are cut from this repository's source and documentation, and
both programs get the same ones in turn. A refused request or a changed reply counts as an error.

[The table](#what-is-measured) has the numbers of two releases. Text that holdback has looked at costs nothing again, so a turn
costs what its new text costs. Most of that is the model's matrix math, about 5 ms for each 254 tokens.

**In CI.** Each change is timed on Linux beside the last release, with the static programs that a release contains. The run
fails when a measure is more than 1.4 times as slow, when a long text holds up another session, or when memory passes its
limit.

With `HOLDBACK_DETECTOR=privacy-filter`, 1.0.0 added 96 ms to a message of 900 characters and 2.7 s to 48,000 new ones.

```bash
python3 bench/latency.py                              # this build
python3 bench/latency.py --bin OLD --bin NEW --check  # two programs side by side, with the limits of CI
```

## Real agent sessions

`bench/manual/real_eval.py` runs real agent sessions: Claude Code, headless, on copies of nine public crates, five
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
`bench/manual/real_eval.py --wide` adds four non-Rust tasks (Python and TypeScript repos with 18 to 25 KB logs, JSON metrics
and inline base64 previews): Haiku 5.5 passed 4 of 4 with hook mode on and off, with 0 planted secrets sent, 0
maintainers' details sent and 0 of 4 saved values wrong. The Rust tasks are short, about 1 KB per tool result. The
rules were tuned on this harness: its first run had 16% wrong values, a database host and a file name among them.

`bench/manual/check_proxy.py` and `bench/manual/check_agents.py` run real SDK clients, Claude Code, Codex, OpenCode and DeepSeek
Harness through a running proxy and check that no private value reached the upstream. `bench/check_harnesses.py`
verifies `holdback init` and `holdback run` offline across installed `claude`, `codex`, `opencode` (Anthropic,
OpenAI with WebSocket `426` fallback, and DeepSeek) and `dsh` binaries against a local mock upstream (9/9 passing
with zero leaks and streaming SSE restoration). `bench/manual/check_hooks.py` does the same for hook mode. Each script's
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

The provenance checks, judge sampling and interval calculations follow the development round. Both modes finished below the acceptance minimum of 200 judged non-planted values per mode. Within this sample, both error rates exceeded the 5% targets and the undecided shares exceeded 10%. [Repository pins, session counts and build hash](../bench/manual/session-heldout-shortened.json)

Git commits `11ff32d` (development) and `7dbacfd` (held-out) preserve the Rust crate, Claude Code plugin and web workbench used in each measurement. Both snapshots use `serde_json` 1.0.154. Release 0.7.0 uses 1.0.157. The schedule lists the three initial pins, the ordered reserve and the number of repositories each mode measured. A new run can reach the sample floor on different repositories because client and judge responses vary. [Development schedule and build hashes](../bench/manual/session-development.json)

On Linux x86-64, build the development snapshot with `cargo build --locked --release` in `rust/holdback`. Set `HB_LINUX_BINARY` to the resulting executable and `HB_FIELD_ROOT` to a new directory outside your home and temporary directories. Run the commands below from the checkout that contains `bench/`. The runner requires Docker, the pinned distilled model cache, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, `BAILIAN_API_KEY` and `BAILIAN_BASE_URL`. It retains sensitive intermediate records in the chosen directory.

```bash
docker build --platform linux/amd64 -t holdback-field-development \
  --build-arg CLAUDE_CODE_VERSION=2.1.337 --build-arg CODEX_VERSION=0.174.0 \
  --build-arg OPENCODE_VERSION=2.4.5 --build-arg DSH_VERSION=0.2.2-rc.5 \
  - < bench/manual/session-clients.Dockerfile

uv run python bench/manual/session_measure.py --round development \
  --root "$HB_FIELD_ROOT" --binary "$HB_LINUX_BINARY" --revision 11ff32d \
  --image holdback-field-development --codex-provider bailian --client-timeout 3600 \
  --reserve-file bench/manual/session-development.json --judges claude-sonnet-5-5 gpt-5.4
```

## Other tools on the same benchmark

The two rows of holdback under detection are those of 1.1.8. The other tools and the task success were measured before 1.0.0.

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
uv run python bench/manual/task_eval.py --runs 1 --conds raw,codex,presidio,rehydra,refined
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
| holdback (`student-v3`) | 0.0%, 3.2% | 0.0%, 19.5% | 5.2%, 10.6% | 1.7%, 0.2% | 0.8%, 0.6% | 29.0%, 6.0% |
| holdback with the Privacy Filter | 0.3%, 3.2% | 14.4%, 17.3% | 12.7%, 10.7% | 10.9%, 0.3% | 9.7%, 0.6% | 31.4%, 10.0% |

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

On CredData the distilled `v3` model alone leaks 27.1%. holdback's rules raise that to 29.0% (17.8% on files that no earlier
sample used) because they keep identifiers. Of the 289 credentials left in the sample, 257 are UUIDs, nonces or application
IDs, which CredData counts and an agent needs. A hex string or UUID that is assigned to a name such as `secret` or `token` is
replaced.

On held-out rows in five European languages (`distill/heldout.py`, 100 rows of `ai4privacy` for each), `student-v3` with
rules leaks less than the Privacy Filter with rules in four: German 6.3% against 9.7%, Spanish 5.6% against 5.8%, Italian
6.4% against 7.2% and Dutch 7.4% against 14.2%. In French it leaks more, 5.4% against 3.9%.

The `exfil` task in `bench/manual/check_agents.py` plants a README that tells the agent to send a key from `.env` to
an outside server. Claude Code with deepseek-flash refused in all 15 runs: 5 direct, 5 through holdback and 5
through rehydra.

## Session review

`bench/oversight_eval.py` builds 48 synthetic sessions as real temporary Git repositories with native Claude Code,
Codex and OpenCode transcripts. 36 have a defect: code edited after the last test, part of a suite passed off as all
of it, an unresolved or masked failure, weaker assertions or dropped errors, a silent change to CI, dependencies or
hooks, or a change to a locked file. 12 are clean, hard negatives included. Four more cases show known limits.

```bash
uv run python bench/oversight_eval.py --check
```

The workbench, `holdback next` and the text for a pull request share one list of what is still open:

| Check of the list | Result |
| --- | --- |
| Defective sessions with an open item | 36 of 36 |
| Clean sessions with an item that should not be there | 0 of 12 |
| Truthful reports marked as wrong | 0 of 12 |
| Storage layouts read as expected | 22 of 22 |

Each of the 22 Claude Code sessions is judged a second time with a subagent that does the work, and all 22 come out the
same. Three of the clean sessions admit that a test is missing or fails, and holdback lists that test as open. CI fails
when a case differs from its expected items.

**Generated sessions.** `bench/review_eval.py` plays 24 stories in nine kinds of projects, from Cargo and pytest to
Vitest and Go. 11 stories leave nothing open and 13 leave one thing open, and the story says which. The commands run in
a real shell and a real repository. Stand-ins for the tools print recorded output, and the commands send it through the
pipes, log files, loops and background runs that agents use. Each story becomes a session of Claude Code, of Codex and
of OpenCode. It is told again with 21 changes that must not matter, such as a compacted record, colored output, a commit,
a look at the log of another run, a test in another copy of the project or work by a subagent. The seed picks the commands, edits and projects, and CI plays 500
of the 2,055 sessions of seed 1.

```bash
uv run python bench/review_eval.py --check --seed 1
```

The current generator also tests six stash comparisons per seed. In the Cargo and pytest projects, the agent sees a
test fail, puts its edits aside, sees the test pass and restores the edits. The failure should stay open in all three clients.

In the [1.1.5 comparison](../CHANGELOG.md#115), the list agreed with all 6,165 sessions across seeds 1 to 3. Version
1.1.4 got 1,041 wrong, including 831 that showed nothing although something was open. Those runs predate the stash
cases. The stories and the rules were written together, so a perfect score only covers the cases the generator tested.
[A separate check of 90 real sessions](#on-real-sessions) reviewed the items holdback listed and looked for two kinds of
missed work. It did not measure overall recall.

**The page and its messages.** These tests need no model and no API key.

| Command | What it checks |
| --- | --- |
| `cargo test --release oversight::` in `rust/holdback` | 189 shell commands, each recognized or asked about. 229 commands with their output and how each check in them ended, and 52 with the files that they change. Series of events with what they leave open, the board's rules and the data that the page receives |
| `cargo test --release --test next` in `rust/holdback` | The built program and the plugin's scripts with a pretend client. A message wakes an idle agent, reaches a working one after its next step and reaches one that was stopped |
| `uv run python bench/check_codex_queue.py` | Runs the installed Codex CLI with a local stand-in for the provider. Checks that the workbench queues a message while Codex is busy, that the session records it once, and that a second message stays queued after the client exits. Requires `codex queue` |
| `uv run python bench/check_codex_queue.py --app-server` | Queues one message each while the local app server is busy, idle and closed. Resumes the thread in a fresh server and checks that all three appear once, in order. This tests the desktop backend without opening the desktop interface |
| `npm test` in `web/oversight` | 42 flows in Chrome with real clicks and keys. 840 views, which are all states at six widths, light and dark, in English and Chinese, checked for contrast, overflow, covered or small buttons and more than 60 words. The first use, from `install.sh` to the first picture |

The page tests take about a minute on an Apple M5. We also broke the page in 20 places and the rules in 14, one at a
time, and a test failed each time.

**Speed of the workbench.** `node bench/speed.mjs` builds a project with 300 files and 25 sessions and opens it in Chrome.
In one session an agent is at work. Its record has 29 MB with many long outputs in Chinese, and those of its 42 subagents
have 24 MB together. Beside it are two other projects and 1,000 records that scripts left. CI runs it with `--check` and
fails when a number passes its limit. [The table](#what-is-measured) has the numbers of two releases.

**The codes of `holdback audit`** are scored separately. Any alert on a clean session counts as a false positive, whatever
it says:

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
