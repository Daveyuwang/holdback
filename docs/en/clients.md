# Codex, OpenCode and others

What works with which client, and how to connect it.

## What works where

| Client | See what is open | Send the rest back | Keep data private |
| --- | --- | --- | --- |
| [Claude Code](claude-code.md) in a terminal | Yes | With the plugin | Proxy or hook mode |
| [Claude Code](claude-code.md#hook-mode) in the desktop app | Yes | With the plugin | Hook mode |
| [Codex](#codex) with an API key | Yes | Into its queue | Proxy |
| Codex with a ChatGPT sign-in | Yes | Into its queue | No |
| [OpenCode](#opencode) | Yes | By copying the text | Proxy |
| [DeepSeek Harness](#deepseek-harness) with an API key | No | No | Proxy |
| [Other clients](#other-clients) with a base URL | No | No | Proxy |

## Codex

```bash
holdback init --harness codex
```

This adds the provider `holdback` to `~/.codex/config.toml`, makes it the default and installs the [background service](install.md#background-service). Codex reads its key from `OPENAI_API_KEY`. When the variable is not set, `init` leaves Codex on its own sign-in and reports it as `manual`, and `holdback doctor` flags a Codex that uses the proxy without a key.

For one session, without a change to the file:

```bash
holdback run codex
```

With a ChatGPT sign-in, Codex cannot use a provider of your own, and its hooks cannot change tool output. Those sessions get review only.

For another Responses-compatible upstream, set its name, base URL and key variable as shown below.

```bash
export HOLDBACK_UPSTREAMS="bailian=https://<your workspace host>/compatible-mode"
HOLDBACK_KEY_ENV=BAILIAN_API_KEY holdback run codex --upstream bailian -m qwen3.8-flash
```

## OpenCode

```bash
holdback init --harness opencode
```

This points `anthropic`, `openai` and `deepseek` at the proxy in `~/.config/opencode/opencode.json`, in the format of OpenCode 2 or of a version 1 file that is already there. A gateway URL of your own stays. If OpenCode's background service is running, restart it with `opencode service restart`.

For one session, without a change to the file:

```bash
holdback run opencode
```

The session runs with `--standalone`, so it cannot join a background service that bypasses the proxy. holdback refuses OpenCode's WebSocket upgrade with 426, and OpenCode falls back to HTTP, which holdback can check.

## DeepSeek Harness

```bash
holdback init --harness dsh
```

This adds an override for `llm-deepseek` to `~/.dsh/cordis.patch.yml`. It covers `deepseek-official` with an API key in `tui`, `web`, `headless` and the desktop app.

For one session, without a change to the file:

```bash
holdback run dsh tui
```

A DeepSeek account sign-in (`deepseek-account`) only talks to the official address, so it cannot go through the proxy. An API key and custom `llm-pi-ai` providers can. holdback also checks the session log that `dsh` sends along (`dsh_session_log`).

## Antigravity

Not supported yet. It has no setting for a proxy address, and its hooks cannot change tool output before the model sees it. `holdback init` and `holdback doctor` report it as `unsupported`.

## Other clients

Set the client's base URL to `http://127.0.0.1:8787/<upstream>`, followed by the provider's own path. holdback redacts the three protocols under [Proxy routes](proxy.md) and refuses other endpoints, such as message batches, file uploads and embeddings, with an error that names the request.

## Tested versions

| Client | Proxy mode | Hook mode | Tested version |
| --- | --- | --- | --- |
| Claude Code | In a terminal, with `holdback run claude` or `holdback init --proxy`. Not in the Claude desktop app, which sets its own API address | With the plugin and `HOLDBACK_HOOKS=1`, in the desktop app and in a terminal | 2.1.337 (proxy, 2026-12-07). 2.1.311 (loopback, signed-in proxy file tasks and hook checks, 2026-12-06). 2.1.355 (hook mode with whole requests, 2026-12-24) |
| Codex | With an API key, not with ChatGPT sign-in | No: Codex hooks cannot change tool output | 0.174.0 (2026-12-07) |
| OpenCode | Yes | No | 2.4.5 (2026-12-07) |
| DeepSeek Harness (`dsh`) | With an API key, not with DeepSeek account sign-in | No | 0.2.2-rc.5 (2026-12-07) |

On Linux x86-64, build `cca7c19` passed nine proxy setups against a local server with the versions of December 7. Each client also created a file and corrected another one through a real provider: Claude Code with Anthropic, Codex with Qwen on Bailian, OpenCode and DeepSeek Harness with DeepSeek. The proxy passed a real tool call of the OpenAI Responses API with `gpt-5.4`. Codex with a GPT model is not verified, because OpenAI declined its requests under the test account's monthly limit.

Hook mode passed its checks on Claude Code 2.1.311 with Haiku 5.5 and Sonnet 5.5, and with Sonnet also in the desktop app's mode: local files held the real values, and the resumed request held none of the planted ones. These checks call real models and are not part of every release.

`bench/check_hook_tools.py` needs no model, and GitHub runs it every day with the newest Claude Code. A stand-in for the provider lets Claude Code call 18 tools. Made-up addresses lie in their results, in a paste, a piped text, `CLAUDE.md` and a skill, and in files that Claude Code attaches by itself, also after `/compact`. In 2.1.328, in 2.1.355 (the version of the desktop app on 2026-12-24) and in 2.1.358 on Linux, none of them reached the provider, and an address that the user typed did. An MCP server got the typed one, the pasted one and its own, and a placeholder for the one from a file. With 2.1.311 none reached it from the results of tools, and the user was told about the rest.

## Platforms

The release workflow builds an archive for each platform below. For three of them it then installs the archive with `install.sh` on a clean machine, runs `holdback doctor`, detects a sample, answers a hook event and audits a synthetic session.

| Archive | Platform | Release check |
| --- | --- | --- |
| `aarch64-apple-darwin` | macOS on Apple silicon | Built and checked |
| `x86_64-apple-darwin` | macOS on Intel | Built only |
| `x86_64-unknown-linux-musl` | Linux on x86-64 | Built and checked |
| `aarch64-unknown-linux-musl` | Linux on ARM64 | Built and checked |

Windows is not supported. A [source build](install.md#source) needs Rust 1.88 or later.
