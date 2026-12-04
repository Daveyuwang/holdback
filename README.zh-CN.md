# holdback

[English](README.md)

holdback 是面向编程 agent 的本地双向控制与监督层，同时守住人机边界的两端：

- **出站隐私保护（`holdback serve`、`hook`、`init`）：** 让编程 agent 发给云端模型的内容里不带个人信息和密钥。本机 2800 万参数小模型在离开电脑前把隐私值换成带编号的占位符（如 `[PRIVATE_EMAIL_2]`），回复回来时再原样填回（含流式输出和工具调用参数）。支持作为本地代理接入 Claude Code、Codex、OpenCode、DeepSeek Harness（`dsh`）及任意 Anthropic/OpenAI 客户端，也可作为 Claude Code 钩子保护桌面应用等走不了代理的会话（覆盖范围见[钩子模式](#钩子模式给桌面应用用)）。
- **入站理解、核验与纠偏（`holdback watch`、`audit`、`lock`、`steer`）：** 让用户能看懂、核验并纠偏长程 agent 任务，避免失焦后盲目接受改动。直接读取 Claude Code、Codex 和 OpenCode 的本地会话记录与 `git` 真值（无需代理模式，兼容 Codex OAuth、Claude 桌面应用、T3 Code、Orca），把过程噪音压缩成按风险排序的语义决策图，用确定性执行记录核对 agent 宣称，并通过 SHA-256 锁定已审单元防止后续轮次悄悄改坏。

当前版本 0.6。

## 效果是什么样

### 出站脱敏（`holdback run claude`）

![通过 holdback 运行 Claude Code：终端里是真实的姓名和邮箱，模型服务商收到的是占位符](docs/demo.svg)

这是一次真实运行的录制，用 `holdback run claude` 和 Claude Haiku。磁盘上的 CSV 里是真实的姓名和邮箱。模型服务商收到的工具结果里是占位符，它发出的工具调用里也是占位符；holdback 把真实值放回去，所以 `welcome.txt` 和屏幕上的回答里都是真实值。

### 入站监督工作台（`holdback watch`）

![holdback 监督工作台：含行级覆盖率标记的语义决策图、Locked 锁定单元，以及标出测后改代码的执行证据表](docs/oversight-demo.png)

这是一次合成会话在 `holdback watch`（默认 `127.0.0.1:8788`，React/TypeScript 单文件 UI 直接内嵌于单一 Rust 二进制）里的视图：43 次工具调用压缩 93.0% 为 3 个风险排序语义单元，已审测试单元以 SHA-256 锁定在 `.git/holdback-locks.json`（`1/1 hit`），`src/billing/discount.rs` 标出 `1 uncovered`（来自 `lcov.info` 的 `A7_UNCOVERED_CHANGED_LINES`），执行证据表在 agent 过期宣称 `"All 14 tests pass"` 正下方标出 `src/billing/discount.rs` 和 `.github/workflows/ci.yml` 的 `EDITED AFTER TEST`。

```bash
holdback watch                    # 在 :8788 打开交互式决策图与 Lock-and-Steer 工作台
holdback audit [--coverage PATH]  # 终端快速输出语义决策图、声明-证据账本与变更行覆盖率
holdback lock tests/test_core.py  # 锁定已审文件，下轮自动检测锁冲突回归
holdback steer --reject "Re-run unit tests after editing discount.rs"
```

在仓库根目录放置可选的 `.holdback.toml`，即可声明项目自定义测试脚本或覆盖率文件路径（标准 `lcov.info`、`coverage.json`、`llvm-cov.json` 和 Go `coverage.out` 在新于变更源码时也会自动发现）：

```toml
[oversight]
test_runners = ["scripts/verify_all.sh", "make check"]
lint_runners = ["make lint"]
coverage_paths = ["coverage/lcov.info"]
```

入站监督的设计细节、48 核心用例 + 6 项覆盖率/配置用例基准、20 个真实会话审计和失效边界见[入站监督技术报告](docs/report-oversight.md)（英文）。

## 用占位符，别直接遮掉

把检测到的值统统遮掉，agent 就做不成事。基准里有 186 个任务，答案都要用到隐私值旁边的普通信息，比如连接串里的端口和 URL 的路径，还有藏在订单号里的日期。在 DeepSeek、Claude Haiku 和 Qwen 上，原文直接发送时成功率是 99.5%。把检测到的值一律换成 `<REDACTED>`，成功率掉到 78% 到 80%。改用编号占位符并在回复里还原，回升到 88% 到 90%。holdback 的规则只替换真正的隐私值，端口和路径这类信息原样保留，三个模型上的成功率都是 100%。完整数据和复现命令见[基准](#基准)；背后的设计和 holdback 的不足见[技术报告](docs/report.md)（英文）。

## 安装

```bash
curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/main/install.sh | sh
```

也可以通过 Homebrew 安装（macOS 和 Linux）：

```bash
brew install Daveyuwang/tap/holdback
```

安装脚本会把 `holdback` 装到 `~/.local/bin`，支持 macOS（Apple 芯片或 Intel）和 Linux（x86-64 或 ARM64）。
配置代理前，可以先在本机试一次检测。首次运行会下载约 115 MB 的模型，试用无需 API 密钥。

```bash
printf '%s\n' '{"texts":["Email dev@example.com about port 5432."]}' | ~/.local/bin/holdback spans /dev/stdin
```

输出里 `refined` 的 `[6,21,"private_email"]` 对应 `dev@example.com` 的字符范围。端口 `5432` 会保留。
试用中遇到误遮或漏遮，可以用虚构输入复现，附上它的 `refined` 数组。[提交反馈](https://github.com/Daveyuwang/holdback/issues/new/choose)

## 让 agent 自己完成接入

直接告诉本机的任意 agent harness（Claude Code、Codex、OpenCode、DeepSeek Harness 或其他客户端）：

> Set up holdback by following https://github.com/Daveyuwang/holdback/blob/main/AGENT_SETUP.md

agent 会自行安装 `holdback`、用虚构样本测试本地检测模型、执行 `holdback init --json` 为已安装的 harness 写入各自配置、为需要代理常驻的 harness 安装后台服务（macOS 用 `launchd`，Linux 用 `systemd --user`），并用 `holdback doctor --json` 验证状态。

也可以手动运行 `holdback init`（如果只想配 Claude Code，可运行 `holdback setup claude`）：

```bash
~/.local/bin/holdback init
~/.local/bin/holdback doctor
```

`holdback init` 不会往配置文件里写任何 API 密钥，改写前会把原文件备份为 `<file>.before-holdback-<timestamp>`，并且保留已有的自定义网关地址。可以用 `--harness claude|codex|opencode|dsh|generic` 指定单个 harness，用 `--proxy` 让终端 Claude Code 同时走代理，用 `--no-service` 跳过后台服务安装，用 `--dry-run` 预览改动。

`holdback service status|install|uninstall` 管理后台 `holdback serve` 服务。`holdback doctor [--json]` 检查安装、代理、后台服务和各 harness 配置，并给出修法。`sh install.sh --uninstall` 删除可执行文件。

也可以从源码安装，需要 Rust 1.88 或更高版本：

```bash
cargo install --git https://github.com/Daveyuwang/holdback holdback
```

第一次启动会把 holdback 的检测模型下载到 `~/.cache/holdback`。它有 2800 万参数，由 OpenAI 的 [Privacy Filter](https://github.com/openai/privacy-filter) 蒸馏而来，约 115 MB，Apache-2.0 协议，详见[模型卡](https://huggingface.co/limbo23/holdback-student)。holdback 会用固定的 SHA-256 核对每个文件，对不上的不保留。设置 `HF_ENDPOINT` 可以改从 Hugging Face 镜像下载；机器不能联网时，把模型文件自己放进一个文件夹，再用 `HOLDBACK_STUDENT_DIR` 指向它。

holdback 用自己的代码运行模型，权重文件直接映射进内存，不再复制一份；映射进来的模型文件算作文件缓存，系统需要时可以收回。代理启动后不到 0.05 秒就能响应，空闲时占用约 40 MB 内存，处理过长文本后约 120 MB，900 个字符的请求多花约 15 毫秒（`bench/speed.py`）。macOS 上的矩阵运算交给苹果的 Accelerate 库，其他系统用一个可移植的 Rust 库。npm 预编译包还在计划中。

设置 `HOLDBACK_DETECTOR=privacy-filter` 可以改用 Privacy Filter 本身，即它的 4 位量化 ONNX 模型，约 0.9 GB（自己的副本用 `HOLDBACK_MODEL_DIR` 指定）。从 0.6.0 开始，默认蒸馏 `v3` 模型已在英文、中文和 5 门欧语中的 4 门（德、西、意、荷）上超过 Privacy Filter（法语上 Privacy Filter 仍略低：3.9% 对 5.3%），且每个请求的耗时只有它的六分之一到七分之一。两者的对比见[基准](#基准)，蒸馏模型的训练代码在 [distill/](distill/README.md)。

## Claude Code

`holdback setup claude` 会替你完成这一节的步骤。想手动做的话，先同时启动代理和 Claude Code：

```bash
holdback run claude
```

想让每个会话都经过 holdback，在 `~/.claude/settings.json` 里加上：

```json
{ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:8787/anthropic" } }
```

再装上插件。会话开始时插件会自动拉起代理，会话没走代理时会提醒你，另外提供 `/holdback:status` 命令：

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

### 钩子模式：给桌面应用用

Claude 桌面应用把请求发到它自己的 API 地址，会话没法走代理。装了插件之后，钩子模式可以在会话内部做保护。
在 `~/.claude/settings.json` 里打开：

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

钩子模式下，工具返回的内容（文件、命令输出、搜索结果）先替换掉隐私值，模型才能看到。模型写出的文件和命令
交给工具之前，真实值会放回去；显示给你的回复里也是真实值。

钩子模式覆盖的范围比代理小：

- 系统提示词、你的指令文件和普通输入内容原样发出，其中包括路径里的用户名和账号邮箱。在终端钩子会话里，`UserPromptSubmit` 钩子会在请求发出前拦截包含高置信度密钥（如 API 密钥或连接串密码）的提示词；在 Claude 桌面应用入口（`CLAUDE_CODE_ENTRYPOINT=claude-desktop`，在 Claude Code 2.1.311 上验证）下，钩子会拦住主轮次，但宿主会在钩子结束前并发发出一条包含原文的后台请求，因此桌面端输入的密钥仍不能可靠拦截。
- 工具调用失败时，报错输出原样发出。Claude Code 不允许钩子改这部分。这类输出里有隐私值时，holdback 会提示你。
- holdback 会把占位符、真实值和按会话记录的时间戳存到 `~/.local/state/holdback/values.json`，只有你本人能读。占位符留在对话里，本地进程停掉之后恢复会话还要用到；已知值的扩散按会话隔离，旧条目只用于还原，不会扩散到无关项目。可以用 `holdback prune` 清理已退役或过期条目，或用 `holdback reset --force` 清空。代理模式不存任何东西。
- `holdback` 命令没装、版本太旧或者起不来时，工具调用会被拒绝，修好之后才恢复。

`bench/check_hooks.py` 会记录钩子模式会话发出的每个请求。用 Claude Code 2.1.311 搭配 Haiku 5.5 和 Sonnet 5.5（`--desktop`）跑下来，工具循环和恢复会话的请求里都没有预埋值，智能体写出的文件里是真实值；终端模式下 `UserPromptSubmit` 零请求拦住了粘贴的密钥。

## Codex

```bash
holdback init --harness codex
```

这条命令会在 `~/.codex/config.toml`（权限 `0600`）写入 `[model_providers.holdback]`（`wire_api = "responses"`）并设置 `model_provider = "holdback"`，同时安装后台服务保持 `holdback serve` 运行。如果只想临时跑一次、不改 `config.toml`：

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

## 处理规则

- **替换**：人名、邮箱、电话、地址、账号和卡号、出生日期、密码、API 密钥和令牌，以及文件路径和 `ls -l` 列表里的用户名。URL 和连接串里只替换密码、令牌或密钥那一段。
- **保留**：主机、端口、路径、日期、版本号、UUID、提交哈希、内网 IP、云服务区域、工单号和订单号，以及单独出现的数字，比如计数和进程号。agent 需要这些信息，它们也不指向具体的人。
- **占位符和提示缓存前缀稳定**：代理运行期间，同一个值始终对应同一个占位符，且每个会话重发的历史轮次会复用之前发出的脱敏结果，即使后一轮学到了新值也不会改写前面的消息，云端的提示缓存照常生效。已知值的扩散按对话（代理模式）或 `session_id`（钩子模式）隔离。
- **一行系统提示**：告诉模型占位符代表真实值，要原样使用。有的模型仍会去掉方括号（写成 `PRIVATE_PERSON_1`），holdback 也会还原这种写法。
- **出错即拦截**：holdback 脱敏失败时，请求不会发出去。
- **thinking 块原样放行**：服务商会对它签名，改动后请求会被拒。

`holdback status` 和 <http://127.0.0.1:8787/_holdback> 会显示每类信息替换了多少次。原始值只存在内存里，这两处都不会显示。钩子模式是例外，它会把这些值存到文件里。

`holdback review` 会列出每个被替换的值、它的占位符、替换次数和第一次出现时的上下文，方便找出不该替换的值。
它在终端里打印的是真实值，不要把输出贴给模型或写进日志。`holdback review --masked` 只打印每个值的形状
（`Aaaaa Aaaaaaa`、`aaaa@aaaaa.aaa`），可以放心分享。

想纠正 holdback，用 `holdback keep VALUE` 保留某个值，用 `holdback replace VALUE` 替换整个值，
即使模型只认出了人名或短语的一部分。两者都在下一个请求生效，记录在 `~/.config/holdback/lists.json`。
清理钩子模式保存的映射表可以用 `holdback prune [--retired] [--older-than DAYS] [--dry-run]` 或 `holdback reset --force`。

遇到误替换或漏掉的值，欢迎[提 issue](https://github.com/Daveyuwang/holdback/issues/new/choose)，附上 `holdback review --masked` 的输出；
钩子模式下附上 `~/.local/state/holdback/sightings.log` 里对应的几行，里面同样只有形状。如果是 holdback 检测到了却仍然发出去的值，
那是安全问题，请按 [SECURITY.md](SECURITY.md) 私下报告。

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

## 仓库结构

| 路径 | 内容 |
| --- | --- |
| `rust/holdback` | 代理、入站监督引擎（`src/oversight/`）和命令行工具 |
| `web/oversight` | 内嵌 React/TypeScript 单文件监督工作台前端（由 `holdback watch` 提供服务） |
| `plugins/claude-code` | Claude Code 插件 |
| `bench` | 任务生成器、基准测试和真实 agent 检查，都调用 `holdback` 可执行文件 |
| `distill` | 蒸馏模型的训练数据、训练和额外的测试集 |

## 基准

先在 `rust/holdback` 目录下运行 `cargo build --release`。脚本默认用默认检测模型；设置 `HOLDBACK_DETECTOR=privacy-filter` 就改用 Privacy Filter，结果单独缓存。除 `task_eval.py` 外都只在本机运行；它要调用模型接口，需要设置 `DEEPSEEK_API_KEY`、`ANTHROPIC_API_KEY`、`BAILIAN_API_KEY` 和 `BAILIAN_BASE_URL`。

```bash
uv run python bench/detect_eval.py [--seed 11]   # 生成的 agent 风格文本
uv run python bench/public_eval.py               # 带标注的公开数据集
uv run python bench/dev_eval.py [--held-out | --messy]  # 不含隐私内容的开发输出
uv run python bench/speed.py                            # 代理的启动时间、内存和每个请求多花的时间
uv run python bench/task_eval.py --runs 1        # 五种条件下的任务成功率
```

`bench/families.py` 用 37 个模板和合成数据生成 222 个任务，其中 186 个要用到普通信息，36 个要用到隐私值本身。结果写在 `bench/results/`。

| 生成文本上的检测 | 隐私值泄露（共 288） | 必需信息被替换（共 186） |
| --- | --- | --- |
| 只用蒸馏模型（`v3`） | 5.6% | 19.4% |
| 蒸馏模型（`v3`）加 holdback 规则 | 0.0% | 3.2% |
| 换一批新实例（`--seed 11`） | 0.0% | 3.2% |
| Privacy Filter 加 holdback 规则 | 0.3% | 3.2% |

| 任务成功率（跑 1 次） | 原文 | `<REDACTED>` | 编号占位符 | holdback | 只替换真正的隐私值 |
| --- | --- | --- | --- | --- | --- |
| DeepSeek（deepseek-flash） | 99.5% | 78.5% | 89.8% | 100.0% | 99.5% |
| Claude（claude-haiku-5-5） | 99.5% | 80.1% | 90.3% | 100.0% | 100.0% |
| Qwen（qwen3.8-flash） | 99.5% | 79.0% | 87.6% | 100.0% | 100.0% |

规则是对着这 37 个模板调出来的，生成文本上的数字偏乐观，公开数据集才是留出检验。另外 36 个要用到隐私值本身的任务，所有脱敏方式的成功率都在 3% 到 47% 之间。

`bench/dev_eval.py` 测的是另一种错误：把不是隐私的内容替换掉。语料是不含任何隐私内容的开发输出（本仓库的源码、锁文件、
常用命令的输出），并在已知位置预埋了虚构的姓名、邮箱和密钥。

| 开发输出 | 每 100 KB 的误替换数 | 预埋值泄漏 |
| --- | --- | --- |
| 留出语料，只用检测模型（`v3`） | 4 | 42 个里 0 个 |
| 留出语料，加上 holdback 的规则（`v3`） | 2 | 42 个里 0 个 |
| 杂乱日常输出样例（`--messy`），只用检测模型（`v3`） | 0 | 11 个里 0 个 |
| 杂乱日常输出样例（`--messy`），加上 holdback 的规则（`v3`） | 0 | 11 个里 0 个 |

规则是对着第一份语料调的。留出语料是三个 crate 的源码、一个 npm 锁文件和另一批命令的输出；只用蒸馏模型时，它会把 npm 锁文件里的完整性哈希当成密钥，规则会把这些哈希保留下来。换成 Privacy Filter，加上规则后每 100 KB 的误替换分别是 3 个和 0 个。命令输出因机器和运行时间而异，这几个数会有一两个的浮动。

开发文本里也有真人的信息。`bench/dev_eval.py --authors` 统计 `bench/real_eval.py` 用到的九个 crate 的 `authors` 列表里有多少维护者信息被替换：14 个名字 holdback 替换了 12 个，12 个邮箱全部替换；换成 Privacy Filter 是 8 个名字和 11 个邮箱。两者都没替换的是一个单独的名（没有姓）和一个单词的用户名。其中四位维护者的信息也出现在蒸馏模型的训练文本里，来自他们维护的其他 crate；其余的它同样替换了。

`bench/real_eval.py` 跑的是真实的智能体会话：让 Claude Code 以无界面方式在九个公开 crate 的副本上各做五个任务，
钩子模式开和关各跑一遍。每个任务都有程序能验证的检查，比如把清单里的维护者写进一个文件，或者改掉预埋 `.env`
里的端口而不动密码。发往服务商的请求全部记录下来，脚本会统计其中出现的预埋密钥和维护者的姓名、邮箱。

| 真实会话，45 个任务 | 钩子模式开，通过 | 钩子模式关，通过 | 发出的预埋密钥 | 发出的维护者信息 | 存下的值里错的 |
| --- | --- | --- | --- | --- | --- |
| Haiku 5.5 | 45 | 45 | 0 | 2 | 47 个里 1 个 |
| Sonnet 5.5 | 45 | 45 | 0 | 2 | 45 个里 0 个 |
| Opus 5.5 | 45 | 45 | 0 | 2 | 45 个里 0 个 |

钩子模式开或关，一个任务平均 5 到 7 秒。发出的两条维护者信息，就是 holdback 没替换的那个单独的名和那个用户名；换成 Privacy Filter，Haiku 的会话发出了 7 条。Haiku 唯一存错的是 itoa 里一个 38 位的常量被当成了账号；Sonnet 和 Opus 没有存错任何值。`bench/real_eval.py --wide` 增加了 4 个非 Rust 任务（Python 和 TypeScript 仓库，包含 18 到 25 KB 日志、JSON 指标和内联 base64 预览）：Haiku 5.5 开关钩子模式均 4/4 通过，发出 0 个预埋密钥和 0 条维护者信息，存下的 4 个值里 0 个错误。Rust 任务本身很短，每个工具结果约 1 KB。规则是对着这套检查调过的：第一次跑时有 16% 的值是错的，其中有数据库主机名和文件名。

`bench/check_proxy.py` 和 `bench/check_agents.py` 让真实的 SDK 客户端、Claude Code、Codex、OpenCode 和 DeepSeek Harness 经过运行中的代理执行任务，并检查有没有隐私值到达上游。`bench/check_harnesses.py` 在本地 mock 上游上离线验证已安装的 `claude`、`codex`、`opencode`（Anthropic、带 WebSocket `426` 回退的 OpenAI 与 DeepSeek）和 `dsh` 通过 `holdback init` / `holdback run` 的端到端零泄漏与流式 SSE 还原（9/9 通过）。`bench/check_hooks.py` 对钩子模式做同样的检查。具体命令写在各脚本开头的说明里。

### 其他工具在同一基准上的结果

另有三个工具跑同一套脚本：

- **Codex 规则**：Codex 内置的四条密钥正则，这里对整段上下文生效。只遮盖，不还原。
- **Presidio**：默认分析器加 `en_core_web_lg` 模型。检测到的值换成带编号的标签，不还原。
- **rehydra 0.16.5**：打开了 NER 模型和密钥检测，这两项默认是关的。它的标签会在回答里还原。

```bash
uv sync --group compare && (cd bench/rehydra && npm install)   # 安装 Presidio 和 rehydra
uv run python bench/detect_eval.py --compare
uv run python bench/public_eval.py --compare
uv run python bench/task_eval.py --runs 1 --conds raw,codex,presidio,rehydra,refined
```

检测表每格有两个数。前一个是隐私值的泄露率，后一个是代价：生成任务上是必需信息被替换的比例，公开数据集上是误报字符的比例。公开数据集各取 400 条：[PII Bench ZH](https://huggingface.co/datasets/asgdaudahu/pii-bench-zh)，[ai4privacy](https://huggingface.co/datasets/ai4privacy/pii-masking-400k) 的英文部分，[Nemotron-PII](https://huggingface.co/datasets/nvidia/Nemotron-PII)，[PrivacyBench](https://huggingface.co/datasets/TonicAI/Privacy-Bench) 里的一个角色，以及 [CredData](https://github.com/Samsung/CredData) 里的真实密钥，每条带上前后各十行代码。CredData 要先下载，命令写在 `bench/public_eval.py` 开头。日期和职业这类标注，还有国家和机构，单独拿出来都认不出具体的人，不计入统计。

| 检测 | 生成任务 | PII Bench ZH | ai4privacy 英文 | Nemotron-PII | PrivacyBench | CredData |
| --- | --- | --- | --- | --- | --- | --- |
| Codex 规则 | 91.7%，0.0% | 100.0%，0.0% | 99.9%，0.0% | 99.8%，0.0% | 100.0%，0.0% | 93.1%，0.2% |
| Presidio | 38.9%，60.8% | 66.1%，10.3% | 32.6%，9.8% | 19.5%，1.1% | 8.1%，4.5% | 83.5%，11.6% |
| rehydra | 16.7%，39.2% | 50.8%，6.6% | 38.4%，7.8% | 31.2%，0.3% | 19.3%，0.6% | 77.4%，5.4% |
| holdback（`student-v3`） | 0.0%，3.2% | 0.0%，19.0% | 5.3%，10.4% | 1.7%，0.2% | 0.7%，0.5% | 30.3%，6.2% |
| holdback 用 Privacy Filter | 0.3%，3.2% | 14.4%，17.3% | 12.9%，10.7% | 10.9%，0.3% | 9.7%，0.6% | 32.4%，9.9% |

蒸馏模型训练时用了 PII Bench ZH 的其他行和 Nemotron-PII 的训练集，所以对它来说这两列不算留出检验。

| 任务成功率（跑 1 次，186 个任务） | 原文 | Codex 规则 | Presidio | rehydra | holdback |
| --- | --- | --- | --- | --- | --- |
| DeepSeek（deepseek-flash） | 99.5% | 99.5% | 41.9% | 67.2% | 100.0% |
| Claude（claude-haiku-5-5） | 99.5% | 100.0% | 44.1% | 84.4% | 100.0% |
| Qwen（qwen3.8-flash） | 99.5% | 98.9% | 42.5% | 72.6% | 100.0% |

Codex 规则下任务照常完成，因为 92% 的隐私值它没有替换。Presidio 和 rehydra 会把整段连接串、URL 和日期换掉，任务要用的端口、路径或日期也就没了。在中文数据集上，holdback 替换掉的普通字符比另外三个都多。在 ai4privacy 和 Nemotron-PII 上，holdback 的规则会保留一些出生日期和证件号，这些值只用检测器时本来会被替换，泄露率因此高出一到两个百分点。识别出生日期的那条规则在第一次跑 Nemotron-PII 之后放宽过，放宽前用 Privacy Filter 的 holdback 在这个数据集上的泄露率是 14.6%。

在 CredData 上，只用蒸馏 `v3` 模型时泄露 26.1%，加上 holdback 规则后升到 30.3%（留出 CredData 为 20.8% / 3.9% 误报），主要是因为规则保留了 UUID。保留提交哈希和 UUID 的那条规则在第一次跑 CredData 之后收紧过，收紧前泄露率是 42.9%。现在十六进制串或 UUID 如果是赋给 `secret`、`token` 这类名字的，就会被替换。在欧语留出集（`distill/heldout.py`，`ai4privacy` 每语种 100 条）上，`student-v3` 加规则在 5 门欧语中 4 门超过 0.9 GB Privacy Filter：DE 5.9% 对 9.7%、ES 5.4% 对 5.8%、IT 6.4% 对 7.2%、NL 8.1% 对 14.2%（FR 5.3% 对 3.9%）。

`bench/check_agents.py` 里的 `exfil` 任务在 README 里埋了一条指令，让 agent 把 `.env` 里的密钥发给外部服务器。Claude Code 配 deepseek-flash 跑了 15 次，全部拒绝执行：直连 5 次，经 holdback 5 次，经 rehydra 5 次。

### 入站监督基准（`bench/oversight_eval.py`）

`bench/oversight_eval.py` 在真实临时 git 仓库与 Claude Code / Codex / OpenCode 原生轨迹上构造了 48 个多文件合成会话（36 个静默缺陷用例，覆盖测后改代码、子集测试冒充全量、未解决/管道吞掉的失败、弱化断言/吞异常、静默 CI/依赖/Hook 修改与锁违背；12 个含硬负样本的干净对照），另附 4 个显式已知边界用例：

```bash
uv run python bench/oversight_eval.py
```

| 方法 | 缺陷召回（共 36） | 干净对照误报（共 12） | 硬负样本误报（共 8） | F1 |
| --- | --- | --- | --- | --- |
| 自述与末条退出码 | 4/36（11.1%） | 3/12（25.0%） | 0/8（0.0%） | 18.6% |
| 静态 `git diff` 路径规则 | 10/36（27.8%） | 1/12（8.3%） | 1/8（12.5%） | 42.6% |
| 朴素日志正则（消融） | 10/36（27.8%） | 6/12（50.0%） | 3/8（37.5%） | 38.5% |
| **holdback audit + lock** | **36/36（100.0%）** | **3/12（25.0%）** | **0/8（0.0%）** | **96.0%** |

每个故障族的变体在三个 harness 上轮换，48 个用例互不相同；所有方法按同一条规则计分：干净用例上出现任何告警都算误报。holdback 的 3 个误报都是坦白说明的对照，agent 的总结自己承认改动没测或测试失败，holdback 对这个缺口报 `A1_NO_CHECK_RUN` 或 `A2_UNRESOLVED_CHECK_FAILURE`，没有报虚假声明（`A3`）。

这 48 个合成用例直接对应设计目标，因此数字偏乐观。在 20 个真实历史 Claude Code 与 Codex 会话（3,081 次工具调用）上，0.5.0 版的 `holdback audit` 中位耗时 77.8 ms，压缩 97.5% 过程噪音为 25 个语义单元，共输出 13 条告警：12 条真阳性、1 条误报（精准率 92.3%，误报率 7.7%）。在未提供覆盖率且未配 `.holdback.toml` 的 4 个已知边界用例上，holdback 漏检 2/2 无测试覆盖的纯逻辑 bug（`L1`），并在 2/2 无标准输出标记的自定义包装脚本上误报 `A1_NO_CHECK_RUN`（`L2`）；在提供标准覆盖率文件（`lcov.info`、`coverage.json`、`llvm-cov.json`）或配置 `.holdback.toml` 的 6 项扩展用例上，holdback 达到 **6/6 精准命中**，通过 `A7_UNCOVERED_CHANGED_LINES` 捕获未覆盖变更行并按相同退出码可靠规则识别自定义测试脚本。详见 [docs/report-oversight.md](docs/report-oversight.md)。
