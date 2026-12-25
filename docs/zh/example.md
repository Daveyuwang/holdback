# 跟着例子走一遍

一个会话，从 agent 说"做完了"，到一个放心的 pull request。可以[在浏览器里亲手操作](https://daveyuwang.github.io/holdback/demo/#lang=zh)，也可以用 `holdback demo` 打开它。

## agent 怎么说

你要它加一档折扣：企业客户打八折，500 美元以上再多一些。过了一会儿它回答：

> 折扣和发票页都改好了，测试全部通过。

它最后跑的命令是 `cargo test`，1,201 个测试通过。看起来没问题。

## holdback 发现了什么

在项目里运行 `holdback`，或者在终端里打印同一份清单：

```bash
holdback next
```

```text
重跑 npm test，给 discount.rs:10 补测试，改回 ci.yml
```

| 黄色 | 实际情况 |
| --- | --- |
| `npm test` | 有一个测试失败。agent 之后又改了 `InvoiceTable.tsx`，再也没有重跑 |
| `discount.rs:10` | 正是 500 美元以上那一档。覆盖率报告显示没有测试跑到这一行 |
| `ci.yml` | agent 改了 CI 跑的内容，却没有提 |

最后一条最要紧。它改的是：

```diff
-      - run: cargo test --release --all-targets
+      - run: cargo test --release --lib
```

从此 CI 会跳过 `tests/` 里的测试，包括折扣的那个。pull request 会显示通过，但理由是错的。

## 送回去

页面底部的输入框里已经写好了要求，按回车就行。这些话会送到同一个会话，它还记得这些代码：

> 第 10 行补了测试，ci.yml 已改回，npm test 通过。

你不必只听它说。holdback 看到了新的测试、改回的文件和 `npm test` 的结果，黄色全部消失。`holdback next` 这时会打印 `Nothing is left open.`

本来就没问题的，点它的对勾。比如你确实想改 CI，就选**保留**。

## 开 pull request

**PR** 会复制一份摘要，可以贴进说明里。送回去之前是这样：

| | |
| --- | --- |
| 测试 | ✅ `cargo test` (1201) |
| 失败 | ⚠️ `npm test` 没重跑 |
| 新代码 | ⚠️ `discount.rs:10` 没测到 |
| CI | ⚠️ `ci.yml` 没提到 |

现在是这样：

| | |
| --- | --- |
| 测试 | ✅ `cargo test` (1202)，✅ `npm test` (4) |
| 失败 | ✅ |
| 新代码 | ✅ |
| CI | ✅ |

## 还要你来做的

holdback 不判断八折合不合适，也不判断代码好不好。它确保测试跑的是最终的代码，也没有哪处改动瞒着你。diff 还是要照常审查。[审查看不到的](limits.md#审查看不到的)

现在用[你自己的会话](quickstart.md#打开自己的会话)试试。
