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

也可以再运行一次安装脚本，它会顺便重启后台服务。用 Homebrew 更新后，在后台运行的代理一小时没有收到请求，就会自己换成新程序。想马上换，就运行：

```bash
holdback service install
```

1.1.9 之前的代理不会自己换，升级后要运行一次这条命令。用 Homebrew 安装的更要运行：旧版服务启动的是旧版本文件夹里的程序，而 Homebrew 升级时会删掉那个文件夹，下次登录后就没有代理可用。`holdback doctor` 会指出这样的服务。

Claude Code 插件也要更新，并重启已经打开的会话：

```bash
claude plugin marketplace update holdback && claude plugin update holdback@holdback
```

插件和代理都是 1.2.0 或更新的版本时，钩子模式才会检查完整请求。旧代理还在运行时，新会话会说明这一点，holdback 只检查工具返回的内容。

## 后台服务

走代理的 agent 需要代理一直运行，所以 `holdback init` 会安装一个服务：macOS 用 LaunchAgent，Linux 用 `systemd --user`。`holdback service status`、`install` 和 `uninstall` 用来管理它。也可以用 `holdback serve` 在终端里启动代理。

## 检测模型

首次使用隐私检测时会把 holdback 的检测模型下载到 `~/.cache/holdback`。它有 2870 万参数，由 OpenAI 的 [Privacy Filter](https://github.com/openai/privacy-filter) 蒸馏而来，约 115 MB，Apache-2.0 协议，详见[模型卡](https://huggingface.co/limbo23/holdback-student)。holdback 会用固定的 SHA-256 核对每个文件，对不上的不保留。设置 `HF_ENDPOINT` 可以改从 Hugging Face 镜像下载；机器不能联网时，把模型文件自己放进一个文件夹，再用 `HOLDBACK_STUDENT_DIR` 指向它。

holdback 用自己的代码运行模型，权重文件直接映射进内存，不再复制一份；映射进来的模型文件算作文件缓存，系统需要时可以收回。代理启动后 0.05 秒就能响应，空闲时占用约 25 MB 内存，处理过长文本后 60 到 80 MB；900 个字符的新请求多花约 9 毫秒，13 KB 的文件改一行后多花约 13 毫秒。这些数字在一台同时做着别的工作的 Apple M5 上[测得](../benchmarks.zh-CN.md#测量了什么)。macOS 上的矩阵运算交给苹果的 Accelerate 库，其他系统用一个可移植的 Rust 库。

设置 `HOLDBACK_DETECTOR=privacy-filter` 可以改用 Privacy Filter 本身，即它的 4 位量化 ONNX 模型，约 0.9 GB（自己的副本用 `HOLDBACK_MODEL_DIR` 指定）。两种模型的漏检率、误替换率和速度见[基准](../benchmarks.zh-CN.md)和[隐私报告](../report.md)。[训练步骤](../../distill/README.md)给出了学生模型的复现方法。

## 关闭 holdback

`holdback init --undo` 会撤掉 `holdback init` 给每个已安装客户端写入的配置，然后卸载后台服务。加 `--harness NAME` 只关闭一个客户端，后台服务留给其他客户端继续用；加 `--dry-run` 先预览改动。你自己设置的值（例如自定义网关地址）会保留。用 `holdback run` 启动的会话不改配置，不需要撤销；会话审查也没有需要关闭的东西。

`sh install.sh --uninstall` 会先运行 `holdback init --undo` 和 `holdback service uninstall`，再删除可执行文件。用 Homebrew 安装的，要在 `brew uninstall holdback` 之前运行 `holdback init --undo`：客户端如果还指向代理，就连不上模型；Claude Code 插件开着 hook 模式时，找不到 `holdback` 命令就会拒绝工具调用。

如果 Codex 原来显式设置了 `model_provider = "openai"`，只要 `init` 在该行添加的标记还在，撤销时就会恢复原设置。撤销会保留注释。如果你自定义了 `[model_providers.holdback]` 表，停用路由后会保留该表。末尾没有换行的 `config.toml` 会多出一个换行。JSON 格式的客户端文件如果原本用两个空格缩进并以换行结尾，会逐字节还原。各份 `<file>.before-holdback-<timestamp>` 备份都会保留。
