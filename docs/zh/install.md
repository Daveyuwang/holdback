# 安装与更新

holdback 是一个独立的程序，支持 macOS 和 Linux。

## Homebrew

```bash
brew install Daveyuwang/tap/holdback
```

## 安装脚本

```bash
curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
```

默认安装到 `~/.local/bin`。用 `HOLDBACK_INSTALL_DIR` 指定别的目录，用 `HOLDBACK_VERSION` 指定版本。

## 从源码安装

需要 Rust 1.88 或更高版本。

```bash
cargo install --git https://github.com/Daveyuwang/holdback holdback
```

## 核对下载的文件

0.6.2 之后的每个发布包都附带一份来源证明（attestation）：由 GitHub Actions 签名，写明构建它的仓库和工作流。从[发布页](https://github.com/Daveyuwang/holdback/releases)下载发布包，登录 [GitHub CLI](https://cli.github.com) 后核对，文件名换成你平台的发布包：

```bash
gh attestation verify holdback-aarch64-apple-darwin.tar.gz --repo Daveyuwang/holdback
```

发布包在构建后被改动过，或者不是在这个仓库构建的，核对都会失败。要安装核对过的发布包，把它的 `.sha256` 文件放在同一文件夹，运行安装脚本时用 `HOLDBACK_ARCHIVE` 指向发布包。

## 更新

```bash
brew upgrade holdback
```

也可以再运行一次安装脚本，它会顺便重启后台服务。用 Homebrew 更新后，请自己重启：

```bash
holdback service install
```

不运行这条命令，1.1.9 及以后的代理会在一小时没有请求后自己换成新程序。更早的代理必须运行：Homebrew 会删掉旧服务所用的文件夹，下次登录后就没有代理可用。

Claude Code 插件也要更新，并重启已经打开的会话：

```bash
claude plugin marketplace update holdback && claude plugin update holdback@holdback
```

插件和代理都是 1.2.0 或更新的版本时，钩子模式才会检查完整请求。代理较旧时，新会话会说明这一点。

## 后台服务

走代理的 agent 需要代理一直运行，所以 `holdback init` 会安装一个服务：macOS 用 LaunchAgent，Linux 用 `systemd --user`。`holdback service status`、`install` 和 `uninstall` 用来管理它。也可以用 `holdback serve` 在终端里启动代理。

## 检测模型

首次使用隐私检测时，holdback 会把检测模型下载到 `~/.cache/holdback`。它有 2870 万参数，由 OpenAI 的 [Privacy Filter](https://github.com/openai/privacy-filter) 蒸馏而来（约 115 MB，Apache-2.0，[模型卡](https://huggingface.co/limbo23/holdback-student)）。SHA-256 对不上的文件不会保留。

| 目的 | 设置 |
| --- | --- |
| 从 Hugging Face 镜像下载 | `HF_ENDPOINT` |
| 使用自己拷来的文件，比如机器不能联网时 | `HOLDBACK_STUDENT_DIR` |
| 改用完整的 Privacy Filter（约 0.9 GB） | `HOLDBACK_DETECTOR=privacy-filter` |
| 使用自己的 Privacy Filter 副本 | `HOLDBACK_MODEL_DIR` |

在 Apple M5 上，代理 0.05 秒启动，空闲时占用约 25 MB 内存，处理过长文本后 60 到 80 MB，900 个字符的新请求多花约 9 毫秒。[基准](../benchmarks.zh-CN.md) · [隐私报告](../report.md) · [训练步骤](../../distill/README.md)

## 关闭 holdback

```bash
holdback init --undo
```

它撤掉 `holdback init` 给每个客户端写入的配置，并卸载后台服务。`--harness NAME` 只关闭一个客户端，`--dry-run` 先预览改动。你自己的设置会保留，比如自定义网关地址。

**卸载之前请先运行它。** 客户端如果还指向代理，就连不上模型；`holdback` 命令没了以后，钩子模式会拒绝工具调用。然后运行 `brew uninstall holdback`。用安装脚本装的，`sh install.sh --uninstall` 会把两步一起做完。

`init` 改过的每个文件旁边都留有备份 `<file>.before-holdback-<timestamp>`。Codex 的 `config.toml` 里，你自己改过的 `[model_providers.holdback]` 表也会留下，但不再使用。
