<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
  <img alt="holdback" src="docs/logo.svg" height="52">
</picture>

# 提交前，知道 agent 还有什么没做完

[![最新版本](https://img.shields.io/github/v/release/Daveyuwang/holdback?label=release)](https://github.com/Daveyuwang/holdback/releases/latest)
[![Linux CI](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml)
[![Apache 2.0 许可证](https://img.shields.io/badge/license-Apache%202.0-52647a)](LICENSE)

[快速上手](#快速上手) · [把剩下的送回去](#把剩下的送回去) · [长任务](#长任务) · [隐私数据](#把隐私数据留在本机) · [文档](#文档) · [English](README.md)

agent 说做完了。holdback 把它说的话和它实际跑过、改过的内容对一遍，没做完的标成黄色。按一下回车，剩下的活就回到同一个会话里接着做。会话记录只在本机读取。

![agent 说测试全部通过。黄色标出三处：npm test 需要重跑，discount.rs 第 10 行没有测试跑到，ci.yml 的改动没有提到。用户按下回车，agent 逐项做完，黄色全部消失。](docs/oversight-demo.zh-CN.gif)

录屏里是一个虚构的会话。agent 说测试全部通过，其实 `npm test` 失败后，`InvoiceTable.tsx` 又改过，测试没有重跑。`discount.rs` 第 10 行没有测试跑到，`ci.yml` 的改动 agent 也没有提。

holdback 还能把隐私数据留在本机。它会替换 agent 发给模型的姓名、邮箱和密钥，收到回复时再还原。

## 快速上手

在 macOS 或 Linux 上安装，然后打开录屏里的示例项目。示例不需要模型、API 密钥，也不需要 agent。[其他安装方式](docs/usage.zh-CN.md#安装与配置)

```bash
brew install Daveyuwang/tap/holdback
```

```bash
holdback demo
```

看自己的会话，就在 Claude Code、Codex 或 OpenCode 工作过的 Git 仓库里运行 `holdback`。不用任何设置，用订阅登录的 Codex 会话也能看。

```bash
holdback
```

`holdback next` 在终端里打印同一份清单。在脚本里用 `holdback audit --fail-on-issues`，只要还有待办就会返回失败。

## 把剩下的送回去

页面底部的输入框里已经写好了对所有黄色待办的要求，可以随意修改。如果 agent 建议了下一步，按 Tab 就能加上。按回车后，送出的就是框里的文字。

| 会话 | 你的话送到哪里 |
| --- | --- |
| 装了 holdback 插件的 Claude Code | 立刻交给 agent；它正在干活时，在当前这一步之后交给它 |
| Codex | 进入这个会话自己的队列 |
| OpenCode，或已经关闭的会话 | 复制到剪贴板 |

`holdback init --harness claude` 会装好插件，并打开[钩子模式](docs/usage.zh-CN.md#钩子模式给桌面应用用)，把工具输出里的隐私数据留在本机。[holdback 会送出什么、何时送出](docs/usage.zh-CN.md#把剩下的送回去)

## 长任务

时间长的会话会以看板打开。agent 计划里的每一步占一行，眼睛图标标出你上次看到哪里。agent 干活时，可以让它停下，也可以插一句话。想盯住某个数字，比如吞吐量，用 [`holdback board --track`](docs/usage.zh-CN.md#盯住长任务)。

![一个跑了九个多小时的任务的看板。前三步已经验证，第 4 步等着跑测试，第 5 步的压测一直失败，测试少了 17 个。](docs/oversight-board.zh-CN.png)

## 把隐私数据留在本机

本机运行一个 2870 万参数的模型，找出姓名、邮箱和密钥，换成 `[PRIVATE_EMAIL_2]` 这样的占位符。代理会在流式回复和工具调用里还原它们，所以 agent 写进文件的仍是真实地址。

用 `holdback init` 一次配置好所有已安装的 agent，或者只让一次终端会话走代理：

| 客户端 | 运行命令 |
| --- | --- |
| Claude Code | `holdback run claude` |
| Codex（API 密钥） | `holdback run codex` |
| OpenCode | `holdback run opencode` |
| DeepSeek Harness（API 密钥） | `holdback run dsh tui` |

图片和 PDF 会原样发出。Claude 桌面应用通过钩子给成功调用的工具输出脱敏，手动输入的密钥和失败调用的输出仍可能发给模型服务商。[钩子覆盖范围](docs/usage.zh-CN.md#钩子模式给桌面应用用) · [代理运行实录](docs/demo.svg)

想知道检测器能找到什么，给它一个虚构邮箱试试。首次运行会下载约 115 MB 的模型。

```bash
printf '%s\n' '{"texts":["Email dev@example.com about port 5432."]}' | holdback spans /dev/stdin
```

输出中 `refined` 的值包含 `[6,21,"private_email"]`。这个字符范围正好对应 `dev@example.com`，旁边的端口号 `5432` 仍可供 agent 使用。

## 评估结果

| 检查项 | 实测结果 |
| --- | --- |
| 会话里没做完的事 | 在 48 个合成会话中，36 个有缺陷的会话都列出了待办，12 个干净的会话没有出现错误的待办。22 种合成存储格式的结果都符合预期。 |
| 开发者输出的隐私检测 | 在留出语料上，`student-v3` 加规则后完整替换了全部 42 个植入值，每 100 KB 误替换 1 处。 |
| 源码里的凭据 | 在 CredData 公开样本的 998 个凭据中，同一配置完整替换了 641 个，部分替换了 65 个，漏掉了 292 个。在另一组 713 个凭据中漏掉了 129 个。 |
| 真实会话中存错的值 | 提前收尾的留出样本中，已判定的非植入值有 97/115（代理）和 15/24（钩子）被误存。两种模式均未达到 200 个值的验收样本量。 |
| 本地开销 | 在 Apple M5 上，与直接发往同一本地服务相比，代理给新的 900 字符请求增加的延迟中位数为 8.38 毫秒，给 13 KB 文件改动一行后的请求增加 10.8 毫秒。 |

[完整基准与复现命令](docs/benchmarks.zh-CN.md) · [隐私技术报告（英文）](docs/report.md) · [审查技术报告与真实会话评估（英文）](docs/report-oversight.md)

## 文档

| 我想做什么 | 从这里开始 |
| --- | --- |
| 查看会话还差什么、送回去、盯长任务 | [会话审查指南](docs/usage.zh-CN.md#会话审查) |
| 接入客户端或配置后台服务 | [使用指南](docs/usage.zh-CN.md) · [给 agent 的安装说明](AGENT_SETUP.md) |
| 核查一次替换或报告泄露 | [脱敏规则与掩码审查](docs/usage.zh-CN.md#处理规则) · [安全问题报告方式](SECURITY.md) |
| 复现蒸馏检测模型 | [训练步骤](distill/README.md) · [模型卡](https://huggingface.co/limbo23/holdback-student) |
| 参与开发或查看版本变化 | [贡献者指南](AGENTS.md) · [更新日志](CHANGELOG.md) |
