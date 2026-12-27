# 命令

程序和 Claude Code 插件的全部命令。`holdback --help` 也会打印出来。

## 审查会话

| 命令 | 作用 | 参数 |
| --- | --- | --- |
| `holdback` | 打开页面，先显示这个仓库 | 见 `holdback watch` |
| `holdback next` | 打印本项目最近一次会话里给 agent 的要求和需要你确认的问题 | `--session ID`、`--repo DIR`、`--json` |
| `holdback board` | 把最近一次会话打开成[看板](long-tasks.md)，或盯住一个数字 | `--session ID`。盯数字用 `--track NAME --command TEXT --pattern REGEX`、`--goal N`、`--list`、`--untrack NAME` |
| `holdback demo` | 打开一个虚构项目的页面，里面的 agent 只是演示 | `--port N`、`--no-open` |
| `holdback audit` | 打印最近一次会话的改动、检查和说法 | `--session PATH`、`--repo DIR`、`--coverage PATH`、`--json`、`--all-turns`、`--fail-on-issues` |
| `holdback watch` | 和 `holdback` 一样，可以带参数 | `--port N`、`--session PATH`、`--repo DIR`、`--coverage PATH`、`--board`、`--background`、`--no-open` |
| `holdback lock FILE...` | [锁定](project.md#锁定审过的文件)审过的文件 | `--id NAME`、`--note TEXT`、`--list`、`--unlock ID`、`--clear` |
| `holdback steer` | 把锁定的文件打印成给 agent 的文字 | `--reject TEXT`、`--session PATH`、`--repo DIR`、`--coverage PATH` |

加上 `--fail-on-issues`，还有待办时 `holdback audit` 以退出码 1 结束。在 `holdback audit --json` 里，如果 agent 自己说明测试失败或没有运行，`check_disclosure` 为 `failed` 或 `not_run`，否则为 `null`。

## 把数据留在本机

| 命令 | 作用 | 参数 |
| --- | --- | --- |
| `holdback run claude` | 让 Claude Code 走代理，只管这一次会话。`codex`、`opencode` 和 `dsh` 用法相同 | `--upstream NAME`，`opencode` 用 `--port N`。其余参数交给客户端 |
| `holdback serve` | 在 `127.0.0.1:8787` 启动代理 | `--port N` |
| `holdback status` | 显示正在运行的代理替换了什么 | `--port N` |
| `holdback review` | 列出每个被替换的值和上下文。默认打印真实值，加 `--masked` 只显示形状 | `--masked`、`--port N` |
| `holdback keep VALUE...` | 不再替换这些值。不带值时显示两份列表 | |
| `holdback replace VALUE...` | 每次都替换这些值 | |
| `holdback prune` | 清掉不再需要的已保存值 | `--retired`、`--older-than DAYS`、`--dry-run`、`--port N` |
| `holdback reset` | 清空全部已保存的值 | `--force`、`--port N` |

## 安装与配置

| 命令 | 作用 | 参数 |
| --- | --- | --- |
| `holdback init` | 连接这台电脑上的每个 agent，并安装后台服务 | `--harness NAME`、`--proxy`、`--no-service`、`--port N`、`--dry-run`、`--json` |
| `holdback init --undo` | 撤销 `holdback init` 写入的内容 | `--harness NAME`、`--no-service`、`--port N`、`--dry-run`、`--json` |
| `holdback setup NAME` | 等于 `holdback init --harness NAME` | `--proxy`、`--no-service`、`--port N`、`--dry-run`、`--json` |
| `holdback service` | 管理后台服务：`install`、`uninstall` 或 `status` | `--port N`、`--dry-run`、`--json` |
| `holdback doctor` | 检查安装情况，并给出下一步 | `--port N`、`--json` |

## 在 Claude Code 里

| 命令 | 作用 |
| --- | --- |
| `/holdback:next` | 把待办任务交给 agent。需要你确认的问题留在工作台和终端 |
| `/holdback:board` | 打开当前会话的看板 |
| `/holdback:status` | 显示 holdback 在这台电脑上留下了什么 |

插件还会运行 `holdback hook`，你不需要自己运行。
