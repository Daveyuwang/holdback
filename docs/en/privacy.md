# Keep data private

A small model on your computer finds names, emails, keys and other private values in what an agent sends. holdback puts a placeholder such as `[PRIVATE_EMAIL_2]` in place of each value and restores it in the replies, so a file that the agent writes holds the real address.

## Proxy or hook mode

| | Proxy | Hook mode |
| --- | --- | --- |
| Works with | Claude Code in a terminal, Codex and DeepSeek Harness with an API key, OpenCode, and any client with a base URL | Claude Code, in the desktop app and in a terminal |
| Replaces values in | The whole request: instructions, your words and tool output | The same [with Claude Code 2.1.328 or later](claude-code.md#hook-mode), but for [what you type](hook-mode.md#what-you-type) |
| Leaves alone | Images, PDFs and [a few fields](limits.md#what-still-leaves-your-computer) | Also your login name and the names of the folders you work in |
| Switch it on | `holdback init`, or `holdback run` for one session | `holdback init --harness claude` |

In a terminal, use the proxy. There your screen and the saved session show the real values, every tool gets them too, your own words are checked as well, and it works with every account. [Set up your client](clients.md)

## What is replaced

| | Examples |
| --- | --- |
| Replaced | Names, emails, phone numbers, addresses, account and card numbers, dates of birth, passwords, API keys, tokens, and user names in file paths and `ls -l` listings |
| Kept | Hosts, ports, paths, dates, versions, package names, UUIDs, commit hashes, private IP addresses, cloud regions, ticket and order numbers, counts and process IDs |

- **Credentials** are found by where they are written: a field such as `password` or `api_key`, a header, a command option, a connection string, a table or a sentence. There even a short word or a UUID can be replaced. In a URL or connection string, only the password, token or key is.
- **Code stays readable.** Names of variables, functions and types stay, and so do stand-ins such as `None` or `<your key>`. `os.getenv("DB_PASSWORD")` stays, but a literal fallback in it is hidden.
- **Repeated values.** A secret is replaced wherever it comes up again in the session. This can hide an unrelated word with the same spelling, such as a folder name. Check with `holdback review --masked`.
- **Hook mode** leaves your login name and [the names of the folders you work in](hook-mode.md#what-hook-mode-does-not-cover), so that tools find your files.

## See what stayed

The lock icon lists the values that holdback kept from the model in this session, each with its placeholder and the file or command it came from. Press and hold a value to look at it. The switch beside it lets the agent see the value from now on, like `holdback keep`.

`holdback status` prints the totals. [Correct a replacement](correct.md)

## Let something through

The switches on the same page turn protection on or off for each client, from its next session. Two more switches cover kinds of values: one for email addresses and phone numbers, one for names, addresses, private links and dates. Both are on by default.

Passwords, keys and account numbers always stay. `holdback status` and `holdback doctor` name every kind that you let through.

## What happens to a request

1. **holdback checks it.** If that fails, the request is not sent. Requests that holdback does not know are refused, except [a few without content](proxy.md#what-is-passed-on-or-refused).
2. **One line is added** that tells the model to use placeholders exactly as written. If a model drops the brackets, holdback still restores the value.
3. **The reply is restored** before your agent gets it. If a tool call cannot be restored safely, the client gets an error instead. [Tool arguments](proxy.md#tool-arguments)

A value keeps its placeholder while the proxy runs, and earlier turns are sent again byte for byte, so prompt caching keeps working. The drawback: a value that was missed at first can stay in those earlier turns. `holdback replace` clears them. Thinking blocks pass through untouched, because providers sign them.

## Compared with other tools

A tool for agents has to hide private values and still leave what the task needs, such as a port or a path. All four ran through the same scripts:

| Tool | Personal data missed | Credentials missed | Tasks solved | Restores replies |
| --- | --- | --- | --- | --- |
| Codex patterns | 99.9% | 93.1% | 100.0% | No |
| Presidio | 32.6% | 83.5% | 44.1% | No |
| rehydra | 38.4% | 77.4% | 84.4% | Yes |
| holdback | 5.2% | 29.0% | 100.0% | Yes |

Personal data is the English part of ai4privacy, credentials are from CredData, and the 186 tasks were solved by Claude Haiku 5.5. Without any tool it solved 99.5%. The other tools and the tasks were measured before holdback 1.0.0, so newer versions can do better. On Chinese text holdback replaces more harmless characters than the others. [All results and how to repeat them](../benchmarks.md#other-tools-on-the-same-benchmark)
