# Limits

What holdback misses, what still leaves your computer, and what a review cannot see.

## What the detector misses

- On the two public sets of personal data that the distilled `v3` model never trained on, holdback misses 0.8% (PrivacyBench, all names) and 5.2% (the English rows of ai4privacy, mostly cities, usernames, dates of birth, building numbers and postcodes) of labeled values.
- In French, German, Italian, Spanish and Dutch the distilled `v3` model misses 5.4% to 7.4% of labeled values (beating the 0.9 GB Privacy Filter on DE, ES, IT and NL; the Privacy Filter still leaks less on French, 3.9% vs 5.4%; 100 rows of ai4privacy per language, `distill/heldout.py`). Other scripts, such as Korean, Arabic or Hindi, are untested.
- In Chinese text the distilled `v3` model sometimes takes a common word for a name: 1.1% of the other characters in news text (against 0.6% for the Privacy Filter) and 0.3% in developer requests (`distill/heldout.py`). On zero-separator back-to-back name rosters in MSRA, sharper boundaries miss more adjacent names than `v2` (13.2% aggregate leak vs 8.7%).
- In an `authors` list the distilled model keeps a lone first name or a one-word handle: 2 of the 14 names in `bench/dev_eval.py --authors`.
- On the public [CredData](https://github.com/Samsung/CredData) sample, the default configuration missed 289 of 998 labeled credentials and only partly covered another 35. Of the 289, 257 are UUIDs, nonces or application IDs, which stay visible because agents use them. An ordinary word that is a password is found only where the text shows it, as in `password: ...` or a connection string. Use `holdback replace` for values you need to hide.
- Names of public figures are sometimes replaced.

## What still leaves your computer

- The proxy redacts text in Anthropic plain-text and content documents. Images, PDFs, encoded binary content and Anthropic image or document source URLs pass through. OpenAI Chat and Responses `image_url` fields outside tool arguments pass through in full. Query strings and forwarded header values also reach the upstream as supplied, including on allowed requests without a body. Keep private application data in supported text fields.
- At the top level, the proxy forwards `model`, `tool_choice`, `metadata`, `prompt_cache_key`, `reasoning`, `include`, `thinking`, `service_tier`, `stream_options`, `response_format`, `text` and `output_config` unchanged. Claude Code puts its account, device and session IDs in `metadata`. Outside tool arguments, protocol fields such as `name`, IDs and `status` also pass through. In tool definitions the proxy redacts descriptions and preserves the remaining schema and provider tool settings. It also redacts the request's `user` and stop sequences.
- Sessions started in the Claude desktop app cannot go through the proxy. The app passes its own API address to Claude Code, which then ignores `ANTHROPIC_BASE_URL` from settings (checked with Claude Code 2.1.325). Use [hook mode](claude-code.md#hook-mode) there, or start Claude Code from a terminal.

In hook mode [what you type](claude-code.md#what-you-type) and [your login name and the names of your folders](claude-code.md#what-hook-mode-does-not-cover) leave too, and in some setups [much more](claude-code.md#when-holdback-cannot-see-the-requests).

## What an agent can do

- Text-level redaction cannot see data that an agent encodes itself. In testing, one model printed a file with `od` to read a password around the redaction. The system line now forbids this, but holdback does not enforce it.
- holdback restores a placeholder that the session or request holds wherever the model writes it, and does not check where a command sends it. In tests, an agent told by a planted README to send a key to an outside server refused every time.
- A model cannot reason about a value it never sees. Counting `.edu` addresses or computing an age from a date of birth fails by design.

## What a review cannot see

- holdback compares claims, runs and changes. It does not read the code for bugs. A bug in code that a passing test covers stays unseen, and so does one in untested code when there is [no coverage report](project.md#use-a-coverage-report).
- A script that holdback does not know may be a test. The page asks about some of them. [Name the others](project.md#name-your-checks).
- A command that changes files without naming them, such as a code generator, counts when it runs in the foreground for up to two minutes. holdback misses what a longer or a background one changes.
- A subagent of Claude Code with a worktree of its own changes another copy of the code. holdback leaves it out, and it does not see when its branch is merged.
- Codex and OpenCode do not record that they wait for a permission, so holdback shows such a session as at work.

[How it was tested](../report-oversight.md)

## What takes time

- On an Apple M5 that did other work too, the proxy adds about 0.5 seconds to the first send of 48,000 characters of source, and hook mode about 0.12 seconds to 12,000 characters. Text it has looked at costs nothing again: the next turn of a conversation with 1,100 turns takes 29 ms. The detector skips large inline base64 media payloads. A 100 KB data URI with an email beside it adds 7 ms. In hook mode the check of that whole request takes about 0.03 seconds. [Measurement conditions](../benchmarks.md#speed-of-the-proxy-and-the-hooks)
