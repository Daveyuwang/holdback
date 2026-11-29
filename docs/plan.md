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
| Clean slate on `main` | Commit `5fa8635` and the current bench isolation and doc updates are pushed; `.claude/skills/verify-holdback/` tracking policy is decided |
| Non-prose and encoded-blob gating in `hooks.rs`, `protocols.rs` and `precision.rs` | Done on branch `v0.3`: binary/media keys aligned; pre-NER inline base64 skipping runs a 100 KB data URI + email in 53 ms; JWTs, NTLM tokens, PEM keys and secret-named assignments still redact |
| Fix structural numeric and boundary false positives in `precision.rs` | Done on branch `v0.3`: IPv4 semver fix, numeric `private_url` guard, grep line numbers, short ascending line ranges, decimal floats (keeping leading-zero phone numbers), run IDs, `SECRET_NEAR` word boundaries, `URL_CRED` placeholder guard, slug fragments, CJK filenames, JSON `\n` trim and European `BIRTH` keywords; `dev_eval --messy` 793 -> 0 FP/100 KB (`0/11` leaked), `ai4privacy` 5.8% / 11.0% FP, `CredData` 30.1% / 6.6% FP |
| Session-scoped active spread, cache-safe proxy history and vault hygiene in `vault.rs`, `protocols.rs`, `hooks.rs`, `server.rs` and `main.rs` | Done on branch `v0.3`: v2 `values.json` metadata (`session`, `created`, `used`) with restore-only legacy v1 entries; `Spread::Twice` default (`public_eval --sequence` ZH FP 21.0% -> 19.1%, CredData 8.0% -> 7.4%); per-conversation proxy session isolation and byte-identical prompt-cache prefix reuse (`protocols::tests::preserves_prompt_cache_prefix_and_isolates_proxy_sessions`); `holdback prune` and `holdback reset --force` verified live and offline |
| Hook-mode prompt-leak check (`UserPromptSubmit`) | Done on branch `v0.3`: blocks high-confidence secrets with 0 upstream requests in terminal hook mode (`check_hooks.py` Haiku 5/5 PASS); verified host limit under `CLAUDE_CODE_ENTRYPOINT=claude-desktop` (Claude Code 2.1.311 fires a concurrent background `/v1/messages` request before the hook exits) and documented in `README.md` |
| Realistic daily-output benchmark and wider `real_eval.py` | Done on branch `v0.3`: `dev_eval.py --messy` (0 FP/100 KB on both detectors, 0/11 leaked), `real_eval.py --wide` (Python/TypeScript 18 to 25 KB files: 4/4 passed, 0% wrong), and 45-task Rust `real_eval.py` (45/45 on Haiku/Sonnet/Opus; 1/47 wrong on Haiku, 0/45 on Sonnet and Opus) |
| 0.3.0 release and fresh daily-use verification | 0.3.0 tagged and checked on clean macOS and Linux runners; fresh 3-working-day daily sample (>=200 newly saved values) on 0.3.0 hits <=5% wrong values (comparing against the 0.2.3 baseline) with 0 leaked planted secrets |
| Focused distribution and packaging | Codex scope clarified in both READMEs (done on `v0.3`); Homebrew formula and launch drafts prepared; remaining: publish Homebrew tap after tagging `v0.3.0`, post announcements (Bluesky, Hugging Face update, and Show HN or r/ClaudeAI), and track reports here after two weeks |

## 0.4: student v3 (first training run evaluated on branch `v0.3`)

First `student-v3` run (`distill/runs/student-v3`, trained on `natural.jsonl` + `constructed_v3.jsonl`, 34,499 texts,
110 MB) proved the hard-negative and European recall gains while exposing two calibration issues that block publishing
it as-is (so `0.3.0` keeps `models.rs` pinned to `v2`):

- **Measured wins (`student-v3` vs `v2`):** `dev_eval --messy` detector-only FP dropped `793 -> 0` per 100 KB (`0/11`
  leaked); `dev_eval --held-out` detector-only FP dropped `31 -> 4` per 100 KB (`0/45` leaked); CredData FP dropped
  `6.6% -> 4.9%` (held-out CredData FP `4.6% -> 3.7%`); `dev_eval --authors` names rose `12/14 -> 13/14` (emails
  `11/12`); held-out European leaks (+rules) dropped sharply across all five languages: DE `14.6% -> 3.2%`,
  ES `13.4% -> 2.0%`, FR `9.2% -> 3.0%`, IT `14.4% -> 3.4%`, NL `17.8% -> 4.1%`.
- **Two regressions to fix before publishing `v3`:** (1) `european_rows` had only PII-dense forms and no plain
  negative European prose, raising European FP chars (DE `10.2% -> 18.7%`, ES `9.2% -> 14.1%`, IT `10.9% -> 15.2%`,
  NL `8.9% -> 20.4%`); (2) MSRA Chinese news leaks rose `8.7% -> 14.4%` (`1.5% -> 1.8%` FP) as Latin-script rows
  diluted Chinese share.
- **Next step for `0.4`:** Pair `european_rows` 1:1 with plain negative European prose (and cap to 250 PII + 250 plain
  rows per language), keep Chinese row weight at or above `v2`, retrain and verify every suite matches or beats `v2`
  before updating `models.rs` and publishing to `limbo23/holdback-student` with a new PyTorch parity fixture.

Waiting until after 0.4: restore-side egress guard against prompt-injection exfiltration in shell commands; npm
packaging; additional agent wrappers beyond Claude Code and Codex.

Reports of wrong replacements are welcome. `holdback review --masked` output is safe to attach to an issue.
