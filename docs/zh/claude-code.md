# Claude Code

审查不需要任何设置。插件把你的话送到会话，钩子模式或代理把隐私数据留在本机。

## 安装插件

```bash
holdback init --harness claude
```

这会安装插件，并打开[钩子模式](#钩子模式)。只装插件，在 Claude Code 里运行这两条命令：

```text
/plugin marketplace add Daveyuwang/holdback
/plugin install holdback@holdback
```

会话开始时，插件会启动代理；会话没有走代理时，它会提醒你。它还把会话接到[页面](send.md)，并提供三个命令：

| 命令 | 作用 |
| --- | --- |
| `/holdback:next` | 把没做完的事交给 agent |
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

Claude 桌面应用把请求发到它自己的 API 地址，会话没法走代理，所以由钩子模式在会话内部做保护。`holdback init --harness claude` 会打开它，写进 `~/.claude/settings.json` 的是：

```json
{ "env": { "HOLDBACK_HOOKS": "1" } }
```

之后 holdback 会检查两次：

- **工具返回的内容**：在模型读到之前、会话保存之前检查。
- **每个完整的请求**：在 Claude Code 发出之前检查，包括你说的话、指令文件、技能、报错，以及 Claude Code 自己附上的文件。holdback 查不了的请求不会发出。

模型在工具调用或回答里用到占位符时，holdback 把它还原成真实值。

第二次检查需要 Claude Code 2.1.328 或更新的版本。[做不到的时候](#holdback-看不到请求时)，holdback 会告诉你一次：会话开始时，最晚在第一轮结束后。

## 钩子模式不覆盖什么

- 图片、PDF、其他二进制数据和[协议里的少数字段](limits.md#仍会离开电脑的内容)原样发出，和代理一样。
- 你的登录名会保留，这样每个工具都能按路径找到你的文件。
- 第一条消息里有密钥或密码时会被拦下。在第一个请求通过之前，holdback 不知道自己能不能看到你的请求。请把密钥放进文件，或者等第一次回答之后再发。

## holdback 看不到请求时

2.1.328 之前的 Claude Code 不会把请求交给 holdback 检查。用 Team 或 Enterprise 账号时、在受管理设置约束的电脑上也是这样；为 Amazon Bedrock 签过名的请求则不能改动。这些情况下，holdback 只检查工具返回的内容：

- 系统提示词、你的指令文件、技能的正文和你输入的内容原样发出。Claude Code 自己附上的文件也一样：你用 `@` 点名的文件、agent 写过之后又变了的文件里新增的行，以及压缩会话后重新附上的最近几个文件。
- 每条带密钥或密码的消息都会被拦下，前提是 holdback 在 25 秒内应答。Claude Code 也可能在那之前就通过后台请求把消息发出去。请把这类值放进文件，工具读取时 holdback 会检查。
- `Bash` 以外的工具失败时，报错原样发出；里面有隐私值时，holdback 会告诉你。失败的 `Bash` 命令打印的内容，会在 Claude Code 读取之前先检查。有几种情况例外：Claude Code 的沙箱，里面的命令连不到 holdback；在 bash 里自己设置了 `EXIT` 的 `trap` 的命令；用 `exec` 换掉 shell 或把它杀掉的命令。
- `ToolSearch` 成功时，结果不经检查、原样传递，客户端才能保留它的工具引用。
- `Monitor` 会被拒绝，因为没有谁能检查它报告的内容。
- 在 2.1.286 之前的 Claude Code 上，agent 不能用 `Edit` 修改带隐私值的行，只能改用 `Bash`。

## 钩子模式下的工具

| 工具 | 在钩子模式下 |
| --- | --- |
| `Bash`、`Read`、`Write`、`Edit`、`Glob`、`Grep`、`AskUserQuestion`、`NotebookEdit`、`SendUserFile`、`EnterWorktree`、`LSP`、`Monitor` | 可以用，本会话拿到过的占位符会还原成真实值 |
| 其他内置工具，如 `Agent`、`Skill` 和 `WebSearch`，以及 MCP 工具（`mcp__*`） | 可以用，收到的是占位符；只有用来找东西的名字（比如技能名）是真实的 |

这些工具成功返回的内容都会先检查再给模型看；只有 `ToolSearch` 的结果要到请求里才检查。无法检查结果，或无法保证数据键互不相同时，模型会收到一份工具自身格式的替代结果。最常用的工具有一份固定的替代结果，并用真实客户端确认过 Claude Code 会接受它。对其他工具，holdback 会去掉结果里的文字和数字，结束这一轮，并告诉你原因。`Read.type` 和 `Grep.mode` 这类格式里的固定词，以及任务和 agent 的编号会保持原样，即使它们在你的替换列表里。

后台命令结束时，Claude Code 会把它的说明告诉模型；没有说明的，就给出命令本身。holdback 让这段文字保留占位符。

## 会话与占位符

恢复或压缩会话后，该会话仍能使用已经获得的占位符。从别的会话分叉出来的会话、`/clear` 之后的会话，以及由另一个会话启动的会话，一开始没有任何占位符。支持还原的工具参数里如果有 holdback 给了别的会话的占位符（比如启动本会话的那个会话写的任务说明里带的），holdback 会拒绝这次调用，并让模型重新读取这个值：重新读那个文件或重跑显示过它的命令，本会话就会拿到同一个占位符。工具输出里本来就以文字形式出现的占位符（比如写在文件里的）按文字原样传下去。

钩子模式把占位符连同它们的值、会话和时间存在 `~/.local/state/holdback/values.json`，只有你能读。holdback 停下后，占位符仍留在对话里，所以恢复会话时还要用到。一个值只在它自己的会话里扩散。[清理保存的映射表](correct.md#清理保存的映射表)。只有代理见过的值留在内存里。

## 钩子模式拒绝工具调用时

缺少可执行文件、钩子与服务版本不兼容、认证失败或检测器尚未启动完成时，钩子会拒绝工具调用。调用前最多等待 100 秒，等待结果最多 270 秒。无法检查的结果按工具自身格式扣留。查不了的请求不会发出，Claude Code 会显示原因。`holdback doctor` 会检查 `PATH`、插件和服务使用的版本，以及连接服务所用的密钥。即使配了 HTTP 或系统代理，CLI 和钩子也会直连本地服务。

[测试过的版本](clients.md#测试过的版本)
