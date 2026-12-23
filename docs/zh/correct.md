# 纠正替换

holdback 可能遮住一个无害的词，也可能漏掉一个隐私数据。两种都可以纠正，下一个请求就生效。

## 查看替换了什么

```bash
holdback review --masked
```

`holdback review` 在终端里打印真实值、替换次数和首次出现的上下文。`holdback review --masked` 显示字符形状。Unicode 数字变为 `9`，非 ASCII 字母变为 `文`，其他非 ASCII 符号变为 `x`。空格和 ASCII 标点仍会体现原文结构。钩子模式把这些形状写入 `sightings.log`。打开其他用户可读的旧日志时，holdback 会先将已有行复制到私有文件，再追加记录。旧行保留写入时的掩码，分享前请先检查。

## 保留或替换一个值

```bash
holdback keep staging-db
holdback replace "Project Nightingale"
```

`keep` 之后，holdback 不再替换这个值；`replace` 之后，每次都替换。不带值运行 `holdback keep`，会显示两份列表。

它们存在 `~/.config/holdback/lists.json`。同一文件里的 `keep_kinds` 写明你[放行](privacy.md#放行一部分)的种类，例如 `["private_email", "private_phone"]`。

这个文件读不出来时，holdback 会停下：不启动、不转发请求，也不允许工具调用，`keep` 和 `replace` 会让文件保持原样。修好内容或权限后重试即可，正在运行的代理会在下一个请求恢复。日志和 `holdback status` 会指出错误。

## 清理保存的映射表

钩子模式把占位符存在一个只有你能读的文件里，因为恢复会话时还要用。`holdback prune` 清掉已经退役或在任何会话里都不能还原的条目，`--older-than DAYS` 清掉这么多天没用过的，`--dry-run` 先看看会清掉什么。`holdback reset --force` 清空整个文件，之后再恢复旧会话，里面的占位符就无法还原。

每个 `HOLDBACK_STATE_DIR` 只归一个代理使用。再开一个时，给它单独的端口和目录。

## 报告错误

误替换或漏检，请用虚构的样例[提 issue](https://github.com/Daveyuwang/holdback/issues/new/choose)。

隐私保证失效，请按[安全报告说明](../../SECURITY.md)私下报告。
