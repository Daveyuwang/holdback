# 1.x 的稳定性

从 1.0.0 起，每个 1.x 版本都保留本页列出的内容，会破坏这些内容的改动要等到 2.0.0。本页没有列出的内容可以在次版本中改变，[更新日志](../../CHANGELOG.md)会记下每一处这样的改动。

## 命令

| 命令 | 在 1.x 中 |
| --- | --- |
| `serve`、`run`、`init` 和 `init --undo`、`setup`、`service`、`doctor`、`status`、`review`、`keep`、`replace`、`prune`、`reset`、`--version` | 保留，`holdback --help` 列出的参数也都保留。`--json` 输出保留已有字段；其他输出供人阅读，可以改变。 |
| `hook` | 作为 Claude Code 插件的入口保留。它的回答遵循 Claude Code 的钩子格式。 |
| 单独的 `holdback`、`next`、`board`、`demo`、`audit`、`watch`、`lock`、`steer` | 保留命令名。它们属于预览：参数、`.holdback.toml`、`audit --json` 的输出和锁定文件（仓库 Git 目录里的 `holdback-locks.json`）都可以在次版本中改变。 |
| `spans` | 内部命令，供 holdback 的基准脚本使用，可能改变或移除。 |

## 占位符

占位符由方括号里的大写标签和编号组成，例如 `[PRIVATE_EMAIL_2]`。目前用到的标签有 `PRIVATE_PERSON`、`PRIVATE_EMAIL`、`PRIVATE_PHONE`、`PRIVATE_ADDRESS`、`PRIVATE_URL`、`PRIVATE_DATE`、`ACCOUNT_NUMBER` 和`SECRET`，替换列表里的值用 `PRIVATE_VALUE`。1.x 保留这个格式；新的检测模型可以增加标签。

## 变量、文件和路由

[环境变量](configuration.md#环境变量)和[保存的文件](configuration.md#保存的文件)两张表写明 1.x 保留什么。[代理路由](proxy.md#在-1x-中)也一样。

## 次版本中可以改变的内容

- 检测模型和规则：次版本可能替换早先版本保留的值，也可能保留早先版本替换的值。
- 状态页，以及工作台页面和它的 `/api/` 路由。
- `--json` 输出中新增的字段。
- 安全修复需要时，holdback 还原或拒绝的内容。更新日志会写明这项改动。
