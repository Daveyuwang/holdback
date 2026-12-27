# Claude Code

Reviewing a session needs no setup. The plugin carries your words to the session. To keep data private, use the proxy in a terminal and hook mode in the desktop app.

## Install the plugin

```bash
holdback init --harness claude
```

This installs the plugin and turns on [hook mode](#hook-mode). To install only the plugin, use these two commands in Claude Code:

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

The plugin starts the proxy with each session, warns you when a session bypasses it, connects the session to the [page](send.md) and adds three commands:

| Command | What it does |
| --- | --- |
| `/holdback:next` | Gives the agent its next tasks. Questions for you stay in the workbench and terminal |
| `/holdback:board` | Opens the board of this session |
| `/holdback:status` | Shows what holdback has kept on this computer |

## Use the proxy in a terminal

For one session:

```bash
holdback run claude
```

For every session in a terminal:

```bash
holdback init --harness claude --proxy
```

Or set the address yourself in `~/.claude/settings.json`:

```json
{ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:8787/anthropic" } }
```

![A recorded session. The provider sees placeholder emails, and the local file holds the real ones.](../demo.svg)

## Hook mode

The Claude desktop app uses its own API address, so its sessions cannot go through the proxy. Hook mode protects them from inside the session. `holdback init --harness claude` turns it on with this setting in `~/.claude/settings.json`:

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

holdback then checks twice:

- **What a tool returns**, before the model reads it and before the session keeps it.
- **Each whole request**, right before Claude Code sends it: pasted text, instruction files, skills, errors and the files that Claude Code attaches by itself. A request that holdback cannot check is not sent.

When the model uses a placeholder in an answer or a tool call, holdback puts the value back. [Which tools get it](hook-mode.md#tools-in-hook-mode)

The second check needs Claude Code 2.1.328 or later. [Where it is not possible](hook-mode.md#when-holdback-cannot-see-the-requests), holdback tells you so once, after the first turn at the latest.

## What changes in a session

- **You see placeholders** in the answers and in the saved session. Your files hold the real values.
- **What you type is sent as you typed it,** except for keys, passwords and the numbers of cards, bank accounts and identity documents.
- **A first message with a key in it is stopped.** Put the key in a file, or send the message after the first answer.
- **An MCP server or a web tool** gets a private value only if you typed or pasted it, or if the same MCP server returned it.

If a tool call is refused, run `holdback doctor`. [Hook mode in detail](hook-mode.md) · [Tested versions](clients.md#tested-versions)
