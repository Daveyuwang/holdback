# Claude Code

Review works without any setup. The plugin carries your words to the session, and hook mode or the proxy keeps data private.

## Install the plugin

```bash
holdback init --harness claude
```

This installs the plugin and turns on [hook mode](#hook-mode). To install only the plugin, use these two commands in Claude Code:

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

The plugin starts the proxy when a session starts, warns you when a session bypasses the proxy, connects the session to the [page](send.md) and adds three commands:

| Command | What it does |
| --- | --- |
| `/holdback:next` | Hands the agent what is open |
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

The Claude desktop app sends requests to its own API address, so its sessions cannot go through the proxy. Hook mode protects them from inside the session. `holdback init --harness claude` switches it on. This is what it writes to `~/.claude/settings.json`:

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

holdback then checks what a tool returns before the model reads it, and restores the values when the model uses their placeholders in a tool call.

## What hook mode does not cover

- The system prompt, your instruction files, the text of skills and ordinary typed text are sent as is, including your user name in paths, your account email and the output of commands inside a skill. When the local process answers within 25 seconds, `UserPromptSubmit` blocks the main prompt if it detects a high-confidence secret such as an API key or connection password. If the hook reports an invalid or unreadable correction list, it also blocks the main prompt. With a missing executable, an incompatible hook or server, failed authentication or an unanswered check, the prompt can be sent unchecked. Claude Code can also send the prompt in a background request before the hook answers. With Claude Code 2.1.311 this happened both in headless `claude -p` sessions and under the desktop entrypoint (`CLAUDE_CODE_ENTRYPOINT=claude-desktop`). Typed secrets are not reliably protected in hook mode: put them in a file, which hook mode redacts when a tool reads it, or use proxy mode.
- A failed tool call sends its error output as is. Claude Code does not let a hook change it. holdback tells you when such output held private values.
- A successful `ToolSearch` result passes through whole and unchecked, so that the client keeps its tool references. Binary data and tool definitions are not checked either.

## Tools in hook mode

| Tools | In hook mode |
| --- | --- |
| `Bash`, `Read`, `Write`, `Edit`, `Glob`, `Grep`, `AskUserQuestion`, `NotebookEdit`, `SendUserFile`, `EnterWorktree`, `LSP` | They work, and get the real values for the placeholders that this session was given |
| All other built-in tools, such as `Agent`, `Skill` and `WebSearch`, and MCP tools (`mcp__*`) | They work, and get the placeholders |
| `Monitor` | It is refused, because what it reports reaches the model without passing a hook. The model can run the command with `Bash` in the background and read its output file |

holdback checks the successful output of these tools before the model reads it, except for `ToolSearch`. If it cannot inspect a result or keep its data keys apart, the model gets a replacement in the tool's own format. For the most common tools this replacement is fixed, and a check with the real client shows that Claude Code accepts it. For any other tool holdback takes the texts and numbers out of the result, ends the turn and tells you. Fixed words of a format, such as `Read.type` and `Grep.mode`, and the IDs of tasks and agents stay as they are, even if they are on your replace list.

When a command ends in the background, Claude Code tells the model its description, or the command itself when it has none. holdback leaves the placeholders in that text.

## Sessions and placeholders

Resuming or compacting a session preserves its granted placeholders. A session forked from another, the session after `/clear` and a session that another session starts begin with none. If an argument of a restoring tool holds a placeholder that holdback gave another session, such as one in a brief from the session that started this one, holdback denies the call and tells the model to read the value again: reading the file or running the command that showed it gives the session the same placeholder. A placeholder that a tool's output held as text, such as one written in a file, passes as text.

Hook mode saves its placeholders with their values, sessions and times in `~/.local/state/holdback/values.json`, which only you can read. They stay in the conversation after holdback stops, so a resumed session needs them. A value spreads only within its session. [Clean the saved map](correct.md#clean-the-saved-map). Values that only the proxy has seen stay in memory.

## When hook mode refuses a tool

If the binary is missing, the hook and server are incompatible, authentication fails, or the detector is still starting, the hook denies tool calls. The hook waits at most 100 seconds before a call and 270 seconds for its result. A result it cannot inspect is withheld in the tool's own format. `holdback doctor` checks the versions on `PATH`, the plugin binary and service, and the secret used to reach the server. The CLI and hook contact the local service directly, including when HTTP or system proxies are configured.

[Tested versions](clients.md#tested-versions)
