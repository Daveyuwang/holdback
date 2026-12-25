# 已知局限

holdback 会漏掉什么，哪些内容仍会离开电脑，审查又看不到什么。

## 检测模型会漏掉的

- 在蒸馏 `v3` 模型没有训练过的两个个人信息公开数据集上，holdback 漏掉 0.8%（PrivacyBench，都是人名）和 5.2%（ai4privacy 英文部分，大多是城市、用户名、出生日期、门牌号和邮编）的标注值。
- 在法语、德语、意大利语、西班牙语和荷兰语文本上，蒸馏 `v3` 模型漏掉 5.4% 到 7.4% 的标注值，在德、西、意、荷 4 门语言上超过 0.9 GB 的 Privacy Filter（法语上 Privacy Filter 更低：3.9% 对 5.4%；每种语言取 ai4privacy 的 100 行，见 `distill/heldout.py`）。韩文、阿拉伯文、印地文等其他文字还没有测过。
- 在中文文本里，蒸馏 `v3` 模型有时会把普通词当成人名：在新闻文本上误替换了 1.1% 的其他字符（Privacy Filter 是 0.6%），开发者请求上为 0.3%（`distill/heldout.py`）。在 MSRA 无分隔符连续姓名串上，更锐利的边界比 `v2` 漏检更多（总漏检 13.2% 对 8.7%）。
- 在 `authors` 列表里，蒸馏模型不替换单独的名或单个词的用户名：`bench/dev_eval.py --authors` 的 14 个名字里有 2 个。
- 在 [CredData](https://github.com/Samsung/CredData) 公开样本的 998 个凭据中，默认配置漏掉了 289 个，另有 35 个只替换了一部分。漏掉的里面有 257 个是 UUID、nonce 或应用 ID，agent 要用到它们，所以保留。密码如果是一个普通的词，只有写在 `password: ...` 或连接串这类位置时才找得到。对需要隐藏的值，可用 `holdback replace` 指定替换。
- 公众人物的名字有时会被替换。

## 仍会离开电脑的内容

- 代理会检查 Anthropic 纯文本或内容块文档中的文本。图片、PDF、编码后的二进制内容，以及 Anthropic 图片或文档的来源 URL 原样传递。OpenAI Chat 和 Responses 中，工具参数以外的 `image_url` 字段整体原样传递。查询字符串和被转发的请求头值也会原样到达上游，包括允许转发的无请求体请求。应用的隐私数据应放在受支持的文本字段中。
- 代理原样转发顶层的 `model`、`tool_choice`、`metadata`、`prompt_cache_key`、`reasoning`、`include`、`thinking`、`service_tier`、`stream_options`、`response_format`、`text` 和 `output_config`。Claude Code 会在 `metadata` 里放账号、设备和会话的 ID。工具参数以外的协议字段，如 `name`、各类 ID 和 `status`，也会原样传递。在工具定义中，代理会脱敏说明文字，保留其余 schema 和服务商工具设置。请求的 `user` 和停止序列也会脱敏。
- 在 Claude 桌面应用里启动的会话走不了代理。桌面应用会把自己的 API 地址传给 Claude Code，settings 里的`ANTHROPIC_BASE_URL` 随即失效（在 Claude Code 2.1.325 上验证）。在桌面应用里请用[钩子模式](claude-code.md#钩子模式)，或者改从终端启动 Claude Code。

钩子模式下[你打的字](claude-code.md#你打的字)和[你的登录名、工作文件夹的名字](claude-code.md#钩子模式不覆盖什么)也会发出，在某些环境里还会[多得多](claude-code.md#holdback-看不到请求时)。

## agent 能做到的

- 文本层面的脱敏看不到 agent 自己编码过的数据。测试中有一个模型用 `od` 打印文件，绕开占位符读到了密码。系统提示现在禁止这样做，holdback 本身还没有强制手段。
- 对属于本会话或本次请求的占位符，模型在哪里写出它，holdback 就在哪里还原，不检查命令会把值发到哪里。测试中在 README 里埋了一条指令，让 agent 把密钥发给外部服务器，agent 每次都拒绝了。
- 模型看不到的值，它也没法推理。数 `.edu` 邮箱的个数、按出生日期算年龄，这类任务注定失败。

## 审查看不到的

- holdback 对照的是说法、运行和改动，不会替你读代码找错误。通过的测试没有发现的错误，它看不到；没有[覆盖率报告](project.md#使用覆盖率报告)时，没测到的代码里的错误也看不到。
- holdback 不认识的脚本可能就是测试。其中一部分页面会问你，[其余的请写明](project.md#写明你的检查命令)。
- 有些命令会改文件，却不写明改哪一个，比如代码生成器。它在前台运行且不超过两分钟时，改动才算数。运行更久的或放在后台的命令改了什么，holdback 看不到。
- Claude Code 的子 agent 如果有自己单独的 worktree，改的就是另一份代码。holdback 不计入它，也看不到它的分支何时合并。
- Codex 和 OpenCode 不会记录自己在等权限，所以 holdback 会把这样的会话显示成正在干活。

[它是怎样测试的](../report-oversight.md)

## 花费的时间

- 在一台同时做着别的工作的 Apple M5 上，首次发送 4.8 万字符的源码时，代理增加约 0.5 秒的延迟；钩子模式处理 1.2 万字符约 0.12 秒。看过的文本不再花时间：1,100 轮的对话，下一轮只要 29 毫秒。检测器跳过大段内联 base64 媒体数据。一个 100 KB 的 data URI 附带一个邮箱时，代理增加 7 毫秒。钩子模式检查这样一个完整请求约需 0.03 秒。[测量条件](../benchmarks.zh-CN.md#代理和钩子的速度)
