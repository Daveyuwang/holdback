# Claude Code

审查会话不需要任何设置。插件把你的话送到会话。要把隐私数据留在本机，终端里用代理，桌面应用里用钩子模式。

## 安装插件

```bash
holdback init --harness claude
```

这会安装插件，并打开[钩子模式](#钩子模式)。只装插件，就在 Claude Code 里运行这两条命令：

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

插件会随会话启动代理，在会话绕过代理时提醒你，把会话接到[页面](send.md)，并提供三个命令：

| 命令 | 作用 |
| --- | --- |
| `/holdback:next` | 把待办任务交给 agent。需要你确认的问题留在工作台和终端 |
| `/holdback:board` | 打开当前会话的看板 |
| `/holdback:status` | 显示 holdback 在这台电脑上留下了什么 |

## 在终端里走代理

只管一次会话：

```bash
holdback run claude
```

终端里的每个会话：

```bash
holdback init --harness claude --proxy
```

也可以自己在 `~/.claude/settings.json` 里写上地址：

```json
{ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:8787/anthropic" } }
```

![一次录制的会话。服务商看到的是占位邮箱，本地文件里是真实邮箱。](../demo.svg)

## 钩子模式

Claude 桌面应用使用自己的 API 地址，会话走不了代理，所以由钩子模式在会话内部保护。`holdback init --harness claude` 会在 `~/.claude/settings.json` 里写入这项设置来打开它：

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

之后 holdback 检查两次：

- **工具返回的内容**：在模型读到、会话保存之前检查。
- **每个完整的请求**：在 Claude Code 发出之前检查，包括粘贴的内容、指令文件、技能、报错，以及 Claude Code 自己附上的文件。查不了的请求不会发出。

模型在回答或工具调用里用到占位符时，holdback 把它还原成真实值。[哪些工具能拿到](hook-mode.md#钩子模式下的工具)

第二次检查需要 Claude Code 2.1.328 或更新的版本。[做不到的时候](hook-mode.md#holdback-看不到请求时)，holdback 会告诉你一次，最晚在第一轮结束后。

## 会话里有什么不同

- **你会看到占位符，** 回答和保存的会话里都是。你的文件里仍是真实值。
- **你打的字原样发出，** 只有密钥、密码、银行卡号、银行账号和证件号码会被替换。
- **第一条消息里有密钥时会被拦下。** 请把密钥放进文件，或者等第一次回答之后再发。
- **MCP 服务器和网页工具**只能拿到你打过或粘贴过的隐私值；MCP 服务器还能拿到它自己返回过的。

工具调用被拒绝时，运行 `holdback doctor`。[钩子模式详解](hook-mode.md) · [测试过的版本](clients.md#测试过的版本)
