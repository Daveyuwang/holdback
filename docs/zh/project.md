# 配置项目

不配置也能用。告诉 holdback 你自己的脚本，它会判断得更准。

## 写明你的检查命令

holdback 认识常见的测试、静态检查、类型检查和构建命令。其他命令写在仓库根目录的 `.holdback.toml` 里：

```toml
[oversight]
test_runners = ["scripts/verify_all.sh", "make check"]
lint_runners = ["make lint"]
not_checks = ["scripts/seed_db.sh"]
coverage_paths = ["coverage/lcov.info"]
```

`typecheck_runners` 和 `build_runners` 用法相同。看到像是测试的命令时，页面会问你，你的回答会写进这个文件。

## 使用覆盖率报告

有覆盖率报告时，holdback 会标出没有测试执行到的改动行。它能读 LCOV、coverage.py JSON、LLVM JSON 和 Go coverprofile 格式。没有写 `coverage_paths` 时，它会在常见位置查找。比代码更旧的报告不会使用。

`holdback watch` 和 `holdback audit` 也可以用 `--coverage` 指定文件。

## 锁定审过的文件

审过的文件可以锁定。之后如果 agent 改了它，它会变成黄色。锁定不会阻止改动。

```bash
holdback lock tests/billing_test.rs
```

`holdback lock --list` 列出所有锁，`--unlock ID` 解开一个。`holdback steer --reject "Keep the old rounding"` 把锁定的文件和这条要求打印成给 agent 的文字。

## 还没有读取的内容

Claude Code 的子 agent 如果有自己单独的 worktree，就不计入。[其余的都计入](review.md#子-agent-的工作)。
