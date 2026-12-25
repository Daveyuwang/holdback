# 纠正替换

holdback 可能遮住一个无害的词，也可能漏掉一个隐私数据。两种都可以纠正，下一个请求就生效。

## 查看替换了什么

```bash
holdback review --masked
```

它按字符形状列出每个替换过的值，附上次数和前后文：数字显示为 `9`，其他文字的字母和符号显示为 `文` 和 `x`。空格和标点会保留，分享前请先看一遍。不加 `--masked` 时打印真实值。

钩子模式还把这些形状写进 `sightings.log`。旧版本写下的行保留当时的掩码。

## 保留或替换一个值

```bash
holdback keep staging-db
holdback replace "Project Nightingale"
```

`keep` 之后，holdback 不再替换这个值；`replace` 之后，每次都替换。不带值运行 `holdback keep`，会显示两份列表。

列表存在 `~/.config/holdback/lists.json`。同一文件里的 `keep_kinds` 写明你[放行](privacy.md#放行一部分)的种类，例如 `["private_email", "private_phone"]`。

这个文件读不出来时，holdback 不转发请求，也不允许工具调用。修好内容或权限后，下一个请求就恢复。`holdback status` 会指出错误。

## 清理保存的映射表

钩子模式把占位符存在一个只有你能读的文件里，因为恢复会话时还要用。

| 命令 | 清掉什么 |
| --- | --- |
| `holdback prune` | 没有会话再需要的值 |
| `holdback prune --older-than DAYS` | 这么多天没用过的值 |
| `holdback reset --force` | 全部。之后再恢复旧会话，里面的占位符无法还原 |

给 `holdback prune` 加 `--dry-run`，可以先看会清掉什么。每个 `HOLDBACK_STATE_DIR` 只归一个代理使用，再开一个时，给它单独的端口和目录。

## 报告错误

误替换或漏检，请用虚构的样例[提 issue](https://github.com/Daveyuwang/holdback/issues/new/choose)。

隐私保证失效，请按[安全报告说明](../../SECURITY.md)私下报告。
