# Codex、OpenCode 和其他

各个客户端能用哪些功能，怎样连接。

## 哪些功能可用

| 客户端 | 查看待办 | 把剩下的送回去 | 把数据留在本机 |
| --- | --- | --- | --- |
| 终端里的 [Claude Code](claude-code.md) | 可以 | 用插件 | 代理或钩子模式 |
| 桌面应用里的 [Claude Code](claude-code.md#钩子模式) | 可以 | 用插件 | 钩子模式 |
| 用 API 密钥的 [Codex](#codex) | 可以 | 进入它的队列 | 代理 |
| 用 ChatGPT 登录的 Codex | 可以 | 进入它的队列 | 不行 |
| [OpenCode](#opencode) | 可以 | 复制文字 | 代理 |
| 用 API 密钥的 [DeepSeek Harness](#deepseek-harness) | 不行 | 不行 | 代理 |
| 能设置接口地址的[其他客户端](#其他客户端) | 不行 | 不行 | 代理 |

## Codex

```bash
holdback init --harness codex
```

它在 `~/.codex/config.toml` 里加上名为 `holdback` 的 provider，设为默认，并安装[后台服务](install.md#后台服务)。Codex 从 `OPENAI_API_KEY` 读取密钥。没有设置这个变量时，`init` 不改 Codex，保留它自己的登录方式，并报告为 `manual`；走代理却没有密钥的 Codex，`holdback doctor` 会报出来。

只管一次会话、不改文件：

```bash
holdback run codex
```

用 ChatGPT 登录时，Codex 不能使用自定义的 provider，它的钩子也不能改写工具输出，所以这些会话只能审查。

使用其他兼容 Responses 的上游时，可按下面的示例设置名称、服务地址和密钥环境变量。

```bash
export HOLDBACK_UPSTREAMS="bailian=https://<你的工作空间域名>/compatible-mode"
HOLDBACK_KEY_ENV=BAILIAN_API_KEY holdback run codex --upstream bailian -m qwen3.8-flash
```

## OpenCode

```bash
holdback init --harness opencode
```

它把 `~/.config/opencode/opencode.json` 里的 `anthropic`、`openai` 和 `deepseek` 指向代理，格式用 OpenCode 2 的写法；如果已有版本 1 的文件，就沿用版本 1 的写法。你自己的网关地址保持不变。如果 OpenCode 的后台服务正在运行，用 `opencode service restart` 重启它。

只管一次会话、不改文件：

```bash
holdback run opencode
```

这次会话带着 `--standalone` 运行，不会连到绕过代理的后台服务。OpenCode 请求升级到 WebSocket 时，holdback 返回 426 拒绝，OpenCode 随即改用 holdback 能检查的 HTTP。

## DeepSeek Harness

```bash
holdback init --harness dsh
```

它在 `~/.dsh/cordis.patch.yml` 里为 `llm-deepseek` 加一个覆盖项，对 `tui`、`web`、`headless` 和桌面应用里用 API 密钥的 `deepseek-official` 都有效。

只管一次会话、不改文件：

```bash
holdback run dsh tui
```

用 DeepSeek 账号登录（`deepseek-account`）时，它只和官方地址通信，走不了代理。API 密钥和自定义的 `llm-pi-ai` provider 可以。`dsh` 附带发送的会话日志（`dsh_session_log`）也会检查。

## Antigravity

暂不支持。它没有设置代理地址的地方，钩子也不能在模型看到之前改写工具输出。`holdback init` 和 `holdback doctor` 会把它报告为 `unsupported`。

## 其他客户端

把客户端的接口地址设成 `http://127.0.0.1:8787/<上游名>`，后面接服务商原来的路径。holdback 对[代理路由](proxy.md)里的三种协议脱敏，拒绝其他接口的请求，比如批量消息、文件上传和 embeddings，报错里会写明是哪个请求。

## 测试过的版本

| 客户端 | 代理模式 | 钩子模式 | 测试过的版本 |
| --- | --- | --- | --- |
| Claude Code | 在终端里用 `holdback run claude` 或 `holdback init --proxy`。Claude 桌面应用会设置自己的 API 地址，不能走代理 | 装插件并设置 `HOLDBACK_HOOKS=1`，桌面应用和终端都能用 | 2.1.337（代理模式，2026-12-07）。2.1.311（本地回环、已登录代理文件任务和钩子检查，2026-12-06）。2.1.355（检查完整请求的钩子模式，2026-12-24） |
| Codex | 用 API 密钥，ChatGPT 登录不行 | 不支持：Codex 的钩子不能改写工具输出 | 0.174.0（2026-12-07） |
| OpenCode | 支持 | 不支持 | 2.4.5（2026-12-07） |
| DeepSeek Harness（`dsh`） | 用 API 密钥，DeepSeek 账号登录不行 | 不支持 | 0.2.2-rc.5（2026-12-07） |

在 Linux x86-64 上，构建 `cca7c19` 用 12 月 7 日的这些版本，在本地服务上通过了九种代理配置。每个客户端还通过真实服务商新建了一个文件，并改正了另一个：Claude Code 用 Anthropic，Codex 用百炼的 Qwen，OpenCode 和 DeepSeek Harness 用 DeepSeek。代理用 `gpt-5.4` 通过了 OpenAI Responses 的真实工具调用。Codex 搭配 GPT 模型还没有验证，因为测试账号的月度额度用完，OpenAI 拒绝了请求。

钩子模式在 Claude Code 2.1.311 上通过了 Haiku 5.5 和 Sonnet 5.5 的检查，Sonnet 还测了桌面应用的入口：本地文件里是真实值，恢复会话后的请求里没有预埋的值。这些检查要调用真实模型，不是每个版本都会跑。

`bench/check_hook_tools.py` 不需要模型，GitHub 每天用最新的 Claude Code 跑一遍：一个本地服务代替服务商，让 Claude Code 依次调用 18 个工具。虚构的地址埋在工具的结果、粘贴的内容、管道送进来的文本、`CLAUDE.md`、技能和 Claude Code 自己附上的文件里，`/compact` 之后也查。在 2.1.328、2.1.355（2026-12-24 桌面应用里的版本）和 Linux 上的 2.1.358 里，没有一个到达服务商，用户打的那个地址则原样到达。MCP 服务器拿到了打的、粘贴的和它自己返回的地址，来自文件的那个只拿到占位符。在 2.1.311 上，工具结果里的都没有到达，其余的已提示用户。

## 平台

发布流程为下表的每个平台构建一个压缩包。其中三个平台的包还会在干净的机器上用 `install.sh` 安装，然后运行`holdback doctor`、检测一段样本、回答一个钩子事件并审查一次合成会话。

| 压缩包 | 平台 | 发布检查 |
| --- | --- | --- |
| `aarch64-apple-darwin` | Apple 芯片的 macOS | 构建并验证 |
| `x86_64-apple-darwin` | Intel 芯片的 macOS | 仅构建 |
| `x86_64-unknown-linux-musl` | x86-64 Linux | 构建并验证 |
| `aarch64-unknown-linux-musl` | ARM64 Linux | 构建并验证 |

不支持 Windows。[从源码安装](install.md#从源码安装)需要 Rust 1.88 或更高版本。
