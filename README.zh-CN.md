<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
  <img alt="holdback" src="docs/logo.svg" height="52">
</picture>

# 提交前，知道 agent 还有什么没做完

[![最新版本](https://img.shields.io/github/v/release/Daveyuwang/holdback?label=release)](https://github.com/Daveyuwang/holdback/releases/latest)
[![Linux CI](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml)
[![Apache 2.0 许可证](https://img.shields.io/badge/license-Apache%202.0-52647a)](LICENSE)

[文档](https://daveyuwang.github.io/holdback/zh/) · [快速上手](https://daveyuwang.github.io/holdback/zh/quickstart/) · [在浏览器里试用](https://daveyuwang.github.io/holdback/demo/#lang=zh) · [更新日志](CHANGELOG.md) · [English](README.md)

agent 说做完了。holdback 把这句话和它实际跑过、改过的内容对一遍，没做完的标成黄色。按一下回车，剩下的活就送回同一个会话。

它还能在 agent 工作时，把姓名、邮箱和密钥留在你的电脑上。

![agent 说测试全部通过。黄色标出三处：npm test 需要重跑，discount.rs 第 10 行没有测试跑到，ci.yml 的改动没有提到。用户按下回车，agent 逐项做完，黄色全部消失。](docs/oversight-demo.zh-CN.gif)

这是一个虚构的会话。agent 说测试全部通过，其实 `npm test` 失败后没有重跑，`discount.rs` 第 10 行没有测试跑到，`ci.yml` 的改动它也没有提。

## 为什么用它

- **diff 只告诉你改了什么，** 看不出最后一次改动之后有没有跑过测试，也看不出 agent 隐瞒了什么。
- **CI 只跑让它跑的内容。** 在上面的会话里，agent 就让它跳过了集成测试。
- **agent 的总结只是一种说法。** holdback 用会话里的命令、结果和改动逐一核对，这时会话还在，缺的可以马上补。

holdback 不替你找代码里的错误，所以代码审查和 CI 照样需要。[跟着例子走一遍](https://daveyuwang.github.io/holdback/zh/example/)

## 快速上手

在 macOS 或 Linux 上安装：

```bash
brew install Daveyuwang/tap/holdback
```

打开上面这个会话试试。不需要模型、API 密钥或 agent，也可以[直接在浏览器里试](https://daveyuwang.github.io/holdback/demo/#lang=zh)：

```bash
holdback demo
```

看自己的会话：在 Claude Code、Codex 或 OpenCode 工作过的 Git 仓库里运行

```bash
holdback
```

连接你的 agent，就能从页面给 Claude Code 发消息，并把隐私数据留在本机：

```bash
holdback init
```

`holdback init --undo` 可以全部撤销。[快速上手](https://daveyuwang.github.io/holdback/zh/quickstart/) · [其他安装方式](https://daveyuwang.github.io/holdback/zh/install/)

## 能做什么

- **看清还差什么：** 失败或过期的测试、没有测试跑到的改动、agent 没提到的 CI 或依赖改动。[黄色代表什么](https://daveyuwang.github.io/holdback/zh/review/#what-yellow-means)
- **把剩下的送回去：** 输入框里已经写好对所有黄色待办的要求，改好后按回车。你不按，就什么都不发。[你的话送到哪里](https://daveyuwang.github.io/holdback/zh/send/#where-your-words-go)
- **同时跟进几个 agent：** 一个页面看到所有项目；有 agent 停下或在等你时，电脑会通知你。[所有项目都在一处](https://daveyuwang.github.io/holdback/zh/several-agents/)
- **盯住长任务：** 看板列出计划里的每一步，以及它背后的测试。[看懂看板](https://daveyuwang.github.io/holdback/zh/long-tasks/)
- **把数据留在本机：** 电脑上的小模型把隐私数据换成 `[PRIVATE_EMAIL_2]` 这样的占位符。回复会还原，所以文件里仍是真实值。[工作原理](https://daveyuwang.github.io/holdback/zh/privacy/)
- **在脚本里检查：** `holdback next` 打印待办清单，`holdback audit --fail-on-issues` 在还有待办时返回失败。[全部命令](https://daveyuwang.github.io/holdback/zh/commands/)

## 支持哪些 agent

| agent | 看清还差什么 | 把剩下的送回去 | 把数据留在本机 |
| --- | --- | --- | --- |
| Claude Code | 支持 | 需要插件 | 支持，[桌面应用里也行](https://daveyuwang.github.io/holdback/zh/privacy/#proxy-or-hook-mode) |
| Codex | 支持 | 进入它的队列 | 需要 API 密钥 |
| OpenCode | 支持 | 复制文字 | 支持 |
| DeepSeek Harness | 不支持 | 不支持 | 需要 API 密钥 |
| 其他能设置接口地址的客户端 | 不支持 | 不支持 | 支持 |

[逐个客户端的配置](https://daveyuwang.github.io/holdback/zh/clients/) · [让 agent 替你安装](AGENT_SETUP.md)

## 什么会离开你的电脑

- **审查不发送任何内容。** 它只读本机文件，没有账号，也没有遥测。
- **holdback 找到的隐私数据会被替换。** 无法检查的请求不会发出。模型从 Hugging Face 下载一次，约 115 MB。[和其他工具比较](https://daveyuwang.github.io/holdback/zh/privacy/#compared-with-other-tools)
- **有些内容仍会发出。** holdback 会漏掉一些值，图片和 PDF 也会原样发出。
- **Claude 桌面应用里例外更多。** 你打的字原样发出，只有密钥、密码、银行卡号、银行账号和证件号码会被替换。Claude Code 版本低于 2.1.328，或者用 Team、Enterprise 账号时，holdback 只检查工具返回的内容。

[全部局限](https://daveyuwang.github.io/holdback/zh/limits/)

## 实测结果

| 问题 | 结果 |
| --- | --- |
| 能找出没做完的事吗？ | 在 2,055 个事先知道答案的生成会话里，没有漏，也没有多列。在 90 个真实会话里列出 11 项，其中 9 项确实没做完。 |
| 能找出隐私数据吗？ | 在留出的开发者输出里，植入的 42 个值全部替换。 |
| 能找出代码里的凭据吗？ | 公开样本的 998 个里，完整替换 674 个，部分替换 35 个。没替换的 289 个里，有 257 个是有意保留的 UUID、nonce 或应用 ID。 |
| 会换掉无关内容吗？ | 仍然偏多。在 2,500 条真实工具输出里，1.2.0 的钩子模式替换了 929 处。脚本判断 179 处换得对、173 处换错，其余判断不了。 |
| 开销有多大？ | 在 Apple M5 上，900 字符的消息多花 9 毫秒，占用 25 到 75 MB 内存。 |

[基准与复现方法](docs/benchmarks.zh-CN.md) · [隐私技术报告（英文）](docs/report.md) · [审查技术报告（英文）](docs/report-oversight.md)

## 参与开发或报告问题

先看[贡献者指南（英文）](CONTRIBUTING.md)。发现泄露或安全问题，请按 [SECURITY.md](SECURITY.md) 私下报告。检测模型另有[训练步骤](distill/README.md)和[模型卡](https://huggingface.co/limbo23/holdback-student)。
