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

holdback then checks twice:

- **What a tool returns**, before the model reads it and before the session keeps it.
- **Each request as a whole**, right before Claude Code sends it: what you paste, instruction files, skills, errors, and the files that Claude Code attaches by itself. A request that holdback cannot check is not sent.

When the model uses a placeholder in its answer or in a tool call, holdback puts the value back. [Which tools get it](#tools-in-hook-mode)

The second check takes Claude Code 2.1.328 or later. [Where it is not possible](#when-holdback-cannot-see-the-requests), holdback tells you so once, when the session starts or at the latest after the first turn.

## What you type

What you type is sent as you typed it. You decide what to tell the model, and it can then look up the person you ask about or write to the address you name. holdback still replaces keys, passwords, the numbers of cards, bank accounts and identity documents, and everything on your [replace list](correct.md#keep-or-replace-a-value). An ordinary word that is a password can slip through where the sentence does not say so. Put it in a file, or on that list.

- **It stays readable** in everything that this session reads later, so that a file matches your words. If the agent met the value in a file or a result first, it keeps the placeholder in your words too.
- **A paste is checked like a file.** Claude Code marks longer pastes: in a terminal those of more than three lines or 800 characters, in the desktop app also shorter ones. What it does not mark counts as typed, up to 2,000 characters. A longer message is checked as a whole, and so is what an editor adds to yours, such as the lines that you selected.
- **The prompt of a program** is checked too, because it can hold a file: that of `claude -p`, and what you pipe into `claude` or put into its command.
- **Elsewhere your words are checked like a file:** when you refuse a permission, and after `/btw` and `/compact`.

## What hook mode does not cover

- What you type, apart from the kinds named above.
- Images, PDFs, other binary data and [a few fields of the protocol](limits.md#what-still-leaves-your-computer) go out as they are, as with the proxy.
- Your login name stays, and so do the names of the folder that a session starts in and of the folders around it, so that every tool finds your files by their paths. This is for folders in your home folder with a name in small letters, such as `shop-api`. A name on your replace list is still hidden, and so is a password that is the same word, once holdback has recognized it as one.
- A first message with a key or a password in it is stopped. Until one request has passed, holdback does not know whether it will see yours. Put the key in a file, or send the message after the first answer.

## When holdback cannot see the requests

A Claude Code before 2.1.328 keeps its requests to itself. So does one with a Team or Enterprise account or on a computer with managed settings, and a request signed for Amazon Bedrock cannot be changed. There holdback checks only what tools return:

- The system prompt, your instruction files, the text of skills and what you type are sent as they are. So are the files that Claude Code attaches by itself: those you name with `@`, the new lines of a file that changed after the agent wrote it, and the last files again after a session was compacted.
- Every message with a key or a password in it is stopped, if holdback answers within 25 seconds. Claude Code can send the message in a background request before that. Put such values in a file, which holdback checks when a tool reads it.
- When a tool other than `Bash` fails, its error is sent as it is, and holdback tells you when it held private values. What a failed `Bash` command printed is checked before Claude Code reads it. Some cases are left out: Claude Code's sandbox, where no command can reach holdback, a command in bash that sets its own `trap` for `EXIT`, and a command that replaces its shell with `exec` or kills it.
- A successful `ToolSearch` result passes unchecked, so that the client keeps its tool references.
- `Monitor` is refused, because nobody could check what it reports. For the same reason an MCP server gets only what you typed or pasted, and not what it returned: the error of a call that fails could repeat it.
- Before Claude Code 2.1.286 the agent cannot `Edit` a line with a private value in it. It makes such a change with `Bash`.

## Tools in hook mode

All tools work, `Monitor` only where holdback sees the requests. They differ in what they get for a placeholder:

| Tools | They get |
| --- | --- |
| `Bash`, `Read`, `Write`, `Edit`, `Glob`, `Grep`, `AskUserQuestion`, `NotebookEdit`, `SendUserFile`, `EnterWorktree`, `LSP`, `Monitor` | Every value that this session has a placeholder for |
| MCP tools (`mcp__*`) | The values that you typed or pasted in this session, and those that the same server returned in it |
| `WebFetch` | The values that you typed or pasted |
| `WebSearch` and all other built-in tools | The values that you typed. The name by which a tool finds something, such as that of a skill, is always the real one |

For any other value a tool gets the placeholder. So the agent can update a customer that your CRM listed, and an address from a file on your computer reaches no mail server until you type or paste it.

Keys, passwords, and the numbers of cards, bank accounts and identity documents that you typed or pasted go only to the tools of the first row. holdback knows them by their form or by a word right beside them, as in "the password is". What only looks like one, such as the number of a customer or a user name with digits, goes to your other tools too, and not to the model.

holdback checks the successful output of these tools before the model reads it, except for `ToolSearch`, whose result it sees only in the request. If it cannot inspect a result or keep its data keys apart, the model gets a replacement in the tool's own format. For the most common tools this replacement is fixed, and a check with the real client shows that Claude Code accepts it. For any other tool holdback takes the texts and numbers out of the result, ends the turn and tells you. Fixed words of a format, such as `Read.type` and `Grep.mode`, and the IDs of tasks and agents stay as they are, even if they are on your replace list.

When a command ends in the background, Claude Code tells the model its description, or the command itself when it has none. holdback leaves the placeholders in that text.

## Sessions and placeholders

Resuming or compacting a session preserves its granted placeholders. A session forked from another, the session after `/clear` and a session that another session starts begin with none. If an argument of a restoring tool holds a placeholder that holdback gave another session, such as one in a brief from the session that started this one, holdback denies the call and tells the model to read the value again: reading the file or running the command that showed it gives the session the same placeholder. A placeholder that a tool's output held as text, such as one written in a file, passes as text.

Hook mode saves its placeholders with their values, sessions and times, and the private values that you typed, in `~/.local/state/holdback/values.json`, which only you can read. They stay in the conversation after holdback stops, so a resumed session needs them. A value spreads only within its session. [Clean the saved map](correct.md#clean-the-saved-map). Values that only the proxy has seen stay in memory.

## When hook mode refuses a tool

If the binary is missing, the hook and server are incompatible, authentication fails, or the detector is still starting, the hook denies tool calls. The hook waits at most 100 seconds before a call and 270 seconds for its result. A result it cannot inspect is withheld in the tool's own format. A request that it cannot check is not sent, and Claude Code shows why. `holdback doctor` checks the versions on `PATH`, the plugin binary and service, and the secret used to reach the server. The CLI and hook contact the local service directly, including when HTTP or system proxies are configured.

[Tested versions](clients.md#tested-versions)
