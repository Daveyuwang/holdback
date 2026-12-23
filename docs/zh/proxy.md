# 代理路由

客户端通过 `http://127.0.0.1:<端口>/<上游名>/` 加上服务商原来的路径访问代理。没有另外指定时，端口是 8787。

## 上游

| 上游名 | 转发到 |
| --- | --- |
| `anthropic` | `https://api.anthropic.com` |
| `openai` | `https://api.openai.com` |
| `deepseek` | `https://api.deepseek.com` |
| `deepseek-anthropic` | `https://api.deepseek.com/anthropic` |

用 `HOLDBACK_UPSTREAMS="name=https://host/base,other=http://127.0.0.1:8080"` 可以添加上游。你的 API 密钥会原样传给上游。

## 检查哪些内容

holdback 对三种 HTTP 协议做脱敏，普通 JSON 回复和流式回复都包括在内：Anthropic Messages、OpenAI Chat Completions 和 OpenAI Responses。

| 协议 | 会脱敏的 `POST` 路径结尾 |
| --- | --- |
| Anthropic Messages | `/messages`、`/messages/count_tokens` |
| OpenAI Chat Completions | `/chat/completions` |
| OpenAI Responses | `/responses` |

## 放行与拒绝

holdback 原样转发三种不带请求体的请求，包括路径以 `/models` 或 `/models/<id>` 结尾的 `GET`，以及 Claude Code 启动时发送的 `HEAD /api/hello`。代理在本地处理预检请求。WebSocket 升级返回 426，未知上游名返回 404。对已知上游，不支持的方法或路径，以及在无请求体路由上携带请求体的请求，均返回 400，报错写明方法和路径，路径里的 ID 显示为 `*`。纠正清单无法读取时，原本允许的请求返回 502。这些被拒绝的请求都不会发给上游。`holdback status` 会按路径统计转发和拒绝的请求。次版本可以调整这个列表。

## 状态页

公共页面 `http://127.0.0.1:8787/_holdback` 显示代理是否运行、版本和检测器。请在浏览器地址栏直接输入地址。运行 `holdback status` 可以查看替换总数和路由计数。经过认证的状态接口还提供最近请求的明细。状态和连接错误按配置名标识上游，并省略上游地址。

`/_holdback/` 下的路由服务于 `holdback` 命令和状态页，可能在次版本中改变：请改用对应的命令。

## 在 1.x 中

1.x 保留上面的上游名、`HOLDBACK_UPSTREAMS` 的写法和会脱敏的路径。次版本可以增加会脱敏的路径。
