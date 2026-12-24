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

Or run the install script again, which also restarts the background service. After a Homebrew upgrade, a proxy in the background changes to the new program by itself once it has had no request for an hour. To change it now:

```bash
holdback service install
```

A proxy older than 1.1.9 needs this command once after the upgrade. With Homebrew this matters most: the older service starts a file in the folder of its own version, and Homebrew removes that folder, so no proxy would run after the next login. `holdback doctor` points out such a service.

Update the Claude Code plugin too, and restart the sessions that are open:

```bash
claude plugin marketplace update holdback && claude plugin update holdback@holdback
```

Hook mode checks whole requests when the plugin and the proxy are both 1.2.0 or later. While an older proxy still runs, a new session says so, and holdback checks only what tools return.

## Background service

Agents that use the proxy need it to run. `holdback init` installs a service for that: a LaunchAgent on macOS, `systemd --user` on Linux. `holdback service status`, `install` and `uninstall` manage it. `holdback serve` starts the proxy in a terminal instead.

## Detector

The first privacy check downloads holdback's detector to `~/.cache/holdback`: a model of 28.7M parameters distilled from OpenAI's [Privacy Filter](https://github.com/openai/privacy-filter) (about 115 MB, Apache-2.0, [model card](https://huggingface.co/limbo23/holdback-student)). holdback checks each file against a pinned SHA-256 and keeps only files that match. `HF_ENDPOINT` sends the download to a Hugging Face mirror; on a machine without network access, `HOLDBACK_STUDENT_DIR` names a folder where you put the model's files yourself.

holdback runs the model with its own code and maps the weight file into memory instead of copying it; the mapped file counts as file cache, which the system can reclaim. The proxy answers 0.05 seconds after it starts, uses about 25 MB of memory when idle and 60 to 80 MB after long inputs, and adds about 9 ms to a new request of 900 characters and about 13 ms after a one-line edit in 13 KB, [measured](../benchmarks.md#what-is-measured) on an Apple M5 that did other work too. On macOS the matrix math runs on Apple's Accelerate, elsewhere on a portable Rust library.

`HOLDBACK_DETECTOR=privacy-filter` runs the Privacy Filter itself instead, in its 4-bit ONNX form (about 0.9 GB; `HOLDBACK_MODEL_DIR` names your own copy). See the [benchmarks](../benchmarks.md) and [privacy report](../report.md) for leak rates, false replacements and runtime measurements, or [train the student](../../distill/README.md).

## Turn holdback off

`holdback init --undo` takes out what `holdback init` wrote for every installed client, then removes the background service. Add `--harness NAME` to switch off one client and keep the service for the others, or `--dry-run` to preview the changes. Values you set yourself, such as a custom gateway URL, stay. A session started with `holdback run` changes no config and needs no undo, and session review has nothing to switch off.

`sh install.sh --uninstall` runs `holdback init --undo` and `holdback service uninstall` before it removes the binary. With Homebrew, run `holdback init --undo` before `brew uninstall holdback`: a client left pointing at the proxy cannot reach its model, and the Claude Code plugin in hook mode refuses tool calls once the `holdback` command is gone.

For Codex, undo restores an explicit `model_provider = "openai"` if the marker that `init` added to that line is still present. It keeps comments and leaves a customized `[model_providers.holdback]` table in place after switching off the route. A `config.toml` without a final line break gains one. A JSON client file comes back byte for byte when it used two-space indentation and a final line break. Each `<file>.before-holdback-<timestamp>` backup stays on disk.
