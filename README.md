<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
  <img alt="holdback" src="docs/logo.svg" height="52">
</picture>

# Know what your coding agent missed

[![Latest release](https://img.shields.io/github/v/release/Daveyuwang/holdback?label=release)](https://github.com/Daveyuwang/holdback/releases/latest)
[![Linux CI](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml)
[![Apache 2.0 license](https://img.shields.io/badge/license-Apache%202.0-52647a)](LICENSE)

[Documentation](https://daveyuwang.github.io/holdback/en/) · [Quickstart](https://daveyuwang.github.io/holdback/en/quickstart/) · [Try it in your browser](https://daveyuwang.github.io/holdback/demo/#lang=en) · [Changelog](CHANGELOG.md) · [简体中文](README.zh-CN.md)

Your agent says it is done. holdback compares that with what it ran and changed, and marks what is still open in yellow. Press Enter to send the rest back to the same session.

It can also keep names, emails and keys on your computer while the agent works.

![The agent says that all tests pass. Yellow marks npm test, which has to run again, line 10 of discount.rs, which no test reaches, and ci.yml, which the agent did not mention. The user presses Enter, the agent works through the list, and nothing yellow is left.](docs/oversight-demo.gif)

In this made-up session the agent says that all tests pass. But `npm test` failed and never ran again, no test reaches line 10 of `discount.rs`, and the agent did not mention that it changed `ci.yml`.

## Why use it

- **A diff shows what changed,** but not whether the tests ran after the last change, or what the agent left unsaid.
- **CI runs what it is told to run.** In the session above, the agent had told it to skip the integration tests.
- **The agent's summary is a claim.** holdback checks it against the commands, results and changes of the session, while that session can still fix what is missing.

holdback does not look for bugs in the code, so keep your review and your CI. [Follow the example step by step](https://daveyuwang.github.io/holdback/en/example/)

## Quick start

Install holdback on macOS or Linux:

```bash
brew install Daveyuwang/tap/holdback
```

Try the session above. It needs no model, API key or agent, and it also [runs in your browser](https://daveyuwang.github.io/holdback/demo/#lang=en):

```bash
holdback demo
```

See your own sessions. Run this in a Git repository where Claude Code, Codex or OpenCode has worked:

```bash
holdback
```

Connect your agents, to write to Claude Code from the page and to keep private data on your computer:

```bash
holdback init
```

`holdback init --undo` takes it out again. [Quickstart](https://daveyuwang.github.io/holdback/en/quickstart/) · [Other ways to install](https://daveyuwang.github.io/holdback/en/install/)

## What it does

- **Shows what is open:** failed or outdated tests, changed lines that no test reached, and CI or dependency changes that the agent did not mention. [What yellow means](https://daveyuwang.github.io/holdback/en/review/#what-yellow-means)
- **Sends the rest back:** the box holds a request for everything yellow. Edit it and press Enter. Nothing is sent until you do. [Where your words go](https://daveyuwang.github.io/holdback/en/send/#where-your-words-go)
- **Follows several agents:** one page shows all your projects, and a notification tells you when an agent stops or waits for you. [All projects in one place](https://daveyuwang.github.io/holdback/en/several-agents/)
- **Follows long tasks:** a board shows each step of the plan with the tests behind it. [Read the board](https://daveyuwang.github.io/holdback/en/long-tasks/)
- **Keeps data private:** a small model on your computer replaces private values with placeholders such as `[PRIVATE_EMAIL_2]`. Replies are restored, so your files hold the real values. [How it works](https://daveyuwang.github.io/holdback/en/privacy/)
- **Works in scripts:** `holdback next` prints the list, and `holdback audit --fail-on-issues` fails while something is open. [All commands](https://daveyuwang.github.io/holdback/en/commands/)

## Supported agents

| Agent | See what is open | Send the rest back | Keep data private |
| --- | --- | --- | --- |
| Claude Code | Yes | With the plugin | Yes, [also in the desktop app](https://daveyuwang.github.io/holdback/en/privacy/#proxy-or-hook-mode) |
| Codex | Yes | Into its queue | With an API key |
| OpenCode | Yes | By copying the text | Yes |
| DeepSeek Harness | No | No | With an API key |
| Other clients with a base URL | No | No | Yes |

[Set up each client](https://daveyuwang.github.io/holdback/en/clients/) · [Let an agent set it up](AGENT_SETUP.md)

## What leaves your computer

- **The review sends nothing.** It reads files on your computer. There is no account and no telemetry.
- **Private values that holdback finds are replaced.** If it cannot check a request, it does not send it. Its model is downloaded once from Hugging Face (about 115 MB). [Compared with other tools](https://daveyuwang.github.io/holdback/en/privacy/#compared-with-other-tools)
- **Some things still leave.** holdback misses some values, and images and PDFs pass through unchanged.
- **The Claude desktop app has more exceptions.** What you type is sent as you typed it, except for keys, passwords and the numbers of cards, bank accounts and identity documents. With Claude Code before 2.1.328, or with a Team or Enterprise account, holdback checks only what tools return.

[All limits](https://daveyuwang.github.io/holdback/en/limits/)

## Measured results

| Question | Result |
| --- | --- |
| Does it find what is open? | In 2,055 generated sessions with known answers, it missed nothing and listed nothing extra. In 90 real sessions it listed 11 things, and 9 were right. |
| Does it find private values? | It replaced all 42 values planted in held-out developer output. |
| Does it find credentials in code? | Of 998 credentials in a public sample, it replaced 674 fully and 35 partly. Of the 289 that it left, 257 are UUIDs, nonces or application IDs, which it keeps on purpose. |
| Does it replace harmless text? | Still too often. In 2,500 real tool outputs, 1.2.0 replaced 929 places in hook mode. A script judged 179 right and 173 wrong, and could not tell for the rest. |
| What does it cost? | On an Apple M5, 9 ms for a message of 900 characters and 25 to 75 MB of memory. |

[Benchmarks and how to repeat them](docs/benchmarks.md) · [Privacy report](docs/report.md) · [Review report](docs/report-oversight.md)

## Contribute or report a problem

Start with the [contributor guide](CONTRIBUTING.md). Report a leak or a security problem privately, as [SECURITY.md](SECURITY.md) says. The detector has its own [training recipe](distill/README.md) and [model card](https://huggingface.co/limbo23/holdback-student).
