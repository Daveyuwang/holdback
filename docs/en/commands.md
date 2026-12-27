# Commands

Every command of the program and of the Claude Code plugin. `holdback --help` prints them too.

## Review a session

| Command | What it does | Options |
| --- | --- | --- |
| `holdback` | Opens the page at this repository | See `holdback watch` |
| `holdback next` | Prints the request for the agent and any questions for you in this project's newest session | `--session ID`, `--repo DIR`, `--json` |
| `holdback board` | Opens the newest session as a [board](long-tasks.md), or follows a number on it | `--session ID`. For a number: `--track NAME --command TEXT --pattern REGEX`, `--goal N`, `--list`, `--untrack NAME` |
| `holdback demo` | Opens the page on a made-up project, with an agent that only pretends | `--port N`, `--no-open` |
| `holdback audit` | Prints the changes, checks and claims of the newest session | `--session PATH`, `--repo DIR`, `--coverage PATH`, `--json`, `--all-turns`, `--fail-on-issues` |
| `holdback watch` | The same as `holdback`, with options | `--port N`, `--session PATH`, `--repo DIR`, `--coverage PATH`, `--board`, `--background`, `--no-open` |
| `holdback lock FILE...` | [Locks](project.md#lock-what-you-have-reviewed) files that you have reviewed | `--id NAME`, `--note TEXT`, `--list`, `--unlock ID`, `--clear` |
| `holdback steer` | Prints your locks as text for an agent | `--reject TEXT`, `--session PATH`, `--repo DIR`, `--coverage PATH` |

With `--fail-on-issues`, `holdback audit` exits with 1 while something is open. In `holdback audit --json`, `check_disclosure` is `failed` or `not_run` when the agent itself says that a test failed or never ran, and `null` otherwise.

## Keep data private

| Command | What it does | Options |
| --- | --- | --- |
| `holdback run claude` | Starts Claude Code through the proxy, for this session only. The same for `codex`, `opencode` and `dsh` | `--upstream NAME`, or `--port N` for `opencode`. The rest goes to the client |
| `holdback serve` | Starts the proxy at `127.0.0.1:8787` | `--port N` |
| `holdback status` | Shows what the running proxy has replaced | `--port N` |
| `holdback review` | Lists each replaced value with its context. It prints the real values, or only their shape with `--masked` | `--masked`, `--port N` |
| `holdback keep VALUE...` | Never replaces these values. Without a value, it shows both lists | |
| `holdback replace VALUE...` | Always replaces these values | |
| `holdback prune` | Drops saved values that are no longer needed | `--retired`, `--older-than DAYS`, `--dry-run`, `--port N` |
| `holdback reset` | Clears all saved values | `--force`, `--port N` |

## Set up

| Command | What it does | Options |
| --- | --- | --- |
| `holdback init` | Connects every agent on this computer and installs the background service | `--harness NAME`, `--proxy`, `--no-service`, `--port N`, `--dry-run`, `--json` |
| `holdback init --undo` | Takes out what `holdback init` wrote | `--harness NAME`, `--no-service`, `--port N`, `--dry-run`, `--json` |
| `holdback setup NAME` | The same as `holdback init --harness NAME` | `--proxy`, `--no-service`, `--port N`, `--dry-run`, `--json` |
| `holdback service` | Manages the background service: `install`, `uninstall` or `status` | `--port N`, `--dry-run`, `--json` |
| `holdback doctor` | Checks the installation and names the next step | `--port N`, `--json` |

## In Claude Code

| Command | What it does |
| --- | --- |
| `/holdback:next` | Gives the agent its next tasks. Questions for you stay in the workbench and terminal |
| `/holdback:board` | Opens the board of this session |
| `/holdback:status` | Shows what holdback has kept on this computer |

The plugin also runs `holdback hook`. You do not need to.
