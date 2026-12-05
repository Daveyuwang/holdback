# holdback 使用指南

[项目首页](../README.zh-CN.md) · [English](usage.md)

[安装与配置](#安装与配置) · [Claude Code](#claude-code) · [Codex](#codex) · [OpenCode](#opencode) · [DeepSeek Harness](#deepseek-harnessdsh) · [会话审查](#会话审查) · [处理规则](#处理规则) · [已知局限](#已知局限)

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

### 关闭 holdback

`holdback init --undo` 会撤掉 `holdback init` 给每个已安装客户端写入的配置，然后卸载后台服务。加 `--harness NAME` 只关闭一个客户端，后台服务留给其他客户端继续用；加 `--dry-run` 先预览改动。你自己设置的值（例如自定义网关地址）会保留。用 `holdback run` 启动的会话不改配置，不需要撤销；会话审查也没有需要关闭的东西。

`sh install.sh --uninstall` 会先运行 `holdback init --undo` 和 `holdback service uninstall`，再删除可执行文件。用 Homebrew 安装的，要在 `brew uninstall holdback` 之前运行 `holdback init --undo`：客户端如果还指向代理，就连不上模型；Claude Code 插件开着 hook 模式时，找不到 `holdback` 命令就会拒绝工具调用。

### 从源码安装

需要 Rust 1.88 或更高版本。

```bash
cargo install --git https://github.com/Daveyuwang/holdback holdback
```

### 检测模型

首次使用隐私检测时会把 holdback 的检测模型下载到 `~/.cache/holdback`。它有 2870 万参数，由 OpenAI 的 [Privacy Filter](https://github.com/openai/privacy-filter) 蒸馏而来，约 115 MB，Apache-2.0 协议，详见[模型卡](https://huggingface.co/limbo23/holdback-student)。holdback 会用固定的 SHA-256 核对每个文件，对不上的不保留。设置 `HF_ENDPOINT` 可以改从 Hugging Face 镜像下载；机器不能联网时，把模型文件自己放进一个文件夹，再用 `HOLDBACK_STUDENT_DIR` 指向它。

holdback 用自己的代码运行模型，权重文件直接映射进内存，不再复制一份；映射进来的模型文件算作文件缓存，系统需要时可以收回。代理启动后不到 0.05 秒就能响应，空闲时占用约 40 MB 内存，处理过长文本后约 120 MB，900 个字符的请求多花约 15 毫秒（`bench/speed.py`）。macOS 上的矩阵运算交给苹果的 Accelerate 库，其他系统用一个可移植的 Rust 库。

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

再装上插件。会话开始时插件会自动拉起代理，会话没走代理时会提醒你，另外提供 `/holdback:status` 命令：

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

钩子模式下，工具返回的内容（文件、命令输出、搜索结果）先替换掉隐私值，模型才能看到。模型写出的文件和命令
交给工具之前，真实值会放回去；显示给你的回复里也是真实值。会把输入转交给模型的工具保留占位符：子代理的提示词
（`Agent`）、发给其他代理的消息、工作流、技能、任务和待办、网页搜索和抓取，以及定时或远程触发的提示词。子代理
和父会话一样使用占位符，它自己的工具调用拿到的是真实值。

钩子模式覆盖的范围比代理小：

- 系统提示词、你的指令文件和普通输入内容原样发出，其中包括路径里的用户名和账号邮箱。`UserPromptSubmit` 钩子会拦截包含高置信度密钥（如 API 密钥或连接串密码）的提示词，但 Claude Code 可能在钩子返回之前就用一条后台请求把提示词发出去。在 Claude Code 2.1.311 上，无界面的 `claude -p` 会话和桌面应用入口（`CLAUDE_CODE_ENTRYPOINT=claude-desktop`）都出现了这种情况。所以钩子模式下手动输入的密钥不能可靠拦截：请把密钥放进文件（工具读取时钩子模式会替换），或者改用代理模式。
- 工具调用失败时，报错输出原样发出。Claude Code 不允许钩子改这部分。这类输出里有隐私值时，holdback 会提示你。
- holdback 会把占位符、真实值和按会话记录的时间戳存到 `~/.local/state/holdback/values.json`，只有你本人能读。占位符留在对话里，本地进程停掉之后恢复会话还要用到；已知值的扩散按会话隔离，旧条目只用于还原，不会扩散到无关项目。可以用 `holdback prune` 清理已退役或过期条目，或用 `holdback reset --force` 清空。代理模式不存任何东西。
- MCP 工具拿到的是真实值，因为它们大多在对话之外执行操作。其中有些会把输入交给模型：在 Claude 桌面应用里，启动其他会话或给其他会话发消息的工具，会把带着真实值的提示词作为那个会话的第一条消息发给服务商。
- `holdback` 命令没装、版本太旧或者起不来时，工具调用会被拒绝，修好之后才恢复。

`bench/check_hooks.py` 会记录钩子模式会话发出的每个请求。用 Claude Code 2.1.311 搭配 Haiku 5.5 和 Sonnet 5.5（Sonnet 也跑了 `--desktop`）跑下来，工具循环、子代理和恢复会话的请求里都没有预埋值，智能体和它的子代理写出的文件里是真实值。`UserPromptSubmit` 拦下了带密钥的提示词，但每次运行里都已有一条后台请求先把它发给了服务商。

## Codex

```bash
holdback init --harness codex
```

这条命令会在 `~/.codex/config.toml`（权限 `0600`）写入 `[model_providers.holdback]`（`wire_api = "responses"`）并设置 `model_provider = "holdback"`，同时安装后台服务保持 `holdback serve` 运行。Codex 只从 `OPENAI_API_KEY` 读取这个 provider 的密钥，所以没有设置这个变量时，`init` 不改 Codex，保留它自己的登录方式，并报告为 `manual`；已经接入代理却缺少密钥的 Codex，`holdback doctor` 会报出来。如果只想临时跑一次、不改 `config.toml`：

```bash
holdback run codex
```

自定义 `model_providers` 走 API 密钥认证（`OPENAI_API_KEY` 或 `HOLDBACK_KEY_ENV`）；ChatGPT OAuth 订阅登录不走自定义 `model_providers`，且 Codex 的 hook 不支持改写工具返回内容（无 `updatedToolOutput`）。`bench/check_agents.py` 在兼容 Responses 接口的上游（百炼/Qwen）上验证过 Codex，`bench/check_harnesses.py` 对本机 Codex 二进制在本地 mock Responses 服务上验证了 `holdback init` 和 `holdback run codex` 端到端零泄漏与流式还原。换用别的兼容 Responses 接口的服务商，要给它起个名字，再说明密钥放在哪个环境变量里：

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

| 上游名 | 转发到 |
| --- | --- |
| `anthropic` | `https://api.anthropic.com` |
| `openai` | `https://api.openai.com` |
| `deepseek` | `https://api.deepseek.com` |
| `deepseek-anthropic` | `https://api.deepseek.com/anthropic` |

用 `HOLDBACK_UPSTREAMS="name=https://host/base,other=http://127.0.0.1:8080"` 可以添加上游。你的 API 密钥会原样传给上游。

## 会话审查

在有 Claude Code、Codex 或 OpenCode 本地记录的 Git 仓库里运行：

```bash
holdback audit
holdback watch
```

`audit` 在终端列出文件改动、运行过的检查，以及与执行记录不符的会话总结。`watch` 在浏览器中打开本地工作台（默认端口 8788）。两者都可以用 `--repo DIR` 指定仓库，或用 `--session PATH` 指定会话。审查已有会话无需配置隐私代理。

在仓库根目录的 `.holdback.toml` 中可以指定测试脚本、静态检查和覆盖率文件：

```toml
[oversight]
test_runners = ["scripts/verify_all.sh", "make check"]
lint_runners = ["make lint"]
coverage_paths = ["coverage/lcov.info"]
```

工作台会自动查找 LCOV、coverage.py JSON、LLVM JSON 和 Go coverprofile 格式的覆盖率文件，并跳过比源码改动更早的自动发现结果。也可以用 `holdback audit --coverage coverage/lcov.info` 读取已有的覆盖率文件。工作台会标出报告中未被测试执行的变更行。示例仓库中，审查者可以锁定已经核对过的测试文件，并导出给下一轮会话的指令：

```bash
holdback lock tests/billing_test.rs
holdback steer --reject "Re-run unit tests after editing discount.rs"
```

锁定会记录文件的哈希值。文件之后若有改动，下一次审查能发现。工作台里也有这两个操作的按钮：变更文件分组上的 `Lock` 和 `Copy instructions`。[工作台设计与评估](report-oversight.md)

## 处理规则

- **替换**：人名、邮箱、电话、地址、账号和卡号、出生日期、密码、API 密钥和令牌，以及文件路径和 `ls -l` 列表里的用户名。URL 和连接串里只替换密码、令牌或密钥那一段。
- **保留**：主机、端口、路径、日期、版本号、UUID、提交哈希、内网 IP、云服务区域、工单号和订单号，以及单独出现的数字，比如计数和进程号。agent 需要这些信息，它们也不指向具体的人。
- **占位符和提示缓存前缀稳定**：代理运行期间，同一个值始终对应同一个占位符，且每个会话重发的历史轮次会复用之前发出的脱敏结果，即使后一轮学到了新值也不会改写前面的消息，云端的提示缓存照常生效。已知值的扩散按对话（代理模式）或 `session_id`（钩子模式）隔离。
- **一行系统提示**：告诉模型占位符代表真实值，要原样使用。有的模型仍会去掉方括号（写成 `PRIVATE_PERSON_1`），holdback 也会还原这种写法。
- **出错即拦截**：holdback 脱敏失败时，请求不会发出去。
- **thinking 块原样放行**：服务商会对它签名，改动后请求会被拒。

`holdback status` 和 `http://127.0.0.1:8787/_holdback` 页面会显示每类信息替换了多少次。请在浏览器地址栏输入这个地址：holdback 不接受来自其他网站页面的请求，链接也一样。原始值只存在内存里，这两处都不会显示。钩子模式是例外，它会把这些值存到文件里。

`holdback review` 会列出每个被替换的值、它的占位符、替换次数和第一次出现时的上下文，方便找出不该替换的值。
它在终端里打印的是真实值，不要把输出贴给模型或写进日志。`holdback review --masked` 只打印每个值的形状
（`Aaaaa Aaaaaaa`、`aaaa@aaaaa.aaa`），可以放心分享。

想纠正 holdback，用 `holdback keep VALUE` 保留某个值，用 `holdback replace VALUE` 替换整个值，
即使模型只认出了人名或短语的一部分。两者都在下一个请求生效，记录在 `~/.config/holdback/lists.json`。
清理钩子模式保存的映射表可以用 `holdback prune [--retired] [--older-than DAYS] [--dry-run]` 或 `holdback reset --force`。

遇到误替换或漏掉的值，欢迎[提 issue](https://github.com/Daveyuwang/holdback/issues/new/choose)，附上 `holdback review --masked` 的输出；
钩子模式下附上 `~/.local/state/holdback/sightings.log` 里对应的几行，里面同样只有形状。如果是 holdback 检测到了却仍然发出去的值，
那是安全问题，请按 [SECURITY.md](../SECURITY.md) 私下报告。

## 已知局限

- 在蒸馏 `v3` 模型没有训练过的两个个人信息公开数据集上，holdback 漏掉 0.7%（PrivacyBench，都是人名）和 5.3%（ai4privacy 英文部分，大多是城市、用户名、出生日期、门牌号和邮编）的标注值。
- 在法语、德语、意大利语、西班牙语和荷兰语文本上，蒸馏 `v3` 模型漏掉 5.3% 到 8.1% 的标注值，在德、西、意、荷 4 门语言上超过 0.9 GB 的 Privacy Filter（法语上 Privacy Filter 仍略低：3.9% 对 5.3%；每种语言取 ai4privacy 的 100 行，见 `distill/heldout.py`）。韩文、阿拉伯文、印地文等其他文字还没有测过。
- 在中文文本里，蒸馏 `v3` 模型有时会把普通词当成人名：在新闻文本上误替换了 1.1% 的其他字符（Privacy Filter 是 0.6%），开发者请求上为 0.3%（`distill/heldout.py`）。在 MSRA 无分隔符连续姓名串上，更锐利的边界比 `v2` 漏检更多（总漏检 14.1% 对 8.7%，非连写姓名从 8.6% 降至 7.5%）。
- 在 `authors` 列表里，蒸馏模型不替换单独的名或单个词的用户名：`bench/dev_eval.py --authors` 的 14 个名字里有 2 个。
- [CredData](https://github.com/Samsung/CredData) 收集的是源码文件里的密钥，holdback 在上面漏掉 30%。其中一半以上是 UUID，holdback 有意保留它们，因为 agent 要拿 UUID 当标识符用。
- 长文本第一次发送时最慢，在 Apple 芯片的 Mac 上，一个 4.8 万字符的源码文件要多花约 0.43 秒。之后的请求会复用这次的结果，和之前只差一点的文件只需要处理变动部分（13 KB 约 25 毫秒）；大段内联 base64 媒体数据会在送进检测模型前跳过（100 KB data URI 附带一个邮箱约 53 毫秒）。
- 公众人物的名字有时会被替换。
- 文本层面的脱敏看不到 agent 自己编码过的数据。测试中有一个模型用 `od` 打印文件，绕开占位符读到了密码。系统提示现在禁止这样做，holdback 本身还没有强制手段。
- 模型在哪里写出占位符，holdback 就在哪里还原，不检查命令会把值发到哪里。测试中在 README 里埋了一条指令，让 agent 把密钥发给外部服务器，agent 每次都拒绝了。
- 模型看不到的值，它也没法推理。数 `.edu` 邮箱的个数、按出生日期算年龄，这类任务注定失败。
- 图片、PDF 等二进制内容不经脱敏直接放行。
- 在 Claude 桌面应用里启动的会话走不了代理。桌面应用会把自己的 API 地址传给 Claude Code，settings 里的
  `ANTHROPIC_BASE_URL` 随即失效（在 Claude Code 2.1.325 上验证）。在桌面应用里请用[钩子模式](#钩子模式给桌面应用用)，
  或者改从终端启动 Claude Code。
