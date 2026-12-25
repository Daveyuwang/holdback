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

| Client | Proxy | Hook mode | Tested version |
| --- | --- | --- | --- |
| Claude Code | In a terminal | In the desktop app and in a terminal | 2.1.337 (proxy, 2026-12-07), 2.1.358 (hook mode, 2026-12-25) |
| Codex | With an API key | No: its hooks cannot change tool output | 0.174.0 (2026-12-07) |
| OpenCode | Yes | No | 2.4.5 (2026-12-07) |
| DeepSeek Harness (`dsh`) | With an API key | No | 0.2.2-rc.5 (2026-12-07) |

- **Proxy:** each client created and corrected a file through a real provider: Claude Code with Anthropic, Codex with Qwen on Bailian, OpenCode and DeepSeek Harness with DeepSeek. Codex with a GPT model is not verified.
- **Hook mode:** GitHub checks the newest Claude Code every day with `bench/check_hook_tools.py`, which needs no model. Made-up addresses lie in tool results, pastes, piped text, `CLAUDE.md`, a skill and attached files. In 2.1.328 and 2.1.358 none of them reached the provider, and an address that the user typed did.
- **Hook mode with a real model:** checked by hand and not for every release, last with Claude Code 2.1.358 and Haiku 5.5 on 2026-12-25.

## Platforms

The release workflow builds an archive for each platform below. For three of them it then installs the archive with `install.sh` on a clean machine, runs `holdback doctor`, detects a sample, answers a hook event and audits a synthetic session.

| Archive | Platform | Release check |
| --- | --- | --- |
| `aarch64-apple-darwin` | macOS on Apple silicon | Built and checked |
| `x86_64-apple-darwin` | macOS on Intel | Built only |
| `x86_64-unknown-linux-musl` | Linux on x86-64 | Built and checked |
| `aarch64-unknown-linux-musl` | Linux on ARM64 | Built and checked |

Windows is not supported. A [source build](install.md#source) needs Rust 1.88 or later.
