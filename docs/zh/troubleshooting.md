# 排查问题

找到你看到的现象。这里没有的，运行 `holdback doctor`，它的最后一行会给出下一步。

## 页面上没有会话

holdback 列出的是 Claude Code、Codex 和 OpenCode 为当前 Git 仓库保存的会话。请到 agent 工作过的文件夹里运行 `holdback`。要看别的项目，用页面左下角切换。[所有项目都在一处](several-agents.md#所有项目都在一处)

## 页面要求重新打开

每次启动都有自己的密钥。再运行一次 `holdback`，打开它打印的链接。

## 测试通过了，黄色还在

一次运行要覆盖原来的失败才算数：同一条命令或范围更大的命令，并且在最后一次改动之后。看不到结果的运行不算，例如输出经过管道、又没有打印总结。[写明你自己的测试命令](project.md#写明你的检查命令)；确实没问题的，点对勾忽略。

## 消息没有送到 agent

- **Codex** 在会话关闭后也能接受排队的消息。如果页面提示已入队或入队结果未知，请先在 Codex 里打开同一个会话，查看队列再决定是否重试。
- **Claude Code** 需要 1.1.0 或更新的插件。[更新插件](install.md#更新)，并重启会话。
- **已复制**表示你需要自己将文字粘贴到会话里。[你的话会送到哪里](send.md#你的话会送到哪里)

## agent 连不上模型

客户端指向了代理，但代理没有应答。重新启动它：

```bash
holdback service install
```

如果你已经卸载了 holdback，请重新安装，运行 `holdback init --undo`，然后再卸载。[关闭 holdback](install.md#关闭-holdback)

## 所有工具调用都被拒绝

钩子模式无法检查时，工具不会执行，请求也不会发出，Claude Code 会显示原因。先运行 `holdback doctor`。如果 `holdback` 命令已经不在，重新安装它，或在 `~/.claude/settings.json` 里关掉钩子模式。

## 我的消息被拦下了

消息里有密钥或密码，而 holdback 不能确定它会留在本机。请把它放进文件，在消息里写文件名，或者等第一次回答之后再发。[为什么会这样](hook-mode.md#钩子模式不覆盖什么)

## 看到的是 `[PRIVATE_EMAIL_2]`，不是真实值

这是钩子模式在起作用：会话里保留占位符，你的文件里是真实值。在终端里可以改用[代理](claude-code.md#在终端里走代理)，屏幕上就是真实值。想一直放行某个值，用 [`holdback keep`](correct.md#保留或替换一个值)。

## 漏掉或误替换了一个值

先[纠正它](correct.md)，再用虚构的样例[报告](correct.md#报告错误)。

## 回答里说 holdback 有 bug

holdback 只在这一个请求或会话上停了下来。这个请求没有发出任何内容，其余照常工作。`holdback serve` 或工作台的输出会写明出错的源码位置，不含你的文字。请[把那一行报告给我们](https://github.com/Daveyuwang/holdback/issues)。后台服务的日志在哪里，`holdback service status` 会告诉你。

## doctor 的结果

| `state` | 情况 | 下一步 |
| --- | --- | --- |
| `ready` | 代理在运行且已有流量，或已配置的客户端不需要代理 | `holdback status` 查看替换了什么 |
| `port_in_use` | 端口被别的程序占用 | doctor 给出查找该程序的 `lsof` 命令，以及可用于 `holdback serve --port` 和 `holdback init --port` 的空闲端口 |
| `stale_binary` | 正在运行的代理与当前可执行文件版本不同 | 从 1.1.9 起，一小时没有请求后它会自己换成当前版本。`holdback service install --port <port>` 立即更换 |
| `missing_model` | 有客户端需要代理，但检测模型尚未缓存 | `holdback serve --port <port>` 会下载一次（约 115 MB），`HF_ENDPOINT` 可指定镜像 |
| `missing_key` | Codex 已接入代理，但没有 API key | 设置 key，或执行 `holdback init --undo --harness codex`。用 ChatGPT 登录时，`holdback watch` 可以事后审查会话，但不保护任何请求 |
| `proxy_down` | 客户端已接入代理，但没有代理应答 | `holdback service install` 或 `holdback serve` |
| `custom_gateway` | 客户端保留了自己的网关地址 | `HOLDBACK_UPSTREAMS="gateway=<URL>" holdback service install --port <port>`，再把客户端指向 `http://127.0.0.1:<port>/gateway` |
| `needs_fix` | 其他检查未通过 | 按该检查给出的修法处理 |
| `not_configured` | 没有配置任何客户端 | `holdback init` |

`holdback status` 第一行给出代理的版本、端口和检测模型，最后一行给出启动以来的流量。`holdback serve` 会在加载模型前检查端口，端口被占用时立即失败，并给出同样的建议。

## doctor 检查什么

端口在监听，不等于请求受到保护，所以 doctor 分开报告四件事：

| 行 | 含义 |
| --- | --- |
| model ready | 固定版本的检测模型已缓存，且每个文件的 SHA-256 都对得上。doctor 不会下载模型。 |
| proxy listening | 端口上是本版本的 holdback。若是其他版本，或端口被别的程序占用，doctor 会指明。 |
| client configured | 哪些客户端把请求发给代理，哪些用钩子模式，哪些保留了自己的网关。 |
| traffic observed | 代理启动以来已脱敏并发往上游的请求数，以及已回答的钩子事件数。 |

doctor 最后给出一条 `next:`。加 `--json` 时，stdout 仍是可解析的 JSON，并在原有字段之外增加 `state`、`next`、`readiness` 和 `limits`。需要修复时退出码为 1，stderr 也会给出下一步。
