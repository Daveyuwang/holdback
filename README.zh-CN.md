<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
  <img alt="holdback" src="docs/logo.svg" height="52">
</picture>

# 提交前，知道 agent 还有什么没做完

[![最新版本](https://img.shields.io/github/v/release/Daveyuwang/holdback?label=release)](https://github.com/Daveyuwang/holdback/releases/latest)
[![Linux CI](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml)
[![Apache 2.0 许可证](https://img.shields.io/badge/license-Apache%202.0-52647a)](LICENSE)

[文档](https://daveyuwang.github.io/holdback/zh/) · [快速上手](https://daveyuwang.github.io/holdback/zh/quickstart/) · [在浏览器里试用](https://daveyuwang.github.io/holdback/demo/#lang=zh) · [更新日志](CHANGELOG.md) · [English](README.md)

agent 说做完了。holdback 把它说的话和它实际跑过、改过的内容对一遍，没做完的标成黄色。按一下回车，剩下的活就回到同一个会话里接着做。

![agent 说测试全部通过。黄色标出三处：npm test 需要重跑，discount.rs 第 10 行没有测试跑到，ci.yml 的改动没有提到。用户按下回车，agent 逐项做完，黄色全部消失。](docs/oversight-demo.zh-CN.gif)

录屏里是一个虚构的会话。agent 说测试全部通过，其实 `npm test` 失败后，`InvoiceTable.tsx` 又改过，测试没有重跑。`discount.rs` 第 10 行没有测试跑到，`ci.yml` 的改动 agent 也没有提。

## 快速上手

[在浏览器里把这个会话做完](https://daveyuwang.github.io/holdback/demo/#lang=zh)，或者在 macOS、Linux 上安装后打开它。两种方式都不需要模型、API 密钥，也不需要 agent。

```bash
brew install Daveyuwang/tap/holdback
```

```bash
holdback demo
```

看自己的会话，就在 Claude Code、Codex 或 OpenCode 工作过的 Git 仓库里运行 `holdback`，不用任何设置。[其他安装方式](https://daveyuwang.github.io/holdback/zh/install/)

```bash
holdback
```

## 能用它做什么

**看清还差什么。** 失败的测试、代码改过却没重跑的测试、没有测试跑到的改动、没跑测试就打了勾的步骤、agent 没提到的 CI 或依赖改动。[黄色代表什么](https://daveyuwang.github.io/holdback/zh/review/#what-yellow-means)

**把剩下的送回去。** 底部的输入框里已经写好对所有黄色待办的要求，可以随意修改，按 Tab 还能加上 agent 建议的下一步。按回车后，框里的文字原样交给做这件事的 agent，它正在干活时也能送到。[你的话送到哪里](https://daveyuwang.github.io/holdback/zh/send/#where-your-words-go)

**同时跟进几个 agent。** 页面列出所有有 agent 工作过的项目，以及哪一个在等你回答。打开通知后，agent 停下或需要你时，电脑会告诉你。[所有项目都在一处](https://daveyuwang.github.io/holdback/zh/several-agents/)

**盯住长任务。** 计划里的每一步占一行，旁边是它的测试，眼睛图标标出你上次看到哪里。看板还能盯住你关心的数字，比如吞吐量。[看懂看板](https://daveyuwang.github.io/holdback/zh/long-tasks/)

![一个跑了九个多小时的任务的看板。前三步已经验证，第 4 步等着跑测试，第 5 步的压测一直失败，测试少了 17 个。底部一行是六个子 agent 的工作时间。](docs/oversight-board.zh-CN.png)

**把隐私数据留在本机。** 本机运行一个 2870 万参数的模型，找出姓名、邮箱和密钥，模型服务商只会收到 `[PRIVATE_EMAIL_2]` 这样的占位符。回复会还原，所以 agent 写进文件的仍是真实地址。`holdback init` 会给找到的每个 agent 配好。[工作原理](https://daveyuwang.github.io/holdback/zh/privacy/)

**在脚本里检查。** `holdback next` 在终端里打印同一份清单，`holdback audit --fail-on-issues` 在还有待办时返回失败。[全部命令](https://daveyuwang.github.io/holdback/zh/commands/)

## 支持哪些 agent

| agent | 看清还差什么 | 把剩下的送回去 | 保护隐私数据 |
| --- | --- | --- | --- |
| Claude Code | 支持 | 需要插件 | 支持，[桌面应用里也行](https://daveyuwang.github.io/holdback/zh/privacy/#proxy-or-hook-mode) |
| Codex | 支持 | 进入它的队列 | 需要 API 密钥 |
| OpenCode | 支持 | 复制文字 | 支持 |
| DeepSeek Harness | 不支持 | 不支持 | 需要 API 密钥 |
| 其他能设置 API 地址的客户端 | 不支持 | 不支持 | 支持 |

[逐个客户端的配置](https://daveyuwang.github.io/holdback/zh/clients/) · [让 agent 替你安装的说明](AGENT_SETUP.md)

## 什么会离开你的电脑

审查只读本机文件，不发送任何内容。没有账号，也没有遥测。隐私模型从 Hugging Face 下载一次，约 115 MB。无法脱敏的请求不会发出。

图片和 PDF 会原样发出。在 Claude 桌面应用里，你打的字原样发出，只有密钥、密码、银行卡号和银行账号会被替换；从 Claude Code 2.1.328 起，请求里的其他内容 holdback 都会检查。用 Team 或 Enterprise 账号时，那里只能检查工具返回的内容，你的指令文件也会原样发给模型服务商。[全部局限](https://daveyuwang.github.io/holdback/zh/limits/)

## 实测结果

| 问题 | 结果 |
| --- | --- |
| 能找出没做完的事吗？ | 在 2,055 个事先知道答案的生成会话里，没做完的都列了出来，也没有多列。1.1.0 判错其中 374 个。在维护者近期的 90 个真实会话里，它列出 11 项，其中 9 项确实没做完，另外两项的误报原因已经修掉。[怎么核对的](docs/benchmarks.zh-CN.md#在真实会话上) |
| 能找出隐私数据吗？ | 在留出的开发者输出上，完整替换了全部 42 个植入值，每 100 KB 误替换 1 处。 |
| 能找出源码里的凭据吗？ | 找不全。在 CredData 公开样本的 998 个凭据中，完整替换 674 个，部分替换 35 个。没替换的 289 个里有 257 个是 UUID、nonce 或应用 ID，这些是有意保留的。 |
| 会误改代码吗？ | 很少。706 行公开代码只是给凭据字段赋变量、函数调用或类型，它改动了 11 行，1.1.7 改动 217 行。 |
| 会把无关的内容换掉吗？ | 仍然偏多。在 2,500 条真实工具输出里，钩子模式现在替换 929 处，1.1.0 是 4,169 处。按形式判断的脚本认为其中 179 处换得对、173 处换错，其余判断不了。 |
| 开销有多大？ | 在一台同时做着别的工作的 Apple M5 上，代理给 900 字符的消息增加 9 毫秒，占用 25 到 75 MB 内存。页面约 0.3 秒后显示变化，空闲一分钟占用 0.1 秒处理器时间。[和 1.1.0 逐项对比](docs/benchmarks.zh-CN.md#测量了什么) |

[完整基准与复现命令](docs/benchmarks.zh-CN.md) · [隐私技术报告（英文）](docs/report.md) · [审查技术报告（英文）](docs/report-oversight.md)

## 参与开发或报告问题

[贡献者指南](AGENTS.md)写了目录结构、每类改动要跑的检查和项目规则。发现泄露或安全问题，请按 [SECURITY.md](SECURITY.md) 报告。检测模型的[训练步骤](distill/README.md)和[模型卡](https://huggingface.co/limbo23/holdback-student)另有说明。
