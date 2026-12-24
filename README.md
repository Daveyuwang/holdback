<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
  <img alt="holdback" src="docs/logo.svg" height="52">
</picture>

# Know what your coding agent missed

[![Latest release](https://img.shields.io/github/v/release/Daveyuwang/holdback?label=release)](https://github.com/Daveyuwang/holdback/releases/latest)
[![Linux CI](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml)
[![Apache 2.0 license](https://img.shields.io/badge/license-Apache%202.0-52647a)](LICENSE)

[Documentation](https://daveyuwang.github.io/holdback/en/) · [Quickstart](https://daveyuwang.github.io/holdback/en/quickstart/) · [Try it in your browser](https://daveyuwang.github.io/holdback/demo/#lang=en) · [Changelog](CHANGELOG.md) · [简体中文](README.zh-CN.md)

Your agent says it is done. holdback compares what it said with what it ran and changed, and marks whatever is still open in yellow. Press Enter, and the rest goes back to the same session.

![The agent says that all tests pass. Yellow marks npm test, which has to run again, line 10 of discount.rs, which no test reaches, and ci.yml, which the agent did not mention. The user presses Enter, the agent works through the list, and nothing yellow is left.](docs/oversight-demo.gif)

The recording shows a made-up session. The agent says that all tests pass, but `npm test` failed, `InvoiceTable.tsx` changed after that, and the test never ran again. No test reaches line 10 of `discount.rs`, and the agent did not mention its change to `ci.yml`.

## Quick start

[Work through this session in your browser](https://daveyuwang.github.io/holdback/demo/#lang=en), or install holdback on macOS or Linux and open it there. Neither needs a model, an API key or an agent.

```bash
brew install Daveyuwang/tap/holdback
```

```bash
holdback demo
```

For your own sessions, run `holdback` in a Git repository where Claude Code, Codex or OpenCode has worked. There is nothing to set up. [Other ways to install](https://daveyuwang.github.io/holdback/en/install/)

```bash
holdback
```

## What you can do with it

**See what is open.** A test that failed or is older than the code, a changed line that no test reached, a step that the agent ticked off without a test, a CI or dependency change that it did not mention. [What yellow means](https://daveyuwang.github.io/holdback/en/review/#what-yellow-means)

**Send the rest back.** The box at the bottom holds a request for everything yellow. Change it as you like, or add the next step that the agent suggested with Tab. Enter sends exactly what the box says, to the agent that did the work, even while it works. [Where your words go](https://daveyuwang.github.io/holdback/en/send/#where-your-words-go)

**Follow several agents.** The page shows every project where an agent has worked, and which one waits for your answer. With notifications on, your computer tells you when an agent stops or needs you. [All projects in one place](https://daveyuwang.github.io/holdback/en/several-agents/)

**Follow a long task.** Each step of the plan has a row with the tests behind it, and an eye marks when you last looked. The board can also follow a number of your own, such as throughput. [Read the board](https://daveyuwang.github.io/holdback/en/long-tasks/)

![A board for a job that has run for over nine hours. Three steps are verified, step 4 waits for a test run, the load test in step 5 keeps failing, and 17 tests are missing. A row at the bottom shows when six subagents worked.](docs/oversight-board.png)

**Keep private data on your computer.** A 28.7M-parameter model on your computer finds names, emails and keys, and the agent's provider gets placeholders such as `[PRIVATE_EMAIL_2]`. Replies are restored, so a file that the agent writes holds the real address. `holdback init` sets it up for every agent it finds. [How it works](https://daveyuwang.github.io/holdback/en/privacy/)

**Check it in a script.** `holdback next` prints the same list in a terminal, and `holdback audit --fail-on-issues` fails while something is open. [All commands](https://daveyuwang.github.io/holdback/en/commands/)

## Which agents it works with

| Agent | See what is open | Send the rest back | Keep data private |
| --- | --- | --- | --- |
| Claude Code | Yes | With the plugin | Yes, [also in the desktop app](https://daveyuwang.github.io/holdback/en/privacy/#proxy-or-hook-mode) |
| Codex | Yes | Into its queue | With an API key |
| OpenCode | Yes | By copying the text | Yes |
| DeepSeek Harness | No | No | With an API key |
| Another client with a base URL | No | No | Yes |

[Set up each client](https://daveyuwang.github.io/holdback/en/clients/) · [Instructions for an agent that sets it up for you](AGENT_SETUP.md)

## What leaves your computer

The review reads files on your computer and sends nothing. There is no account and no telemetry. The privacy model comes from Hugging Face once, about 115 MB. A request that holdback cannot redact is not sent.

Images and PDFs pass through unchanged. In the Claude desktop app what you type is sent as you typed it, but for keys, passwords and the numbers of cards and bank accounts, and holdback checks the rest of every request from Claude Code 2.1.328 on. With a Team or Enterprise account it can check there only what tools return, so your instruction files reach the provider as they are too. [All limits](https://daveyuwang.github.io/holdback/en/limits/)

## Measured results

| Question | Result |
| --- | --- |
| Does it find what is open? | On 2,055 generated sessions whose story is known, it listed what was open and nothing else. Version 1.1.0 was wrong on 374 of them. In 90 recent sessions of its maintainer it listed 11 things. 9 of them were open, and the causes of the other two are fixed. [How this was checked](docs/benchmarks.md#on-real-sessions) |
| Does it find private values? | On held-out developer output, it covered all 42 planted values and made 1 false replacement per 100 KB. |
| Does it find credentials in source code? | Not all of them. On the public CredData sample, it fully covered 674 of 998 and partly covered 35. Of the 289 that it left, 257 are UUIDs, nonces or application IDs, which it keeps on purpose. |
| Does it leave code alone? | Mostly. Of 706 public lines that give a credential's field a variable, a call or a type, it changed 11. Version 1.1.7 changed 217. |
| How often does it replace something harmless? | Still too often. In 2,500 real tool outputs, hook mode now replaces 929 places, 4,169 in 1.1.0. A script that judges by form calls 179 of them right and 173 wrong, and cannot tell for the rest. |
| What does it cost? | On an Apple M5 that did other work too, the proxy adds 9 ms to a message of 900 characters and uses 25 to 75 MB of memory. The page shows a change after 0.3 seconds, and an idle minute takes 0.1 seconds of processor time. [Every number beside 1.1.0](docs/benchmarks.md#what-is-measured) |

[Benchmarks and how to repeat them](docs/benchmarks.md) · [Privacy report](docs/report.md) · [Review report](docs/report-oversight.md)

## Contribute or report a problem

The [contributor guide](AGENTS.md) has the layout, the checks for each kind of change and the rules. Report a leak or a security problem as [SECURITY.md](SECURITY.md) says. The [training recipe](distill/README.md) and the [model card](https://huggingface.co/limbo23/holdback-student) cover the detector.
