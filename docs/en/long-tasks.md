# Follow a long task

A session with more than three commits or two hours of work opens as a board.

![A board for a job that has run for over nine hours. Three steps are verified, step 4 waits for a test run, the load test in step 5 keeps failing, and 17 tests are missing. A row at the bottom shows when six subagents worked.](../oversight-board.png)

## Read the board

Each step of the agent's plan has a row, and each block in it is the work up to a commit.

| You see | It means |
| --- | --- |
| A green block | A passing test came after this work |
| A yellow outline | No test has passed since |
| An eye | You last looked here |
| Rows below the plan | Tests that fail or wait, and how many tests there are |

Long pauses take little room. Click a block to see its picture.

`holdback board` opens the newest session as a board, whatever its length. In Claude Code, `/holdback:board` opens the board of the current session.

## Step in

You can write to the agent while it works. It reads your words after its current step. The stop button ends its turn after that step. [Where your words go](send.md#where-your-words-go)

## Follow a number

The board can also follow a number that one of your commands prints, such as throughput or accuracy:

```bash
holdback board --track throughput --command "npm run test:load" --pattern "([\d.,]+) jobs/s" --goal 1000
```

holdback takes the number from the first group of the pattern, for every command in the session that contains the text after `--command`, including earlier ones. `--list` shows the numbers you follow, and `--untrack throughput` drops one. Your agent can run these commands for you.
