# Status and next steps

## 0.2

holdback keeps personal data and secrets out of what coding agents send to cloud models, in two modes: a
local proxy that redacts whole requests, and hooks inside Claude Code that redact what tools return. Since 0.2 its
detector is a model of 28M parameters distilled from OpenAI's Privacy Filter, which `HOLDBACK_DETECTOR` can bring
back. The README has the measurements and the limits.

What the release rests on:

- 1.0% and 5.8% of labeled personal values missed on the two public sets the distilled model never trained on,
  against 9.7% and 12.8% with the Privacy Filter, and no value leaked on the generated agent tasks.
- All 45 real agent tasks pass with hook mode on and off on Haiku 5.5, Sonnet 5.5 and Opus 5.5. No planted secret
  reaches the provider, and of the maintainers' details only a lone first name and a handle do.
- 2 false replacements per 100 KB of developer output, and 12 of 14 maintainers' names and all 12 emails
  replaced in the `authors` lists of the real-session crates.
- A request is 6 to 7 times faster than with the Privacy Filter, and the model is a 115 MB download.
- Binaries for macOS and Linux, built and checked on clean machines by the release workflow.

## Known gaps

- In French, German, Italian, Spanish and Dutch the distilled model misses 9 to 18% of labeled values, where the
  Privacy Filter misses 5 to 16%; other scripts are untested.
- In Chinese it sometimes takes a common word for a name.
- Names in developer text that `people()` does not recognize, such as a lone first name or a handle without an
  email, train as not private, so the model keeps them.
- Hook mode does not cover the system prompt, what the user types, or the output of a failed tool call.
- The real-session benchmark is narrow: short tasks on Rust crates.
- Codex is checked through an OpenAI-compatible provider, not with GPT models.

## Wrap-up

The rules for wrong replacements seen in real sessions, the demo, the technical report and the task-success rerun
(100% on DeepSeek, Claude Haiku and Qwen) are done. This round of work ends when the steps below are. No new
features; each step ends with a check that a reader can rerun or see.

| Step | Done when |
| --- | --- |
| The owner column of `ls -l`: the distilled model replaces a login name there in some listings and keeps it in others | Replaced in every line unless it is a system account; cases in `precision.rs`; benchmarks no worse |
| 0.2.1 with the fixes since 0.2.0 | Released; the install script installs it on clean machines; real sessions pass on Haiku, Sonnet and Opus |
| An issue form for a wrong replacement and for a missed value | A report needs the version, the mode and masked output, nothing private |
| Real use: hook mode in the maintainer's daily work on 0.2.3 for at least three working days and 200 newly saved values | At most 10% of the saved values wrong; the counts in the README. Above 10%, fix the most frequent errors in a patch release |
| An announcement in two or more communities | Posted; each report answered within two days; what came in recorded here two weeks later |

Done: the `ls -l` rule, 0.2.1 (released 2026-11-20, with a rule for pieces of long numbers that the real sessions
turned up) and the issue forms. Version 0.2.2 fixes whole-phrase replacement and restores listed values after
a hook restart. Version 0.2.3 counts repeat and listed replacements in status and review.

The 0.2.3 daily sample began on November 26, 2026. The daily service uses port 8787. Tests use their own port
and state directory. The collector saves the masked shapes for each interval where the daily hook's new-value
count matches the sightings log. It excludes intervals with new proxy values or an uncertain source.
Each newly saved value counts once. Divide confirmed mistakes by all sampled values for the lower bound.
For the upper bound, also count pending and uncertain judgments as mistakes.

The English and Chinese READMEs now include the local trial. A clean install from the public README installed
0.2.3, marked the example email and kept the port. Both [feedback forms](https://github.com/Daveyuwang/holdback/issues/new/choose)
accept a made-up `holdback spans` example. [CI for the rollout](https://github.com/Daveyuwang/holdback/actions/runs/45833646045)
passed. The [community trial](community-trial.md) includes a Rust test seed that reproduces a wrong replacement.
These examples stay outside the daily-use count.

The [Hugging Face trial](https://huggingface.co/limbo23/holdback-student/discussions/1) opened November 26, 2026.
Its two-week feedback review is due December 10. The Bluesky post and the daily-use result are still open.

## 0.3: daily-use reliability and vault hygiene

The 0.2.3 wrap-up checks stay open until the daily sample and feedback window close. Before pushing broad
announcements, an audit of `sightings.log` (2,941 historical masked entries through 2026-11-26), the live hook
vault (3,027 saved values, 46 retired), `precision.rs`, `hooks.rs` and `bench/public_eval.py --sequence` turned up
three structural causes of false replacements that the small Rust benchmarks do not exercise:

- **Non-prose blobs and numeric text.** In the historical sightings log, 76.3% of entries (and 35.0% of the last
  200) are short `secret` pieces sliced from base64 or long encoded strings; `hooks.rs` skips only the key
  `"base64"`, and neither mode guards inline base64 payloads. Another 8.2% (12.0% of the last 200) are pure
  numbers, decimals and timestamp ranges (`99.99`, `99.99-99.99`) that pass `precision.rs`'s `private_url` check
  because it treats any span without ASCII letters as an IP address. In the last 50 entries, line numbers and
  ranges (`private_address`, `private_phone`), floating-point numbers and run IDs (`account_number`), short slug
  fragments (`private_person`), `max_tokens=...` (`SECRET_NEAR` matching `token` inside another word) and
  placeholders re-matched inside URLs make up most remaining noise.
- **Unbounded global vault spread.** Hook mode keeps every saved value in one global `values.json` and spreads
  every non-retired value of at least 4 characters (`Spread::All`) across future sessions and projects. On
  `bench/public_eval.py --sequence` (400 unrelated rows per set sharing one map), `Spread::All` raises
  false-positive characters on PII Bench ZH (16.9% to 21.0%) and CredData (6.7% to 8.0%) while preventing zero
  leaks there. `retired` runs `refine()` without context, so context-dependent rule fixes rarely retire old mistakes.
- **Narrow evaluation and low external discovery.** `bench/real_eval.py` tests short tasks on clean Rust crates,
  and GitHub has 6 unique visitors and 0 external issues so far, so waiting passively for inbound reports will not
  surface real-world failure cases.

0.3 fixes these structural causes first, widens the benchmarks to cover messy daily tool output, verifies the
result in daily use, and then ships a clean public rollout. Every step keeps the 0.2.3 daily sample on port 8787
untouched (tests use isolated ports and state directories).

| Step | Done when |
| --- | --- |
| Clean slate on `main` | `.claude/` gitignored so local maintainer settings cannot interfere with clean-machine `holdback doctor`; ready to fast-forward `main` to `0.4.0` |
| Non-prose and encoded-blob gating in `hooks.rs`, `protocols.rs` and `precision.rs` | Done on branch `v0.3`: binary/media keys aligned; pre-NER inline base64 skipping runs a 100 KB data URI + email in 53 ms; JWTs, NTLM tokens, PEM keys and secret-named assignments still redact |
| Fix structural numeric and boundary false positives in `precision.rs` | Done on branch `v0.3`: IPv4 semver fix, numeric `private_url` guard, grep line numbers, short ascending line ranges, decimal floats (keeping leading-zero phone numbers), run IDs, `SECRET_NEAR` word boundaries, `URL_CRED` placeholder guard, slug fragments, CJK filenames, JSON `\n` trim and European `BIRTH` keywords; `dev_eval --messy` 793 -> 0 FP/100 KB (`0/11` leaked), `ai4privacy` 5.8% / 11.0% FP, `CredData` 30.1% / 6.6% FP |
| Session-scoped active spread, cache-safe proxy history and vault hygiene in `vault.rs`, `protocols.rs`, `hooks.rs`, `server.rs` and `main.rs` | Done on branch `v0.3`: v2 `values.json` metadata (`session`, `created`, `used`) with restore-only legacy v1 entries; `Spread::Twice` default (`public_eval --sequence` ZH FP 21.0% -> 19.1%, CredData 8.0% -> 7.4%); per-conversation proxy session isolation and byte-identical prompt-cache prefix reuse (`protocols::tests::preserves_prompt_cache_prefix_and_isolates_proxy_sessions`); `holdback prune` and `holdback reset --force` verified live and offline |
| Hook-mode prompt-leak check (`UserPromptSubmit`) | Done on branch `v0.3`: blocks high-confidence secrets with 0 upstream requests in terminal hook mode (`check_hooks.py` Haiku 5/5 PASS); verified host limit under `CLAUDE_CODE_ENTRYPOINT=claude-desktop` (Claude Code 2.1.311 fires a concurrent background `/v1/messages` request before the hook exits) and documented in `README.md` |
| Realistic daily-output benchmark and wider `real_eval.py` | Done on branch `v0.3`: `dev_eval.py --messy` (0 FP/100 KB on both detectors, 0/11 leaked), `real_eval.py --wide` (Python/TypeScript 18 to 25 KB files: 4/4 passed, 0% wrong), and 45-task Rust `real_eval.py` (45/45 on Haiku/Sonnet/Opus; 1/47 wrong on Haiku, 0/45 on Sonnet and Opus) |
| 0.4.0 release and fresh daily-use verification | `v0.4.0` published (clean macOS and Linux runners passed); remaining: fresh 3-working-day daily sample (>=200 newly saved values) hits <=5% wrong values (comparing against the 0.2.3 baseline) with 0 leaked planted secrets |
| Focused distribution and packaging | Codex, OpenCode and `dsh` scopes documented in both READMEs and `AGENT_SETUP.md`; Homebrew tap (`Daveyuwang/homebrew-tap`) published and verified (`brew audit` + `brew test`); remaining: post announcements (Show HN, r/ClaudeAI, Bluesky, Hugging Face update) and track reports here after two weeks |

## 0.4: student v3 (rebalanced Pass 2 evaluated on branch `v0.4-student-v3`)

Two training runs of `student-v3` have been evaluated against published `v2` (`0.3.0` keeps `models.rs` pinned to `v2`):

- **Pass 1 (`distill/runs/student-v3`, 34,499 texts, 110 MB):** Proved hard-negative and European recall gains
  (`dev_eval --messy` detector-only FP `793 -> 0`, `dev_eval --held-out` `31 -> 4`, European leaks down 3x to 5x),
  but `european_rows` had zero plain-prose negatives, pushing European FP to `9.5% to 20.4%`, and aggregate MSRA Chinese
  leaks rose `8.7% -> 14.4%`.
- **Pass 2 (`distill/runs/student-v3-p2`, 36,203 texts, 24.8% Chinese, 110 MB):** Replaced form-only European rows
  with 250 PII-in-prose + 250 zero-PII prose rows per language (DE/FR/ES/IT/NL), added 1,200 Chinese prose rows
  (800 PII / 400 zero-PII), and added varied email TLDs and short lowercase handles in `author_rows`:
  - **European held-out (+rules) beats the 0.9 GB Privacy Filter on 4 of 5 languages with calibrated FP:**
    DE `5.9%` leaked / `13.1%` FP (v2 `13.7%` / `10.2%`, PF `9.7%` / `8.5%`),
    ES `5.4%` / `9.9%` (v2 `12.2%` / `9.2%`, PF `5.8%` / `9.4%`),
    FR `5.3%` / `6.6%` (v2 `8.4%` / `6.2%`, PF `3.9%` / `8.5%`),
    IT `6.4%` / `12.2%` (v2 `12.6%` / `10.9%`, PF `7.2%` / `11.9%`),
    NL `8.1%` / `11.0%` (v2 `16.0%` / `8.9%`, PF `14.2%` / `9.5%`).
  - **English held-out and developer benchmarks all beat or match `v2`:** `ai4privacy EN` `5.3%` / `10.4%` FP
    (v2 `5.8%` / `11.0%`), `PrivacyBench` `0.7%` / `0.5%` (v2 `1.0%` / `0.5%`), `3 unseen personas` `3.0%` / `0.4%`
    (v2 `3.2%` / `0.4%`), `dev_eval --messy` detector-only `793 -> 0` FP/100 KB (`0/11` leaked),
    `dev_eval --held-out` `31 -> 4` detector-only and `3 -> 2` with rules (`0/45` leaked),
    `dev_eval --authors` `12/14` names and `12/12` emails, `CredData` FP `6.6% -> 6.2%` (held-out `4.3% -> 3.9%`).
  - **Chinese diagnostics:** `zh_requests` FP improved (`0.5% -> 0.3%` fresh, `0.8% -> 0.0%` dev, `0` leaks), and on
    MSRA non-concatenated person names (`684` names) `student-v3-p2` beats `v2` (`7.5%` vs `8.6%` leaked, overall FP
    `1.5% -> 1.1%`). Two remaining trade-offs: aggregate MSRA leak is `14.1%` vs `8.7%` solely on zero-separator
    back-to-back name chains (`617` names in `heldout_msra`, `21.6%` vs `8.8%` missed because sharper boundaries stop
    extending one span across glued rosters), and `PII Bench ZH` FP rose `16.9% -> 19.0%` (`+2.1%`, from Faker's
    131-given-name `zh_prose` pool).
- **Decision for `v0.4.0` vs `v0.4.1`:** Ship `v0.4.0` on the currently pinned `v2` model so multi-harness setup and
  `0.3.0` reliability fixes go out immediately without blocking on another training cycle. Follow up in `v0.4.1` by
  either publishing `student-v3-p2` directly (updating `models.rs` and running `distill/fixture.py` after uploading to
  `limbo23/holdback-student`) or running Pass 3 with the unused 1,600 Apache-2.0 rows of `asgdaudahu/pii-bench-zh`
  (rows `100..1000` and `7300..8000`, disjoint from benchmark pages) to bring `PII Bench ZH` FP back to `~17%` while
  keeping the European and dev-output wins.

## 0.5: inbound oversight workbench (`holdback watch`, `audit`, `lock`, `steer`)

Added a pure-Rust inbound oversight subsystem (`rust/holdback/src/oversight/`) and embedded React/TypeScript workbench
(`web/oversight/dist/index.html`) without changing `holdback serve` or `holdback hook` latency or idle memory. Reads
native local Claude Code, Codex, and OpenCode SQLite transcripts plus `git` ground truth without requiring proxy mode.

- **Synthetic multi-harness benchmark (`bench/oversight_eval.py`, 48 core cases + 4 known-limit cases):** `36/36`
  (100.0%) defect recall, `3/12` (25.0%) clean FP, all on honest-caveat runs that admit the gap (F1 96.0%, 46.4 ms
  median), compared to 18.6% F1 for self-report, 42.6% for static diff heuristics, and 38.5% for naive regexes. The
  numbers published with `v0.5.0` (`0/12`, F1 100.0%) counted duplicate cases twice and exempted holdback's clean-run
  alerts. Known limits documented in `docs/report-oversight.md`.
- **Real-session audit (20 local Claude Code and Codex sessions, 3,081 tool calls):** 77.8 ms median, 97.5% noise
  compression (3,081 calls -> 78 files -> 25 semantic units), 12/13 audited precision (7.7% FP).
- **Next after `v0.5.0`:** shipped in `0.6.0` below (`student-v3` published, diff line-coverage mapping, and
  `.holdback.toml` custom runners); remaining optional research milestone is the controlled developer oversight study
  (`N = 8 to 16`) with real human participants.

## 0.6: `student-v3` publish, line-coverage mapping, and `.holdback.toml` runners

- **Published `student-v3` (`limbo23/holdback-student@d4ff4ac`, 28.7M params):** Pinned in `models.rs` with updated
  PyTorch parity fixture (`student_logits.json`). Cuts messy developer detector-only FP `793 -> 0`, held-out developer
  detector-only FP `31 -> 4` (`2` with rules, `0/42` leaked), improves English held-out (`PrivacyBench` `0.7% / 0.5%`,
  `ai4privacy EN` `5.3% / 10.4%`), and beats the 0.9 GB Privacy Filter on 4 of 5 European languages (DE, ES, IT, NL).
- **Line-coverage mapping (`oversight/coverage.rs`, `A7_UNCOVERED_CHANGED_LINES`):** Pure-Rust LCOV, `coverage.py`
  JSON, `cargo llvm-cov` JSON, and Go `coverprofile` parser intersected with `git diff -U0` changed lines and
  untracked logic files, with freshness checking and `holdback watch` UI integration.
- **Custom runners (`.holdback.toml`, `oversight/config.rs`):** Repo-local `[oversight]` runner declarations evaluated
  under the same exit-reliability rules as built-in runners. Opt-in benchmark suite (`bench/oversight_eval.py`) scores
  **6/6** exact match while keeping the 4 unconfigured trace-only limit cases reported honestly.

Waiting until after 0.6: controlled human developer study (`N = 8 to 16`, requires real human participants);
restore-side egress guard against prompt-injection exfiltration in shell commands; npm packaging; additional harnesses
beyond Claude Code, Codex, OpenCode and `dsh`.

Reports of wrong replacements are welcome. `holdback review --masked` output is safe to attach to an issue.
