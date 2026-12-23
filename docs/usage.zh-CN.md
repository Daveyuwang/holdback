# holdback 使用指南

[项目首页](../README.zh-CN.md) · [English](usage.md)

[安装与配置](#安装与配置) · [Claude Code](#claude-code) · [Codex](#codex) · [OpenCode](#opencode) · [DeepSeek Harness](#deepseek-harnessdsh) · [会话审查](#会话审查) · [处理规则](#处理规则) · [已知局限](#已知局限) · [支持范围](#支持的平台和客户端) · [稳定性](#1x-的稳定性)

## 安装与配置

macOS 或 Linux 可用 Homebrew 安装：

```bash
brew install Daveyuwang/tap/holdback
```

也可以用发布包安装脚本。默认安装到 `~/.local/bin`：

```bash
curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
```

0.6.2 之后的每个发布包都附带一份来源证明（attestation）：由 GitHub Actions 签名，写明构建它的仓库和工作流。从[发布页](https://github.com/Daveyuwang/holdback/releases)下载发布包后，登录 [GitHub CLI](https://cli.github.com)，运行 `gh attestation verify holdback-aarch64-apple-darwin.tar.gz --repo Daveyuwang/holdback` 即可核对，文件名换成你平台的发布包。发布包在构建后被改动过，或者不是在这个仓库构建的，核对都会失败。要安装核对过的发布包，把它的 `.sha256` 文件放在同一文件夹，运行安装脚本时用 `HOLDBACK_ARCHIVE` 指向发布包。0.6.2 及更早版本的发布包没有来源证明，核对会失败。

### 配置客户端

直接告诉本机的任意 agent harness（Claude Code、Codex、OpenCode、DeepSeek Harness 或其他客户端）：

> Set up holdback by following https://github.com/Daveyuwang/holdback/blob/main/AGENT_SETUP.md

agent 会自行安装 `holdback`、用虚构样本测试本地检测模型、执行 `holdback init --json` 为已安装的 harness 写入各自配置、为需要代理常驻的 harness 安装后台服务（macOS 用 `launchd`，Linux 用 `systemd --user`），并用 `holdback doctor --json` 验证状态。

也可以手动运行 `holdback init`（如果只想配 Claude Code，可运行 `holdback setup claude`）：

```bash
holdback init
holdback doctor
```

`holdback init` 不会往配置文件里写任何 API 密钥，改写前会把原文件备份为 `<file>.before-holdback-<timestamp>`，并且保留已有的自定义网关地址。可以用 `--harness claude|codex|opencode|dsh|generic` 指定单个 harness，用 `--proxy` 让终端 Claude Code 同时走代理，用 `--no-service` 跳过后台服务安装，用 `--dry-run` 预览改动。

`holdback service status|install|uninstall` 管理后台 `holdback serve` 服务。`holdback doctor [--json]` 检查安装、代理、后台服务和各 harness 配置，并给出修法。

### 检查配置

`holdback doctor` 把四件事分开报告，端口在监听并不等于请求受到保护：

| 行 | 含义 |
| --- | --- |
| model ready | 固定版本的检测模型已缓存，且每个文件的 SHA-256 都对得上。doctor 不会下载模型。 |
| proxy listening | 端口上是本版本的 holdback。若是其他版本，或端口被别的程序占用，doctor 会指明。 |
| client configured | 哪些客户端把请求发给代理，哪些用钩子模式，哪些保留了自己的网关。 |
| traffic observed | 代理启动以来已脱敏并发往上游的请求数，以及已回答的钩子事件数。 |

doctor 最后给出一条 `next:`。加 `--json` 时，stdout 仍是可解析的 JSON，并在原有字段之外增加 `state`、`next`、`readiness` 和 `limits`。需要修复时退出码为 1，stderr 也会给出下一步。

| `state` | 情况 | 下一步 |
| --- | --- | --- |
| `ready` | 代理在运行且已有流量，或已配置的客户端不需要代理 | `holdback status` 查看替换了什么 |
| `port_in_use` | 端口被别的程序占用 | doctor 给出查找该程序的 `lsof` 命令，以及可用于 `holdback serve --port` 和 `holdback init --port` 的空闲端口 |
| `stale_binary` | 正在运行的代理与当前可执行文件版本不同 | `holdback service install --port <port>` 用当前版本重启服务 |
| `missing_model` | 有客户端需要代理，但检测模型尚未缓存 | `holdback serve --port <port>` 会下载一次（约 115 MB），`HF_ENDPOINT` 可指定镜像 |
| `missing_key` | Codex 已接入代理，但没有 API key | 设置 key，或执行 `holdback init --undo --harness codex`。用 ChatGPT 登录时，`holdback watch` 可以事后审查会话，但不保护任何请求 |
| `proxy_down` | 客户端已接入代理，但没有代理应答 | `holdback service install` 或 `holdback serve` |
| `custom_gateway` | 客户端保留了自己的网关地址 | `HOLDBACK_UPSTREAMS="gateway=<URL>" holdback service install --port <port>`，再把客户端指向 `http://127.0.0.1:<port>/gateway` |
| `needs_fix` | 其他检查未通过 | 按该检查给出的修法处理 |
| `not_configured` | 没有配置任何客户端 | `holdback init` |

`holdback status` 第一行给出代理的版本、端口和检测模型，最后一行给出启动以来的流量。`holdback serve` 会在加载模型前检查端口，端口被占用时立即失败，并给出同样的建议。

### 关闭 holdback

`holdback init --undo` 会撤掉 `holdback init` 给每个已安装客户端写入的配置，然后卸载后台服务。加 `--harness NAME` 只关闭一个客户端，后台服务留给其他客户端继续用；加 `--dry-run` 先预览改动。你自己设置的值（例如自定义网关地址）会保留。用 `holdback run` 启动的会话不改配置，不需要撤销；会话审查也没有需要关闭的东西。

如果 Codex 原来显式设置了 `model_provider = "openai"`，只要 `init` 在该行添加的标记还在，撤销时就会恢复原设置。撤销会保留注释。如果你自定义了 `[model_providers.holdback]` 表，停用路由后会保留该表。末尾没有换行的 `config.toml` 会多出一个换行。JSON 格式的客户端文件如果原本用两个空格缩进并以换行结尾，会逐字节还原。各份 `<file>.before-holdback-<timestamp>` 备份都会保留。

`sh install.sh --uninstall` 会先运行 `holdback init --undo` 和 `holdback service uninstall`，再删除可执行文件。用 Homebrew 安装的，要在 `brew uninstall holdback` 之前运行 `holdback init --undo`：客户端如果还指向代理，就连不上模型；Claude Code 插件开着 hook 模式时，找不到 `holdback` 命令就会拒绝工具调用。

### 从源码安装

需要 Rust 1.88 或更高版本。

```bash
cargo install --git https://github.com/Daveyuwang/holdback holdback
```

### 检测模型

首次使用隐私检测时会把 holdback 的检测模型下载到 `~/.cache/holdback`。它有 2870 万参数，由 OpenAI 的 [Privacy Filter](https://github.com/openai/privacy-filter) 蒸馏而来，约 115 MB，Apache-2.0 协议，详见[模型卡](https://huggingface.co/limbo23/holdback-student)。holdback 会用固定的 SHA-256 核对每个文件，对不上的不保留。设置 `HF_ENDPOINT` 可以改从 Hugging Face 镜像下载；机器不能联网时，把模型文件自己放进一个文件夹，再用 `HOLDBACK_STUDENT_DIR` 指向它。

holdback 用自己的代码运行模型，权重文件直接映射进内存，不再复制一份；映射进来的模型文件算作文件缓存，系统需要时可以收回。代理启动后不到 0.05 秒就能响应，空闲时占用约 50 MB 内存，处理过长文本后约 130 MB；在 Apple M5 上，900 个字符的新请求多花约 8 毫秒，13 KB 的文件改一行后多花约 11 毫秒（`bench/latency.py`）。macOS 上的矩阵运算交给苹果的 Accelerate 库，其他系统用一个可移植的 Rust 库。

设置 `HOLDBACK_DETECTOR=privacy-filter` 可以改用 Privacy Filter 本身，即它的 4 位量化 ONNX 模型，约 0.9 GB（自己的副本用 `HOLDBACK_MODEL_DIR` 指定）。两种模型的漏检率、误替换率和速度见[基准](benchmarks.zh-CN.md)和[隐私报告](report.md)。[训练步骤](../distill/README.md)给出了学生模型的复现方法。

## Claude Code

`holdback setup claude` 安装插件并启用钩子。加上 `--proxy` 可以让终端会话默认走代理。也可以只为一次会话启动代理和 Claude Code：

```bash
holdback run claude
```

想手动配置，让终端会话默认经过 holdback，在 `~/.claude/settings.json` 里加上：

```json
{ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:8787/anthropic" } }
```

再装上插件。会话开始时插件会自动拉起代理，会话没走代理时会提醒你。它还把会话接到[工作台](#把剩下的送回去)，并提供 `/holdback:status`、`/holdback:next` 和 `/holdback:board` 命令：

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

![同一次 Claude Code 会话中，工具结果用占位符替换了邮箱，写回本地文件时邮箱已还原](demo.svg)

### 钩子模式：给桌面应用用

Claude 桌面应用把请求发到它自己的 API 地址，会话没法走代理。装了插件之后，钩子模式可以在会话内部做保护。
在 `~/.claude/settings.json` 里打开：

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

插件 0.4.4 在 Claude Code 2.1.311 上验证了八个可以在参数中还原真实值的内置工具：
`Bash`、`Read`、`Write`、`Edit`、`Glob`、`Grep`、`AskUserQuestion` 和 `NotebookEdit`。
还原仅限当前会话已获准使用的占位符。`TodoWrite`、`ToolSearch` 和 MCP 工具（`mcp__*`）接收占位符。
其他内置工具（包括 `Agent` 和 `WebSearch`）缺少经验证的输出扣留格式，钩子会在执行前拒绝调用。这一限制只适用于钩子模式。

除 `ToolSearch` 外，holdback 会在模型收到受支持工具的成功结果前检查内容。无法检查结果或无法保全数据键时，按工具自身格式扣留输出。
`Read.type` 和 `Grep.mode` 等格式字段的固定词即使列入替换清单也会保留，同一个词出现在普通文本里仍会接受检查。
`ToolSearch` 成功时整份结果都跳过检查、原样传递，以保留客户端的工具引用。如果钩子没有收到有效应答，客户端会收到空引用列表。二进制数据和工具定义不在这项检查范围内。

恢复或压缩会话后，该会话仍能使用已经获得的占位符。从别的会话分叉出来的会话、`/clear` 之后的会话，以及由另一个会话启动的会话，一开始没有任何占位符。支持还原的工具参数里
如果有 holdback 给了别的会话的占位符（比如启动本会话的那个会话写的任务说明里带的），holdback 会拒绝这次调用，
并让模型重新读取这个值：重新读那个文件或重跑显示过它的命令，本会话就会拿到同一个占位符。工具输出里本来就以
文字形式出现的占位符（比如写在文件里的）按文字原样传下去。

钩子模式覆盖的范围比代理小：

- 系统提示词、你的指令文件和普通输入内容原样发出，其中包括路径里的用户名和账号邮箱。本地进程在 25 秒内应答时，`UserPromptSubmit` 会拦截检测到高置信度密钥（如 API 密钥或连接串密码）的主提示词。钩子报告纠正清单无效或无法读取时，也会拦截主提示词。缺少可执行文件、钩子与服务版本不兼容、认证失败或检查没有应答时，提示词可能未经检查就发出。Claude Code 还可能在钩子返回之前通过后台请求发出提示词。在 Claude Code 2.1.311 上，无界面的 `claude -p` 会话和桌面应用入口（`CLAUDE_CODE_ENTRYPOINT=claude-desktop`）都出现了这种情况。所以钩子模式下手动输入的密钥不能可靠拦截：请把密钥放进文件（工具读取时钩子模式会替换），或者改用代理模式。
- 工具调用失败时，报错输出原样发出。Claude Code 不允许钩子改这部分。这类输出里有隐私值时，holdback 会提示你。
- holdback 会把钩子模式发出的占位符、真实值、每个占位符发给过的会话以及时间戳存到 `~/.local/state/holdback/values.json`，只有你本人能读。占位符留在对话里，本地进程停掉之后恢复会话还要用到；已知值的扩散按会话隔离，旧条目不会扩散到无关项目。可以用 `holdback prune` 清理已退役、过期或在任何会话里都不能还原的条目，或用 `holdback reset --force` 清空。`holdback doctor` 会统计保存的值和它们能还原的会话数。仅由代理学到的值保留在内存里。
- 缺少可执行文件、钩子与服务版本不兼容、认证失败或检测器尚未启动完成时，钩子会拒绝工具调用。调用前最多等待 100 秒，等待结果最多 270 秒。无法检查的结果按工具自身格式扣留。`holdback doctor` 会检查 `PATH`、插件和服务使用的版本，以及连接服务所用的密钥。即使配了 HTTP 或系统代理，CLI 和钩子也会直连本地服务。
- 升级时，如果正在运行的后台服务使用了被替换的可执行文件，`install.sh` 会重启该服务。通过 Homebrew 升级后，如果 `holdback doctor` 显示服务仍在运行旧版本，请重启服务。

`bench/manual/check_hooks.py` 在 Claude Code 2.1.311 上通过了 Haiku 5.5 和 Sonnet 5.5 的检查，其中 Sonnet 还测了桌面入口。
本地文件写入了还原值，恢复会话的请求中没有预埋值，`Agent` 调用在写文件前被拒绝。桌面检查还记录到一条后台请求，在钩子拦截主提示词前就发出了输入的密钥。

## Codex

```bash
holdback init --harness codex
```

这条命令会在 `~/.codex/config.toml`（权限 `0600`）写入 `[model_providers.holdback]`（`wire_api = "responses"`）并设置 `model_provider = "holdback"`，同时安装后台服务保持 `holdback serve` 运行。Codex 只从 `OPENAI_API_KEY` 读取这个 provider 的密钥，所以没有设置这个变量时，`init` 不改 Codex，保留它自己的登录方式，并报告为 `manual`；已经接入代理却缺少密钥的 Codex，`holdback doctor` 会报出来。如果只想临时跑一次、不改 `config.toml`：

```bash
holdback run codex
```

没有设置密钥变量时，`holdback run codex` 不会启动代理，并说明用 ChatGPT 登录只能做会话审查。

自定义 `model_providers` 走 API 密钥认证（`OPENAI_API_KEY` 或 `HOLDBACK_KEY_ENV`）；ChatGPT OAuth 订阅登录不走自定义 `model_providers`，且 Codex 的 hook 不支持改写工具返回内容（无 `updatedToolOutput`）。Codex 使用百炼/Qwen 完成了两个文件编辑任务。本地 Responses 测试服务验证了 `holdback init` 和 `holdback run codex`，包括流式响应中的值还原。

代理使用 `gpt-5.4` 通过了 OpenAI Responses 的真实工具调用检查。OpenAI 因测试组织的月度额度策略拒绝了 Codex CLI 的请求，Codex 搭配 GPT 的端到端行为仍待验证。

使用其他兼容 Responses 的上游时，可按下面的示例设置名称、服务地址和密钥环境变量。

```bash
export HOLDBACK_UPSTREAMS="bailian=https://<你的工作空间域名>/compatible-mode"
HOLDBACK_KEY_ENV=BAILIAN_API_KEY holdback run codex --upstream bailian -m qwen3.8-flash
```

## OpenCode

```bash
holdback init --harness opencode
```

这条命令会为 `~/.config/opencode/opencode.json` 中的 `anthropic`、`openai` 和 `deepseek` 设置本地代理 `baseURL`（OpenCode v2 写入 `providers.<name>.settings.baseURL`；若已有 v1 配置则写入 `provider.<name>.options.baseURL`），并保留已有的自定义网关地址。若 OpenCode 后台服务已在运行，执行 `opencode service restart` 生效。若只想临时跑一次独立会话：

```bash
holdback run opencode
```

`holdback run opencode` 通过 `OPENCODE_CONFIG_CONTENT` 注入代理并附带 `--standalone`，避免会话连到未走代理的 OpenCode 后台服务。OpenCode 探测 `/openai/v1/responses` 的 WebSocket 升级时，holdback 返回 `426 Upgrade Required` 拒绝未脱敏隧道，促使 OpenCode 立刻回退到已脱敏的 HTTP SSE。

## DeepSeek Harness（`dsh`）

```bash
holdback init --harness dsh
```

这条命令会在 `~/.dsh/cordis.patch.yml` 追加 `id: llm-deepseek` 覆盖项，将 `baseURL` 指向 `http://127.0.0.1:8787/deepseek-anthropic`，对 `tui`、`web`、`headless` 和桌面端里使用 `deepseek-official`（API 密钥）的会话全部生效。如果只想单次运行：

```bash
holdback run dsh tui
```

DeepSeek 账号 OAuth 登录（`deepseek-account`）会校验目标域名必须为官方域名，拒绝向 localhost 发送账号令牌，因此仅 API 密钥和自定义 `llm-pi-ai` provider 可走 holdback。holdback 会同时脱敏 `messages` 和 `dsh` 顶层附带的 `dsh_session_log`。

## Antigravity

Antigravity 暂不支持，`holdback init` 和 `holdback doctor` 会如实标记为 `unsupported`：它既不提供自定义 LLM 代理地址，其 `PostToolUse` 钩子也只接受 `{}` 而不能在模型看到之前改写工具输出。

## 其他客户端

把客户端的接口地址设成 `http://127.0.0.1:8787/<上游名>`，后面接服务商原来的路径。
holdback 对[代理路由](#代理路由)里的三种协议脱敏，拒绝其他接口的请求，比如批量消息、文件上传和 embeddings，报错里会写明是哪个请求。

| 上游名 | 转发到 |
| --- | --- |
| `anthropic` | `https://api.anthropic.com` |
| `openai` | `https://api.openai.com` |
| `deepseek` | `https://api.deepseek.com` |
| `deepseek-anthropic` | `https://api.deepseek.com/anthropic` |

用 `HOLDBACK_UPSTREAMS="name=https://host/base,other=http://127.0.0.1:8080"` 可以添加上游。你的 API 密钥会原样传给上游。

## 会话审查

holdback 读取 Claude Code、Codex 和 OpenCode 存在本机的会话，和 Git 仓库对照；有覆盖率报告时也一起对照。它不需要代理，也不需要钩子模式。

| 命令 | 作用 |
| --- | --- |
| `holdback` | 打开工作台，列出这个仓库的会话。地址是 `127.0.0.1:8788`，端口被占用时用下一个空闲端口 |
| `holdback demo` | 在临时目录里打开一个虚构项目，里面的 agent 只是演示 |
| `holdback next` | 打印最近一次会话还没做完的事，写成给 agent 的要求。`--json` 逐项列出 |
| `holdback board` | 把最近一次会话打开成[看板](#盯住长任务) |
| `holdback audit` | 打印最近一次会话的改动、检查和说法。加上 `--fail-on-issues`，还有待办时退出码为 1 |
| `holdback watch` | 和直接运行 `holdback` 一样，另有 `--repo`、`--port`、`--coverage`、`--no-open` 等参数 |

`--session` 指定另一个会话。请通过打印出来的链接打开页面，链接里的密钥只对这次启动有效。

工作台在 1.x 中属于预览功能。命令名保持不变，参数、JSON 输出和锁文件格式可能随次版本变化。

### 黄色代表什么

黄色就是还没做完的事，把鼠标停在上面可以看到原因。红色和绿色只表示测试结果和代码增删，黑色表示留在本机的隐私数据。

| 页面上写着 | holdback 发现了什么 |
| --- | --- |
| 重跑、全部跑一遍 | 检查失败后没有再跑，或最后一次运行之后又改过代码，或 agent 只跑了一部分测试就说全部通过 |
| 修好它、问原因 | 现在的代码没有通过检查。连续失败三次后，改为请 agent 说明原因 |
| 跑一遍 | 改了代码，没有跑过测试 |
| 是测试？ | holdback 不认识这条命令。你的回答会写进 `.holdback.toml` |
| 验证 | agent 把计划里的一步标成完成，之后没有测试通过 |
| 第 10 行没测到 | 覆盖率报告显示，没有测试执行到这行改动 |
| 少了 3 个测试、测试变松、吞掉错误 | 测试消失或检查变少，或出错时不再报告，而且没有人提过 |
| 没提到 | agent 改了 CI 配置、依赖文件、钩子或安装脚本，却没有告诉你 |
| 已锁定 | 你锁定的文件被改动了 |

如果本来就没问题，点黄色块旁边的对勾就能忽略它。同样的事再次发生时，它会重新出现。agent 还在干活时，页面只判断计划里已完成的步骤，以及这一轮开始前就留下的事。读不出来的步骤显示为空档，空档之前的测试结果不再算数。

**PR** 会复制一张给 pull request 用的表，列出通过的测试和仍未完成的事。

### 把剩下的送回去

页面底部的输入框里是对所有黄色待办的要求，用会话本来的语言写成。点黄色块上的箭头，只要求做那一件。灰色文字是 agent 建议的下一步，只有按 Tab 才会加进去。按回车，框里的文字就送出去。

| 会话 | 你的话会怎样 |
| --- | --- |
| 装了插件的 Claude Code，正在等你 | agent 立刻开始做 |
| 装了插件的 Claude Code，正在干活 | agent 做完当前这一步就会读到。停下按钮让它在这一步之后结束本轮，之后仍可以给它发话 |
| Codex，且版本支持 `codex queue` | 进入会话的队列 |
| OpenCode、已关闭的会话，或没装插件的会话 | 按钮会把文字复制下来 |

`holdback init --harness claude` 安装插件并打开钩子模式。只装插件，用 [Claude Code](#claude-code) 一节里的两条 `/plugin` 命令。1.1.0 之前的插件不能传话，用 `claude plugin marketplace update holdback && claude plugin update holdback@holdback` 更新。之前已经打开的会话需要重启。

- **按了才送。** holdback 不会自己发话，不会替你接受建议、批准权限或回答 agent 的提问。
- **看到什么就送什么。** 在你的话前面，Claude 还会读到一行英文，说明这条消息是用户从 holdback 工作台发来的，并附上一个代码。插件在会话开始时已经把这个代码告诉了它，所以它能分清哪些话是你说的。
- **只在本仓库。** 页面只能把话送到这个仓库的会话。文字里有密钥或密码时，holdback 拒绝送出。
- **没送到会告诉你。** 页面会说明没有送到，把文字复制下来，并留在输入框里。

`claude -p` 运行时，干活期间可以收到消息。它做完就退出，之后没有人等你的话。

在 Claude Code 里，`/holdback:next` 把没做完的事交给 agent。一轮结束后如果还有待办，插件会用一行字提示；内容没变时不会重复提示。

### 盯住长任务

提交超过三次或工作超过两小时的会话会以看板打开。agent 计划里的每一步占一行，每个方块是到一次提交为止的工作。绿色方块有通过的测试作证，黄色空心方块还没有。下面是失败或等待重跑的测试，以及测试总数的变化。眼睛图标标出你上次看到哪里，长时间的停顿只占很小的宽度。

看板还可以盯住某条命令打印的数字：

```bash
holdback board --track throughput --command "npm run test:load" --pattern "([\d.,]+) jobs/s" --goal 1000
```

凡是会话里包含 `--command` 这段文字的命令，包括之前跑过的，holdback 都会从输出里取出 `--pattern` 第一个括号匹配到的数字。`--list` 列出正在盯的数字，`--untrack throughput` 取消其中一个。也可以让 agent 替你运行这些命令。在 Claude Code 里，`/holdback:board` 打开当前会话的看板。

### 查看留在本机的数据

点锁形图标，可以看到这次会话里没有发给模型的值，每个值旁边是它的占位符，以及它来自哪个文件或命令。按住一个值可以看到原文。旁边的开关可以让 agent 从现在起看到它，效果和 `holdback keep` 一样。

下面的开关按客户端打开或关闭保护，从它的下一个会话起生效。另外两个开关决定留下哪些种类：一个管邮箱和电话，一个管姓名、地址、私人链接和日期，默认都打开。密码、密钥和账号始终留在本机。`holdback status` 和 `holdback doctor` 会写出你放行了哪些种类。

### 配置项目

holdback 认识常见的测试、静态检查、类型检查和构建命令。其他命令和覆盖率文件的位置，写在仓库根目录的 `.holdback.toml` 里：

```toml
[oversight]
test_runners = ["scripts/verify_all.sh", "make check"]
lint_runners = ["make lint"]
not_checks = ["scripts/seed_db.sh"]
coverage_paths = ["coverage/lcov.info"]
```

它能读 LCOV、coverage.py JSON、LLVM JSON 和 Go coverprofile 格式。没有写 `coverage_paths` 时，它会在常见位置查找。比代码更旧的报告不会使用。`holdback watch` 和 `holdback audit` 也可以用 `--coverage` 指定文件。

Claude Code 的子 agent 有自己单独的记录，holdback 目前还不读，所以它们的改动和测试不计入。

审过的文件可以锁定。之后如果 agent 改了它，它会变成黄色。锁定不会阻止改动。

```bash
holdback lock tests/billing_test.rs
```

`holdback lock --list` 列出所有锁，`--unlock ID` 解开一个。`holdback steer --reject "Keep the old rounding"` 把锁定的文件和这条要求打印成给 agent 的文字。

在 `holdback audit --json` 里，如果 agent 自己说明测试失败或没有运行，`check_disclosure` 为 `failed` 或 `not_run`，否则为 `null`。[工作台怎样判断会话，又是怎样测试的](report-oversight.md)

## 处理规则

- **替换**：人名、邮箱、电话、地址、账号和卡号、出生日期、密码、API 密钥和令牌，以及文件路径和 `ls -l` 列表里的用户名。URL 和连接串里只替换密码、令牌或密钥那一段。
- **默认保留。** 为方便 agent 操作，主机、端口、路径、日期、版本号、软件包名、UUID、提交哈希、内网 IP、云服务区域、工单号、订单号、计数和进程号通常会保留。
- **凭据。** 在配置文本和工具参数中，`password`、`api_key` 等字段里的短字符串或 UUID 也可能被替换。`os.getenv("DB_PASSWORD")` 这样的读取表达式可以保留，其中写死的备用值则会被遮住。对 `curl --user`，holdback 会处理第一个冒号后的密码。
- **重复出现的值。** 同一会话里再次出现已知密钥时，即使检测器只识别出片段，holdback 也能复用完整密钥的占位符。因此，与密码拼写完全相同的普通词也可能被遮住，例如目录名。可运行 `holdback review --masked` 在本机核对替换记录。
- **提示缓存。** 同一会话向同一上游重发历史轮次、系统提示词和工具说明时，会复用先前发出的字节。第一次漏检的值即使后来被识别，也可能仍在缓存文本中。换上游后会为该目的地重新脱敏。修改保留或替换列表会清空这些缓存。代理运行期间，同一个值保留同一个占位符。
- **结构化工具参数。** 代理检查数据的键和值。输入含重复键或脱敏会合并参数键时，代理拒绝请求。回复中还原键名发生碰撞时，优先保留模型写下的键名来保全各成员，无法保全时，非流式回复整条返回 HTTP 502，流式回复报错并结束。流式工具参数收齐并检查后才交付。每条回复流中待检查参数共用 32 MiB 上限，超限会报错并结束该流。等待参数时普通回复文本仍可流式输出。
- **一行系统提示**：告诉模型占位符代表真实值，要原样使用。有的模型仍会去掉方括号（写成 `PRIVATE_PERSON_1`），holdback 也会还原这种写法。
- **出错即拦截**：holdback 脱敏失败时，请求不会发出去。holdback 不脱敏的其他请求也会被拒绝，只有[代理路由](#代理路由)里列出的几种不带内容的请求例外。
- **thinking 块原样放行**：服务商会对它签名，改动后请求会被拒。

公共页面 `http://127.0.0.1:8787/_holdback` 显示代理是否运行、版本和检测器。请在浏览器地址栏直接输入地址。
运行 `holdback status` 可以查看替换总数和路由计数。经过认证的状态接口还提供最近请求的明细。状态和连接错误按配置名标识上游，并省略上游地址。

`holdback review` 在终端里打印真实值、替换次数和首次出现的上下文。`holdback review --masked` 显示字符形状。
Unicode 数字变为 `9`，非 ASCII 字母变为 `文`，其他非 ASCII 符号变为 `x`。空格和 ASCII 标点仍会体现原文结构。
钩子模式把这些形状写入 `sightings.log`。打开其他用户可读的旧日志时，holdback 会先将已有行复制到私有文件，再追加记录。
旧行保留写入时的掩码，分享前请先检查。

用 `holdback keep VALUE` 或 `holdback replace VALUE` 纠正整个值，下一个请求就生效。默认文件是 `~/.config/holdback/lists.json`。
文件不存在时使用空列表。同一文件里的 `keep_kinds` 写明你[放行](#查看留在本机的数据)的种类，例如 `["private_email", "private_phone"]`。已有文件无法读取或解析时，启动、请求转发和工具调用都会被拒绝，纠正命令会保留原文件。修复内容或权限后重试即可，已运行的服务会在下一个请求恢复。日志和 `holdback status` 会指出策略文件有误。
每个 `HOLDBACK_STATE_DIR` 只允许一个服务使用。并行运行实例时，各自指定端口和状态目录。
清理映射表用 `holdback prune [--retired] [--older-than DAYS] [--dry-run]` 或 `holdback reset --force`。

误替换或漏检请用虚构样例[提 issue](https://github.com/Daveyuwang/holdback/issues/new/choose)。安全保证失效请按[安全报告说明](../SECURITY.md)私下报告。

## 已知局限

- 在蒸馏 `v3` 模型没有训练过的两个个人信息公开数据集上，holdback 漏掉 0.7%（PrivacyBench，都是人名）和 5.3%（ai4privacy 英文部分，大多是城市、用户名、出生日期、门牌号和邮编）的标注值。
- 在法语、德语、意大利语、西班牙语和荷兰语文本上，蒸馏 `v3` 模型漏掉 5.3% 到 8.1% 的标注值，在德、西、意、荷 4 门语言上超过 0.9 GB 的 Privacy Filter（法语上 Privacy Filter 仍略低：3.9% 对 5.3%；每种语言取 ai4privacy 的 100 行，见 `distill/heldout.py`）。韩文、阿拉伯文、印地文等其他文字还没有测过。
- 在中文文本里，蒸馏 `v3` 模型有时会把普通词当成人名：在新闻文本上误替换了 1.1% 的其他字符（Privacy Filter 是 0.6%），开发者请求上为 0.3%（`distill/heldout.py`）。在 MSRA 无分隔符连续姓名串上，更锐利的边界比 `v2` 漏检更多（总漏检 14.1% 对 8.7%，非连写姓名从 8.6% 降至 7.5%）。
- 在 `authors` 列表里，蒸馏模型不替换单独的名或单个词的用户名：`bench/dev_eval.py --authors` 的 14 个名字里有 2 个。
- 在 [CredData](https://github.com/Samsung/CredData) 公开样本的 998 个凭据中，默认配置漏掉了 292 个，另有 65 个只替换了一部分。凭据字段外的 UUID 通常仍然可见。对需要隐藏的值，可用 `holdback replace` 指定替换。
- 在 Apple M5 上，首次发送 4.8 万字符的源码时，代理增加约 0.42 秒的延迟。复用未改动的文本后，13 KB 文件只改一行的请求增加 10.8 毫秒。检测器跳过大段内联 base64 媒体数据。一个 100 KB 的 data URI 附带一个邮箱时，代理增加约 59 毫秒。[测量条件](benchmarks.zh-CN.md#代理延迟)
- 公众人物的名字有时会被替换。
- 文本层面的脱敏看不到 agent 自己编码过的数据。测试中有一个模型用 `od` 打印文件，绕开占位符读到了密码。系统提示现在禁止这样做，holdback 本身还没有强制手段。
- 对属于本会话或本次请求的占位符，模型在哪里写出它，holdback 就在哪里还原，不检查命令会把值发到哪里。测试中在 README 里埋了一条指令，让 agent 把密钥发给外部服务器，agent 每次都拒绝了。
- 模型看不到的值，它也没法推理。数 `.edu` 邮箱的个数、按出生日期算年龄，这类任务注定失败。
- 代理会检查 Anthropic 纯文本或内容块文档中的文本。图片、PDF、编码后的二进制内容，以及 Anthropic 图片或文档的来源 URL 原样传递。OpenAI Chat 和 Responses 中，工具参数以外的 `image_url` 字段整体原样传递。查询字符串和被转发的请求头值也会原样到达上游，包括允许转发的无请求体请求。应用的隐私数据应放在受支持的文本字段中。
- 代理原样转发顶层的 `model`、`tool_choice`、`metadata`、`prompt_cache_key`、`reasoning`、`include`、`thinking`、`service_tier`、`stream_options`、`response_format`、`text` 和 `output_config`。Claude Code 会在 `metadata` 里放账号、设备和会话的 ID。工具参数以外的协议字段，如 `name`、各类 ID 和 `status`，也会原样传递。在工具定义中，代理会脱敏说明文字，保留其余 schema 和服务商工具设置。请求的 `user` 和停止序列也会脱敏。
- 在 Claude 桌面应用里启动的会话走不了代理。桌面应用会把自己的 API 地址传给 Claude Code，settings 里的
  `ANTHROPIC_BASE_URL` 随即失效（在 Claude Code 2.1.325 上验证）。在桌面应用里请用[钩子模式](#钩子模式给桌面应用用)，
  或者改从终端启动 Claude Code。

## 支持的平台和客户端

发布流程为下表的每个平台构建一个压缩包。其中三个平台的包还会在干净的机器上用 `install.sh` 安装，然后运行
`holdback doctor`、检测一段样本、回答一个钩子事件并审查一次合成会话。

| 压缩包 | 平台 | 发布检查 |
| --- | --- | --- |
| `aarch64-apple-darwin` | Apple 芯片的 macOS | 构建并验证 |
| `x86_64-apple-darwin` | Intel 芯片的 macOS | 仅构建 |
| `x86_64-unknown-linux-musl` | x86-64 Linux | 构建并验证 |
| `aarch64-unknown-linux-musl` | ARM64 Linux | 构建并验证 |

不支持 Windows。[从源码安装](#从源码安装)需要 Rust 1.88 或更高版本。

| 客户端 | 代理模式 | 钩子模式 | 测试过的版本 |
| --- | --- | --- | --- |
| Claude Code | 在终端里用 `holdback run claude` 或 `holdback init --proxy`。Claude 桌面应用会设置自己的 API 地址，不能走代理 | 装插件并设置 `HOLDBACK_HOOKS=1`，桌面应用和终端都能用 | 2.1.337（代理模式，2026-12-07）。2.1.311（本地回环、已登录代理文件任务和钩子检查，2026-12-06） |
| Codex | 用 API 密钥，ChatGPT 登录不行 | 不支持：Codex 的钩子不能改写工具输出 | 0.174.0（2026-12-07） |
| OpenCode | 支持 | 不支持 | 2.4.5（2026-12-07） |
| DeepSeek Harness（`dsh`） | 用 API 密钥，DeepSeek 账号登录不行 | 不支持 | 0.2.2-rc.5（2026-12-07） |

在 Linux x86-64 上，构建 `cca7c19` 使用表中 12 月 7 日实测的四个客户端版本，通过了九种本地回环代理配置。四个客户端还分别通过真实服务商生成了欢迎文件，并修正了数据库端口。Claude Code 使用 Anthropic，Codex 使用百炼的 Qwen，OpenCode 和 dsh 使用 DeepSeek。完整发布验收包括 `bench/check_harnesses.py`、连接真实服务商的 `bench/manual/check_agents.py` 和钩子模式的 `bench/manual/check_hooks.py`。全客户端的真实服务商检查仍待完成。`holdback init` 会把 Antigravity 标为不支持。
表外的客户端只要使用下面某种协议，就能通过接口地址走代理模式，见[其他客户端](#其他客户端)。

holdback 对三种 HTTP 协议做脱敏，普通 JSON 回复和流式回复都包括在内：Anthropic Messages、OpenAI Chat
Completions 和 OpenAI Responses。

## 1.x 的稳定性

从 1.0.0 起，每个 1.x 版本都保留本节列出的内容，会破坏这些内容的改动要等到 2.0.0。本节没有列出的内容可以在
次版本中改变，[更新日志](../CHANGELOG.md)会记下每一处这样的改动。

### 命令

| 命令 | 在 1.x 中 |
| --- | --- |
| `serve`、`run`、`init` 和 `init --undo`、`setup`、`service`、`doctor`、`status`、`review`、`keep`、`replace`、`prune`、`reset`、`--version` | 保留，`holdback --help` 列出的参数也都保留。`--json` 输出保留已有字段；其他输出供人阅读，可以改变。 |
| `hook` | 作为 Claude Code 插件的入口保留。它的回答遵循 Claude Code 的钩子格式。 |
| 单独的 `holdback`、`next`、`board`、`demo`、`audit`、`watch`、`lock`、`steer` | 保留命令名。它们属于预览：参数、`.holdback.toml`、`audit --json` 的输出和锁定文件（仓库 Git 目录里的 `holdback-locks.json`）都可以在次版本中改变。 |
| `spans` | 内部命令，供 holdback 的基准脚本使用，可能改变或移除。 |

### 环境变量

| 变量 | 作用 | 在 1.x 中 |
| --- | --- | --- |
| `HOLDBACK_PORT` | 代理端口，默认 8787 | 保留 |
| `HOLDBACK_UPSTREAMS` | 额外的上游：`name=https://host/base,other=...` | 保留 |
| `HOLDBACK_KEY_ENV` | `holdback run codex` 从哪个变量读取上游密钥，默认 `OPENAI_API_KEY` | 保留 |
| `HOLDBACK_DETECTOR` | `distilled`（默认）或 `privacy-filter` | 保留；每个名字对应的模型可以更换 |
| `HOLDBACK_STUDENT_DIR` | 存放蒸馏模型文件的目录，用来代替下载 | 保留；目录里需要的文件随模型变化 |
| `HOLDBACK_MODEL_DIR` | Privacy Filter 的对应目录 | 保留；目录里需要的文件随模型变化 |
| `HF_ENDPOINT` | 下载模型用的 Hugging Face 镜像 | 保留 |
| `HOLDBACK_HOOKS` | 设为 `1` 打开钩子模式 | 保留 |
| `HOLDBACK_STATE_DIR` | 钩子模式保存映射表、`holdback serve` 写入客户端要发送的密钥的位置，默认 `~/.local/state/holdback` | 保留 |
| `HOLDBACK_CONFIG_DIR` | `holdback keep` 和 `holdback replace` 保存列表的位置，默认 `~/.config/holdback` | 保留 |
| `HOLDBACK_VERSION`、`HOLDBACK_INSTALL_DIR`、`HOLDBACK_ARCHIVE` | 供 `install.sh` 使用：要安装的版本（默认最新版）、安装目录（默认 `~/.local/bin`）、本地已有的压缩包 | 保留 |
| `HOLDBACK_DUMP` | 把每个脱敏后的请求追加到一个文件，供 holdback 自己的检查使用 | 可能改变 |

其他 `HOLDBACK_` 变量供 holdback 自己的测试使用，可能改变。

### 占位符

占位符由方括号里的大写标签和编号组成，例如 `[PRIVATE_EMAIL_2]`。目前用到的标签有 `PRIVATE_PERSON`、
`PRIVATE_EMAIL`、`PRIVATE_PHONE`、`PRIVATE_ADDRESS`、`PRIVATE_URL`、`PRIVATE_DATE`、`ACCOUNT_NUMBER` 和
`SECRET`，替换列表里的值用 `PRIVATE_VALUE`。1.x 保留这个格式；新的检测模型可以增加标签。

### 保存的文件

| 文件 | 内容 | 在 1.x 中 |
| --- | --- | --- |
| `HOLDBACK_STATE_DIR` 里的 `values.json` | 钩子模式保存的映射表：每个占位符和它的值、holdback 最早发现这个值的会话、能还原它的会话，以及创建时间和最近使用时间 | 保留 |
| `HOLDBACK_CONFIG_DIR` 里的 `lists.json` | 保留列表和替换列表，`{"keep": [...], "replace": [...]}`，可以另加 `"keep_kinds": [...]`，也可以手动编辑 | 保留 |
| `values.json` 旁边的 `sightings.log` | 值和上下文的掩码，每行一个 JSON 对象。升级会保留旧行 | 行的内容可能改变 |
| `HOLDBACK_STATE_DIR` 里的 `secret-<port>` | 该端口上 `holdback serve` 的密钥，每次启动都换新，`holdback` 命令和钩子模式发请求时都要带上 | 可能改变 |
| `HOLDBACK_STATE_DIR` 里的 `watch-<port>.html` | 打开该端口上 `holdback watch` 链接的页面 | 可能改变 |
| `HOLDBACK_STATE_DIR` 里的 `workbench.json` | 你在页面上忽略了什么、上次查看各会话的时间，以及正在盯的数字 | 可能改变 |
| `HOLDBACK_STATE_DIR` 里的 `next/` | 工作台发给各会话的消息，只有你能读 | 可能改变 |

每个 1.x 版本都能读取 0.6.1 及之后任何版本写下的 `values.json` 和 `lists.json`，并保留其中的条目；例外是 0.7.0
之前的版本从代理请求里保存的值，0.7.0 或更新的版本第一次启动时会删除它们。改变这两个文件格式的版本会在更新日志
里写明，并说明升级后哪些已保存的条目还能还原。较早的版本不一定能读取较新版本写下的文件。

### 代理路由

客户端通过 `http://127.0.0.1:<端口>/<上游名>/` 加上服务商原来的路径访问代理。1.x 保留上游名 `anthropic`、
`openai`、`deepseek` 和 `deepseek-anthropic`，保留 `HOLDBACK_UPSTREAMS` 的写法，也保留下表中会脱敏的路径。
次版本可以增加会脱敏的路径。

| 协议 | 会脱敏的 `POST` 路径结尾 |
| --- | --- |
| Anthropic Messages | `/messages`、`/messages/count_tokens` |
| OpenAI Chat Completions | `/chat/completions` |
| OpenAI Responses | `/responses` |

holdback 原样转发三种不带请求体的请求，包括路径以 `/models` 或 `/models/<id>` 结尾的 `GET`，
以及 Claude Code 启动时发送的 `HEAD /api/hello`。代理在本地处理预检请求。WebSocket 升级返回 426，未知上游名返回 404。对已知上游，不支持的方法或路径，以及在无请求体路由上携带请求体的请求，均返回 400，报错写明方法和路径，路径里的 ID 显示为 `*`。纠正清单无法读取时，原本允许的请求返回 502。这些被拒绝的请求都不会发给上游。`holdback status` 会按路径统计转发和拒绝的请求。次版本可以
调整这个列表。

`/_holdback/` 下的路由服务于 `holdback` 命令和状态页，可能在次版本中改变：请改用对应的命令。

### 次版本中可以改变的内容

- 检测模型和规则：次版本可能替换早先版本保留的值，也可能保留早先版本替换的值。
- 状态页，以及工作台页面和它的 `/api/` 路由。
- `--json` 输出中新增的字段。
- 安全修复需要时，holdback 还原或拒绝的内容。更新日志会写明这项改动。
