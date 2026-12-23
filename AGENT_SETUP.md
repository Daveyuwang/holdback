# Set up holdback (for an AI agent)

You are setting up holdback, a local privacy proxy and hook layer that replaces personal data and secrets with numbered placeholders before requests leave this machine, and restores the real values in replies and tool calls. Run each step yourself, in order. Each step is safe to run again.

[User guide](docs/en/quickstart.md) · [Security reporting](SECURITY.md)

## 1. Check the machine

```bash
uname -sm
command -v curl
```

Prebuilt binaries exist for `Darwin arm64`, `Darwin x86_64`, `Linux x86_64`, and `Linux aarch64` (`arm64`). On any other target, build from source with Rust 1.88 or later.

## 2. Install

```bash
curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
holdback --version
```

The export applies to this shell. Tell the user if future shells need `~/.local/bin` on `PATH`. To build from source instead (or to install a branch ahead of the latest tagged release):

```bash
cargo install --git https://github.com/Daveyuwang/holdback holdback
```

## 3. Test the local detector first

```bash
printf '%s\n' '{"texts":["Email dev@example.com about port 5432."]}' | holdback spans /dev/stdin
```

The first run downloads the 115 MB distilled detector to `~/.cache/holdback` and verifies its SHA-256 checksum. Confirm `refined` contains `[6,21,"private_email"]` and keeps `5432`. If network access to Hugging Face is restricted, set `HF_ENDPOINT` to a mirror or point `HOLDBACK_STUDENT_DIR` at a local copy.

## 4. Register holdback with installed harnesses

```bash
holdback init --json
```

This detects installed harnesses on this machine and writes each one's native configuration without writing API keys, copying any modified file to `<file>.before-holdback-<timestamp>` first and leaving custom non-holdback gateway URLs untouched:

- **Claude Code (`--harness claude`):** installs the `holdback@holdback` plugin and enables hook mode (`HOLDBACK_HOOKS=1`, covering desktop and terminal). Add `--proxy` to also set `ANTHROPIC_BASE_URL` for full terminal proxy coverage. The plugin also takes the messages that the user sends from the workbench to a session.
- **Codex (`--harness codex`):** adds `[model_providers.holdback]` (`wire_api = "responses"`) and sets `model_provider = "holdback"` in `~/.codex/config.toml` (mode `0600`). Codex reads that provider's key only from `OPENAI_API_KEY`, so when the variable is not set, `init` leaves Codex on its own sign-in and reports `manual`. ChatGPT OAuth subscription login does not route through custom `model_providers`, and Codex hooks do not support tool-output rewriting.
- **OpenCode (`--harness opencode`):** points `anthropic`, `openai`, and `deepseek` in `~/.config/opencode/opencode.json` at the local proxy (`/v1` endpoints).
- **DeepSeek Harness (`--harness dsh`):** overrides `id: llm-deepseek` in `~/.dsh/cordis.patch.yml` to route `deepseek-official` (API key) through `/deepseek-anthropic` across every profile (`tui`, `web`, `headless`, desktop). DeepSeek account OAuth (`deepseek-account`) refuses non-official origins.
- **Antigravity:** reported honestly as `unsupported` because it has no custom LLM proxy base URL and its `PostToolUse` hook cannot rewrite tool output.
- **Background service:** whenever a proxy-routed harness is configured, `holdback init` installs a per-user background service (`launchd` LaunchAgent on macOS, `systemd --user` unit on Linux) so `holdback serve` stays available across sessions. Pass `--no-service` to skip installing the service, or `--dry-run` to preview changes.

To configure only one harness, run `holdback init --harness <name> --json`. For any other Anthropic Messages, OpenAI Chat Completions, or OpenAI Responses client, run `holdback init --harness generic --json`.

## 5. Verify

```bash
holdback doctor --json
```

`"ok": true` means holdback is ready. For every check with `"ok": false`, apply its `fix` and run `holdback doctor --json` again. A check with `"ok": null` is a note (such as an installed harness you chose not to configure, or Antigravity's unsupported status).

## 6. Activate and operate safely

- **Restart harnesses that load config per session:** tell the user to start a new session in Claude Code, Codex, or DeepSeek Harness (`dsh`), and to run `opencode service restart` if OpenCode's background server is already running.
- **One-shot wrapped runs (no permanent config edits):** `holdback run claude`, `holdback run codex`, `holdback run opencode` (runs `--standalone`), or `holdback run dsh` start the proxy on demand and route a single session through it.
- **Privacy rule for AI agents:** never run `holdback review` without `--masked`. Plain `holdback review` prints real private values, which would enter your tool output and be sent to the model provider. Use `holdback status` or `holdback review --masked` instead. The workbench page shows a real value while someone holds its button down, so leave those buttons to the user.
- **Session review:** `holdback` in a repository opens the workbench with the sessions of that repository, and `holdback demo` opens it with a made-up project. Both need no API key. In a session, `/holdback:next` has the agent do what is still open.
- **Undo:** run `holdback init --undo --json` (add `--harness <name>` for one harness). It removes only the entries `holdback init` wrote, keeps values the user set, and removes the background service when no configured harness still routes through the proxy. A harness reported as `manual` needs the edit its note names.
