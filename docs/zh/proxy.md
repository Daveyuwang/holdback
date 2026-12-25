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

| 请求 | 处理 |
| --- | --- |
| 路径以 `/models` 或 `/models/<id>` 结尾的 `GET`，以及 Claude Code 的 `HEAD /api/hello`，都不带请求体 | 转发 |
| CORS 预检 | 在本地应答 |
| WebSocket 升级 | 426 |
| 未知的上游名 | 404 |
| 其他方法或路径，或者不该有请求体却带了 | 400，报错写明路径，其中的 ID 显示为 `*` |
| 保留和替换列表读不出来时的任何请求 | 502 |

被拒绝的请求不会发给上游。`holdback status` 按路径统计转发和拒绝的请求。次版本可以调整这个列表。

## 原样传递的内容

- **媒体：** 图片、PDF、编码后的二进制内容，Anthropic 图片和文档的来源 URL，以及 OpenAI 工具参数以外的 `image_url` 字段。
- **顶层设置：** `model`、`tool_choice`、`metadata`、`prompt_cache_key`、`reasoning`、`include`、`thinking`、`service_tier`、`stream_options`、`response_format`、`text` 和 `output_config`。Claude Code 会在 `metadata` 里放账号、设备和会话的 ID。
- **协议字段：** 工具参数以外的 `name`、各类 ID 和 `status` 等。
- **工具定义，** 其中的说明文字除外，会脱敏。
- **查询字符串和被转发的请求头值。**

请求的 `user` 和停止序列会脱敏。

## 工具参数

holdback 检查工具参数的键和值。请求里有重复的键，或者脱敏后键会合并时，请求会被拒绝。回复还原后无法保全所有键时，客户端收到 HTTP 502，流式回复则报错并结束。

流式参数收齐并检查后才交付，等待时普通文本照常输出。每条流最多暂存 32 MiB 的参数，超过就报错并结束。

## 状态页

`http://127.0.0.1:8787/_holdback` 显示代理是否运行、版本和检测模型。请在浏览器地址栏直接输入。总数和按路由的计数用 `holdback status` 查看。报错只写上游的名字，不显示地址。

`/_holdback/` 下的其他路由服务于 `holdback` 命令，可能在次版本中改变，请改用命令。

## 在 1.x 中

1.x 保留上面的上游名、`HOLDBACK_UPSTREAMS` 的写法和会脱敏的路径。次版本可以增加会脱敏的路径。
