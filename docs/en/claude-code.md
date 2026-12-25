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

The Claude desktop app uses its own API address, so its sessions cannot go through the proxy. Hook mode protects them from inside the session. `holdback init --harness claude` turns it on with this setting in `~/.claude/settings.json`:

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

holdback then checks twice:

- **What a tool returns**, before the model reads it and before the session keeps it.
- **Each whole request**, right before Claude Code sends it: pasted text, instruction files, skills, errors and the files that Claude Code attaches by itself. A request that holdback cannot check is not sent.

When the model uses a placeholder in an answer or a tool call, holdback puts the value back. [Which tools get it](#tools-in-hook-mode)

The second check needs Claude Code 2.1.328 or later. [Where it is not possible](#when-holdback-cannot-see-the-requests), holdback tells you so once, after the first turn at the latest.

## What you type

What you type is sent as you typed it, so that the model can look up the person you ask about or write to the address you name.

holdback still replaces keys, passwords, the numbers of cards, bank accounts and identity documents, and everything on your [replace list](correct.md#keep-or-replace-a-value). It can miss a password that is an ordinary word if the sentence does not say that it is one. Put such a password in a file or on that list.

- **It stays readable** in what the session reads later, so that files match your words. A value that the agent met first in a file or a result keeps its placeholder, also in your words.
- **A paste is checked like a file.** Claude Code marks longer pastes: in a terminal those of more than three lines or 800 characters, in the desktop app shorter ones too. Unmarked text counts as typed, up to 2,000 characters. Beyond that, the whole message is checked.
- **Also checked like a file:** what an editor adds to your message, the prompt of `claude -p`, what you pipe into `claude` or put into its command, your words when you refuse a permission, and those after `/btw` and `/compact`.

## What hook mode does not cover

- What you type, apart from the kinds named above.
- Images, PDFs, other binary data and [a few protocol fields](limits.md#what-still-leaves-your-computer), as with the proxy.
- Your login name, and the names of the folder that a session starts in and of those around it. Tools need them to find your files. This is for folders in your home folder with a name in small letters, such as `shop-api`. holdback still hides a name on your replace list, and a password that is the same word once it has recognized it as one.

A first message with a key or a password in it is stopped, because holdback does not know yet whether it will see your requests. Put the key in a file, or send the message after the first answer.

## When holdback cannot see the requests

holdback checks only what tools return in these cases:

- Claude Code is older than 2.1.328.
- You use a Team or Enterprise account, or the computer has managed settings.
- The request is signed for Amazon Bedrock.

Then this changes:

- **Sent as they are:** the system prompt, your instruction files, skills, what you type and paste, and the files that Claude Code attaches by itself. Those are files you name with `@`, new lines of a file that changed after the agent wrote it, and the last files after a session was compacted.
- **Messages with a key or a password are stopped,** if holdback answers within 25 seconds. A background request of Claude Code can still send the message before that. Put such values in a file.
- **Errors of failed tools are sent as they are,** and holdback tells you when one held private values. The output of a failed `Bash` command is checked, except in Claude Code's sandbox, when a bash command sets its own `trap` for `EXIT`, or when it replaces or kills its shell.
- **`ToolSearch` results pass unchecked,** so that the client keeps its tool references.
- **`Monitor` is refused,** because nothing could check what it reports.
- **An MCP server gets only what you typed or pasted,** not what it returned itself. The error of a failed call could repeat it.
- **Before Claude Code 2.1.286, `Edit` cannot change a line with a private value.** The agent uses `Bash` instead.

## Tools in hook mode

All tools work, but `Monitor` only where holdback sees the requests. For a placeholder they get:

| Tools | They get |
| --- | --- |
| `Bash`, `Read`, `Write`, `Edit`, `Glob`, `Grep`, `AskUserQuestion`, `NotebookEdit`, `SendUserFile`, `EnterWorktree`, `LSP`, `Monitor` | Every value that this session has a placeholder for |
| MCP tools (`mcp__*`) | What you typed or pasted in this session, and what the same server returned in it |
| `WebFetch` | What you typed or pasted |
| `WebSearch` and all other built-in tools | What you typed. A name by which a tool finds something, such as a skill, is always the real one |

For any other value a tool gets the placeholder. So the agent can update a customer that your CRM listed, but an address from a file reaches no mail server until you type or paste it.

Keys, passwords and the numbers of cards, bank accounts and identity documents that you typed or pasted go only to the tools of the first row. holdback knows them by their form or by the words beside them, as in "the password is". What only looks like one, such as a customer number, goes to your other tools too, but not to the model.

If holdback cannot check a result, the model gets a replacement in the tool's own format. For less common tools it also ends the turn and tells you. Fixed words of a format, such as `Read.type`, and the IDs of tasks and agents always stay, even if they are on your replace list.

## Sessions and placeholders

A session keeps its placeholders when you resume or compact it. A fork, the session after `/clear` and a session started by another one begin with none.

If a tool call holds a placeholder of another session, for example from a brief, holdback denies the call. The model is told to read the file or run the command that showed the value again, which gives this session the same placeholder. A placeholder that a file or an output held as text passes as text.

Hook mode saves placeholders with their values, and the private values that you typed, in `~/.local/state/holdback/values.json`, which only you can read. A resumed session needs them. A value spreads only within its session. Values that only the proxy has seen stay in memory. [Clean the saved map](correct.md#clean-the-saved-map)

## When hook mode refuses a tool

Hook mode denies tool calls when the `holdback` program is missing, does not match the plugin, cannot sign in to the proxy, or is still loading the detector. It waits up to 100 seconds before a call and up to 270 seconds for a result. Run `holdback doctor` to find the cause.

The hooks reach the proxy directly, also when an HTTP or system proxy is configured. [Tested versions](clients.md#tested-versions)
