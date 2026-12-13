# holdback：编程 agent 的可逆脱敏与会话审查

在编程 agent 发出请求前隐去个人信息，在测试结束后查清它又改了哪些代码。

[![最新版本](https://img.shields.io/github/v/release/Daveyuwang/holdback?label=release)](https://github.com/Daveyuwang/holdback/releases/latest)
[![Linux CI](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Daveyuwang/holdback/actions/workflows/ci.yml)
[![Apache 2.0 许可证](https://img.shields.io/badge/license-Apache%202.0-52647a)](LICENSE)

[快速上手](#快速上手) · [审查一次会话](#审查一次会话) · [文档](#文档) · [English](README.md)

**隐私代理**在本机运行一个 2870 万参数的模型，把检测到的姓名、邮箱和密钥换成 `[PRIVATE_EMAIL_2]` 这样的占位符。收到流式回复或工具调用时，代理会还原邮箱，agent 写入本地文件的仍是原始地址。

**审查工作台**在 1.x 中属于预览功能。它对照本地会话记录和 Git diff，标出最后一次测试后又改过的代码，并根据覆盖率报告找出测试没跑到的变更行。

## 快速上手

macOS 和 Linux 都支持 Homebrew，也可以用安装脚本或从源码构建。[安装方式](docs/usage.zh-CN.md#安装与配置)

```bash
brew install Daveyuwang/tap/holdback
```

先用一个虚构邮箱试试检测器。首次运行会下载约 115 MB 的模型。检测在本机完成，无需 API 密钥。

```bash
printf '%s\n' '{"texts":["Email dev@example.com about port 5432."]}' | holdback spans /dev/stdin
```

输出中 `refined` 的值包含 `[6,21,"private_email"]`。这个字符范围正好对应 `dev@example.com`，旁边的端口号 `5432` 仍可供 agent 使用。

要让一次终端会话走代理，选择对应的命令启动已安装的客户端。

| 客户端 | 运行命令 |
| --- | --- |
| Claude Code | `holdback run claude` |
| Codex（API 密钥） | `holdback run codex` |
| OpenCode | `holdback run opencode` |
| DeepSeek Harness（API 密钥） | `holdback run dsh tui` |

图片和 PDF 会原样发出。Claude 桌面应用通过钩子给成功调用的工具输出脱敏，手动输入的密钥和失败调用的输出仍可能发给模型服务商。[钩子覆盖范围](docs/usage.zh-CN.md#钩子模式给桌面应用用) · [代理运行实录](docs/demo.svg)

## 审查一次会话

在留有 Claude Code、Codex 或 OpenCode 会话记录的 Git 仓库里运行下面的命令。会话审查独立于隐私代理，使用订阅登录的 Codex 会话也能审查。

```bash
holdback watch
```

工作台会在浏览器中打开 `127.0.0.1:8788`，第一屏先说明要检查什么。在下面的示例里，agent 声称 14 项测试全部通过。标题给出下一步该做什么；下方把这句说法和按顺序排列的证据放在一起：测试通过，随后 `discount.rs` 和 `ci.yml` 被修改，声明前没有重跑，覆盖率显示第 10 行从未执行。点一下就能看到改动的代码行。holdback 读不全的会话会明确显示无法判断，不会显示为没有问题。点击 `Copy instructions` 可以把这些发现复制成给 agent 的指令，不会自动发送任何内容。

![账单代码的审查示例。标题建议补一个能执行 discount.rs 第 10 行的测试；下方把“14 项测试全部通过”的说法与证据并列：测试通过、discount.rs 和 ci.yml 被修改、该轮没有重跑、第 10 行从未执行。](docs/oversight-demo.png)

在终端运行 `holdback audit` 也能查看结果。还可以指定覆盖率文件、登记自定义测试命令，或锁定已审文件以便发现后续改动。[会话审查指南](docs/usage.zh-CN.md#会话审查)

## 评估结果

| 检查项 | 实测结果 |
| --- | --- |
| 开发者输出的隐私检测 | 在留出语料上，`student-v3` 加规则后，42 个植入的隐私值均未泄露，每 100 KB 误替换 2 处。 |
| 源码里的凭据 | 同一配置在 CredData 公开样本上漏掉了 30.3% 的已标注凭据，在单独留出的样本上漏掉了 20.8%。 |
| 真实会话中存错的值 | 提前收尾的留出样本中，已判定的非植入值有 97/115（代理）和 15/24（钩子）被误存。两种模式均未达到 200 个值的验收样本量。 |
| 会话审查 | 在 48 个合成会话中，36 个有缺陷的会话全部触发告警，12 个干净对照中有 3 个也触发了告警。OpenCode 拆分存储的会话现在能完整读取，22 个合成存储格式用例全部符合预期。 |
| 本地开销 | 在 Apple M5 上，与直接发往同一本地测试服务相比，代理给一个新的 900 字符请求增加 7.8 ms，给 13 KB 文件改动一行后的请求增加 10.6 ms（0.7.0 为 12.8 和 23.4 ms）。 |

[完整基准与复现命令](docs/benchmarks.zh-CN.md) · [隐私技术报告（英文）](docs/report.md) · [审查技术报告与真实会话评估（英文）](docs/report-oversight.md)

## 文档

| 我想做什么 | 从这里开始 |
| --- | --- |
| 接入客户端或配置后台服务 | [使用指南](docs/usage.zh-CN.md) · [给 agent 的安装说明](AGENT_SETUP.md) |
| 核查一次替换或报告泄露 | [脱敏规则与掩码审查](docs/usage.zh-CN.md#处理规则) · [安全问题报告方式](SECURITY.md) |
| 复现蒸馏检测模型 | [训练步骤](distill/README.md) · [模型卡](https://huggingface.co/limbo23/holdback-student) |
| 参与开发或查看版本变化 | [贡献者指南](AGENTS.md) · [更新日志](CHANGELOG.md) |
