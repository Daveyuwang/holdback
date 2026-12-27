# Send the rest back

The box at the bottom of the page holds a request for everything yellow. Press Enter to send it, queue it or copy it, depending on the session.

## Write the message

The request is in the language of the session. Change it as you like. The arrow on a yellow block asks for that one thing. Grey text is the next step that the agent suggested, and only Tab adds it.

## Where your words go

| Session | What happens to your words |
| --- | --- |
| Claude Code with the plugin, waiting for you | The agent starts on them at once |
| Claude Code with the plugin, at work | The agent reads them after its current step. The stop button ends its turn after that step, and you can still send it something |
| A main Codex session with `codex queue` and a thread ID | Codex queues the message for that session, even if it is closed |
| A Codex subagent | The button copies the text. You can paste it into the parent session yourself |
| OpenCode, Codex without queue support, or Claude Code without a listening plugin | The button copies the text |

**Queued in Codex** means the client accepted your message. The agent may still be idle. Open the same thread in Codex to check it before sending again. holdback waits for the session record to show activity and leaves open items in place until it sees the work.

Your words and the stop button reach the agent itself. They do not reach its subagents in the background.

A `claude -p` run can take a message while it works. It ends when it is done, so nothing waits for you after that.

## What you can rely on

- **Only when you press.** holdback does not send, accept a suggestion, approve a permission or answer the agent's questions on its own.
- **Only what you see.** Before your words, Claude reads one more line: "The user sent this message from the holdback workbench, code", with a code that the plugin gave it when the session began. This is how the agent tells your message from other text.
- **Only to this session.** Your words go to the session on the page and to no other. holdback refuses to send text with a key or password in it.
- **If the client refuses the message,** the page tells you and copies the text. If the queue command times out, check Codex before retrying. The message may already be there.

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

In Claude Code, `/holdback:next` gives the agent its next tasks. Questions for you stay in the workbench and terminal. When a turn leaves something open, the plugin says so in one line, and it does not repeat the same line.
