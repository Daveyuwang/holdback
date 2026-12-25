# Keep data private

A small model on your computer finds names, emails, keys and other private values in what an agent sends. holdback puts a placeholder such as `[PRIVATE_EMAIL_2]` in place of each value and restores it in the replies, so a file that the agent writes holds the real address.

## Proxy or hook mode

| | Proxy | Hook mode |
| --- | --- | --- |
| Works with | Claude Code in a terminal, Codex and DeepSeek Harness with an API key, OpenCode, and any client with a base URL | Claude Code, in the desktop app and in a terminal |
| Replaces values in | The whole request: instructions, your words and tool output | The same [with Claude Code 2.1.328 or later](claude-code.md#hook-mode), but for [what you type](claude-code.md#what-you-type) |
| Leaves alone | Images, PDFs and [a few fields](limits.md#what-still-leaves-your-computer) | Also your login name and the names of the folders you work in |
| Switch it on | `holdback init`, or `holdback run` for one session | `holdback init --harness claude` |

In a terminal, use the proxy. There your screen and the saved session show the real values, every tool gets them too, your own words are checked as well, and it works with every account. [Set up your client](clients.md)

## What is replaced

- **Replaced:** names, emails, phone numbers, addresses, account and card numbers, dates of birth, passwords, API keys and tokens, and the user name in file paths and `ls -l` listings. Hook mode leaves your own login name and [the names of the folders you work in](claude-code.md#what-hook-mode-does-not-cover), so that every tool finds your files by their paths. In a URL or connection string, holdback replaces only the password, token or key.
- **Kept by default.** Hosts, ports, paths, dates, versions, package names, UUIDs, commit hashes, private IP addresses, cloud regions, ticket and order numbers, counts and process IDs usually stay visible so agents can use them.
- **Credentials.** holdback finds them by the place where they are written: a field such as `password` or `api_key`, a header, an option of a command, a connection string, a manifest, a table or a sentence. There even a short word, several words or a UUID can be replaced. The names of variables, functions, types and constants stay, and so do stand-ins such as `None` or `<your key>`. A lookup such as `os.getenv("DB_PASSWORD")` stays while a literal fallback is hidden. For `curl --user`, holdback targets the password after the first colon.
- **Repeated values.** Once a secret is known, holdback replaces it wherever it comes up again in the same session, even when the detector sees only fragments. This can also hide an unrelated word spelled exactly like a password, such as a directory name. A word that looks like a name in code and that only the detector took for a secret is not replaced elsewhere until a place shows that it is one. Check replacements locally with `holdback review --masked`.

## See what stayed

The lock icon lists the values that holdback kept from the model in this session, each with its placeholder and the file or command it came from. Press and hold a value to look at it. The switch beside it lets the agent see the value from now on, like `holdback keep`.

`holdback status` prints the totals. [Correct a replacement](correct.md)

## Let something through

The switches on the same page turn protection on or off for each client, from its next session. Two more decide which kinds stay: email addresses and phone numbers, and names, addresses, private links and dates. Both are on by default. Passwords, keys and account numbers always stay. `holdback status` and `holdback doctor` name every kind that you let through.

## What happens to a request

- **Fail closed:** if holdback cannot redact a request, it does not send it. It refuses every other request that it does not redact, except the few under [Proxy routes](proxy.md) that carry no content.
- **One system line** tells the model that placeholders stand for real values and must be used as written. Some models still drop the brackets (`PRIVATE_PERSON_1`); holdback restores that form too.
- **Prompt caching.** In one conversation, an upstream can receive the same bytes again for earlier turns, the system prompt and tool descriptions. If the first send missed a value, that cached text can still contain it after a later turn recognizes it. Switching upstream starts a fresh redaction for that destination. A keep/replace edit clears the cached prefixes. A value keeps its placeholder while the proxy runs.
- **Structured tool arguments.** The proxy checks data keys and values. If redaction would merge argument keys or the input has duplicate keys, the request is refused. On a reply, colliding keys keep the model's spellings where this preserves all members. If any arguments cannot be preserved, the client receives HTTP 502 for the whole nonstreaming reply, or the stream ends with an error. Streamed tool arguments are checked in full before delivery. Pending arguments share a 32 MiB limit per response stream. Exceeding it ends the stream with an error. Ordinary reply text can stream while arguments are pending.
- **Thinking blocks** pass through untouched, because providers sign them.
