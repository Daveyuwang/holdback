# See what is open

holdback compares what the agent said with what it ran and changed. Whatever does not match is yellow.

## Open a session

```bash
holdback
```

Run it in a Git repository. The page lists the sessions that Claude Code, Codex and OpenCode saved for this repository, and opens the one that needs you most. This needs neither the proxy nor hook mode, and it covers Codex with a ChatGPT sign-in too. The bottom left corner leads to [your other projects](several-agents.md).

![The agent says that all tests pass. Yellow marks npm test, which has to run again, line 10 of discount.rs, which no test reaches, and ci.yml, which the agent did not mention.](../oversight-demo.gif)

The page is at `127.0.0.1:8788` or the next free port. Open it through the printed link: it holds a key that only this start accepts.

## Read the picture

Time runs from left to right. Every check and every changed file has a row.

| You see | It means |
| --- | --- |
| A green or red dot | The check passed or failed |
| A hollow dot | The check ran, but its result is unclear or it found zero tests |
| A solid line after it | The result still holds |
| A dashed line | The code changed, so the result is old |
| A short upright line | The agent changed this file |
| Yellow | Something is still open. Hover over it to see why |
| A black bar | A private value that stayed on your computer |
| A thin bar beside **Subagents** | A subagent of Claude Code at work. Hover over it to see its task |

## What yellow means

| The page says | What holdback found |
| --- | --- |
| Rerun, Run all | A check still needs a confirmed pass on the latest code, or the agent claimed all tests passed after running only some of them |
| Fix it, Ask why | A check fails on the current code. After three failures in a row, the request asks for the reason |
| Run them | No test ran for this change |
| Runs tests? | holdback does not know this command. Your answer goes into `.holdback.toml` |
| Verify | The agent ticked off a step of its plan, and no test has passed since |
| Line 10 untested | According to the coverage report, no test reached this changed line |
| 3 tests fewer, Weaker test, Error dropped | Tests are gone or check less, or an error is caught and dropped, and nobody mentioned it |
| Not mentioned | The agent changed a CI workflow, a dependency file, a hook or an install script without telling you |
| Locked | A file that you locked has changed |

While an agent works, the page judges the steps of the plan that are done and what was left open before this turn. Steps that cannot be read appear as a gap, and earlier test runs no longer count after it.

## What counts as a result or a change

In `npm test | tail`, the shell can report the exit status of `tail`. holdback looks for the test runner's own exit status or a result in its output. It can also use a log that the agent reads later. It recognizes common tools for Rust, Python, JavaScript, Go, Java and Swift. When the record gives no result, the dot stays hollow.

A run that reports zero tests or hides the result leaves a failure or an untested edit open. A confirmed pass still counts if the code has stayed the same. For tools such as Cargo that print several summaries, holdback adds the counts across test binaries.

Only what ran in this project counts. If you edit `api/logic.js`, a pass from `cd web && npm test` or `npm test -w web` leaves the change in `api` untested. Run the tests in `api` or run the full suite from the repository root. A test in another copy of the code or a script from outside the repository says nothing about your files.

For a background test, the start time counts. A result that arrives after an edit can still belong to an earlier version. When a Codex helper hides the command, holdback can match failed Python `unittest` methods to later passes by name. A passing count alone cannot settle a named failure.

When a script compares a reference build with a saved report, a confirmed match can leave the expected failures in the audit history without asking you to fix them. If the agent then edits the test script itself, the workbench asks for another run.

If `pytest tests` fails, passing one file or excluding some tests leaves the full run open. Even if a single file also failed later, the reminder asks for `pytest tests`. A successful full run clears it.

If the agent ran only `cargo test --doc`, reporting `0 failed` describes that run. Claiming that all tests passed prompts a request to run the full suite.

A file counts as changed whether the agent used its edit tool or a command, such as `sed -i`, a Python script or a code generator. If a single command restores a file and then edits it again, the new version needs a test. Formatters do not count.

If the agent runs a check such as `python bench/check_price.py` and then edits that script, the reminder names the script. Running another benchmark leaves the reminder open.

In a Python project without a test suite, holdback can also recognize a manual check. If the agent tried `price.total(3)` in inline Python and then changed `price.py`, the workbench asks it to try the example again. Importing the module alone leaves that reminder open.

## Work of subagents

What a subagent of Claude Code edits and tests counts like the agent's own work, in the order of time. When one subagent changes code after another has tested it, the tests are due again. The session is at work until the last subagent has ended.

A subagent with a worktree of its own is left out, because it changes another copy of the code. The subagents of Codex and OpenCode appear as sessions of their own.

## Close what is fine

The check mark beside a yellow block closes it when it is fine as it is. If the same thing happens again, it opens again.

## Take it to a pull request

**PR** copies a table for a pull request with the tests that passed and everything still open.

## Use it in a terminal

`holdback next` prints the request for the agent and any questions for you. It picks the newest session in this project, even if you have worked in other projects since. Use `--session` to pick another session.

In `holdback next --json`, check `open` for everything left to do. If the only item asks whether `make check` runs tests, `request` is empty because only you can answer.

In a script, `holdback audit --fail-on-issues` exits with 1 while something is open. [All commands](commands.md)
