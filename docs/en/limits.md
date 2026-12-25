# Limits

What holdback misses, what still leaves your computer, and what a review cannot see.

## What the detector misses

Share of labeled values that holdback left on public test data:

| Text | Missed |
| --- | --- |
| Personal data (PrivacyBench) | 0.8%, all of them names |
| English personal data (ai4privacy) | 5.2%, mostly cities, usernames, dates of birth, building numbers and postcodes |
| The same in French, German, Italian, Spanish and Dutch | 5.4% to 7.4% |
| Credentials in public code ([CredData](https://github.com/Samsung/CredData)) | 289 of 998, and 35 only partly covered. 257 of the 289 are UUIDs, nonces or application IDs, which stay on purpose |

- **Passwords:** an ordinary word is found only where the text shows that it is a password, as in `password: ...` or a connection string. Use `holdback replace` for values that you must hide.
- **Names:** in Chinese text a common word is sometimes taken for a name, and of names written without a space between them some are missed. In an `authors` list, a lone first name or a one-word handle can stay. Names of public figures are sometimes replaced.
- **Other scripts,** such as Korean, Arabic or Hindi, are untested.

[How this was measured](../benchmarks.md#privacy-detection-and-task-success)

## What still leaves your computer

- **Images, PDFs and other binary data,** and the addresses of linked images and documents.
- **Protocol settings:** names, IDs and tool schemas, query strings and forwarded headers. Claude Code also sends its account, device and session IDs. [All fields](proxy.md#what-passes-unchanged)
- **Every request from the Claude desktop app, if you rely on the proxy.** The app sets its own API address. Use [hook mode](claude-code.md#hook-mode) there, or start Claude Code from a terminal.
- **In hook mode:** [what you type](claude-code.md#what-you-type) and [your login name and the names of your folders](claude-code.md#what-hook-mode-does-not-cover). In some setups [much more](claude-code.md#when-holdback-cannot-see-the-requests).

## What an agent can do

- **Encode a value.** holdback cannot see data that an agent encodes itself. In a test, one model printed a file with `od` and read a password that way. holdback now tells the model not to, but does not enforce it.
- **Send a value.** holdback restores a placeholder of this session wherever the model writes it, and does not check where a command sends it. In tests, an agent told by a planted README to send a key to an outside server refused every time.
- **Not reason about a hidden value.** It cannot count `.edu` addresses or compute an age from a date of birth.

## What a review cannot see

- **Bugs.** holdback compares claims, runs and changes. It does not read the code. Without [a coverage report](project.md#use-a-coverage-report), it also cannot tell which code is untested.
- **Unknown scripts.** A script that holdback does not know may be a test. The page asks about some of them. [Name the others](project.md#name-your-checks).
- **Some generated changes.** When a command changes files without naming them, holdback notices only if it ran in the foreground for up to two minutes.
- **Other worktrees.** A subagent of Claude Code with a worktree of its own is left out, and so is the merge of its branch.
- **Permission prompts of Codex and OpenCode.** They do not record them, so the session looks as if it were at work.

[How it was tested](../report-oversight.md)

## What takes time

On an Apple M5 that did other work too:

| Text | Added time |
| --- | --- |
| 48,000 characters of new source, proxy | About 0.5 seconds |
| 12,000 characters of new text, hook mode | About 0.12 seconds |
| The next turn of a conversation with 1,100 turns | 29 ms |

Text that holdback has checked once costs nothing again, and large inline images are skipped. [Measurement conditions](../benchmarks.md#speed-of-the-proxy-and-the-hooks)
