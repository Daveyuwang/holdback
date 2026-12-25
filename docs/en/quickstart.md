# Quickstart

See what your agent left open, then keep private data on your computer.

## Install holdback

On macOS or Linux:

```bash
brew install Daveyuwang/tap/holdback
```

There is also an [install script](install.md#install-script).

## Look at an example

```bash
holdback demo
```

A made-up project opens in your browser. Press Enter, and the agent works through everything yellow until nothing is left. It only pretends, so you need no model and no API key.

## Open your own sessions

Run `holdback` in a Git repository where Claude Code, Codex or OpenCode has worked:

```bash
holdback
```

It reads the sessions that these agents save on your computer. There is nothing to set up. [What yellow means](review.md#what-yellow-means)

## Connect your agents

```bash
holdback init
```

This sets up every agent that it finds. It writes no API key and keeps a gateway URL of your own. `--dry-run` shows the changes first.

| Agent | What it gets |
| --- | --- |
| Claude Code | A plugin that carries your words from the page to the session and keeps private values on your computer |
| Codex, OpenCode, DeepSeek Harness | A local proxy that replaces private values in their requests |

Then start a new session. If OpenCode runs in the background, restart it with `opencode service restart`.

- `--harness claude|codex|opencode|dsh|generic` sets up one agent.
- `--proxy` also routes Claude Code in a terminal through the proxy, which [protects more](privacy.md#proxy-or-hook-mode).
- `--no-service` leaves out the background service.

`holdback init --undo` takes everything out again. Before a file is changed, it is copied to `<file>.before-holdback-<timestamp>`.

## Check the setup

```bash
holdback doctor
```

The last line names the next step. [What each result means](troubleshooting.md)

## Let an agent do it

Give this to any agent on your computer:

```text
Set up holdback by following https://github.com/Daveyuwang/holdback/blob/main/AGENT_SETUP.md
```
