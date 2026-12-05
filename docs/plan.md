# Plan to holdback 1.0

This page is the work plan from 0.6.1 to 1.0.0. It is written for coding agents: each milestone is a brief that
an agent with no other context can carry out. It describes `main` at `e76b4ea` on 2026-12-04. The
[changelog](../CHANGELOG.md) has the release history, and git history has the earlier version of this page.

## How to use this page

The maintainer assigns one package, such as P2.1, or one whole milestone to an agent:

```text
Read AGENTS.md and docs/plan.md. Do package P2.1 of milestone M2.
Follow "Rules for every agent" and report in the format given there.
```

The agent reads [AGENTS.md](../AGENTS.md), the sections of this page up to and including the rules, and its own
brief. It checks the brief's starting state before changing anything, does its packages in order, runs the
checks, updates the status table and the log on this page, and reports.

Three kinds of step belong to the maintainer, and each brief lists them: decisions, anything that shows real
values, and anything that leaves the machine (push, tag, release, post).

## What 1.0 promises

1.0 is a promise to users. The milestones exist to make each line below true and checkable, and M1 turns the
list into user-facing text.

| # | Promise | Made true by |
| --- | --- | --- |
| 1 | A value that holdback detects does not reach the model provider, on the supported clients and protocols. A request that cannot be redacted is not sent. | M0, M3, M4 |
| 2 | No web page, no other user of the machine and no content that the agent reads can make holdback reveal a value. | M0, M3 |
| 3 | In daily work at most 5% of replacements are wrong, and agents complete the benchmark tasks as often with holdback as without it. | M2, M4 |
| 4 | The limits are published for the released build: what the detector misses on public data, and what hook mode does not cover. | M4 |
| 5 | Commands, environment variables, the placeholder format and the saved files keep working through every 1.x release. Upgrade and removal are tested. | M1, M7 |
| 6 | Installation works on clean macOS and Linux machines. | M4, M7 |
| 7 | People outside the project have used it, and their reports were answered. | M6 |

The review workbench ships in 1.0 as a preview unless decision D2 changes that: its measured results are current
for the release, and its file formats can still change.

## Where the project stands

State on 2026-12-04:

| Area | State |
| --- | --- |
| Releases | 0.6.1 is the latest release. `main` holds one unreleased commit: `holdback init --undo` and the Codex key check. Twelve versions were tagged between 2026-11-17 and 2026-12-04, five of them in the last three days. |
| Security | A review on 2026-12-04 found seven issues, S1 to S7, measured against the list in [SECURITY.md](../SECURITY.md). Five were reproduced on an isolated instance, one in part, and one follows from the code. A private brief has the details (see M0). |
| Daily use | The only measurement of real use ran on 0.2.3. Of 140 newly saved values, 44 were wrong, 95 could not be judged from their masked shape and 1 was right: at least 31% wrong against a bar of 10%. No measurement exists for 0.4 to 0.6. |
| Benchmarks | The detection and developer-output tables were rerun for `student-v3`. The answer cache behind the task-success table was last written on 2026-11-20. The real-session table dates from 0.3.0 and `student-v2`. |
| Clients | Claude Code, Codex, OpenCode and `dsh` pass the offline harness check. Codex has not been checked with GPT models. The client versions that passed are not recorded per release. |
| Workbench | The field audit covers 20 Claude Code and Codex sessions on the 0.5.0 binary: 12 of 13 alerts were true. No OpenCode session was audited, and the 0.6.1 redesign came later. |
| Adoption | No stars, forks, outside issues or outside pull requests. Six unique visitors in 14 days. The Hugging Face trial opened on 2026-11-26 and has no reply; its review is due on 2026-12-10. The announcement planned since 0.2 has not been posted. |
| Release engineering | CI runs on Linux. The release workflow builds four targets and checks three on clean runners, all but `x86_64-apple-darwin`. Each archive has a SHA-256 file. Dependencies are not audited, builds are not attested, and workflow actions are pinned by tag. |

Features have outrun validation. Each release since 0.3 added a capability while the daily-use sample and the
announcement stayed open, so the evidence behind the README describes older builds. This plan adds no feature.
It fixes the security issues, writes down the promise, measures the build that will ship and puts that build in
front of outside users.

The earlier version of this page left four items open. The daily-use sample is M2. The announcement and the
Hugging Face review are M6. The human study, the egress guard, npm packaging and new clients are under
[Not in 1.0](#not-in-10).

## Milestones

| ID | Milestone | Ships as | Depends on | Status |
| --- | --- | --- | --- | --- |
| M0 | Security patch and feature freeze | 0.6.2 | none | P0.1 to P0.4 in `f0a175e`, pushed, not tagged; P0.5 waits for D1 |
| M1 | The 1.0 promise in writing | with 0.7.0 | M0; D2, D3, D4 | not started |
| M2 | Daily-use precision | 0.7.x | M0 | not started |
| M3 | Open security findings and supply chain | 0.7.0 | M0, M1 | not started |
| M4 | Measure the release candidate | no release | M2, M3 | not started |
| M5 | Workbench evidence | no release | M0 | not started |
| M6 | Beta and outside users | 0.9.0 | M4, M5 | not started |
| M7 | 1.0.0 | 1.0.0 | M6 | not started |

M0 comes first. M1, M2 and M5 can then start together. M3 starts once the maintainer has approved M1's threat
model. M4 starts after M2 and M3 are done, because it measures the code they change. M6 and M7 each last at
least 14 days by the calendar.

The estimate is about seven weeks if every gate passes on the first try, which puts 1.0 in late January 2027 at
the earliest. M2 and M6 are the likely delays, because both depend on real use that agents cannot produce.

Two agents must not edit the same file at the same time. Each milestone owns these files while it is active:

| Milestone | Files |
| --- | --- |
| M0 | `rust/holdback/src/server.rs`, `protocols.rs`, `hooks.rs`, `oversight/watch.rs`, the hook client in `main.rs`, `bench/check_hooks.py`, the changelog and the version files |
| M1 | `SECURITY.md`, the stability and support sections of `docs/usage.md` and `docs/usage.zh-CN.md` |
| M2 | `rust/holdback/src/precision.rs`, the spread and review code in `vault.rs`, the `review` command in `main.rs` |
| M3 | `hooks.rs`, `protocols.rs`, `server.rs`, `oversight/watch.rs`, `.github/`, and the parts of `vault.rs`, `main.rs` and `web/oversight/` that the brief names |
| M4 | `docs/benchmarks.md`, the reports, the README evaluation table, their Chinese pages, one new workflow |
| M5 | `rust/holdback/src/oversight/` except `watch.rs`, `web/oversight/`, `docs/report-oversight.md` |
| M6 | `docs/community-trial.md`, `.github/ISSUE_TEMPLATE/` |
| M7 | The version files, the changelog, this page |

M2 and M3 both change `vault.rs` and `main.rs`. Finish P2.2 before P3.1 starts, or give both to one agent.

## Decisions for the maintainer

Each decision has a default. Agents work from the default until the maintainer changes it on this page.

| ID | Decision | Default | Alternative and its cost |
| --- | --- | --- | --- |
| D1 | Feature freeze from 0.6.2 to 1.0 | Yes: only fixes, hardening, measurement and docs. | Freeze the privacy layer and keep building the workbench under its preview label. M2 stays valid while detection, rules and the vault are unchanged; M5 reruns for each workbench change. |
| D2 | Workbench status in 1.0 | Preview. Its results are measured for the release; `.holdback.toml`, `audit --json` and the lock state can change in a minor release. These formats are less than a week old and no outside user has tried them. | Stable. M5 adds format documentation and tests, and a later format change needs a major version. |
| D3 | Egress guard: checking where a command sends a restored value | Not in 1.0. The threat model documents the remaining risk: injected text can make an agent send a value that its session holds, as it could without holdback. | A guard for hook mode with rules per tool and a path that asks the user. It needs a policy file and user feedback, and adds weeks. |
| D4 | Finding S6: fix it, or narrow the promise | Fix it in M3 (P3.3). | Narrow the promise in SECURITY.md and the guides, as the brief's S6 section describes. Saves about two days. |
| D5 | Daily-use bar | At most 5% wrong, counted by saved value and by replacement; at most 10% undecided; at least 100 judged values from three working days on one build. | The 0.2 bar of 10% wrong. |
| D6 | Outside-user bar | Five confirmed users during at least 14 days of beta, with a decision point 28 days after the first post. | Release 1.0 without the bar and say so in the release notes. |
| D7 | Version path | 0.6.2, 0.7.0, 0.9.0 as a normal release so that the install script and Homebrew deliver the beta, then 1.0.0. | Release candidates published as prereleases, which the install script's `latest` link skips. |
| D8 | Codex with GPT models | Run `bench/check_agents.py` once in M4 with an OpenAI API key. | Keep the limit sentence that the docs have today. |

## Rules for every agent

1. **AGENTS.md binds.** Read it first: the invariants, the table of checks per change, the commit rule and the
   rule to keep English and Chinese pages in sync.
2. **Stay in your package.** Stop and report if the work needs a file outside your milestone's list, a new
   feature (D1), or a decision that this page leaves to the maintainer.
3. **Design first where the brief says so.** Write the note, report it, and wait for the maintainer's approval
   before writing code.
4. **Never touch the live instance.** A developer machine may run holdback on port 8787 with the user's real
   values. Do not drive, restart or stop it. For every test use another port and scratch folders in
   `HOLDBACK_STATE_DIR` and `HOLDBACK_CONFIG_DIR`; each bench script's docstring has the command, and the local
   `verify-holdback` skill does it for you if your checkout has one. A bare `holdback review`, `reset`, `prune`,
   `keep`, `replace`, `init`, `setup` or `service` acts on the user's real setup.
5. **Made-up values only** in code, tests, fixtures, docs and reports, and none that matches a real key format.
6. **Your own session may run under holdback.** Tool output then shows placeholders. Follow your session's
   placeholder note. In checks, assert with counts (`grep -c`) and read placeholders from evidence files instead
   of typing them.
7. **Security details stay private.** Name a finding by its ID only: S1 to S7, M0-1 to M0-6. Until its fix is
   public, what the finding is, how to reproduce it and what the fix must do stay in the brief, out of this page,
   commit messages, pull requests, issues and public docs. The fix's changelog entry then describes it.
8. **Evidence.** Run `cargo build --release` before any bench script, because `cargo test` does not rebuild the
   binary the scripts call. Results go to `bench/results/`, which git ignores. Every number in a report names its
   command and its result file.
9. **Git.** Do not push, tag, publish, edit a release or post anywhere. Commit only if your assignment says so,
   with a message of one line and fewer than eight words.
10. **This page.** Set your milestone's status in the table and add one dated line to the [log](#log) before you
    report.

The build block, which most briefs call for:

```bash
cd rust/holdback
cargo clippy --release --all-targets -- -D warnings
cargo build --release
cargo test --release
```

The report format:

```text
Package: P<milestone>.<n>, and its title
Outcome: done | partly done | blocked
Changes: each file with one line on what changed; commit hashes if you committed
Checks: each command with its result in numbers and the path of its result file
Not done or not verified: each item with the reason
For the maintainer: steps and decisions that are now due
```

## M0: security patch and feature freeze (0.6.2)

**Goal.** Release 0.6.2 with fixes for S1 to S4 and the unreleased setup work, then freeze features.

**Evidence.** The private brief `.claude/plans/security-brief.md` describes each finding, its evidence folder
and the behavior the fix must show. Git ignores `.claude/`, so the brief exists only in the maintainer's
checkout. If your checkout lacks it, stop and ask for it.

| Finding | Area | Status on 2026-12-04 |
| --- | --- | --- |
| S1 | Local-request checks on the proxy path | Reproduced |
| S2 | Cross-site requests to endpoints that change state, on both servers | Reproduced for one endpoint, the others follow from the code |
| S3 | Redaction of tool arguments in proxy mode | Reproduced in three protocols |
| S4 | Restore into tool input in hook mode | holdback's side reproduced; the client's side is P0.3's first step |

**Starting state.**

```bash
git log --oneline -1                          # e76b4ea or a later commit
grep -n '^version' rust/holdback/Cargo.toml   # 0.6.1
grep -n '^## Unreleased' CHANGELOG.md         # the setup work waits here
```

**Packages.** P0.1, P0.2 and P0.3 touch different files and can run in parallel. P0.4 follows them.

| ID | Package | Files | Accepted when |
| --- | --- | --- | --- |
| P0.1 | Fix S1 and S2: one guard for every route of both servers | `server.rs`, `oversight/watch.rs`, the hook client in `main.rs` | The brief's router tests exist, fail on `e76b4ea` and pass now. The reproduction returns 403 and the upstream receives nothing. |
| P0.2 | Fix S3: protocol key names inside tool arguments | `protocols.rs` | One test per protocol as the brief describes. The existing prompt-cache test still passes. |
| P0.3 | Fix S4: confirm at the provider, then stop restoring into model-facing tools; review the skip list of `map_strings` | `hooks.rs`, `bench/check_hooks.py`, the hook-mode section of `docs/usage.md` and `docs/usage.zh-CN.md` | The new subagent case in `bench/check_hooks.py` shows the planted value at the provider on `e76b4ea` and zero planted values after the fix. One test per tool name. |
| P0.4 | Prepare 0.6.2 | `CHANGELOG.md`, `rust/holdback/Cargo.toml`, `rust/holdback/Cargo.lock`, `web/oversight/package.json`, `web/oversight/package-lock.json` | The changelog has a 0.6.2 section that holds the `Unreleased` items and one or two sentences per security fix: what was wrong and that users should upgrade. |
| P0.5 | State the freeze | `AGENTS.md` | One line under "Project rules" links this page and states D1. |

If a file under `plugins/claude-code/` changes, raise the version in
`plugins/claude-code/.claude-plugin/plugin.json`, because Claude Code caches the plugin by version.

**Out of scope.** S5, S6 and S7, which need design and belong to M3. Any change to detection or rules.

**Checks.**

1. The build block.
2. `uv run python bench/check_harnesses.py`, which runs offline.
3. `bench/check_proxy.py`, then `bench/check_agents.py` for Claude Code, Codex, OpenCode and `dsh`, against an
   isolated proxy with `HOLDBACK_DUMP` set.
4. `bench/check_hooks.py` and `bench/real_eval.py` on `claude-haiku-5-5` and one more model.
5. `uv run python bench/oversight_eval.py`.
6. Each reproduction from the brief, rerun on an isolated instance, reported as counts.

**Done when.** Each of S1 to S4 has a test in the repository that fails before the fix and passes after it. All
six checks pass. The brief marks the four findings as fixed with their commits.

**Maintainer steps.** Review and push. Tag `v0.6.2`, publish the draft that the release workflow creates, and
update the Homebrew formula. Upgrade the installed binary on the machine that serves daily use. Decide whether
S1 and S3 warrant a GitHub security advisory. Confirm D1.

## M1: the 1.0 promise in writing

**Goal.** SECURITY.md holds a threat model, the user guide says what is stable and supported in 1.0, and every
guarantee names the test or check that backs it.

**Evidence.** SECURITY.md lists three kinds of security bug and no model of who can do what. No page says which
commands, variables and file formats a user can rely on. "Official release" has no written definition besides
the table at the top of this page. The brief's sections on S5 to S7 state behavior that M3 adds, and the threat
model includes it.

**Starting state.** M0 is merged. D2, D3 and D4 have a decision or stand at their defaults.

**Packages.** One agent can do all four. The text describes holdback as of 0.7.0 and is merged with that
release, so it does not announce a guarantee before M3 delivers it.

| ID | Package | Files | Accepted when |
| --- | --- | --- | --- |
| P1.1 | Threat model: the assets (values, the saved map, transcripts shown by the workbench), the actors (the model provider, a web page in the user's browser, content the agent reads, another user of the machine, a process running as the user), and for each actor the guarantee and the limit | `SECURITY.md` | Each guarantee is one sentence with the name of its test or bench script. A process running as the user is stated as out of scope. D3's remaining risk is stated in plain words. |
| P1.2 | Stability statement: commands and flags, the environment variables in one table (AGENTS.md has the list today), the placeholder format, `values.json` and `lists.json` with their migration rule, the proxy routes of the supported protocols. Named as free to change in a minor release: the detector model and rules, the status page, added `--json` fields | `docs/usage.md`, `docs/usage.zh-CN.md` | A reader can tell for any command or file whether 1.x keeps it. The workbench follows D2. |
| P1.3 | Support table: the four release targets with "built and checked" or "built only", the four clients with their modes, and a column for tested versions that M4 fills | `docs/usage.md`, `docs/usage.zh-CN.md` | The table agrees with `.github/workflows/release.yml` and `rust/holdback/src/setup.rs`. |
| P1.4 | A table from each guarantee to its test, for M3 and M7 | The report, then `SECURITY.md` if the maintainer wants it public | Every guarantee that is not yet true appears as a package in M3. |

**Out of scope.** Code changes. New promises beyond the table at the top of this page.

**Checks.** Links resolve. Each English page and its Chinese page say the same. No sentence promises more than
its test shows.

**Done when.** The maintainer has approved the threat model and the stability statement.

**Maintainer steps.** Decide D2, D3 and D4. Approve the text.

## M2: daily-use precision

**Goal.** On the maintainer's real work, at most 5% of what holdback replaces is wrong, measured on one build
with a method that leaves at most 10% undecided (D5).

**Evidence.**

- The 0.2.3 sample failed its bar, and its method could not decide two thirds of the values, because a masked
  shape rarely shows whether a value is private. Wrong values by label: secret 26, person 9, account number 4,
  URL 3, address 1, date 1.
- The collector lives outside the repository in `~/.local/state/holdback/daily-use-0.2.3/` (scripts `mark` and
  `review`, started by the LaunchAgent `local.holdback.daily-use-023`). It is pinned to 0.2.3 and leaves out
  values saved by later builds.
- On 2026-12-04, in a hook-mode session with 0.6.0 installed, placeholders stood where the documentation has the
  word `pass` and where benchmark tables have model names. A short common word that is saved once is replaced at
  every later occurrence in the session, so one wrong value can cost dozens of replacements. The earlier measure
  counted saved values and did not see this.

**Starting state.** 0.6.2 or later is installed for daily use. The old collector is still loaded.

**Constraint.** Agents never see real values. The maintainer judges in their own terminal. Every file an agent
reads holds labels, shapes, counts, verdicts and reason codes.

**Packages.**

| ID | Package | Files | Accepted when |
| --- | --- | --- | --- |
| P2.1 | Measurement note, design first. Read the old collector, `vault.rs` (`EntryMeta`, `Seen`, `log_sighting`, `review`) and the `review` command, then propose the judged set, the judging step, the verdict file and the two metrics | A note in the report | The note meets the six requirements below and the maintainer has approved it. |
| P2.2 | Build the judging step, most likely as a mode of `holdback review`, with tests on made-up values | `main.rs`, `vault.rs` | A dry run on an isolated instance produces a verdict file with no value in it (`grep -c` of each made-up value prints 0). |
| P2.3 | Round 1: after the maintainer's window and judging, compute both metrics with 95% Wilson intervals and rank the wrong classes by replacement count | `bench/results/` | The report has the counts, the intervals and the ranked classes. |
| P2.4 | Fix each class that is among the top five or above 1% of replacements: reproduce it with made-up values of the same shape through `holdback spans`, fix the rule in `precision.rs` or the spread rule in `vault.rs`, and add the case to the real-detector test in `precision.rs`. Start with the short common word that spreads | `precision.rs`, `vault.rs` | Each class has a case that fails before and passes after, and no benchmark is worse beyond the one or two counts that [benchmarks](benchmarks.md) names as noise. |
| P2.5 | Round 2 on the fixed build. Repeat P2.3 to P2.5 until the bar holds | `bench/results/`, `docs/benchmarks.md`, `docs/benchmarks.zh-CN.md`, both READMEs | The bar holds, and the benchmarks pages have a "Daily use" section with the counts, the intervals and the conditions. |

Requirements for P2.1:

1. The maintainer sees each sampled value in clear, with its label and any context holdback kept, and gives one
   keypress: right, wrong or unsure. A wrong value also gets a reason code from a short list: ordinary word,
   identifier or hash, file or package name, number, model or product name, part of a longer token, other.
2. The verdict file holds the label, the shape of the value, the shape of its context, the replacement count,
   the verdict and the reason code. It never holds the value.
3. Two metrics: the wrong share of values first saved in the window, and the wrong share of all replacements in
   the window by count, with values saved earlier included.
4. The window is at least three working days on one build. The judged set has at least 100 values, 200 if the
   window yields them, drawn at random if there are more.
5. It works for hook mode's saved map and for a running proxy.
6. It writes real values to no new place. Showing them in the user's terminal is the exception that
   `holdback review` already has.

**Out of scope.** A new detector model. If the remaining errors are detector errors that no rule can express,
report them with their counts; a retrain is the maintainer's decision.

**Checks.** The build block, then the rows of the AGENTS.md table for what changed:

```bash
uv run python bench/detect_eval.py
uv run python bench/detect_eval.py --seed 11
uv run python bench/public_eval.py
uv run python bench/public_eval.py --sequence      # for vault.rs
uv run python bench/dev_eval.py
uv run python bench/dev_eval.py --held-out
uv run python bench/real_eval.py                   # for rules that change what hook mode saves
```

Run the detection and developer-output scripts for the default detector and again with
`HOLDBACK_DETECTOR=privacy-filter`.

**Done when.** Both metrics are at most 5% with at most 10% undecided, on at least 100 judged values from three
working days on one build. The numbers are on the benchmarks pages. The old collector is retired.

**Maintainer steps.** Approve the note. Work as usual for each window and judge the sample. Unload the old
LaunchAgent once P2.2 works.

## M3: open security findings and supply chain (0.7.0)

**Goal.** Every guarantee in M1's threat model holds in the code and has a test.

**Evidence.** Findings S5, S6 and S7 in the private brief, and the release-engineering row of the status table.
The brief's section "M3 packages" gives P3.1 to P3.3 their files and acceptance tests, and the brief assigns
M0-2, M0-3 and M0-4 to this milestone. If your checkout lacks the brief, stop and ask for it.

| Finding | Status on 2026-12-04 |
| --- | --- |
| S5 | Reproduced |
| S6 | From the code |
| S7 | Reproduced |

**Starting state.** 0.6.2 is released. The maintainer has approved M1's threat model.

**Packages.** P3.1, P3.2 and P3.3 all change `server.rs`: do them in that order or give them to one agent.
P3.4 touches only `.github/` and can run beside them. P3.5 comes last.

| ID | Package | Files | Accepted when |
| --- | --- | --- | --- |
| P3.1 | Fix S5, design first. The same note settles M0-2 and M0-4 | In the brief | In the brief |
| P3.2 | Fix S7, design first | In the brief | In the brief |
| P3.3 | Fix S6, if D4 stands | In the brief | In the brief |
| P3.4 | Supply chain: `cargo audit` and `cargo deny` in CI, `npm audit` for `web/oversight`, workflow actions pinned by commit, a Dependabot file for cargo, npm and actions, build attestations for the release archives, and one paragraph in the installation section on verifying a download | `.github/`, `docs/usage.md`, `docs/usage.zh-CN.md` | CI fails on a known advisory. `gh attestation verify` accepts an archive from a test run of the release workflow. |
| P3.5 | Adversarial review by a second model from another vendor: give it `SECURITY.md` and the diff of the five security-relevant files since `v0.6.1`. Reproduce each reported issue on an isolated instance before it counts | The report | Every confirmed issue is fixed or listed for the maintainer with its reproduction. |

The five files for P3.5 are `server.rs`, `protocols.rs`, `hooks.rs`, `vault.rs` and `oversight/watch.rs`.

M0-3 needs one new case in `bench/check_hooks.py`, which the brief describes.

**Out of scope.** The egress guard (D3). Redaction of images and PDFs.

**Checks.** The build block. `(cd web/oversight && npm run build)` if the page changed. Then
`bench/check_harnesses.py`, `bench/check_proxy.py`, `bench/check_agents.py` for all four clients,
`bench/check_hooks.py`, `bench/real_eval.py` on two models, `bench/public_eval.py --sequence` and
`bench/oversight_eval.py`.

**Done when.** S5 to S7 are fixed with tests. Each row of P1.4's table points to a passing test. The changelog
has a 0.7.0 section that names each change in behavior that the brief lists. The brief marks the findings as
fixed.

**Maintainer steps.** Approve the notes for P3.1 and P3.2. Push, tag `v0.7.0`, publish, update the formula.

## M4: measure the release candidate

**Goal.** Every number in the README, the benchmarks, the reports and the user guide comes from the build that
will ship, and names that build and its date.

**Evidence.** The benchmarks row and the clients row of the status table. Client tools release often, and nothing
runs the harness check between releases.

**Starting state.** M2 and M3 are done. Detection, rules, the vault and the protocol code are frozen. Record
`holdback --version`, the commit and the model revision from `rust/holdback/src/models.rs`.

**Packages.** P4.1 needs the maintainer's API keys and a logged-in `claude`. P4.4 can run at any time.

| ID | Package | Files | Accepted when |
| --- | --- | --- | --- |
| P4.1 | Rerun every table with the commands below. Record build, date, command and result file per table. Report each number that moved with its old and new value | `bench/results/` | Every cell of every table traces to a result file from this build. A number that got worse without an explanation stops the milestone. |
| P4.2 | Codex with GPT models (D8): `bench/check_agents.py <dump file> codex --upstream openai` with `--model` set to a GPT model, since the script's default is a Qwen model | `bench/results/`, the Codex limit sentence in both guides | The check ran with a GPT model, or the limit sentence stays and says so. |
| P4.3 | Tested versions: fill the support table from P1.3 with the client versions that passed | `docs/usage.md`, `docs/usage.zh-CN.md` | Each client row has a version and a date. |
| P4.4 | A weekly workflow on Linux that installs the current clients and runs `bench/check_harnesses.py` | `.github/workflows/` | A manual run passes. A failing scheduled run notifies the maintainer. |
| P4.5 | Update every page that quotes a number, then audit them against `docs/benchmarks.md` | Both READMEs, both benchmarks pages, `docs/report.md`, `docs/report-oversight.md`, both guides | No page disagrees with the benchmarks page. The model card's numbers are listed for the maintainer to update. |
| P4.6 | `x86_64-apple-darwin`: add a clean-runner check if GitHub offers a runner for it, or mark it "built only" in the support table | `.github/workflows/release.yml`, both guides | The table and the workflow agree. |

Commands for P4.1. Run each for the default detector, and rerun with `HOLDBACK_DETECTOR=privacy-filter` every
script whose table has a Privacy Filter figure:

```bash
uv run python bench/detect_eval.py
uv run python bench/detect_eval.py --seed 11
uv run python bench/public_eval.py
uv run python bench/public_eval.py --sequence
uv run python bench/dev_eval.py --held-out
uv run python bench/dev_eval.py --messy
uv run python bench/dev_eval.py --authors
uv run python bench/speed.py
uv run python bench/task_eval.py --runs 1          # calls model APIs; report how many prompts changed
uv run python bench/real_eval.py                   # once per Claude model in the table, then --wide
uv run python bench/check_hooks.py                 # also --desktop
uv run python bench/check_harnesses.py
uv run python bench/oversight_eval.py
uv run python distill/heldout.py
```

`bench/check_proxy.py` and `bench/check_agents.py` need a running isolated proxy; their docstrings have the
commands.

**Out of scope.** Tuning. A number that fails goes back to M2 or M3.

**Done when.** P4.1 to P4.6 are accepted and the maintainer has seen the list of numbers that moved.

**Maintainer steps.** Provide the API keys for `bench/task_eval.py` and an OpenAI key for P4.2 in the shell
that runs them. Do one real task in Codex, OpenCode and `dsh` through holdback and note any problem. Update the
model card.

## M5: workbench evidence

**Goal.** The workbench's published results describe the build that will ship, and every page that presents the
workbench states its status in 1.0 (D2).

**Evidence.** The workbench row of the status table. On 48 synthetic sessions holdback flags all 36 defective
runs and raises alerts on 3 of 12 clean controls.

**Starting state.** M0 is merged. `uv run python bench/oversight_eval.py` reproduces the numbers above.

**Packages.**

| ID | Package | Files | Accepted when |
| --- | --- | --- | --- |
| P5.1 | Field audit on at least 20 sessions that the first audit did not use, at least five each from Claude Code, Codex and OpenCode, from two or more repositories. Judge each alert true or false against the diff and the transcript, with one line of reason, by the method of section 3.2 of the [oversight report](report-oversight.md) | `bench/results/`, `docs/report-oversight.md`, both benchmarks pages | The report gives alerts, true alerts and precision per client, with the build. If fewer than five real OpenCode sessions exist, the pages say that OpenCode rests on the synthetic benchmark. |
| P5.2 | Only if precision is below 90% or one kind of false alert repeats: fix it | `rust/holdback/src/oversight/` | The field numbers improve and the synthetic benchmark still flags 36 of 36. |
| P5.3 | Status label per D2 on each page that presents the workbench. For "stable", add documentation and tests for `.holdback.toml`, `audit --json` and the lock state | Both READMEs, the session review section of both guides, `docs/report-oversight.md` | Each page states the status in one sentence. |
| P5.4 | Demo image: build the demo session with `bench/oversight_demo.py` and retake `docs/oversight-demo.png` if the page looks different | `docs/oversight-demo.png` | The image matches the current page. |

**Out of scope.** New ledger checks, new runners and the human study.

**Checks.** `(cd web/oversight && npm run build)` if the page changed, the build block, and
`uv run python bench/oversight_eval.py`.

**Done when.** P5.1, P5.3 and P5.4 are accepted, and P5.2 if it applied.

**Maintainer steps.** Decide D2. Run at least five real OpenCode sessions, since the first audit had none.

## M6: beta and outside users (0.9.0)

**Goal.** At least five people outside the project have installed 0.9.x and used it in a real session, and
every report they filed has an answer (D6).

**Evidence.** The adoption row of the status table. Nobody outside the project has confirmed a session, so no
report has tested the product on a machine, a client version or a kind of work other than the maintainer's.

**Starting state.** M4 and M5 are done.

**Packages.**

| ID | Package | Files | Accepted when |
| --- | --- | --- | --- |
| P6.1 | Prepare 0.9.0 as M0 prepared 0.6.2 | The changelog and the version files | The 0.9.0 section says this is the beta for 1.0 and names what feedback is wanted. |
| P6.2 | Walk the trial path with a clean HOME on macOS and in a Linux container, by the method AGENTS.md gives for `setup.rs` changes: install by Homebrew and by the install script, run the README's first example, start `holdback run claude`, then `holdback init --undo` and uninstall | Both READMEs, both guides | Every step works as written, and the time to the first result is in the report. |
| P6.3 | Announcement drafts for 0.9.0, one per channel: Show HN, r/ClaudeAI, Bluesky, the Hugging Face model discussion, and a short note for a direct request. Each has the runnable first example and one question for the reader | `docs/community-trial.md` | No draft claims more than `docs/benchmarks.md` shows. |
| P6.4 | Intake: check both issue forms against 0.9.0 and add a way to say "I tried it" that needs no private data | `.github/ISSUE_TEMPLATE/` | A report needs the version, the mode, the client and masked output. |
| P6.5 | Triage on each report: reproduce it with made-up values, fix it by the AGENTS.md table, and draft the answer | The files of the fix | The answer is drafted on the day the report arrives, and the log on this page has one line per report. |

**Out of scope.** Posting, which is the maintainer's. Features that a report asks for: record them for after 1.0.

**Checks.** For P6.2 the release workflow's clean-machine jobs and the walk itself. For P6.5 the checks of the
changed area.

**Done when.** 0.9.0 is published and posted in at least three channels. Five outside users are confirmed
during at least 14 days. Every report was answered in two days. No security report is open.

**Decision point.** If fewer than five users are confirmed 28 days after the first post, the maintainer chooses
between more channels and releasing 1.0 with the count stated in the release notes.

**Maintainer steps.** Publish 0.9.0. Post the announcements and ask three to five developers directly. Send
the answers. Record each confirmation in the log. Record the outcome of the Hugging Face review on 2026-12-10.

## M7: 1.0.0

**Goal.** Release 1.0.0 from a build that ran for 14 days without a security report or a release-blocking bug.

**Starting state.** M6 is done. The last 0.9.x release is installed for daily use.

**Packages.**

| ID | Package | Files | Accepted when |
| --- | --- | --- | --- |
| P7.1 | Soak: 14 days on the last 0.9.x with no change under `rust/holdback/src` except fixes. A fix reruns the checks of its area. A fix to redaction or restore restarts the 14 days | The log on this page | The log shows the start date, each fix and the end date. |
| P7.2 | Upgrade and removal on macOS and Linux with a clean HOME and made-up state: a saved map and lists written by 0.6.1 and by 0.9.x load in the final build and restore as the P3.1 note says; `holdback init --undo` and `install.sh --uninstall` return each client's configuration to its state before `init` | A check under `bench/` if none covers it | A diff of each configuration file before `init` and after removal is empty. |
| P7.3 | Final audit: each row of P1.4's table has a passing test, no page disagrees with the benchmarks page, each English page matches its Chinese page | The report | No open finding. |
| P7.4 | Prepare 1.0.0: the version files, a changelog section that carries the stability statement, and this page replaced by a short plan for what follows 1.0 | The version files, the changelog, this page | The diff holds no code change. |

**Out of scope.** Anything that changes behavior. A change that is needed restarts P7.1.

**Checks.** The build block and `bench/check_harnesses.py` on the final commit. The release workflow's
clean-machine jobs after the tag.

**Done when.** `v1.0.0` is published, and Homebrew and the install script deliver 1.0.0 on clean machines.

**Maintainer steps.** Tag `v1.0.0`, publish, update the formula, announce.

## Not in 1.0

| Item | Reason |
| --- | --- |
| Egress guard on restore | D3. It needs a policy that users can set, and no user has shaped one yet. |
| Controlled developer study of the workbench (N = 8 to 16) | It needs human participants, and the workbench is a preview in 1.0. |
| npm packaging | Homebrew and the install script cover macOS and Linux. |
| New clients, Antigravity among them, and Windows | Each adds a surface to check on every release. |
| A new detector model | Only if M2 leaves errors that rules cannot fix. |
| A hashed audit log and a policy file for redaction | The keep and replace lists cover per-value policy today. |
| Redaction of images and PDFs | A documented limit. |

## Log

- 2026-12-04: Plan written from a review of the repository, the published releases and an isolated instance.
  Seven security findings are recorded in the private brief.
- 2026-12-04: M0 P0.1 to P0.4 done in the working tree as 0.6.2, not committed. S1 to S4 each have tests that fail
  on `e76b4ea` and pass now. The new subagent case in `bench/check_hooks.py` sent four and six planted values in
  two runs on `e76b4ea`, and none after the fix. `bench/check_proxy.py` and `bench/check_agents.py` did not run: this machine has no
  provider API key. The blocked-prompt case of `bench/check_hooks.py` fails on both builds, so the hook-mode guide
  no longer says a blocked prompt sends nothing. P0.5 waits for D1.
- 2026-12-04: Review of M0. Two fixes in the working tree: the new workbench and proxy tests shared temp folders
  when they ran in parallel and failed one to three times in every run of the workbench tests (now unique), and
  the S3 fix also walked tool results as tool data, which turned their block `type` into a placeholder when the
  vault knew the word (now only tool arguments, with a test). Build block: 98 tests in three full runs. The
  reproductions pass 45 of 45 on the rebuilt binary. In the app's Chromium pane, a page on another local origin
  had all six of its requests refused, and the upstream received none. The guides now list MCP tools as a
  hook-mode limit and show the status page address as text. M0-1 to M0-6 are in the brief. On the final binary,
  `bench/check_harnesses.py` passed 9 of 9, and `bench/check_agents.py claude --login` (new: Claude Code on its own
  login, here a subscription) passed 3 of 3 tasks through an isolated proxy with none of 13 requests leaking.
  Still to run: `bench/check_proxy.py`, and `bench/check_agents.py` for Codex, OpenCode and `dsh`, which need
  provider keys.
- 2026-12-04: `f0a175e` (0.6.2) pushed to `main`, not tagged. This page now names open findings by ID only; the
  brief's section "M3 packages" holds what it left out.
