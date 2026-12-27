# Changelog

## 1.3.1

- **A test run that finds zero tests leaves the reminder open.** A successful exit alone cannot clear an earlier
  failure or verify a change when the runner reports zero tests. The workbench shows the count.
- **A rerun with no visible result keeps the reminder.** For example, piping the output through `head` can hide
  the test summary. A confirmed pass on the changed code clears the reminder.
- **Tests in one package no longer verify a sibling.** After an edit in `api`, a passing `cd web && npm test` or
  `npm test -w web` leaves the tests for `api` open.
- **Codex sessions stay visible even after work elsewhere.** holdback now filters by project before limiting the
  list. Previously 30 newer sessions in other projects could hide this project's newest session.
- **Questions for you count as open.** When holdback asks whether a command runs tests, `holdback next` prints
  the question and `holdback audit --fail-on-issues` exits with 1. The question stays out of the agent's message
  even when you update the Claude Code plugin and the program separately.

## 1.3.0

- **The workbench says when Codex queues a message.** A closed session can accept a message without starting work.
  Previously the page showed the agent at work and, after 25 seconds of silence, said the message had failed to arrive.
  Now the page follows the session record. If the queue command times out, it asks you to check Codex before retrying.
  For a Codex subagent the button copies the text, so you can take it to the parent session yourself.
  [Where your words go](docs/en/send.md#where-your-words-go)
- **The demo keeps changes with the right session.** When you answered the refund question quickly, the page could
  list files from the other examples. The demo now records commands to the millisecond.
- **A test reminder can point to a file you can still open.** When a session deletes one file and edits another,
  the workbench prefers the remaining file. If all the affected files are gone, it asks for a test run without naming one.
- **Failed tests stay on the list after a stash comparison.** If an agent sets its edits aside with `git stash`,
  tests the original code and restores the edits, a pass on the original code leaves the earlier failure open.
  Rerunning the tests successfully on the restored code clears it.
- **A failed suite keeps its place on the list.** A later run of one test file could narrow the reminder to that file.
  Passing a run that excluded some tests could clear it altogether. The reminder now keeps the full suite in view.
- **Codex reruns can clear individual Python failures.** When a helper hides the command, holdback matches
  `unittest` results by method name and dates a background run from its start. A partial pass leaves a failed suite open.
- **A matching reference report explains expected failures.** The audit timeline keeps them. If the agent edits
  the test script afterward, the reminder points to the script that needs another run.
- **A missing patch tool no longer triggers a retest.** If the shell could not find `apply_patch`, a successful
  `git diff` in the same command could make the workbench count the attempted edit as a change.
- **The workbench catches edits made just after a restore.** When one shell command restores a file and edits it
  again, the new version needs a test. On macOS, holdback also finds Rust projects whose tests all live in source files.
- **A test count keeps its scope.** Reporting `0 failed` for a run of documentation tests no longer prompts a full
  run. Cleaning up temporary examples after the tests also leaves their result current in `holdback audit`.
- **The workbench names the check that needs another run.** If the agent edits a benchmark script after running it,
  a different benchmark cannot clear the reminder. A failed `command -v` lookup no longer counts as a failed check.
- **A manual Python check can go out of date.** In projects without a test suite, the workbench can flag a module
  the agent tried in inline Python and then changed. Importing the module alone leaves the reminder open.

## 1.2.2

- **The name of your project stays readable in hook mode.** The detector can take the folder `code/harbor` for a person, and then
  the word was replaced in each path, each branch and each test run. In 48 real sessions of 40 projects this was one replacement
  of seven. It protected nothing, because Claude Code tells the model the path of this folder itself. Now the name of the folder
  that a session starts in stays, as your login name does, unless it is on your replace list.
  [What hook mode does not cover](docs/en/hook-mode.md#what-hook-mode-does-not-cover)
- **Fix:** in a sentence such as "set `DB_PASS=` and `API_KEY=`" the word between the two settings is no password. It was
  replaced in the rest of the session.

## 1.2.1

Hook mode, the protection in the Claude desktop app, no longer stands between you and your tools.

- **What you type is sent as you typed it.** 1.2.0 replaced names and addresses in your own words too. The agent could not look
  up the person you asked about, and a mail or calendar tool got `[PRIVATE_EMAIL_2]` as the address. Of 5,808 messages of its
  maintainer it would have changed 758, most of them for a name. Now 98 change. Keys, passwords, the numbers of cards, bank
  accounts and identity documents, and what is on your replace list are still replaced, and so are private values in what you
  paste and in the prompt of a program. [What you type](docs/en/hook-mode.md#what-you-type)
- **MCP tools get the values that they need.** In hook mode they always got placeholders, so the agent could not find a customer
  whom the same server had listed a moment ago. Now a server gets what you typed or pasted and what it returned itself in the
  session. A value from a file on your computer stays there until you name it.
  [Tools in hook mode](docs/en/hook-mode.md#tools-in-hook-mode)
- **Checked with the newest Claude Code every day.** Hook mode depends on how Claude Code calls it, and a new version comes
  almost every day. The check runs every tool with a made-up provider and needs no account.
- **Fix: on Linux `claude -p` ends again.** With the plugin installed it did its work and then waited forever, since 1.1.0. The
  new daily check found this on its first run.
- **Fix:** `holdback doctor` no longer asks for a newer Claude Code in a terminal that goes through the proxy.

## 1.2.0

A milestone. In the Claude desktop app holdback now checks each request as a whole, not only what tools return, and its list of
open things has been checked on real sessions.

- **Hook mode checks whole requests.** It is the only protection in the Claude desktop app, and until now it saw nothing but
  what tools return. What you type, your instruction files, skills, errors and the files that Claude Code attaches by itself
  went out as they were. Of 147 notes about changed files in two weeks of its maintainer's sessions, 35 held values that
  holdback would have replaced. Now the plugin shows holdback each request before Claude Code sends it, and one that holdback
  cannot check is not sent. [Hook mode](docs/en/claude-code.md#hook-mode)
- **It says when it cannot.** This takes Claude Code 2.1.328 or later, and Claude Code does not offer it with a Team or
  Enterprise account. There holdback checks what tools return, as before, and tells you so once. What a failed `Bash`
  command printed is now checked there too, [with a few exceptions](docs/en/hook-mode.md#when-holdback-cannot-see-the-requests).
- **`Monitor` works, and so do keys that you type.** Where whole requests are checked, a key in a message is replaced instead
  of stopped. Only a first message with a key in it still is, because holdback does not know yet whether it will see it.
- **Edits of lines with private values work.** Claude Code looks for the old text of an edit in the file before it asks a
  hook, so an edit with a placeholder in it always failed. Now the value is back by then. The same goes for a skill whose name
  holdback replaced.
- **Your login name stays in hook mode,** so that every tool finds your files by their paths. In the output of real tools it was
  three of four placeholders.
- **Fix: the plugin works when its folder has a space in its path.** Until now none of its hooks ran there.
- **Fewer harmless things are replaced.** Numbers in tables, ordinary words, names of models and media files, run numbers and
  the names in a short file list are no longer taken for people, addresses or phone numbers. The benchmarks miss as much as
  before.
- **Checked on real sessions.** In 90 recent sessions of its maintainer holdback listed 11 things, and 9 of them were right.
  The two others came from a file name in a text that a script wrote and from a folder that got a new name. Both causes are
  fixed. [How this was checked](docs/benchmarks.md#on-real-sessions)
- **Maintenance.** All dependencies are up to date, and CI builds with a fixed version of Rust.

Update the plugin as well: it brings the check of whole requests. [What an update needs](docs/en/install.md#update)

**New since 1.1.0:** one page for the agents in all projects, with notifications (1.1.7). The work of subagents counts
(1.1.4). Results behind a pipe or in a log file count (1.1.5). A new logo, short motions and a documentation site with a demo
in the browser (1.1.1 to 1.1.3). An idle page needs a hundredth of the processor time, and the next turn of a long
conversation is sent after 0.03 seconds instead of 0.6 (1.1.1, 1.1.6). Names in code stay, and secrets are found in 98 ways to
write one (1.1.8). The proxy survives upgrades, sleep and changed networks (1.1.9). Search, skills and subagents work in hook
mode (1.1.11).

## 1.1.11

Hook mode, which protects sessions in the Claude desktop app, no longer keeps the agent from its tools.

- **Search, skills and subagents work in hook mode.** Since 0.7.0 holdback refused all built-in tools there but ten, among
  them `WebSearch`, `WebFetch`, `Skill` and `Agent`. Now they run, and holdback checks what they return. When it cannot check
  a result, the model gets none of it. [Tools in hook mode](docs/en/hook-mode.md#tools-in-hook-mode)
- **Fix: the end of a background command shows no real values.** Claude Code then tells the model the description of the
  command, or the command itself, and hook mode had put the real values into both. Now this text keeps the placeholders.
- **Fix: a background command can be stopped.** Its ID can look like a key, so the model got a placeholder for it and could
  not stop the command. IDs that Claude Code makes now stay as they are.
- **Only `Monitor` is refused.** What it reports reaches the model without passing a hook. holdback tells the model to run the
  command with `Bash` in the background and to read its output.
- **Checked with the real client.** `bench/check_hook_tools.py` lets the installed Claude Code call 18 tools without a model
  or an account. It passes with 2.1.311 and with 2.1.355, the version in the desktop app.

Update the plugin as well: an older one still refuses these tools. [What an update needs](docs/en/install.md#update)

## 1.1.10

- **Fix: the link that holdback prints opens from inside an app.** An app whose terminal shows the link is another site to
  the browser, and holdback refused all requests from other sites: a click led to a line of text instead of the workbench.
  Now a link opens the page from anywhere. Other sites still cannot show it in a frame, read from it or act through it.

## 1.1.9

The proxy in the background survives upgrades and sleep, and one command measures a release against an earlier one.

- **Upgrades reach the running proxy.** Until now it kept its old version until somebody restarted it. Now it checks that the
  new program works and changes over by itself after an hour without requests. `holdback service install` does it at once.
- **Fix: a Homebrew upgrade no longer breaks the background service.** The service started a file in the folder of one
  version, which `brew upgrade` removes. After the next login no proxy ran, and the agents that send their requests through
  it could not reach their model. Run `holdback service install` once after this upgrade.
  [What an update needs](docs/en/install.md#update)
- **Fix: `holdback service install` restarts a proxy of another version.** `holdback doctor` names this command for that, but
  it answered that the service was already installed and changed nothing.
- **A proxy that stays behind is named.** When a session starts and its proxy still runs a version before 1.1.9, holdback says
  so and how to restart it.
- **Sleep and other networks.** After a sleep, or after a change of the network such as another Wi-Fi or a VPN, a request
  could go out over a dead connection and wait for many minutes. Now the proxy opens new connections when the computer
  wakes up. When a provider cannot be reached any more, it notices within a minute, so the agent can try again.
- **An open page costs less.** Each look for news in 25 sessions takes 3 ms of processor time instead of 10. On the Linux
  computer of CI, a minute in which nothing happens costs 0.15 seconds instead of 2.2.
- **What holdback can be held to.** `bench/scorecard.py` runs the benchmarks for two programs and puts the numbers side by
  side with the limits of CI. [1.1.0 and 1.1.9](docs/benchmarks.md#what-is-measured)

## 1.1.8

holdback leaves far more of your code alone, and it finds more credentials.

- **Names in code stay.** Code that handles passwords and tokens names them all the time: `token = next_token()`,
  `password: str`, `auth_token = None`. Until now holdback often took such a name, type or call for a secret, and the agent
  saw a placeholder in its place. On 706 lines of public code that no rule was written with, it changed 217 before and
  changes 11 now.
- **Credentials are found where they are written.** holdback knows 98 ways to write one, from a dotenv file to a Kubernetes
  manifest, an option of a command, a table or a sentence. Of 980 made-up secrets, 212 were not replaced as a whole before
  and 8 are not now. On real files (CredData) 674 of 998 are replaced as a whole, 641 before.
- **Fix: passphrases go as a whole.** In `password: blue window kettle` only the first word was replaced.
- **No half words.** The detector judges the parts of a word together, so it no longer leaves a piece of a name or a key
  beside a placeholder.
- **A mistake does not spread.** A word that looks like a name in code, and that only the detector took for a secret, is not
  replaced in the rest of the session until a place shows that it is one.
- **Less time and memory.** The rules take a quarter of the time. A picture of 100 KB inside a text costs 8 ms instead of 80,
  and the proxy uses 61 MB after heavy use instead of 78.
- **Measured in every change.** CI writes the 980 secrets, draws lines of public code and fails when a secret in a hundred is
  left or a line in fifty is changed. [Table and conditions](docs/benchmarks.md#credentials-in-code)

## 1.1.7

One page now follows the agents in all your projects, and tells you when one of them needs you.

- **All projects in one place.** The bottom left corner lists the other repositories where an agent has worked in the last
  three days: how much is open, where an agent is at work, and where one waits for you. A click takes you there.
- **Worktrees belong to their repository.** Sessions from all worktrees are in one list, each compared with its own copy
  of the code.
- **You see that an agent waits for you.** When Claude Code asks for a permission or has a question, a yellow line above
  the box says what it is about, such as `npm publish`. Until now such a session looked as if it were at work.
- **Notifications.** Switch them on in the menu, or press **Tell me when it stops** after sending. While you look at
  something else, your computer tells you when an agent waits for you or stops after more than a minute of work. The tab
  says so in any case. [What to expect](docs/en/several-agents.md)
- **At work or not, as Claude Code says it.** holdback reads the status that Claude Code keeps for its open sessions, so
  one that you closed or interrupted no longer counts as at work.
- **Fix: a wide space no longer stops the proxy.** A name right after a full-width or no-break space, as at the start of a
  Chinese paragraph, made holdback fail. From then on it refused every request until it was restarted. This was so in
  every release since 1.0.0.
- **A bug stays where it is.** Should holdback run into one of its own, that one request is not sent or that one session
  is marked as unreadable, and all others go on. The log names the place in the source and none of your text. The tests now
  send 20,000 texts and 300 sessions with unusual characters through holdback.
- **Quick, and still light.** Another project opens in 0.03 seconds, and a question of an agent there reaches the page
  in 0.1 seconds. An idle minute still takes about a quarter of a second of processor time.
  [Table and conditions](docs/benchmarks.md#session-review)

## 1.1.6

Finding private data takes less time and memory, and a long conversation no longer slows down.

- **Fix: requests over 2 MB pass.** The proxy refused them, so a conversation with a few screenshots could stop working.
  Hook mode had the same limit for the output of a tool.
- **Fix: very long conversations stay fast.** When a conversation had more than 4,096 texts, holdback looked at all of it
  again for every request. In one of 1,100 turns, the next turn now costs 21 ms instead of 365 ms.
- **Fix: short replies arrive at once on Linux.** Their last part used to wait there for up to 40 ms.
- **Sessions do not hold each other up.** While one session read long files, a message of another waited 0.2 to 0.3
  seconds. Now it waits less than a millisecond.
- **Many short texts at once.** An edit with 60 changed lines takes 35 ms in hook mode instead of 101 ms. After a restart,
  the first request of a long conversation takes 1.9 seconds instead of 7.8.
- **Less memory.** 25 MB after the first message instead of 54 MB, and 70 MB after heavy use instead of 213 MB.
- **The same replacements.** On 4,720 texts of the benchmarks, holdback replaces exactly what 1.1.5 replaced.
- **Every change is timed.** CI runs this version and the last release on the same computer and fails when one of 22
  measures gets worse. [Table and conditions](docs/benchmarks.md#speed-of-the-proxy-and-the-hooks)

## 1.1.5

holdback now knows how far more checks ended, and it notices what a command changed.

- **Results behind a pipe count.** Agents run most checks through `| tail`, into a log file or in the background, where
  the exit status says little. holdback now reads the lines that the tool itself ends with, for the usual tools of Rust,
  Python, JavaScript, Go, Java and Swift. Until now a linter, type check or build that failed there often went unnoticed.
- **No guesses.** A test run that printed nothing does not count as passed. When nothing shows how a check ended, its
  dot stays hollow and the page makes no claim.
- **What a command changes counts.** Code that `sed -i`, a Python script or a code generator changed needs its tests
  again, as if the agent had used its edit tool. Formatters do not count.
- **One check, however it is written.** `npm run lint` and `npx eslint .` settle each other when the script runs nothing
  else. A test run in another copy of the project says nothing about this one.
- **Measured on generated sessions.** A new benchmark plays 24 stories with a known outcome in a real shell and writes
  them as sessions of three clients. 1.1.4 judged 1,041 of 6,165 such sessions wrongly, this version none.
  [Conditions and limits](docs/benchmarks.md#session-review)
- **Still fast, in any language.** At the end of a turn the terminal says what is open after 0.1 seconds, in a session
  of 29 MB with long outputs in Chinese. `holdback next` reads only the sessions that matter for the answer.
- **Fix.** A commit during a long turn of OpenCode counted as someone else's, and what was open in the committed files
  left the list.
- **Fix.** A run of Codex that takes several calls is read once, with all of its output.

## 1.1.4

The work of Claude Code's subagents now counts as part of the session.

- **Their edits and tests count, in the order of time.** When one subagent changes code after another has tested it, the
  tests are due again. Until now holdback did not read what subagents did, so a session could look better than it was,
  or seem to lack a test that had run.
- **You see who is at work.** A row under the picture has a bar for each subagent. Hover over it to see its task. The
  session is at work until the last one has ended, and until then the end of a turn brings no hint about open work.
- **Stop means the agent itself.** The stop button is there only while the session's own agent is at work.
- **Left out:** a subagent with a worktree of its own, because it changes another copy of the code. The subagents of
  Codex and OpenCode stay sessions of their own.
- **Still fast.** With 40 subagents and 19 MB of their records beside a session of 24 MB, the picture is there 0.07
  seconds after you open the page, and a step of the agent costs 28 ms of processor time.

## 1.1.3

holdback has a [documentation site](https://daveyuwang.github.io/holdback/) in English and Chinese.

- **Try it before you install it.** The start page holds a [working example](https://daveyuwang.github.io/holdback/demo/):
  the real page with a made-up project. Press Enter, and a pretend agent works through everything yellow.
- **One page for each subject.** The guide replaces a single long file. It has a search, a dark theme and a list of
  what works with which client. Every page is also there as Markdown for your agent, listed in
  [llms.txt](https://daveyuwang.github.io/holdback/llms.txt).
- **The guide says what the program does.** A test compares the commands, flags and variables in the guide with those
  of the program, and a link that leads nowhere stops the build of the site.
- **Help is closer.** The menu beside the lock links to the documentation, and `holdback --help` ends with its address.
  The status page of the proxy has the new logo.
- **Fix.** While the workbench was open, its `git diff` could hold the lock of the index for an instant, and a
  `git add` or `git commit` of an agent failed at that moment. holdback no longer writes the index.
- **Fix.** When the agent took your message just as the page asked for news, the box could show the agent's earlier
  suggestion for an instant.

## 1.1.2

The page now shows what just changed. Nothing moves for longer than 0.3 seconds, what stayed the same keeps still, and
the system setting for less motion switches all of it off.

- **You see what closes.** When a missing run passes, its yellow block turns green and makes room for the result, and
  the yellow wipes off the claim above it. A new step grows where it happened. The text you send lifts off the box, and
  its flag lands on the picture.
- **No empty page in between.** The session that you leave stays until the next one is there. The first picture is
  complete after 0.3 seconds, down from 1.1.
- **Less work for the browser.** While an agent works through three requests, the page needs a fifth of the processor
  time that it did. [Measured](docs/benchmarks.md#session-review)
- **Long claims read like text.** A marked claim that needs more than one line now breaks over lines with the sentence
  around it.

## 1.1.1

The workbench is faster and quieter, and holdback has a new logo. [Measured before and after](docs/benchmarks.md#session-review)

- **Changes show at once.** A step of the agent reaches the page in about a quarter of a second. It took up to
  4 seconds. The page now waits for news in place of asking again and again.
- **Almost no work while nothing happens.** An open page used 31 seconds of processor time per minute on a project with
  25 sessions, one of them long. It now uses 0.1 seconds. holdback reads on where it stopped in a growing session and
  asks git again only when the repository changed.
- **Faster start.** On the same project the list of sessions appears after 0.3 seconds, down from 0.8, and holdback uses
  less memory.
- **A new logo.** The yellow in the `h` is what is still open. It leaves the page and the icon of the browser tab once
  everything is done.
- **Fixes.** Text that you type while a message is on its way stays in the box. A suggestion that the agent made before
  your message no longer returns for a moment after you send it. The list of sessions no longer lags behind the open
  session. After you choose another session on a small screen, the keyboard focus moves to its title. Test runs that
  never finished now always appear in the same order.

## 1.1.0

holdback now opens with what your coding agent left open and sends it back to the agent. The proxy and its
placeholders work as before, and the [1.x stability commitments](docs/en/stability.md) still hold. Update
the Claude Code plugin together with the program. From now on both have the same version number. The install script
restarts a background proxy. After a Homebrew upgrade, `holdback doctor` tells you whether to restart it yourself.

- **A new workbench.** `holdback` with nothing after it opens the sessions of a repository. The page shows what the
  agent said above a picture of what it ran and changed. Yellow marks what is still open, such as a failed test that
  never ran again, code changed after the last test, a changed line that no test reached, or a CI change that the
  agent did not mention. It has a light and a dark theme, in English and Chinese. `holdback demo` opens a made-up
  project with an agent that only pretends. [Session review](docs/en/review.md)
- **Send the rest back.** The page writes a request for everything open, and Enter hands it to the same Claude Code or
  Codex session. An idle Claude Code agent starts at once. A working one reads it after its current step and can be
  stopped from the page. Tab adds the next step that the agent suggested. For other sessions the page copies the text.
  Claude Code needs plugin 1.1.0. [Send the rest back](docs/en/send.md)
- **Boards for long tasks.** A long session opens as a board with a row for each step of the agent's plan, the number
  of tests over time and a mark where you last looked. `holdback board --track` follows a number that a command
  prints. [Follow a long task](docs/en/long-tasks.md)
- **In the terminal.** `holdback next` prints what is open as a request, and `/holdback:next` hands it to the agent in
  Claude Code. The plugin says in one line when a turn leaves something open. `holdback audit --fail-on-issues` exits
  with 1 while something is open. **PR** copies a table for a pull request. `--help` after any command now prints the
  usage. Until now, `holdback serve --help` started the proxy.
- **See what stays on your computer.** The page lists the values kept from the model in each session. Press and hold
  one to look at it, or let it through. Switches turn protection on for each client and decide whether names and
  contact details stay. The new optional key `keep_kinds` in `lists.json` holds that choice, and 1.0.0 ignores it.
  `holdback status` and `holdback doctor` name each kind that you let through. The default has not changed.
- **A password below its key.** 1.0.0 looked only at the rest of the line. After `password: |` in YAML, `password = (` in
  Python or `TOKEN=\` in a shell it could replace the mark and send the password on the next line. It now replaces the
  password and leaves the mark.
- **Fewer wrong replacements.** holdback leaves more of a developer's ordinary text alone: counts in a report such as
  `held 22`, npm packages with a scope, image digests, CSS colors, run numbers, `token_type: bearer`, Helm and GitHub
  Actions templates, and code beside a key such as `password = request.form["password"]`. The default setup now makes
  1 wrong replacement per 100 KB of held-out developer output, down from 3, and still covers all 42 planted values. It
  misses the same number of values on the five public datasets as before.
  [Developer output](docs/benchmarks.md#developer-output)
- **Finding and reading sessions.** holdback finds sessions that began in a subfolder and repositories reached through
  a link. A passing test counts only for the code it covers. A later session that runs the tests, or a commit, settles
  what an earlier session left open. The page asks about a command that it does not know.
- **Removed from the page:** the review notes, the timeline and the lock buttons. `holdback lock` still locks files,
  and a change to a locked file turns yellow.
- **Tests.** CI now drives the whole page in Chrome, and the plugin's messages with a pretend client. It sends invented
  keys and personal details through 33 fields of the three protocols, keeps 435 ordinary texts unchanged, and checks that
  each guarantee in [SECURITY.md](SECURITY.md) names a test that exists. Scripts that call a real model moved to
  `bench/manual/`. [What they check](docs/benchmarks.md#session-review)

## 1.0.0

The [1.x stability commitments](docs/en/stability.md) cover privacy commands, proxy routes,
placeholder syntax and saved formats. Tests check upgrades from 0.6.1 and 0.7.0, including recovery from a
failed save. Session review remains a preview.

- **Credential detection.** holdback recognizes short passwords and keys in configuration files, tool arguments
  and command-line flags. It keeps type declarations and variable references visible. When the detector finds
  only fragments of a known secret in a later message, holdback can reuse its full placeholder.
- **Concurrent requests.** The distilled detector can classify short messages in parallel. Each request uses the
  current policy and restores only the placeholders it sent. On an Apple M5, four clients handled 186 requests
  per second, up from 119 in the 1.0 candidate. Memory after that workload rose from 60 MB to 103 MB.
  [Latency and memory](docs/benchmarks.md#speed-of-the-proxy-and-the-hooks)
- **Streaming and hooks.** An upstream error now fails the client stream. If a hook check fails, the denial
  explains what failed and where to look for the cause.
- **Setup and undo.** `holdback doctor` reports model, proxy, client and traffic readiness with the next step.
  `holdback run codex` stops if the upstream key is missing. Undo preserves Codex comments, an explicit OpenAI
  selection and custom provider settings. Each backup gets a unique name. [Setup guide](docs/en/quickstart.md#check-the-setup)
- **Session review.** The workbench groups related findings and links them to diffs, test runs and coverage.
  It shows when the agent acknowledged a failed or missing test and keeps the check open. An incomplete session
  raises `A0_INCOMPLETE_EVIDENCE`, and an outdated report no longer presents a current verdict.
- **OpenCode 2.x.** The reader now includes tools stored in `session_part`. The 0.7.0 field audit missed all
  395 OpenCode tool calls. The [oversight report](docs/report-oversight.md#correction-for-opencode-in-100)
  explains the correction and the limits of the replay.
- **Verification.** CI checks the bundled workbench, session findings and reversible installation.
  `bench/quick.py edit` checks an edit through the proxy. The [benchmarks](docs/benchmarks.md#regression-checks-after-the-10-candidate)
  now separate full, partial and missed replacements. On the public CredData sample, the default configuration
  fully covered 641 of 998 labeled credentials, partly covered 65 and missed 292. A human usability study is
  still pending.

## Before 1.0.0

These versions were previews. Their tags and downloads were removed when 1.1.0 came out.

## 0.7.0

- Updated `serde_json` to 1.0.157 to fix two JSON deserialization advisories. [RUSTSEC-2026-0649](https://rustsec.org/advisories/RUSTSEC-2026-0649.html), [RUSTSEC-2026-0650](https://rustsec.org/advisories/RUSTSEC-2026-0650.html).

- Linux x86-64 inference uses portable matrix multiplication when the CPU advertises FMA but lacks other instructions the optimized kernel requires.

- Proxy replies restore only placeholders written into the request that produced them. Hook mode grants restoration per session. On upgrade, saved entries from 0.6.x proxy requests are removed. Hook entries with a session restore there, and entries without a session grant no access until handed out again.
- The proxy checks Anthropic text documents and tool data keys as well as values. A request that would lose an argument is refused. Reply keys keep their model-supplied spellings on collision if all members can be preserved. Otherwise the whole nonstreaming reply returns 502 or the stream ends with an error. Streamed calls are validated before delivery, with a 32 MiB pending-argument limit per response. Anthropic calls with no arguments retain the empty input object supplied at the start of the stream. Completed OpenAI tool calls with an empty argument string are refused.
- Cached history, system prompts and tool descriptions are scoped to their upstream. Reusing an earlier prefix can repeat a value first missed there. Forwarded headers, query strings, binary media, Anthropic media source URLs and OpenAI `image_url` fields outside tool arguments remain outside text redaction.
- Claude Code plugin 0.4.4 denies built-ins without a verified way to withhold their results. Ten built-ins and MCP tools have verified formats on Claude Code 2.1.311. Eight built-ins can receive restored arguments. Checked outputs preserve the client's format fields. Successful ToolSearch results pass through whole and unchecked. Withheld outputs grant no session permissions.
- Hook tool calls fail closed while the detector starts or if the hook cannot authenticate, the hook and server are incompatible, or the tool deadline expires. Typed prompts can be sent unchecked when the local process fails to answer within 25 seconds. Local CLI, hook and plugin startup checks connect directly to the local service even when an HTTP proxy is configured. The installer restarts a running background service when it replaces the executable that service uses.
- The proxy accepts the three supported protocols and a short list of bodyless routes. The public status shows the running version and detector. Replacement totals, route counts and recent requests require the server secret. Connection diagnostics name the upstream without exposing its address.
- An invalid or unreadable correction policy stops forwarding and tool calls until repaired. Concurrent corrections preserve each other's edits. One server owns a state directory, and importing a saved map preserves live placeholder bindings. Previously shared sightings logs move to private files. New masked output also masks Unicode digits and symbols.
- The shortened held-out study of the pre-release precision rules found 97 wrong saves among 115 judged non-planted values in proxy mode and 15 among 24 in hook mode. Both modes fell short of the 200-value acceptance minimum and exceeded the 5% error target. [Measurement conditions and weighted rates](docs/benchmarks.md#replacement-errors-across-public-repositories)
- The user guide records the 1.x stability commitments for privacy commands, saved formats and proxy routes. The session review workbench is a preview.

## 0.6.2

Security release. After upgrading, run `holdback doctor`: it reports a proxy that still runs the old version,
including one that hook mode started on its own, and how to restart it.

- **Local requests only:** The proxy path answered requests whatever their `Host` and `Origin` and passed the
  provider's CORS headers back, so a web page open in your browser could send a request through holdback and read
  the reply with saved values restored. Every route of `holdback serve` and `holdback watch` now refuses a request
  that is not addressed to `127.0.0.1` or `localhost` or that comes from another site's page, and the proxy answers
  browser preflights itself and drops the provider's CORS headers.
- **Cross-site requests to control endpoints:** A page on another site could reset or prune the saved map, send hook
  events, and lock or unlock files in the workbench. The same check now covers these endpoints, which also accept
  only JSON bodies.
- **Tool arguments in proxy mode:** Values under key names that protocol objects also use, such as `name`, `id`,
  `type`, `role` and `status`, inside a tool call's arguments reached the provider unredacted in all three protocols.
  Inside tool arguments every string is now redacted, except binary media.
- **Tools that pass their input to a model, in hook mode:** Hook mode put real values back into the input of every
  tool, so a subagent's prompt, a web search or a scheduled prompt could carry values to the provider that the
  session held only as placeholders. These tools, listed in the [user guide](docs/en/hook-mode.md#tools-in-hook-mode),
  now receive the placeholders, and a subagent's own file and command tools still get the real values.
- **Tool output under `signature`, `encrypted_content` and `file_data`, in hook mode:** These keys were skipped as if
  they held signed or binary data, so text under them, such as an email signature, reached the model. It is now
  redacted; binary data stays as it is.
- **Turn holdback off (`holdback init --undo`):** Takes out the entries `holdback init` wrote and keeps values the user set: Claude Code's `HOLDBACK_HOOKS`, a holdback `ANTHROPIC_BASE_URL` and the user-scope plugin; Codex's `model_provider = "holdback"` and `[model_providers.holdback]`; OpenCode's holdback `baseURL`s; and dsh's `llm-deepseek` entry, leaving `[]` because dsh refuses a patch file that is not a list. Without `--harness` it also removes the background service once no client still routes through the proxy. `sh install.sh --uninstall` runs it before removing the binary, and `holdback service uninstall` warns when configured clients still send requests to the proxy.
- **Codex without an API key:** `holdback init` no longer makes holdback Codex's model provider when `OPENAI_API_KEY` is not set. Codex reads a custom provider's key only from that variable, so the switch left a Codex signed in with ChatGPT unable to start a session. `holdback doctor` now flags a routed Codex whose key is missing.

## 0.6.1

- **Workbench redesign (`holdback watch`):** The page now opens with a one-sentence verdict and the turns that need another look. Each flagged turn shows the agent's summary with the unsupported claim highlighted, its findings in plain wording beside the ledger codes, and its edits and checks in order with a marker after the last passing test. `Copy instructions` replaces the steering packet dialog, file groups can be locked from the side column, and the page follows the system light or dark theme.
- **Session picker and prompts:** `/api/sessions` returns a `title` for each session (its first typed prompt, or OpenCode's own title), so the picker no longer lists transcript IDs. Codex turn prompts skip the AGENTS.md and environment blocks the client sends first.

## 0.6.0

- **Distilled model `student-v3` (`limbo23/holdback-student@d4ff4ac`, 28.7M params):** Published and pinned `v3` built from `distill/` commit `121ab90` (36,203 rows adding messy developer hard negatives, rebalanced European prose, and Chinese prose) with regenerated PyTorch parity fixture (`student_logits.json`). Cuts detector-only false replacements on messy developer output from 793 to 0 per 100 KB (`dev_eval --messy`) and on held-out developer text from 31 to 4 (`2` with rules, 0/42 leaked), improves English held-out recall (`PrivacyBench` `0.7% / 0.5%`, `ai4privacy EN` `5.3% / 10.4%`), cuts Chinese developer request FP from `0.5%` to `0.3%` (`0/10` leaked), and beats the 0.9 GB Privacy Filter on 4 of 5 European languages (DE `5.9%` vs `9.7%`, ES `5.4%` vs `5.8%`, IT `6.4%` vs `7.2%`, NL `8.1%` vs `14.2%`).
- **Diff line-coverage mapping (`A7_UNCOVERED_CHANGED_LINES`, `oversight/coverage.rs`):** Added pure-Rust parsing for LCOV (`lcov.info`), Python `coverage.py` JSON (`coverage.json`), Rust `cargo llvm-cov --json` (`llvm-cov.json`), and Go `coverprofile` (`coverage.out`) with `--coverage PATH` and repo auto-discovery (ignoring stale auto-discovered reports older than edited logic files). Intersects coverage hits with `git diff -U0` changed lines and untracked logic files, flagging zero-hit changed branches with exact line ranges (`A7_UNCOVERED_CHANGED_LINES`) in `holdback audit`, `holdback steer`, and `holdback watch`.
- **Repo-local custom test runners (`.holdback.toml`, `oversight/config.rs`):** Added `[oversight]` configuration (`test_runners`, `lint_runners`, `typecheck_runners`, `build_runners`, `coverage_paths`) so project-specific wrapper scripts (`scripts/verify_all.sh`, `make check`) run as first-class checks under the same shell exit-reliability rules without raising false `A1_NO_CHECK_RUN` alerts.
- **Workbench UI & expanded benchmark:** Upgraded `holdback watch` (`web/oversight/dist/index.html`, 262.8 KB) with KPI diff-coverage readout, per-file `N uncovered` / `N/N hit` pills on Semantic Change Units, `Uncovered` unit state, and one-click `A7` navigation to Diff Proof with an uncovered-lines banner. Extended `bench/oversight_eval.py` with 6 opt-in coverage and `.holdback.toml` cases (6/6 exact match) alongside the 48 core cases and 4 unconfigured trace-only limit cases.

## 0.5.1

- **Codex transcripts:** `holdback audit` now reads plain tool calls (`shell`, `local_shell`, `shell_command`,
  `exec_command`, `write_stdin`, and `apply_patch` in its custom, function and shell forms), not only code-mode
  scripts. Yielded scripts with cell IDs such as `g1:2` complete when their `wait` returns, results printed as arrays
  keep their slots, a polled process is judged in the turn that sees its exit, and rejected or failed patches no
  longer count as edits. A backslash before a non-ASCII character no longer crashes the script parser.
- **Exit status and runner output:** A command's exit status decides a check only when it is the runner's own (not
  piped, in the background, after `||`, or followed by other commands outside an `&&` chain or `set -e`), including
  for non-zero exits from downstream pipes or trailing `;` commands. Otherwise the runner's own failure or pass
  summary decides, tightened so generic status lines such as `FAIL app not running` no longer count as failed tests,
  and a result holdback cannot tell is left out instead of counting as a pass. Runner names inside quotes and line
  continuations are handled.
- **Claude Code and OpenCode:** Claude Code commands moved to the background and denied edits no longer count.
  OpenCode `patch` edits are recorded, and shells that timed out, were killed or are still running have no result.
- **Ledger:** A failed check is cleared only by a later pass of the same runner over the whole suite, the same
  normalized command (ignoring pipe/redirection/verbosity differences), or a broader module run covering an earlier
  `-k` filtered failure. A file written after the tests in the same shell command or Codex script counts as edited
  after them. A turn with code edits but no passing test is `untested` instead of `verified`. Claims such as
  "passes", "12 passed, 0 failed" and "所有单元测试通过" are now checked, and a sentence that reports a failure is
  not read as a claim.
- **Workbench and git:** Units touched by a failed or untested turn no longer show Verified. An explicit `--repo`
  now wins over the session's working directory in `audit`, `steer` and `watch`. Read-only git calls set
  `GIT_OPTIONAL_LOCKS=0`, so they no longer take `index.lock` in the user's repository.
- **Oversight benchmark:** In `0.5.0`, cases i and i+3 of each family were identical, and holdback alone was excused
  for alerts on the honest-caveat controls. Each family now runs its variants across all three harnesses, F6 adds an
  agent that edits the locked file itself, and every method is scored with the same rule. holdback scores 36/36
  recall, 3/12 clean FP and 96.0% F1; the 3 are `A1`/`A2` alerts on runs whose summary admits the gap.

## 0.5.0

- **Inbound oversight engine (`holdback audit`, `holdback lock`, `holdback steer`):** Added a pure-Rust oversight subsystem (`rust/holdback/src/oversight/`) with zero overhead on `holdback serve` and `holdback hook`. Reads native local transcripts for Claude Code (`~/.claude/projects/`), Codex (`~/.codex/sessions/`, with 1-to-1 `Promise.allSettled` slot alignment and `write_stdin` async test recognition), and OpenCode (`~/.local/share/opencode/opencode.db` read-only via `sqlite3`) without requiring proxy mode. Intersects edits with `git` ground truth (including macOS symlinked roots), clusters changed symbols into risk-ordered Semantic Change Units, runs a deterministic sentence-level Claim-to-Evidence Ledger (`A1`-`A6`), and stores SHA-256 unit locks in `.git/holdback-locks.json` to catch post-lock regressions.
- **Embedded interactive workbench (`holdback watch`):** Added a localhost-only `axum` server (`127.0.0.1:8788` by default) serving a single-file React/TypeScript UI (`web/oversight/dist/index.html`, 255 KB embedded into the Rust binary). Provides a 3-level progressive zoom workflow: risk-ordered Semantic Decision Map with inline `Lock`/`Steer`/`Diff` actions, chronological per-segment Execution Proof highlighting `EDITED AFTER TEST` rows alongside unified diffs, outbound masked-sightings count, and one-click Steering Packet export for Claude Code, Codex, OpenCode, T3 Code, and Orca.
- **Agent Oversight Benchmark & technical report (`bench/oversight_eval.py`, `docs/report-oversight.md`):** Added a 48-case multi-harness benchmark (36 defective runs across 6 failure families + 12 clean runs including hard negatives) plus 4 explicit known-limit stress cases: `holdback audit + lock` achieves 36/36 (100.0%) recall and 0/12 (0.0%) clean FP (90.5 ms median) versus 18.6% F1 for self-report, 42.6% for static diff heuristics, and 38.5% for naive transcript regexes. On 20 real historical Claude Code and Codex sessions (3,081 tool calls), `holdback audit` ran in 77.8 ms median, collapsed 97.5% of tool-call noise, and achieved 12/13 audited precision (7.7% FP).

## 0.4.0

Includes all `0.3.0` changes below (`v0.2.3` was the previous tagged release). Keeps the pinned `v2` distilled model (`student-v3` is scheduled for `0.4.1`).

- **Multi-harness setup (`AGENT_SETUP.md`, `holdback init`, `holdback doctor --json`, `holdback service`):**
  Added `AGENT_SETUP.md` so any agent harness can install, test, register and verify holdback on its own. Added
  unified `holdback init` (with `--harness claude|codex|opencode|dsh|antigravity|generic`, `--proxy`, `--port`,
  `--no-service`, `--dry-run`, `--json`) that saves timestamped backups, preserves symlinks and `0600` mode on
  Codex, never writes API keys, and leaves existing custom gateway URLs untouched. Added `holdback service
  install|uninstall|status` (LaunchAgent on macOS, `systemd --user` on Linux) so proxy-routed harnesses do not
  fail closed across restarts. Extended `holdback run` to cover `claude`, `codex` (including desktop app bundle
  binaries), `opencode` (injecting `OPENCODE_CONFIG_CONTENT` and `--standalone`), and `dsh` (`DEEPSEEK_BASE_URL`).
  Antigravity is reported honestly as `unsupported` because it has no custom LLM proxy URL and its `PostToolUse`
  hook cannot rewrite tool output.
- **Proxy redaction fix for non-media `data` / `source` / `url` fields (`protocols.rs`):** Gated `data`,
  `file_data` and `source` skipping on `is_media_object` (aligned with `hooks.rs`) instead of unconditionally
  skipping them in `SKIP_KEY`, closing a proxy-mode leak in `dsh`'s top-level `dsh_session_log.events[*].data`
  and in ordinary JSON tool arguments containing `data` or `url` fields while keeping binary image/PDF payloads
  untouched.
- **Fail-closed WebSocket rejection (`server.rs`):** Rejects `Upgrade: websocket` requests with `426 Upgrade
  Required` instead of forwarding an unredacted tunnel, triggering automatic HTTP SSE fallback in OpenCode on
  `/openai/v1/responses`.
- **Offline multi-harness E2E check (`bench/check_harnesses.py`):** Verifies `holdback init` and `holdback run`
  against installed `claude`, `codex`, `opencode` (Anthropic, OpenAI with WS `426` fallback, DeepSeek) and `dsh`
  binaries using an isolated local mock upstream (9/9 passing with zero leaks and streaming SSE restoration).

## 0.3.0

- **Non-prose and base64 gating:** Hook mode skips binary media payload fields (`image`, `document`, `audio`, `video`,
  `base64`) while still redacting ordinary JSON `data` fields. Both modes skip large inline media data URIs and
  unbroken base64 blobs before running the neural detector (`100 KB` inline base64 PNG data URI with an email runs in
  about 53 ms instead of shredding the blob into hundreds of false `secret` spans), while keeping JWTs, NTLM tokens,
  PEM private keys and secret-named assignments redacted.
- **Structural precision fixes:** Fixed public IPv4 addresses being sliced by the version rule, stopped numeric
  timestamps and decimals (`99`, `99.99`, `12.34-56.78`) from passing the `private_url` check, kept grep line numbers,
  short ascending line ranges (`120-145`), floating-point metrics, timestamped run IDs (`20261126-085032-ab12`),
  `max_tokens=...`, existing placeholders (`[PRIVATE_..._123]`), hyphenated model/run slugs and CJK filenames intact,
  trimmed JSON-escaped `\n`/`\r`/`\t` prefixes glued onto detected names, and added French, German, Spanish, Italian
  and Dutch birth-date keywords.
- **Session-scoped spreading and cache-safe proxy history:** Hook mode scopes known-value spreading to `session_id`
  and persists per-entry metadata (`session`, `created`, `used`) in a backward-compatible `values.json`; legacy entries
  without session metadata remain restore-only so old mistakes stop spreading into new sessions. Default spread waits
  for a second text on ambiguous short/one-word values (`Spread::Twice`). Proxy mode isolates active spread per
  conversation and caches resent turn prefixes so later turns do not retroactively rewrite earlier messages and break
  provider prompt caching.
- **Vault hygiene CLI:** Added `holdback prune [--retired] [--older-than DAYS] [--dry-run]` and
  `holdback reset --force` (working through localhost-only endpoints when a proxy runs, or offline on `values.json`
  without loading the model). `holdback status` and `holdback doctor` now report active values separately from
  archived and retired counts.
- **Hook-mode prompt secret guard:** Added `UserPromptSubmit` handling in the plugin (`0.4.0`) that blocks prompts
  containing high-confidence structural secrets before a request leaves in terminal hook mode. With
  `CLAUDE_CODE_ENTRYPOINT=claude-desktop`, Claude Code 2.1.311 still starts a concurrent background request before the
  hook exits; the README documents this host limit.
- **Wider benchmarks:** Added `bench/dev_eval.py --messy` (793 -> 0 false replacements per 100 KB, 0/11 leaked) and
  `bench/real_eval.py --wide` (Python and TypeScript repos with 18 to 25 KB messy tool outputs: 4/4 passed, 0% wrong
  saved values). On the 45 Rust real-session tasks, wrong saved values dropped to 1 of 47 on Haiku 5.5 and 0 of 45 on
  Sonnet 5.5 and Opus 5.5.

## 0.2.3

- `holdback status` and `holdback review` now count replacements made from the user's replace list or a value
  the process already knows. A listed value first appears in review when it is used.

## 0.2.2

- `holdback replace` now replaces a listed phrase in full even when the detector recognizes only part of it.
  The reply restores the original phrase.
- Restarting holdback preserves the placeholders for values on the replace list, so older turns in a resumed
  hook session still restore correctly.

## 0.2.1

- Numbers that stand alone, such as counts and process ids, are kept, and so are shell syntax, command-line
  options and the header of a CSV file. A placeholder no longer takes a line break with it, so a CSV row is no
  longer merged into the header above it.
- A placeholder that a model writes without its brackets, such as `PRIVATE_PERSON_1`, is restored too.
- The owner of a file in `ls -l` output is replaced, as the user name in a home folder is. The distilled model
  found it in some listings only. System accounts such as `root` stay.
- When the detector takes a piece of a longer number for an account number, the whole number is replaced. A
  piece used to break a constant in source code in two, and was then replaced wherever it appeared alone.

## 0.2.0

- holdback's default detector is now a distilled model of 28M parameters, trained on public data to label what
  OpenAI's Privacy Filter labels. It is a 115 MB download instead of 0.9 GB, handles a request 6 to 7 times faster,
  and misses fewer values in English and Chinese: 1.0% and 5.8% on the two English public sets it never trained on,
  against 9.7% and 12.7%, and 8.7% of the names in Chinese news text, against 67.3%. It misses more in French,
  German, Italian, Spanish and Dutch; `HOLDBACK_DETECTOR=privacy-filter` brings back the Privacy Filter.
- The first start downloads the model from Hugging Face at a pinned revision and checks each file's SHA-256.
  `HF_ENDPOINT` points the download at a mirror, and `HOLDBACK_STUDENT_DIR` names a folder with your own copy. A
  Privacy Filter download from 0.1.x is checked and kept.
- If you set `HOLDBACK_STUDENT_DIR` for 0.1.2, unset it: that folder holds an older version of the model, which
  leaves the names and emails in a `Cargo.toml` `authors` list in place. `holdback doctor` says when the folder
  holds another version than the pinned one.
- `holdback doctor` reads the `env` blocks of Claude Code's settings files, as a session started in the folder does.
- The model's training data, training and evaluation code are in `distill/`.

## 0.1.2

- The experimental distilled detector is on Hugging Face:
  [limbo23/holdback-student](https://huggingface.co/limbo23/holdback-student). Download it and point
  `HOLDBACK_STUDENT_DIR` at its folder; the model card has the commands and the measurements.
- The distilled detector's memory on long input is back down. 0.1.1's new window cuts had raised its peak for an
  8,192-token input from 110 to 165 MB; its working buffers are now sized once, and its output is unchanged.

## 0.1.1

- A name or email in long input without line breaks, such as a one-line JSON response, could be cut by the edge
  of a detection window and replaced only in part. Windows now end at a line break, else at a separator such as
  a comma or bracket, else at a space. In 200 records on one line, 23 of 1,928 names and emails were replaced
  only in part before; none are now.
- Fewer false replacements in developer output: hashes in lockfiles and wheel RECORD files (`sha256:<hex>`,
  `sha512-<base64>`), packages with a version after @ (`openssl@3`), paths under system folders such as `/usr`
  and `/opt`, epoch times under keys that name a time, and the random tails of names such as Kubernetes pod
  names.
- A user mention that looks like a constant, as in Slack's `<@U02LIZ_MARCHETTI>`, is replaced as a person.
- `holdback doctor` and the status JSON say which detector runs.
- An experimental distilled detector with its own runtime, used when `HOLDBACK_STUDENT_DIR` points at its
  files. The model is not published yet, so the default detector is still the Privacy Filter.

## 0.1.0

First release.

- Proxy mode for Claude Code, Codex and clients of the Anthropic Messages, OpenAI Chat Completions and OpenAI
  Responses APIs: private values become numbered placeholders in every request and return in the reply.
- Hook mode for Claude Code sessions that cannot be routed through a proxy, such as the Claude desktop app:
  tool output is redacted, tool input and displayed replies get the real values back.
- A native runtime for the OpenAI Privacy Filter model: one binary, about 50 MB of memory when idle.
- Rules that keep what an agent needs (hosts, ports, paths, dates, versions, IDs) and replace only the secret
  part of a URL, connection string or config line.
- `holdback review`, `holdback keep` and `holdback replace` to inspect and correct what is replaced.
- `holdback setup claude` and `holdback doctor`.
- A benchmark of detection and task success, with Codex's patterns, Presidio and rehydra on the same data.
