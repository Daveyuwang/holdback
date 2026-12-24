# 配置

项目里的一个文件、环境变量，以及 holdback 保存的文件。

## 项目文件

仓库根目录的 `.holdback.toml` 写明你的检查命令和覆盖率报告。每一项都可以不写。

| `[oversight]` 里的键 | 内容 |
| --- | --- |
| `test_runners` | 运行测试的命令 |
| `lint_runners`、`typecheck_runners`、`build_runners` | 做其他检查的命令 |
| `not_checks` | 看起来像测试、其实不是的命令 |
| `coverage_paths` | 覆盖率报告，从仓库根目录算起 |

[示例](project.md#写明你的检查命令)

## 环境变量

| 变量 | 作用 | 在 1.x 中 |
| --- | --- | --- |
| `HOLDBACK_PORT` | 代理端口，默认 8787 | 保留 |
| `HOLDBACK_UPSTREAMS` | 额外的上游：`name=https://host/base,other=...` | 保留 |
| `HOLDBACK_KEY_ENV` | `holdback run codex` 从哪个变量读取上游密钥，默认 `OPENAI_API_KEY` | 保留 |
| `HOLDBACK_DETECTOR` | `distilled`（默认）或 `privacy-filter` | 保留；每个名字对应的模型可以更换 |
| `HOLDBACK_STUDENT_DIR` | 存放蒸馏模型文件的目录，用来代替下载 | 保留；目录里需要的文件随模型变化 |
| `HOLDBACK_MODEL_DIR` | Privacy Filter 的对应目录 | 保留；目录里需要的文件随模型变化 |
| `HF_ENDPOINT` | 下载模型用的 Hugging Face 镜像 | 保留 |
| `HOLDBACK_HOOKS` | 设为 `1` 打开钩子模式 | 保留 |
| `HOLDBACK_STATE_DIR` | 钩子模式保存映射表、`holdback serve` 写入客户端要发送的密钥的位置，默认 `~/.local/state/holdback` | 保留 |
| `HOLDBACK_CONFIG_DIR` | `holdback keep` 和 `holdback replace` 保存列表的位置，默认 `~/.config/holdback` | 保留 |
| `HOLDBACK_VERSION`、`HOLDBACK_INSTALL_DIR`、`HOLDBACK_ARCHIVE` | 供 `install.sh` 使用：要安装的版本（默认最新版）、安装目录（默认 `~/.local/bin`）、本地已有的压缩包 | 保留 |
| `HOLDBACK_DUMP` | 把每个脱敏后的请求追加到一个文件，供 holdback 自己的检查使用 | 可能改变 |

其他 `HOLDBACK_` 变量供 holdback 自己的测试使用，可能改变。

## 保存的文件

| 文件 | 内容 | 在 1.x 中 |
| --- | --- | --- |
| `HOLDBACK_STATE_DIR` 里的 `values.json` | 钩子模式保存的映射表：每个占位符和它的值、holdback 最早发现这个值的会话、能还原它的会话、会话里还有谁知道它，以及创建时间和最近使用时间；还有你在每个会话里打过的隐私值 | 保留 |
| `HOLDBACK_CONFIG_DIR` 里的 `lists.json` | 保留列表和替换列表，`{"keep": [...], "replace": [...]}`，可以另加 `"keep_kinds": [...]`，也可以手动编辑 | 保留 |
| `values.json` 旁边的 `sightings.log` | 值和上下文的掩码，每行一个 JSON 对象。升级会保留旧行 | 行的内容可能改变 |
| `HOLDBACK_STATE_DIR` 里的 `secret-<port>` | 该端口上 `holdback serve` 的密钥，每次启动都换新，`holdback` 命令和钩子模式发请求时都要带上 | 可能改变 |
| `HOLDBACK_STATE_DIR` 里的 `watch-<port>.html` | 打开该端口上 `holdback watch` 链接的页面 | 可能改变 |
| `HOLDBACK_STATE_DIR` 里的 `workbench.json` | 你在页面上忽略了什么、上次查看各会话的时间，以及正在盯的数字 | 可能改变 |
| `HOLDBACK_STATE_DIR` 里的 `next/` | 工作台发给各会话的消息，只有你能读 | 可能改变 |

每个 1.x 版本都能读取 0.6.1 及之后任何版本写下的 `values.json` 和 `lists.json`，并保留其中的条目；例外是 0.7.0之前的版本从代理请求里保存的值，0.7.0 或更新的版本第一次启动时会删除它们。改变这两个文件格式的版本会在更新日志里写明，并说明升级后哪些已保存的条目还能还原。较早的版本不一定能读取较新版本写下的文件。
