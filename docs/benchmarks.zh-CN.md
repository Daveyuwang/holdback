# holdback 基准

[项目首页](../README.zh-CN.md) · [English](benchmarks.md) · [隐私技术报告](report.md) · [审查技术报告](report-oversight.md)

## 复现环境

在仓库根目录执行下列命令。默认检测模型是 `student-v3`，设置 `HOLDBACK_DETECTOR=privacy-filter` 可比较教师模型。两者分别缓存结果。

```bash
cargo build --release --manifest-path rust/holdback/Cargo.toml
```

检测、开发者输出和速度测试在本地运行，公开数据集需要先下载。任务成功率测试会调用模型 API，需要 `DEEPSEEK_API_KEY`、`ANTHROPIC_API_KEY`、`BAILIAN_API_KEY` 和 `BAILIAN_BASE_URL`。

```bash
uv run python bench/detect_eval.py
uv run python bench/detect_eval.py --seed 11
uv run python bench/public_eval.py
uv run python bench/dev_eval.py --held-out
uv run python bench/dev_eval.py --messy
python3 bench/latency.py
uv run python bench/manual/task_eval.py --runs 1
```

## 1.0 候选版之后的回归测试

以下对比以 [`2c34c22`](https://github.com/Daveyuwang/holdback/commit/2c34c22355dcb5eb07e166ef10438820359f8969) 为基线。新规则完整遮住了更多凭据，同时也多替换了一些周边文字。这几组 CredData 样本之前已看过，因此用于检查回归。1.0.0 正式版使用的是 [`70d4d09`](https://github.com/Daveyuwang/holdback/commit/70d4d09e550e809c575b8e33b752636ef5f1aa44) 实测的代码。

| 蒸馏检测器加规则 | 标注数 | 完整替换，改动前 → 改动后 | 部分替换 | 完全未替换 | 标注外替换的字符数 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 保留文件，400 行 | 713 | 462 → 486 | 103 → 98 | 148 → 129 | 11,117 → 11,200，共 283,295 |
| 其中 1.0 研究用过的 40 行 | 73 | 49 → 56 | 7 → 5 | 17 → 12 | 764 → 824，共 19,555 |
| 公开基准，400 行 | 998 | 628 → 641 | 68 → 65 | 302 → 292 | 22,017 → 22,115，共 355,072 |

标注范围内每个字符都被替换才算完整。过去这几组数据的泄露数只统计完全未替换的标注。标注外字符不计空白。在保留文件和公开基准上，单用蒸馏检测器分别漏掉 133 个和 260 个标注，公开基准上加规则后漏掉的仍然更多。单用 Privacy Filter 分别漏掉 88 个和 159 个，加规则后，漏检数分别从 144 个降到 132 个、从 323 个降到 317 个。凭据字段之外的 UUID 通常仍然可见。

生成文本的旧检查只看原文里是否还留着完整的隐私值。部分替换仍可能暴露凭据中的字符，因此新检查还逐次统计每个值的遮挡程度。

| 检测器加规则 | 种子 | 完整替换 | 部分替换 | 完全未替换 | 被遮住的必需值 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 蒸馏检测器 | 7 | 273 | 15 | 0 | 6 / 186 |
| 蒸馏检测器 | 11 | 274 | 14 | 0 | 6 / 186 |
| Privacy Filter | 7 | 281 | 6 | 1 | 6 / 186 |
| Privacy Filter | 11 | 282 | 6 | 0 | 6 / 186 |

在同一批 185 段开发输出中，默认配置的误替换由 80 次增至 82 次，两版都完整替换了 93 个植入值。单独测试杂乱输出时，两版都完整替换了 11 个值中的 9 个，另 2 个只替换了一部分，因此按原口径统计仍是 0 个完全漏检。

**重复出现的凭据。** 先在配置中写入密码，再让它出现在日志行中。关闭已知值匹配时，64 次后续提及中有 59 次完整替换、3 次部分替换、2 次完全漏掉。使用默认设置时，64 次都完整替换。另有 4 个目录刻意与先前的密码同名，同一会话里 4 个目录名都被遮住了，换到另一会话后全部保留。这些合成用例来自 `bare_repeat`、`same_word` 和 `other_session` 三组。

**本地模型生成的编辑。** 使用缓存的 Qwen3.5-2B-MLX-8bit 模型（快照 `e6ffd0033d03`，`mlx-lm` 0.32.2，贪心解码，最多输出 256 个 token）。四项任务分别修改密码旁的端口、凭据旁的路径、两个副本中的一个，以及上一轮展示的端口。每项重复 3 次。直接发送原文和经代理还原都得到 12 个与预期完全一致的文件，模型分别在 12 次和 0 次试验中收到植入的敏感值。使用固定掩码和保留编号占位符但不还原时，正确编辑次数均为 0。编号占位符这一组对同一次生成的调用分别在还原前后评分。写入器必须精确匹配旧行，因此这四项任务只能验证还原机制，无法估计一般任务的成功率。

四个已安装的客户端还通过了 9 条路由检查。上游记录到 3 次断连，9 次检查均收到还原后的回复。模型只接收脱敏后的确认语句并生成回复。OpenCode 2.2.5 和 2.4.5 分别在临时主目录完成了受控的读取、编辑和测试。模型生成编辑内容，测试命令固定。两种存储布局中，审查都读到了 3 次工具调用，且只在测试结束后才认定通过。

保留文件的测试需要按 [`distill/heldout.py`](../distill/heldout.py) 准备好本机检测器和 CredData。在 macOS 上分别用种子 7 和 11 运行贡献实验。两个种子共用相同的 4 个目录对照。可选的模型检查需要 MLX 环境和本地模型快照，使用本机回环地址，无需服务商密钥。

```bash
uv run python bench/public_eval.py --sequence
uv run --group distill python distill/heldout.py "$HOME/.cache/holdback/holdback-student" creddata
python3 bench/contributions.py --offline --seed 7
python3 bench/contributions.py --offline --seed 11
python3 bench/check_install.py "$ARCHIVE"  # 本地 .tar.gz 和配套的 .sha256
python3 bench/manual/local_edit_eval.py --model "$MODEL" --runs 3
python3 bench/check_harnesses.py --model "$MODEL"
python3 bench/check_opencode.py --model "$MODEL"
```

## 隐私检测与任务成功率

`bench/families.py` 用 37 个模板和合成数据生成 222 个任务，其中 186 个要用到普通信息，36 个要用到隐私值本身。结果写在 `bench/results/`。

| 生成文本上的检测 | 仍完整可见的隐私值（共 288） | 必需信息被替换（共 186） |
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

规则是对着这 37 个模板调出来的，生成文本上的数字偏乐观。下文的公开数据集用于检验其他输入。另外 36 个要用到隐私值本身的任务，所有脱敏方式的成功率都在 3% 到 47% 之间。

**植入值的端到端检查。** `cargo test --release no_planted_value_leaves` 不需要服务商。它把 19 个虚构的密钥和个人信息放进三种协议的 33 个字段，包括消息、系统提示、工具参数、工具结果和工具说明，既有纯文本，也有嵌在 JSON 里的。1,254 个请求里，没有任何一个值的连续八个字符到达模拟的服务商；每条流式回复的正文和工具参数都还原出了原值。钩子模式下的 342 份工具输出也做同样的检查。

## 开发者输出

`bench/dev_eval.py` 统计普通内容被误替换的次数。语料是不含任何隐私内容的开发输出（本仓库的源码、锁文件、
常用命令的输出），并在已知位置预埋了虚构的姓名、邮箱和密钥。

| 开发输出 | 每 100 KB 的误替换数 | 完全未替换的预埋值 |
| --- | --- | --- |
| 留出语料，只用检测模型（`v3`） | 6 | 42 个里 0 个 |
| 留出语料，加上 holdback 的规则（`v3`） | 1 | 42 个里 0 个 |
| 同上，换成 1.0.0 的规则 | 3 | 42 个里 0 个 |
| 杂乱日常输出样例（`--messy`），只用检测模型（`v3`） | 0 | 11 个里 0 个 |
| 杂乱日常输出样例（`--messy`），加上 holdback 的规则（`v3`） | 0 | 11 个里 0 个 |

规则是对着第一份语料调的。留出语料包括三个 crate 的源码、一个 npm 锁文件和另一批命令的输出。在留出语料上，蒸馏检测器加规则后完整替换了全部 42 个预埋值。在杂乱输出中，完整替换了 9 个，部分替换了 2 个。换成 Privacy Filter 加规则，两组语料每 100 KB 的误替换分别是 2 处和 0 处。命令输出因机器和运行时间而异。

开发文本里也有真人的信息。`bench/dev_eval.py --authors` 统计 `bench/manual/real_eval.py` 用到的九个 crate 的 `authors` 列表里有多少维护者信息被替换：14 个名字 holdback 替换了 12 个，12 个邮箱全部替换；换成 Privacy Filter 是 8 个名字和 11 个邮箱。两者都没替换的是一个单独的名（没有姓）和一个单词的用户名。其中四位维护者的信息也出现在蒸馏模型的训练文本里，来自他们维护的其他 crate；其余的它同样替换了。

**放行姓名。** 这些误替换大多是姓名，可以在[工作台](zh/privacy.md#放行一部分)里放行。用下面的选项测量放行后的效果：

```bash
uv run python bench/dev_eval.py --held-out --let-through private_person,private_address,private_url,private_date
```

留出语料共 284 KB，误替换从 3 处减到 1 处。预埋的 14 个姓名这时会发给服务商，28 个邮箱和密钥仍然完整替换。holdback 默认把姓名留在本机。

**必须原样保留的文本。** `cargo test --release ordinary_developer_text_stays_unchanged` 让 34 类共 435 段文本经过默认检测器和规则，例如构建输出、锁文件、Kubernetes 清单、堆栈信息和中文文字。每段先单独检查，再放进一个已经存有隐私值的会话里检查，一个字都不能变。同一个文件 `rust/holdback/src/testdata/unchanged.json` 还列出了 11 段目前仍会误替换的文本，并逐条写明原因。

## 代理和钩子的速度

`bench/latency.py` 测量 holdback 让 agent 多花多少时间。一个本机服务代替模型服务商，对每个请求都返回相同的短流。请求直接发给它一次，再经 `holdback serve` 转发一次，表中是两次的差。钩子事件和在 Claude Code 里一样，经过插件自己的脚本，表中是全部等待时间，其中 6 毫秒用来启动脚本和 `holdback hook`。输入取自本仓库的源码和文档，两个版本轮流处理同一份。请求被拒绝或回复有变化都算出错。

Apple M5，默认检测模型，三次运行的中位数：

| 项目 | 1.1.5 | 1.1.6 |
| --- | ---: | ---: |
| 从执行命令到能够响应 | 46.0 毫秒 | 39.4 毫秒 |
| 900 字符的消息 | 7.9 毫秒 | 7.5 毫秒 |
| 同一条消息再发一次 | 0.2 毫秒 | 0.2 毫秒 |
| 13 KB 源码改一行 | 11.3 毫秒 | 10.8 毫秒 |
| 48 KB 新源码 | 403 毫秒 | 309 毫秒 |
| 100 KB 的 data URI 附带一个邮箱 | 58.2 毫秒 | 49.9 毫秒 |
| 带 5 MB 图片的请求 | 被拒绝 | 8.1 毫秒 |
| 1,100 轮的对话，第一次请求 | 7,784 毫秒 | 1,858 毫秒 |
| 它的下一轮 | 365 毫秒 | 20.8 毫秒 |
| 同一请求再发一次 | 354 毫秒 | 6.9 毫秒 |
| 钩子：见过的输出 | 7.0 毫秒 | 7.0 毫秒 |
| 钩子：900 字符的新输出 | 17.5 毫秒 | 17.0 毫秒 |
| 钩子：12 KB 新源码 | 108 毫秒 | 86.6 毫秒 |
| 钩子：12 KB 新中文 | 56.7 毫秒 | 43.1 毫秒 |
| 钩子：改动 60 行的编辑 | 101 毫秒 | 35.1 毫秒 |
| 四个客户端发新消息，每秒请求数 | 198 | 195 |
| 另一个会话每次读 48 KB 时，一条消息的耗时 | 198 毫秒 | 0.6 毫秒 |
| 同上，100 次里有 95 次不超过 | 336 毫秒 | 0.6 毫秒 |
| 那个会话的一轮 | 234 毫秒 | 173 毫秒 |
| 以上全部占用的处理器时间 | 62.7 秒 | 55.8 秒 |
| 第一条消息之后的内存 | 54 MB | 25 MB |
| 全部跑完之后的内存 | 213 MB | 70 MB |

holdback 看过的文本不再花时间，所以一轮只花新文本的时间。1.1.5 在文本超过 4,096 段的对话里做不到这一点，还会拒绝超过 2 MB 的请求。剩下的时间大多用在模型的矩阵运算上，每 254 个 token 的新文本约 5 毫秒。

**替换结果不变。** 在 `detect_eval.py`、`public_eval.py` 和 `dev_eval.py` 的 4,720 段文本上，包括留出集，1.1.5 和 1.1.6 找出的片段完全相同。

**CI 里的测量。** 每次改动都在 Linux 上和上一个发布版一起计时，用的是发布包里的静态程序。任何一项慢到 1.4 倍以上、长文本拖住别的会话，或者内存超过上限，都会报错。在那台 Linux 机器上，同一条消息再发一次，1.1.6 多花 0.5 毫秒，1.1.5 多花 40.8 毫秒：1.1.5 要等客户端确认收到前一段，才发出短回复的最后一段。

更早的版本用同样的方法、不同的输入测过。0.7.0 给 900 字符的消息增加 12.8 毫秒，给 48,000 个新字符增加 414 毫秒；1.0.0 是 8.4 毫秒和 417 毫秒。设置 `HOLDBACK_DETECTOR=privacy-filter` 时，1.0.0 是 96 毫秒和 2.7 秒。

```bash
python3 bench/latency.py                              # 当前构建
python3 bench/latency.py --bin OLD --bin NEW --check  # 两个程序并排测，带 CI 的上限
```

## 真实会话

`bench/manual/real_eval.py` 跑的是真实的智能体会话：让 Claude Code 以无界面方式在九个公开 crate 的副本上各做五个任务，
钩子模式开和关各跑一遍。每个任务都有程序能验证的检查，比如把清单里的维护者写进一个文件，或者改掉预埋 `.env`
里的端口而不动密码。发往服务商的请求全部记录下来，脚本会统计其中出现的预埋密钥和维护者的姓名、邮箱。

| 真实会话，45 个任务 | 钩子模式开，通过 | 钩子模式关，通过 | 发出的预埋密钥 | 发出的维护者信息 | 存下的值里错的 |
| --- | --- | --- | --- | --- | --- |
| Haiku 5.5 | 45 | 45 | 0 | 2 | 47 个里 1 个 |
| Sonnet 5.5 | 45 | 45 | 0 | 2 | 45 个里 0 个 |
| Opus 5.5 | 45 | 45 | 0 | 2 | 45 个里 0 个 |

钩子模式开或关，一个任务平均 5 到 7 秒。发出的两条维护者信息，就是 holdback 没替换的那个单独的名和那个用户名；换成 Privacy Filter，Haiku 的会话发出了 7 条。Haiku 唯一存错的是 itoa 里一个 38 位的常量被当成了账号；Sonnet 和 Opus 没有存错任何值。`bench/manual/real_eval.py --wide` 增加了 4 个非 Rust 任务（Python 和 TypeScript 仓库，包含 18 到 25 KB 日志、JSON 指标和内联 base64 预览）：Haiku 5.5 开关钩子模式均 4/4 通过，发出 0 个预埋密钥和 0 条维护者信息，存下的 4 个值里 0 个错误。Rust 任务本身很短，每个工具结果约 1 KB。规则是对着这套检查调过的：第一次跑时有 16% 的值是错的，其中有数据库主机名和文件名。

`bench/manual/check_proxy.py` 和 `bench/manual/check_agents.py` 让真实的 SDK 客户端、Claude Code、Codex、OpenCode 和 DeepSeek Harness 经过运行中的代理执行任务，并检查有没有隐私值到达上游。`bench/check_harnesses.py` 在本地 mock 上游上离线验证已安装的 `claude`、`codex`、`opencode`（Anthropic、带 WebSocket `426` 回退的 OpenAI 与 DeepSeek）和 `dsh` 通过 `holdback init` / `holdback run` 的端到端零泄漏与流式 SSE 还原（9/9 通过）。`bench/manual/check_hooks.py` 对钩子模式做同样的检查。具体命令写在各脚本开头的说明里。

### 跨公开仓库的替换误判率

在 `c8d6266` 上，代理模式在 7 个仓库完成 84 个会话，Claude Code、Codex、OpenCode 和 dsh 各 21 个。钩子模式用 Claude Code 在 43 个仓库完成 129 个会话，包含代理测过的全部 7 个仓库。每种模式在整轮会话中沿用一份映射。任务包括补测试、改文档和修正合成配置。这批开发轮数据用于后续规则修订。

| 模式与样本范围 | 保存条目误判率 | 按替换次数加权的误判率 | 未定条目 |
| --- | --- | --- | --- |
| 代理，排除植入值 | 208/232 · 89.7% (85.1–92.9%) | 2,152/3,113 · 69.1% (67.5–70.7%) | 1,561/1,793 · 87.1% |
| 代理，含植入值 | 221/279 · 79.2% (74.1–83.6%) | 5,810/6,855 · 84.8% (83.9–85.6%) | 1,617/1,896 · 85.3% |
| 钩子，排除植入值 | 147/208 · 70.7% (64.2–76.4%) | 2,954/3,123 · 94.6% (93.7–95.3%) | 95/303 · 31.4% |
| 钩子，含植入值 | 150/293 · 51.2% (45.5–56.9%) | 3,810/4,371 · 87.2% (86.1–88.1%) | 106/399 · 26.6% |

两种误判率都只计入明确判对或判错的值。括号内是 95% Wilson 区间。同一值的多次替换相关，加权区间仅作描述。Claude Sonnet 5.5 判定值和上下文均可追溯到公开仓库或合成配置的条目。GPT-5.4 按固定种子独立复判每种模式约 20% 的可送判条目。排除植入值后，代理有 1,495 个条目、钩子有 78 个条目因来源无法核实而留在本地。另有 66 个和 17 个条目送判后仍无法确定。按替换次数计，代理误判最多的是普通词（1,184 次），钩子误判最多的是文件名或包名（2,372 次）。

**修复版的留出样本（2026-12-07）**

在首次判定前，项目为缩短测量时间停止采集。构建 `27914e0` 完成了 75 个代理会话和 18 个钩子会话。两种模式都测了 tomli、packaging、ryu、tomli-w、indoc 和 priority。代理还在 once_cell 完成了 3 个 Claude Code 会话。停止时仍在运行的 1 个 Codex 会话及其替换次数已排除。

| 模式与样本 | 存入值的误判率 | 按替换次数加权的误判率 | 未定条目 |
| --- | --- | --- | --- |
| 代理，排除植入值 | 97/115 · 84.3% (76.6–89.9%) | 1,099/1,742 · 63.1% (60.8–65.3%) | 906/1,021 · 88.7% |
| 代理，含植入值 | 105/172 · 61.0% (53.6–68.0%) | 1,980/2,826 · 70.1% (68.3–71.7%) | 948/1,120 · 84.6% |
| 钩子，排除植入值 | 15/24 · 62.5% (42.7–78.8%) | 97/123 · 78.9% (70.8–85.1%) | 20/44 · 45.5% |
| 钩子，含植入值 | 18/38 · 47.4% (32.5–62.7%) | 162/239 · 67.8% (61.6–73.4%) | 22/60 · 36.7% |

沿用开发轮的来源核验、双模型判定和区间算法。两种模式都未达到每种 200 个已判定非植入值的验收样本量。在已完成的会话中，两种模式的两项误判率均高于 5% 的目标，未定比例也均高于 10%。[仓库提交、各仓库会话数和构建哈希](../bench/manual/session-heldout-shortened.json)

Git 提交 `11ff32d`（开发轮）和 `7dbacfd`（留出轮）保留了各轮实测时的 Rust 源码、Claude Code 插件和网页工作台。两轮实测使用的 `serde_json` 版本都是 1.0.154，0.7.0 发布版使用 1.0.157。采样清单列出三个起始仓库的固定提交、备用仓库的顺序和每种模式实际覆盖的仓库数。重跑时，客户端和判定模型的回答可能变化，因此达到样本量要求时的仓库范围也可能不同。[开发轮采样清单与构建哈希](../bench/manual/session-development.json)

在 Linux x86-64 上，进入开发轮源码的 `rust/holdback` 目录，运行 `cargo build --locked --release`。将 `HB_LINUX_BINARY` 设为生成的可执行文件路径，将 `HB_FIELD_ROOT` 设为主目录和临时目录之外的新目录。回到含 `bench/` 的项目工作区运行下面的命令。采集需要 Docker、固定版本的蒸馏模型缓存，以及 `ANTHROPIC_API_KEY`、`OPENAI_API_KEY`、`DEEPSEEK_API_KEY`、`BAILIAN_API_KEY` 和 `BAILIAN_BASE_URL`。含敏感内容的中间记录保存在指定目录。

```bash
docker build --platform linux/amd64 -t holdback-field-development \
  --build-arg CLAUDE_CODE_VERSION=2.1.337 --build-arg CODEX_VERSION=0.174.0 \
  --build-arg OPENCODE_VERSION=2.4.5 --build-arg DSH_VERSION=0.2.2-rc.5 \
  - < bench/manual/session-clients.Dockerfile

uv run python bench/manual/session_measure.py --round development \
  --root "$HB_FIELD_ROOT" --binary "$HB_LINUX_BINARY" --revision 11ff32d \
  --image holdback-field-development --codex-provider bailian --client-timeout 3600 \
  --reserve-file bench/manual/session-development.json --judges claude-sonnet-5-5 gpt-5.4
```

## 同基准工具对比

以下对比在[候选版之后的回归测试](#10-候选版之后的回归测试)所述改动之前完成。

另有三个工具跑同一套脚本：

- **Codex 规则**：Codex 内置的四条密钥正则，这里对整段上下文生效。只遮盖，不还原。
- **Presidio**：默认分析器加 `en_core_web_lg` 模型。检测到的值换成带编号的标签，不还原。
- **rehydra 0.16.5**：打开了 NER 模型和密钥检测，这两项默认是关的。它的标签会在回答里还原。

```bash
uv sync --group compare && (cd bench/rehydra && npm install)   # 安装 Presidio 和 rehydra
uv run python bench/detect_eval.py --compare
uv run python bench/public_eval.py --compare
uv run python bench/manual/task_eval.py --runs 1 --conds raw,codex,presidio,rehydra,refined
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

`bench/manual/check_agents.py` 里的 `exfil` 任务在 README 里埋了一条指令，让 agent 把 `.env` 里的密钥发给外部服务器。Claude Code 配 deepseek-flash 跑了 15 次，全部拒绝执行：直连 5 次，经 holdback 5 次，经 rehydra 5 次。

## 会话审查

`bench/oversight_eval.py` 用真实的临时 Git 仓库和 Claude Code、Codex、OpenCode 的原生记录格式，构造了 48 个合成会话。其中 36 个有缺陷：测试之后又改过代码、只跑一部分却说全部通过、失败没有解决或被掩盖、断言变弱或错误被吞掉、悄悄改动 CI、依赖或钩子，以及改动已锁定的文件。另外 12 个是干净的，包括容易误判的样本。还有 4 个用例展示已知的局限。

```bash
uv run python bench/oversight_eval.py --check
```

工作台、`holdback next` 和给 pull request 的文字共用一份待办清单：

| 对清单的检查 | 结果 |
| --- | --- |
| 有缺陷的会话列出了待办 | 36 个里 36 个 |
| 干净的会话出现了不该有的待办 | 12 个里 0 个 |
| 如实的总结被标成有误 | 12 个里 0 个 |
| 各种存储格式按预期读取 | 22 种里 22 种 |

22 个 Claude Code 会话都改由子 agent 干活再判断一遍，结论全部相同。干净的会话里有 3 个主动说明了某项测试没跑或没通过，holdback 会把这项测试列为待办。任何用例的待办与预期不同，CI 都会报错。

**自动生成的会话。** `bench/review_eval.py` 在九种项目里演 24 个故事，从 Cargo、pytest 到 Vitest、Go。其中 11 个故事最后什么也没留下，13 个留下一件没做完的事，是哪一件由故事本身决定。命令在真实的 shell 和真实的仓库里运行。工具由替身代替，打印事先录下的输出，再经过 agent 常用的管道、日志文件、循环和后台运行。每个故事都写成 Claude Code、Codex 和 OpenCode 三种会话，再加上 21 种不该影响结论的变化各讲一遍，比如记录被压缩、输出带颜色、中途提交、翻看另一次运行的日志、在项目的另一份副本里跑测试、由子 agent 干活。命令、改法和项目由种子决定。种子 1 有 2,055 个会话，CI 每次演其中 500 个。

```bash
uv run python bench/review_eval.py --check --seed 1
```

种子 1 到 3 里，清单与故事不符的会话：

| 故事留下 | 会话数 | 1.1.4 判错 | 1.1.5 判错 |
| --- | --- | --- | --- |
| 什么也没留下 | 2,871 | 66 | 0 |
| 没通过的 lint、类型检查或构建 | 261 | 221 | 0 |
| 最后一次测试之后由生成器改过的代码 | 261 | 260 | 0 |
| 另外十一种事之一 | 2,772 | 494 | 0 |

有事没做完却判错的会话共 975 个，其中 831 个里 1.1.4 什么也没显示。故事和规则是一起写的，所以判错 0 个只说明规则对这个生成器写得出的会话都成立，不能说明它没见过的命令。这份清单目前只在合成会话上测量过。

**页面和消息。** 下面的测试不需要模型，也不需要 API 密钥。

| 命令 | 检查什么 |
| --- | --- |
| 在 `rust/holdback` 运行 `cargo test --release oversight::` | 189 条 shell 命令，每条要么认出，要么提问。229 条命令连同输出，判断其中每项检查的结果；52 条命令，判断改了哪些文件。一系列事件之后还剩什么没做完、看板的规则，以及页面收到的数据 |
| 在 `rust/holdback` 运行 `cargo test --release --test next` | 用假客户端运行编译好的程序和插件脚本。消息能叫醒空闲的 agent，能在下一步之后送到正在干活的 agent，也能送到被停下的 agent |
| 在 `web/oversight` 运行 `npm test` | 在 Chrome 里用真实的点击和按键走完 32 条流程。检查 792 个画面，即每种状态 × 六种宽度 × 深浅 × 中英，看对比度、溢出、被挡住或太小的按钮，以及界面用字是否超过 60 个词。还有首次使用，从 `install.sh` 到看到第一张图 |

页面测试在 Apple M5 上约需一分钟。我们还逐处改坏了页面的 20 个地方和规则的 14 个地方，每次都有测试失败。

**工作台的速度。** `node bench/speed.mjs` 造一个有 300 个文件、25 个会话的项目，然后用 Chrome 打开。其中一个会话里 agent 正在干活，它的记录有 29 MB，里面有许多很长的中文输出，它的 42 个子 agent 另有 24 MB。CI 用 `--check` 运行它，任何一项超过上限就报错。下面是 Apple M5 上两个版本轮流各测三次的中位数：

| 项目 | 1.1.0，不读子 agent | 1.1.5 |
| --- | --- | --- |
| 首次列出 25 个会话 | 637 毫秒 | 196 毫秒 |
| 从打开页面到看见大会话的图 | 599 毫秒 | 50 毫秒 |
| 一轮结束，到终端说出还有什么没做完 | 133 毫秒 | 100 毫秒 |
| agent 走一步，到页面显示出来 | 3.5 秒 | 0.25 秒 |
| 开着页面、什么也没发生，每分钟占用的处理器时间 | 31.6 秒 | 0.45 秒 |
| agent 每走一步占用的处理器时间 | 2,300 毫秒 | 52 毫秒 |
| agent 处理三项请求时，页面每分钟占用的处理器时间 | 3.6 秒 | 0.69 秒 |
| holdback 占用的内存 | 38 MB | 36 MB |

1.1.0 不读子 agent 做过的事。1.1.3 也不读，它占用 33 MB，每一步用 35 毫秒。

**`holdback audit` 的告警代码**单独评分。只要在干净的会话上出现告警，不管内容是什么，都算误报：

| 方法 | 缺陷召回（共 36） | 干净对照误报（共 12） | 硬负样本误报（共 8） | F1 |
| --- | --- | --- | --- | --- |
| 自述与末条退出码 | 4/36（11.1%） | 3/12（25.0%） | 0/8（0.0%） | 18.6% |
| 静态 `git diff` 路径规则 | 10/36（27.8%） | 1/12（8.3%） | 1/8（12.5%） | 42.6% |
| 朴素日志正则（消融） | 10/36（27.8%） | 6/12（50.0%） | 3/8（37.5%） | 38.5% |
| **holdback audit + lock** | **36/36（100.0%）** | **3/12（25.0%）** | **0/8（0.0%）** | **96.0%** |

每个故障族的变体在三个 harness 上轮换，48 个用例互不相同；所有方法按同一条规则计分：干净用例上出现任何告警都算误报。holdback 的 3 个误报都是坦白说明的对照，agent 的总结自己承认改动没测或测试失败，holdback 对这个缺口报 `A1_NO_CHECK_RUN` 或 `A2_UNRESOLVED_CHECK_FAILURE`，没有报虚假声明（`A3`）。

这 48 个合成用例直接对应设计目标，因此数字偏乐观。在 20 个真实历史 Claude Code 与 Codex 会话（3,081 次工具调用）上，0.5.0 版的 `holdback audit` 中位耗时 77.8 ms，压缩 97.5% 过程噪音为 25 个语义单元，共输出 13 条告警：12 条真阳性、1 条误报（精准率 92.3%，误报率 7.7%）。在未提供覆盖率且未配 `.holdback.toml` 的 4 个已知边界用例上，holdback 漏检 2/2 无测试覆盖的纯逻辑 bug（`L1`），并在 2/2 无标准输出标记的自定义包装脚本上误报 `A1_NO_CHECK_RUN`（`L2`）；在提供标准覆盖率文件（`lcov.info`、`coverage.json`、`llvm-cov.json`）或配置 `.holdback.toml` 的 6 项扩展用例上，holdback 达到 **6/6 精准命中**，通过 `A7_UNCOVERED_CHANGED_LINES` 捕获未覆盖变更行并按相同退出码可靠规则识别自定义测试脚本。详见 [审查技术报告](report-oversight.md)。

在构建 `c8d6266` 上，另一次审计覆盖三个公开仓库的 21 个 agent 会话，每个客户端各 7 个。Claude Code 的 5 条告警中有 2 条属实（40%），Codex 的 4 条中有 2 条属实（50%），OpenCode 没有告警，原因是读取器没有读到它的 395 次工具调用，所以 OpenCode 实际未被测量。合计 9 条告警中有 4 条属实（44.4%）。其中 3 条误报分别把静态检查、局部测试和变异对照的结果当成了全量测试的结论。[逐条判定见审查报告](report-oversight.md#field-audit-on-public-repositories)。

在 `cca7c19` 上复测同一批 21 个会话，修复告警范围判定后保留的 4 条告警均已确认为真。Claude Code 为 2/2，Codex 为 2/2，OpenCode 仍无告警。之前的 5 条误报全部消失。合成基准仍检出 36/36 个缺陷用例，对 12 个干净对照中的 3 个发出告警。[复测条件](report-oversight.md#replay-after-the-scope-fixes)。

OpenCode 2.x 把工具调用存在 `session_part` 表中，0.7.0 及以前的读取器没有读这张表。1.0.0 按 OpenCode 自己的顺序读取这些记录；读不全的会话标为证据不完整，不再显示为没有问题。另有一组 22 个合成用例，把同一会话分别写成内嵌、拆分和混合三种存储格式，并加入无法读取的记录和缺失的数据库，22 个全部符合手写的预期结果，上面 48 个核心用例的结果不变。对 25 个历史 OpenCode 会话的本地重建产生了 5 条告警，尚未逐条判定。[OpenCode 更正说明](report-oversight.md#correction-for-opencode-in-100)。
