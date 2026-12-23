<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
  <img alt="holdback" src="docs/logo.svg" height="52">
</picture>

# Know what your coding agent missed

[![Latest release](https://img.shields.io/github/v/release/Daveyuwang/holdback?label=release)](https://github.com/Daveyuwang/holdback/releases/latest)
[![Linux CI](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml)
[![Apache 2.0 license](https://img.shields.io/badge/license-Apache%202.0-52647a)](LICENSE)

[Quick start](#quick-start) · [Send the rest back](#send-the-rest-back) · [Long tasks](#long-tasks) · [Private data](#keep-private-data-on-your-computer) · [Documentation](#documentation) · [简体中文](README.zh-CN.md)

Your agent says it is done. holdback compares what it said with what it ran and changed, and marks whatever is still open in yellow. Press Enter, and the rest goes back to the same session. holdback reads your sessions on your computer.

![The agent says that all tests pass. Yellow marks npm test, which has to run again, line 10 of discount.rs, which no test reaches, and ci.yml, which the agent did not mention. The user presses Enter, the agent works through the list, and nothing yellow is left.](docs/oversight-demo.gif)

The recording shows a made-up session. The agent says that all tests pass, but `npm test` failed, `InvoiceTable.tsx` changed after that, and the test never ran again. No test reaches line 10 of `discount.rs`, and the agent did not mention its change to `ci.yml`.

holdback can also keep private data on your computer. It replaces names, emails and keys in what an agent sends to its model and restores them in the replies.

## Quick start

Install on macOS or Linux, then open the project from the recording. The demo needs no model, API key or agent. [Other ways to install](docs/usage.md#installation)

```bash
brew install Daveyuwang/tap/holdback
```

```bash
holdback demo
```

For your own sessions, run `holdback` in a Git repository where Claude Code, Codex or OpenCode has worked. It needs no setup and also covers Codex sessions on a subscription.

```bash
holdback
```

`holdback next` prints the same list in the terminal. In a script, `holdback audit --fail-on-issues` fails while something is open.

## Send the rest back

The box at the bottom of the page holds a request for everything yellow. Change it as you like. If the agent suggested a next step, Tab adds it. Enter sends exactly the text in the box.

| Session | Where your words go |
| --- | --- |
| Claude Code with the holdback plugin | To the agent at once, or after its current step while it works |
| Codex | Into the session's own queue |
| OpenCode, or a session that is closed | To your clipboard |

`holdback init --harness claude` adds the plugin and turns on [hook mode](docs/usage.md#hook-mode-for-the-desktop-app), which keeps private values in tool output on your computer. [What holdback sends, and when](docs/usage.md#send-the-rest-back)

## Long tasks

A long session opens as a board. Each step of the agent's plan has a row, and an eye marks when you last looked. You can stop the agent or add a word while it works. To follow a number of your own, such as throughput, use [`holdback board --track`](docs/usage.md#follow-a-long-task).

![A board for a job that has run for over nine hours. Three steps are verified, step 4 waits for a test run, the load test in step 5 keeps failing, and 17 tests are missing.](docs/oversight-board.png)

## Keep private data on your computer

A 28.7M-parameter model on your computer finds names, emails and secrets and replaces each with a placeholder such as `[PRIVATE_EMAIL_2]`. The proxy restores them in streamed replies and tool calls, so a file that the agent writes holds the real address.

Set up every installed agent at once with `holdback init`, or route a single terminal session through the proxy:

| Client | Launch command |
| --- | --- |
| Claude Code | `holdback run claude` |
| Codex (API key) | `holdback run codex` |
| OpenCode | `holdback run opencode` |
| DeepSeek Harness (API key) | `holdback run dsh tui` |

Images and PDFs pass through unchanged. Claude desktop uses hooks that can redact successful tool output, but typed secrets and failed tool output can still reach the provider. [Hook coverage](docs/usage.md#hook-mode-for-the-desktop-app) · [Recorded proxy demo](docs/demo.svg)

To see what the detector finds, give it a made-up address. The first run downloads the 115 MB model.

```bash
printf '%s\n' '{"texts":["Email dev@example.com about port 5432."]}' | holdback spans /dev/stdin
```

The `refined` result contains `[6,21,"private_email"]`. That range covers `dev@example.com` and leaves the port `5432` available to the agent.

## Evaluation

| Check | Recorded result |
| --- | --- |
| What a session left open | On 48 synthetic sessions, holdback listed something open in all 36 defective ones and nothing false in the 12 clean ones. All 22 synthetic storage layouts gave the expected result. |
| Privacy on developer output | On the held-out corpus, `student-v3` with rules fully covered all 42 planted values and made 1 false replacement per 100 KB. |
| Credentials in source code | On the public CredData sample, the same configuration fully covered 641 of 998 credentials, partly covered 65 and missed 292. On a separate sample it missed 129 of 713. |
| Wrongly saved values in real sessions | In a shortened held-out run, 97/115 judged non-planted values were saved in error in proxy mode and 15/24 in hook mode. Both modes fell short of the 200-value acceptance sample. |
| Local cost | On an Apple M5, the proxy added a median 8.38 ms to a new 900-character request and 10.8 ms after a one-line edit in a 13 KB file, compared with direct requests to the same local server. |

[Benchmark tables and commands](docs/benchmarks.md) · [Privacy report](docs/report.md) · [Oversight report and real-session audit](docs/report-oversight.md)

## Documentation

| I want to… | Start here |
| --- | --- |
| See what a session left open, send it back or follow a long task | [Session review guide](docs/usage.md#session-review) |
| Connect a client or configure a background service | [User guide](docs/usage.md) · [Setup instructions for an agent](AGENT_SETUP.md) |
| Inspect a replacement or report a leak | [Redaction rules and masked review](docs/usage.md#behavior) · [Security reporting](SECURITY.md) |
| Reproduce the distilled detector | [Training recipe](distill/README.md) · [Model card](https://huggingface.co/limbo23/holdback-student) |
| Build the project or see what shipped | [Contributor guide](AGENTS.md) · [Changelog](CHANGELOG.md) |
