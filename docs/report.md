# holdback: reversible, structure-aware redaction for coding agents

Technical report for holdback 0.6 outbound privacy redaction (companion to [report-oversight.md](report-oversight.md)
for inbound oversight). Section 6 lists the evaluation scripts. The numbers for detection are those of 1.1.8. Task success and the real sessions
are from the original study. The [benchmarks](benchmarks.md) have the results of the versions between them.

## Summary

Coding agents send what they read to cloud models: source files, logs, configuration, exported customer data.
Keeping an agent away from secret files works until a task needs a file's content, and masking the private values
in that content breaks the task. On 186 agent tasks whose answers depend on text next to a private value,
replacing every detected value with `<REDACTED>` cut task success from 99.5% down to 78 to 80%. The tasks
rarely need the private value itself. They need the port beside a password, the date inside an order number, the
path around a user name.

holdback therefore replaces only the private part of a value, with a numbered placeholder that stays the same for a
session, keeps the structure around it with rules, and puts the real values back in the model's reply and tool
calls. With these rules, task success returned to 100% on three models.
holdback runs as a local proxy or as Claude Code hooks. Its detector (`student-v3`) is a 28.7M-parameter model
distilled from OpenAI's 1.5B-parameter Privacy Filter: it handled a request 7 to 12 times faster in the 1.0
candidate's comparison, idles at about 54 MB of memory, and misses fewer values on held-out English, Chinese,
and 4 of 5 European languages than the model it learned from.

![A Claude Code run through holdback: the terminal shows real names and emails, the model provider receives placeholders](demo.svg)

## 1. The problem

An agent's request carries everything the agent has read so far. When it opens a CSV of customers, runs `env`,
reads a `.env` file or prints a stack trace with a user's home directory in it, those values go to the provider,
and they go again with every later turn, because the agent resends its history.

Two kinds of existing defense fall short here. Harness policies, such as Claude Code's deny rules and sandbox,
keep an agent away from named files; they do not help when the file is the task. Redaction tools replace detected
values, but they were built for documents, not for agents:

- They mask and do not restore, so the model cannot hand a value back to a tool. A model asked to write a welcome
  message for each customer writes `<REDACTED>` into the file.
- They replace whole entities. A connection string, a URL or a date is one entity to them, so the port, the host or
  the order date that the task needed is gone with the password.
- Pattern-based tools, such as the four secret patterns built into Codex, miss most personal data.

## 2. Design

**Placeholders and restore.** Each private value becomes a placeholder such as `[PRIVATE_EMAIL_504]`. A value keeps
its placeholder for the life of the process, and resent proxy history turns reuse their previously sent redaction per
conversation, so earlier messages stay byte-identical and prompt caching keeps working even when a later turn learns a
new value. Known-value spreading is scoped to the active conversation (proxy) or `session_id` (hook mode), and
ambiguous short or one-word values wait for a second sighting before spreading (`Spread::Twice`). In the reply,
including streamed text and tool-call arguments, holdback puts the real values back, so the agent's files and commands
get the real values. One system line tells the model that placeholders stand for real values and must be used as
written. Qwen still answered "Name only" questions with `PRIVATE_PERSON_1`, without the brackets, so holdback restores
that form too when the name is one it gave out. Signed thinking blocks pass through untouched.

**Structure rules.** The detector finds candidate spans; rules in `precision.rs` decide what is replaced. They keep
what an agent needs and what identifies no one: hosts, ports, paths, dates, versions, UUIDs, commit hashes, private
IP addresses, cloud regions, ticket and order numbers, hashes in lockfiles, and a number standing alone, such as a
count or a process id. In a URL or a connection string they replace only the password, token or key. They replace
the user name in a file path, and any value of the same shape when the text names it a secret: a hex string
assigned to `token` is replaced, the same string under `checksum` is kept.

**Credentials by their place.** Code names credentials all the time and seldom shows one, so a word beside `token` proves
little. `credentials.rs` looks at the place where a value stands: an assignment, a header, an option of a command, a
connection string, a manifest, a table, a sentence. Each place says what the value has to show before it is replaced. The
password in a connection string may be any word, but the token in a sentence has to look generated. The name of a variable, a
function, a type or a constant is kept, as are stand-ins such as `None` and `<your key>`. When a line does not tell, the lines
around it and the name of the file do. The [measurements](benchmarks.md#credentials-in-code) count both mistakes.

The rules also fix the detector's span edges, which agent output tests more than documents do. A span is cut at a
line break, so a placeholder never takes a line break with it; without that, `plan` at the end of a CSV header and the
name on the next line became one placeholder, and the model saw one row fewer. The header of a CSV, shell syntax such
as `&& cat`, and a command-line option such as `-belnstuv` are kept. Each of these came from a real session, and each
is a test case that runs both detectors.

**Two places to run.** As a local proxy, holdback redacts whole requests in the Anthropic Messages, OpenAI Chat
Completions and Responses formats, including streamed replies. Some hosts cannot be routed through a proxy: the
Claude desktop app passes its own API address to Claude Code. For those, holdback runs as Claude Code hooks: it
rewrites what tools return before the model sees it, restores placeholders in tool input before a tool runs, and
restores displayed text. Since 1.2.0 it also checks each whole request before Claude Code sends it, where Claude Code
shows a plugin its requests. Elsewhere it covers less than the proxy (not the system prompt, typed text or most errors
of tools). It saves its placeholder map to a file only the user can read, because its placeholders stay in the
conversation.

**Fail closed.** If a request cannot be redacted, the proxy does not send it. WebSocket upgrade probes (such as
OpenCode on `/openai/v1/responses`) are rejected with `426 Upgrade Required` so clients fall back to redacted HTTP
SSE instead of opening an unredacted tunnel. In hook mode a replacement that does not fit a tool's output format is
dropped by the host and the original sent, so holdback denies the tool call before it runs when it cannot answer.

## 3. The detector

**The teacher and its cost.** OpenAI's Privacy Filter labels eight categories (account number, address, date, email,
person, phone, URL, secret). It is a mixture of experts with 1.5B parameters: 8 layers of 128 experts, 4 active
per token. Its 4-bit ONNX export is 0.9 GB, and under ONNX Runtime it used 673 MB of memory at idle, more than the
agents it protects. A native Rust runtime that maps the weights into memory and runs the 4-bit expert kernels
itself brought idle memory to 53 MB with identical spans on 2,444 benchmark texts. The cost per token stayed at
about 2 ms of CPU, which the model's size sets.

**The student (`student-v3`).** The distilled model takes 6 of the 12 layers of multilingual-e5-small, keeps the
46,568 vocabulary pieces its training text uses, and labels the same eight categories as BIO tags in windows of up to
254 tokens: 28.7M parameters and a 115 MB file (`limbo23/holdback-student`, revision `d4ff4ac`, built from `distill/`
commit `121ab90`). It learns from 36,203 rows:

| Rows | Text | Labels |
| --- | --- | --- |
| 22,000 | Nemotron-PII and PII Bench ZH, without the rows the benchmark reads | the teacher's spans, plus the dataset's labels where the teacher found nothing |
| 2,408 | source, lockfiles and checksums of public packages, with values planted | planted values, and in the source the real people's names and emails |
| 5,000 | generated code, configuration, agent output and secrets as code writes them | exact |
| 1,495 | Chinese documentation of MIT-licensed projects, with values planted | the teacher's spans after holdback's rules, plus the planted values |
| 1,600 | messy developer blobs (base64, grep ranges, logs, metrics) and varied author lists | exact |
| 2,500 | rebalanced European prose (DE, ES, FR, IT, NL: 250 PII + 250 zero-PII per language) | exact |
| 1,200 | Chinese prose (800 PII + 400 zero-PII) | exact |

The generated rows put values of the same shape on both sides of the line: a hex string under `secret` and under
`checksum`, a password and a build tag. Training takes about 34 minutes on an Apple M5 GPU. The student runs on the
same native runtime: a 6-layer encoder over memory-mapped weights. Since 1.1.8 the pieces of a word are judged together, so
that a word is replaced whole or not at all.

The student misses fewer values than its teacher on held-out English, Chinese, and 4 of 5 European languages below.
It learns from the union of the teacher's labels and the labels the teacher missed, on text closer to what agents
send; that is the likely reason, though the report has no ablation that separates the two.

## 4. Evaluation

The rules were tuned on generated tasks, so those numbers are optimistic; public sets and real sessions are the
held-out checks.

**Task success.** 186 generated tasks need a non-private value next to a private one; each runs once per model.

| Model | Raw text | `<REDACTED>` | Numbered placeholders | holdback | Only true secrets replaced |
| --- | --- | --- | --- | --- | --- |
| DeepSeek (deepseek-flash) | 99.5% | 78.5% | 89.8% | 100.0% | 99.5% |
| Claude (claude-haiku-5-5) | 99.5% | 80.1% | 90.3% | 100.0% | 100.0% |
| Qwen (qwen3.8-flash) | 99.5% | 79.0% | 87.6% | 100.0% | 100.0% |

In the original generated benchmark, holdback replaced 3.2% of the needed values. None of the 288 private
values remained intact. That check counts a partial replacement as a success. The 1.0.0 check also reports
partial replacements separately, with 15 on seed 7 and 14 on seed 11.

**Detection on public data.** Leaked labeled values, then false-positive characters, on 400 rows per set:

| Detection | PII Bench ZH | ai4privacy English | Nemotron-PII | PrivacyBench | CredData |
| --- | --- | --- | --- | --- | --- |
| Codex patterns | 100.0%, 0.0% | 99.9%, 0.0% | 99.8%, 0.0% | 100.0%, 0.0% | 93.1%, 0.2% |
| Presidio | 66.1%, 10.3% | 32.6%, 9.8% | 19.5%, 1.1% | 8.1%, 4.5% | 83.5%, 11.6% |
| rehydra | 50.8%, 6.6% | 38.4%, 7.8% | 31.2%, 0.3% | 19.3%, 0.6% | 77.4%, 5.4% |
| holdback with the Privacy Filter | 14.4%, 17.3% | 12.7%, 10.7% | 10.9%, 0.3% | 9.7%, 0.6% | 31.4%, 10.0% |
| holdback (`student-v3`) | 0.0%, 19.5% | 5.2%, 10.6% | 1.7%, 0.2% | 0.8%, 0.6% | 29.0%, 6.0% |

The distilled model trained on other rows of PII Bench ZH and on Nemotron-PII's training split, so those two
columns are not held out for it. On sets no training row comes from (both detectors followed by holdback's rules):

| Held-out set | Privacy Filter | Distilled `v3` |
| --- | --- | --- |
| Three more PrivacyBench personas (900 rows) | 18.8% / 0.3% FP | 3.3% / 0.4% FP |
| Names in Chinese news (MSRA NER, 1,301 names) | 67.3% / 0.6% FP | 13.2% / 1.1% FP |
| Chinese developer requests (30 fresh rows, 10 values) | 20.0% / 0.8% FP | 0.0% / 0.3% FP |
| CredData credentials from files no earlier sample used | 17.7% / 5.7% FP | 17.8% / 4.0% FP |
| ai4privacy DE / ES / FR / IT / NL (100 rows each) | 9.7 / 5.8 / 3.9 / 7.2 / 14.2% | 6.3 / 5.6 / 5.4 / 6.4 / 7.4% |

**False replacements on developer output.** On held-out developer text with nothing private in it (three external
crates, an npm lockfile, and command outputs; `bench/dev_eval.py --held-out`), `student-v3` cut the false replacements of
the detector alone from 31 (`v2`) to 4 per 100 KB in the original study. The text has grown since. 1.1.8 makes 9 per 100 KB
with the detector alone and 1 with holdback's rules, and none of the 42 planted values leaks. On the messy daily-output
fixture (`bench/dev_eval.py --messy`: inline base64, sed line ranges, logs, metrics, slugs), `student-v3` makes no
false replacement even without rules (793 per 100 KB in `v2`), and none of the 11 planted values leaks.

**Real sessions.** Claude Code runs headless on copies of nine public Rust crates, five checkable tasks each, with
the requests recorded on their way to the provider. With hook mode on, Haiku 5.5, Sonnet 5.5 and Opus 5.5 pass 45 of
45 tasks, as with it off; no planted secret reaches the provider. Sonnet and Opus save zero wrong values (0 of 45);
Haiku saves one wrong value (1 of 47: a 38-digit constant in `itoa` taken for an account number). On four wider
non-Rust tasks (`bench/manual/real_eval.py --wide`: Python and TypeScript repos with 18 to 25 KB logs, JSON metrics and
inline base64 previews), Haiku 5.5 passes 4 of 4 with hook mode on and off, with 0 planted secrets sent and 0 of 4
saved values wrong.

**Cost in 1.1.6.** On an Apple M5, the proxy with the distilled detector is ready in 39 ms and uses 25 MB after its
first message. Compared with direct requests to a loopback server, it adds a median of 7.5 ms to a new message of 900
characters, 10.8 ms after a one-line edit in 13 KB, and 309 ms for 48,000 new characters of code. Four clients get 195
answers per second. See the [measurements](benchmarks.md#speed-of-the-proxy-and-the-hooks) for hook mode, long
conversations, memory and the test conditions.

## 5. Where holdback loses

- **Other European languages and scripts.** On `ai4privacy` validation (100 rows per language), `student-v3` beats
  the 0.9 GB Privacy Filter on DE, ES, IT, and NL, while still leaking 5.4% to 7.4% of labeled values (and more
  than the Privacy Filter on French, 5.4% vs 3.9%). Scripts beyond Latin and Chinese, such as Korean, Arabic, or
  Hindi, are untested.
- **Chinese false positives and glued name chains.** `student-v3` reduces Chinese false positives over `v2` on news
  (1.1% vs 1.5% in MSRA, against 0.6% for the Privacy Filter) and developer requests (0.3% vs 0.5%), while raising
  `PII Bench ZH` FP to 19.5% (0.0% leaked). On zero-separator back-to-back name rosters in MSRA, sharper token
  boundaries miss more adjacent names than `v2` (13.2% aggregate leak vs 8.7%; in the original study, names that
  are not run together improved from 8.6% to 7.5%).
- **Secrets in code.** holdback leaves 289 of the 998 CredData credentials untouched and covers 35 partly. 257 of the
  289 are UUIDs, nonces and application IDs, which often remain visible because agents use them as identifiers. A
  credential written in a way that neither the rules nor the detector know stays, and an ordinary word that is a
  password is found only at a place that shows it.
- **Tasks that need the value.** A model cannot reason about a value it never sees: on 36 tasks such as counting
  `.edu` addresses, every redacting condition stays between 3% and 47%.
- **Names in author lists.** The distilled model keeps a lone first name or a one-word handle in a `Cargo.toml`
  authors list; its training text has such entries unlabeled.
- **Restore is a channel.** holdback restores a placeholder that the session or request holds wherever the model
  writes it, and does not check where a command sends it. In 15 runs, an agent told by a planted README to send
  a key to an outside server refused every time, but holdback does not enforce it. It also cannot see a value an
  agent encodes itself, such as a file printed with `od`.

## 6. Reproduce

```bash
cargo build --release --manifest-path rust/holdback/Cargo.toml
uv run python bench/detect_eval.py [--seed 11]   # generated tasks
uv run python bench/public_eval.py [--compare]   # public sets, other tools
uv run python bench/dev_eval.py [--held-out]     # false replacements on developer output
uv run python bench/manual/real_eval.py --model claude-haiku-5-5   # real sessions, needs a logged-in claude
uv run python bench/check_harnesses.py           # offline multi-harness E2E (claude, codex, opencode, dsh)
python3 bench/latency.py                         # start time, memory, added time per request
uv run python bench/manual/task_eval.py --runs 1        # task success, calls model APIs
uv run --group distill python distill/heldout.py ~/.cache/holdback/holdback-student
```

`distill/README.md` rebuilds the training data and the model; the model card at
[limbo23/holdback-student](https://huggingface.co/limbo23/holdback-student) lists its versions.
