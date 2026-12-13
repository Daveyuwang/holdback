# holdback: reversible redaction and session review for coding agents

Keep personal data out of coding-agent requests and check what changed after the tests ran.

[![Latest release](https://img.shields.io/github/v/release/Daveyuwang/holdback?label=release)](https://github.com/Daveyuwang/holdback/releases/latest)
[![Linux CI](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml)
[![Apache 2.0 license](https://img.shields.io/badge/license-Apache%202.0-52647a)](LICENSE)

[Quick start](#quick-start) · [Review a session](#review-a-session) · [Documentation](#documentation) · [简体中文](README.zh-CN.md)

The **privacy proxy** uses a 28.7M-parameter model on your machine to replace detected names, emails and secrets with placeholders such as `[PRIVATE_EMAIL_2]`. It restores the email address in streamed replies and tool calls, so the agent can write it to a local file.

The **review workbench**, a preview in 1.x, compares a local session transcript with the Git diff. It flags edits made after the last test and uses coverage reports to identify changed lines the tests missed.

## Quick start

Install on macOS or Linux with Homebrew. A shell installer and a source build are also available. [Installation options](docs/usage.md#installation)

```bash
brew install Daveyuwang/tap/holdback
```

Try the detector with a made-up address. The first run downloads the 115 MB model. Detection runs on your machine and needs no API key.

```bash
printf '%s\n' '{"texts":["Email dev@example.com about port 5432."]}' | holdback spans /dev/stdin
```

The `refined` result contains `[6,21,"private_email"]`. That range covers `dev@example.com` and leaves the port `5432` available to the agent.

To route one terminal session through the proxy, launch your installed client with one of these commands.

| Client | Launch command |
| --- | --- |
| Claude Code | `holdback run claude` |
| Codex (API key) | `holdback run codex` |
| OpenCode | `holdback run opencode` |
| DeepSeek Harness (API key) | `holdback run dsh tui` |

Images and PDFs pass through unchanged. Claude desktop uses hooks that can redact successful tool output, but typed secrets and failed tool output can still reach the provider. [Hook coverage](docs/usage.md#hook-mode-for-the-desktop-app) · [Recorded proxy demo](docs/demo.svg)

## Review a session

From a Git repository where Claude Code, Codex or OpenCode has run, open the workbench. Session review works independently of the proxy, including for Codex sessions that used subscription login.

```bash
holdback watch
```

The workbench opens at `127.0.0.1:8788` and leads with what to check. In the sample below, the agent said “All 14 tests pass.” The heading names the next step. Below it, the claim sits beside the evidence in order: the tests passed, then `discount.rs` and `ci.yml` changed, nothing reran before the claim, and coverage shows that line 10 never ran. The changed lines are one click away. A session that holdback cannot read in full says it cannot be judged instead of looking clean. `Copy instructions` turns the findings into a prompt for the agent; nothing is sent for you.

![Sample review of a billing change. The heading asks for a test that runs line 10 of discount.rs. Below it, the claim that all 14 tests pass sits beside the evidence: tests passed, discount.rs and ci.yml edited, no rerun in that turn, and line 10 never ran.](docs/oversight-demo.png)

For a terminal review, run `holdback audit`. You can also supply coverage, register custom test commands and lock reviewed files to detect later changes. [Session review guide](docs/usage.md#session-review)

## Evaluation

| Check | Recorded result |
| --- | --- |
| Privacy on developer output | On the held-out corpus, `student-v3` with rules leaked 0 of 42 planted values and made 2 false replacements per 100 KB. |
| Credentials in source code | The same configuration missed 30.3% of labeled credentials on the public CredData sample and 20.8% on the separate held-out sample. |
| Wrongly saved values in real sessions | In a shortened held-out run, 97/115 judged non-planted values were saved in error in proxy mode and 15/24 in hook mode. Both modes fell short of the 200-value acceptance sample. |
| Session review | On 48 synthetic sessions, holdback flagged all 36 defective runs and raised alerts on 3 of 12 clean controls. OpenCode sessions stored in its split tables now read in full; 22 synthetic layout cases match. |
| Local cost | On an Apple M5, the proxy adds 7.8 ms to a new 900-character request and 10.6 ms after a one-line edit in a 13 KB file (0.7.0: 12.8 and 23.4 ms), measured against direct sends to the same local stub. |

[Benchmark tables and commands](docs/benchmarks.md) · [Privacy report](docs/report.md) · [Oversight report and real-session audit](docs/report-oversight.md)

## Documentation

| I want to… | Start here |
| --- | --- |
| Connect a client or configure a background service | [User guide](docs/usage.md) · [Setup instructions for an agent](AGENT_SETUP.md) |
| Inspect a replacement or report a leak | [Redaction rules and masked review](docs/usage.md#behavior) · [Security reporting](SECURITY.md) |
| Reproduce the distilled detector | [Training recipe](distill/README.md) · [Model card](https://huggingface.co/limbo23/holdback-student) |
| Build the project or see what shipped | [Contributor guide](AGENTS.md) · [Changelog](CHANGELOG.md) |
