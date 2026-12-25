# Install and update

holdback is one program for macOS and Linux.

## Homebrew

```bash
brew install Daveyuwang/tap/holdback
```

## Install script

```bash
curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
```

It installs to `~/.local/bin`. `HOLDBACK_INSTALL_DIR` names another folder, and `HOLDBACK_VERSION` another release.

## Source

Use Rust 1.88 or later.

```bash
cargo install --git https://github.com/Daveyuwang/holdback holdback
```

## Check a download

Each release archive after 0.6.2 comes with an attestation, a record signed by GitHub Actions that names the repository and workflow that built it. Download an archive from the [releases page](https://github.com/Daveyuwang/holdback/releases), sign in to the [GitHub CLI](https://cli.github.com) and check it, with your platform's archive name:

```bash
gh attestation verify holdback-aarch64-apple-darwin.tar.gz --repo Daveyuwang/holdback
```

The check fails if the archive changed after the build or was built in another repository. To install the checked archive, put its `.sha256` file in the same folder and set `HOLDBACK_ARCHIVE` to the archive's path when you run the install script.

## Update

```bash
brew upgrade holdback
```

Or run the install script again, which also restarts the background service. After a Homebrew upgrade, restart it yourself:

```bash
holdback service install
```

Without this command, a proxy from 1.1.9 or later changes over by itself after an hour without requests. An older one needs it: Homebrew removes the folder that its service starts from, so no proxy would run after the next login.

Update the Claude Code plugin too, and restart the sessions that are open:

```bash
claude plugin marketplace update holdback && claude plugin update holdback@holdback
```

Hook mode checks whole requests only when both the plugin and the proxy are 1.2.0 or later. If the proxy is older, a new session says so.

## Background service

Agents that use the proxy need it to run. `holdback init` installs a service for that: a LaunchAgent on macOS, `systemd --user` on Linux. `holdback service status`, `install` and `uninstall` manage it. `holdback serve` starts the proxy in a terminal instead.

## Detector

The first privacy check downloads holdback's detector to `~/.cache/holdback`. It is a model of 28.7M parameters, distilled from OpenAI's [Privacy Filter](https://github.com/openai/privacy-filter) (about 115 MB, Apache-2.0, [model card](https://huggingface.co/limbo23/holdback-student)). holdback keeps only files that match a pinned SHA-256.

| To | Set |
| --- | --- |
| Download from a Hugging Face mirror | `HF_ENDPOINT` |
| Use files that you copied yourself, for example without network access | `HOLDBACK_STUDENT_DIR` |
| Run the full Privacy Filter instead (about 0.9 GB) | `HOLDBACK_DETECTOR=privacy-filter` |
| Use your own copy of the Privacy Filter | `HOLDBACK_MODEL_DIR` |

On an Apple M5 the proxy starts in 0.05 seconds, uses about 25 MB of memory when idle and 60 to 80 MB after long inputs, and adds about 9 ms to a new request of 900 characters. [Benchmarks](../benchmarks.md) · [Privacy report](../report.md) · [Train the model](../../distill/README.md)

## Turn holdback off

```bash
holdback init --undo
```

This takes out what `holdback init` wrote for every client and removes the background service. `--harness NAME` switches off one client, and `--dry-run` shows the changes first. Settings of your own stay, such as a custom gateway URL.

**Do this before you uninstall.** A client that still points at the proxy cannot reach its model, and hook mode refuses tool calls once the `holdback` command is gone. Then run `brew uninstall holdback`. With the install script, `sh install.sh --uninstall` does both steps.

Each file that `init` changed has a backup beside it, `<file>.before-holdback-<timestamp>`, which stays. In Codex's `config.toml`, a `[model_providers.holdback]` table that you changed stays too, but is no longer used.
