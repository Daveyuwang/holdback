# Send the rest back

The box at the bottom of the page holds a request for everything yellow. Enter sends it to the same session.

## Write the message

The request is in the language of the session. Change it as you like. The arrow on a yellow block asks for that one thing. Grey text is the next step that the agent suggested, and only Tab adds it.

## Where your words go

| Session | What happens to your words |
| --- | --- |
| Claude Code with the plugin, waiting for you | The agent starts on them at once |
| Claude Code with the plugin, at work | The agent reads them after its current step. The stop button ends its turn after that step, and you can still send it something |
| Codex, when its version has `codex queue` | They join the session's queue |
| OpenCode, a closed session, or one without the plugin | The button copies them |

Your words and the stop button reach the agent itself. They do not reach its subagents in the background.

A `claude -p` run can take a message while it works. It ends when it is done, so nothing waits for you after that.

## What you can rely on

- **Only when you press.** holdback does not send, accept a suggestion, approve a permission or answer the agent's questions on its own.
- **Only what you see.** Before your words, Claude reads one more line: "The user sent this message from the holdback workbench, code", with a code that the plugin gave it when the session began. This is how the agent tells your message from other text.
- **Only to this session.** Your words go to the session on the page and to no other. holdback refuses to send text with a key or password in it.
- **If it does not arrive,** the page says so, copies the text and leaves it in the box.

## Connect Claude Code

```bash
holdback init --harness claude
```

This adds the plugin and turns on [hook mode](claude-code.md#hook-mode). To add only the plugin, use these two commands in Claude Code:

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

A plugin older than 1.1.0 cannot carry messages. [Update it](install.md#update), and restart the sessions that are open.

## Ask from inside the session

In Claude Code, `/holdback:next` hands the agent what is open. When a turn leaves something open, the plugin says so in one line, and it does not repeat the same line.
