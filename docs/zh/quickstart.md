# 快速上手

先看 agent 还有什么没做完，再把隐私数据留在自己的电脑上。

## 安装 holdback

macOS 或 Linux：

```bash
brew install Daveyuwang/tap/holdback
```

也可以用[安装脚本](install.md#安装脚本)。

## 看一个示例

```bash
holdback demo
```

浏览器会打开一个虚构的项目。按回车，agent 会把黄色的事一件件做完。它只是演示，不需要模型，也不需要 API 密钥。

## 打开自己的会话

在 Claude Code、Codex 或 OpenCode 工作过的 Git 仓库里运行：

```bash
holdback
```

holdback 读取这些 agent 存在你电脑上的会话，不需要任何设置。[黄色代表什么](review.md#黄色代表什么)

## 连接你的 agent

```bash
holdback init
```

它会配置找到的每个 agent，不写入任何 API 密钥，也不动你自己的网关地址。加上 `--dry-run` 可以先看会改什么。

| agent | 得到什么 |
| --- | --- |
| Claude Code | 一个插件：把你在页面上写的话带回会话，并把隐私数据留在本机 |
| Codex、OpenCode、DeepSeek Harness | 一个本地代理：替换请求里的隐私数据 |

然后新开一个会话。如果 OpenCode 在后台运行，用 `opencode service restart` 重启它。

- `--harness claude|codex|opencode|dsh|generic` 只配置一个 agent。
- `--proxy` 让终端里的 Claude Code 也走代理，[保护更全面](privacy.md#代理还是钩子模式)。
- `--no-service` 不装后台服务。

`holdback init --undo` 可以全部撤销。改动文件之前，它会先复制一份，命名为 `<file>.before-holdback-<timestamp>`。

## 检查配置

```bash
holdback doctor
```

最后一行会给出下一步。[每种结果的含义](troubleshooting.md)

## 让 agent 来装

把这句话交给你电脑上的任意一个 agent：

```text
Set up holdback by following https://github.com/Daveyuwang/holdback/blob/main/AGENT_SETUP.md
```
