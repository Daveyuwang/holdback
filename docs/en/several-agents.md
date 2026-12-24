# Follow several agents

See in one place what the agents in all your projects are doing, and hear when one of them needs you.

## All projects in one place

The bottom left corner lists your other Git repositories where an agent has worked in the last three days. Click a name to go there.

![The page of a project whose agent wants to run npm publish. A yellow line above the box says so, and the bottom left corner lists two more projects with the number of things that are open.](../oversight-asks.png)

| Sign | It means |
| --- | --- |
| A yellow `?` | An agent waits for your answer |
| A yellow number | How much is still open |
| A green dot | An agent is at work |

Folders without Git and folders for temporary files are left out.

The worktrees of a repository are one project. The list names the worktree of a session, and holdback compares each session with its own copy of the code. `holdback next` and `holdback audit` still look only at the folder where you run them.

## When an agent waits for you

When Claude Code asks for a permission or has a question, a yellow line above the box says what it is about, such as `npm publish`. Answer it in Claude Code. The page never approves anything for you.

Codex and OpenCode do not record that they wait for a permission, so such a session looks as if it were still at work.

## Get a notification

Switch on **Notifications** in the menu beside the lock, or press **Tell me when it stops** after you have sent something. While you look at something else, your computer then tells you when an agent in any project waits for you, or stops after more than a minute of work. The notification says what is still open, and a click opens the session.

Without notifications, the title and the icon of the browser tab still tell you.

- The page has to be open in a tab, which can be in the background.
- Of several tabs, only the one that you used last notifies you.
- Sessions of `claude -p` and `codex exec` do not notify you.
- If nothing appears, allow notifications for your browser in the settings of your computer.

## Where this comes from

holdback reads the transcripts and, for Claude Code, its status files in `~/.claude/sessions`. It changes neither. Claude Code does not document these files. When they cannot be read, holdback goes by the transcripts alone and does not notice permission prompts.
