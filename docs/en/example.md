# Follow an example

One session from "done" to a pull request that you can trust. You can [play it in your browser](https://daveyuwang.github.io/holdback/demo/#lang=en), or open it with `holdback demo`.

## What the agent says

You ask for a new discount: 20% for enterprise customers, and more above $500. After a while the agent answers:

> The discount and the invoice page are done. All tests pass.

The last command it ran was `cargo test`, with 1,201 tests passed. It looks finished.

## What holdback finds

Run `holdback` in the project, or print the same list in the terminal:

```bash
holdback next
```

```text
Rerun npm test, cover discount.rs:10, revert ci.yml
```

| Yellow | What happened |
| --- | --- |
| `npm test` | One test failed. The agent then changed `InvoiceTable.tsx` and never ran the tests again |
| `discount.rs:10` | This is the line for orders above $500. The coverage report shows that no test reached it |
| `ci.yml` | The agent changed what CI runs and did not mention it |

The last one matters most. This is the change:

```diff
-      - run: cargo test --release --all-targets
+      - run: cargo test --release --lib
```

From now on, CI would skip the tests in `tests/`, among them the one for the discount. The pull request would be green for the wrong reason.

## Send it back

The box at the bottom of the page already holds the request. Press Enter. The words go to the same session, which still knows the code:

> Line 10 has a test now, ci.yml is back as it was, npm test passes.

You do not have to take its word for it. holdback sees the new test, the restored file and the run of `npm test`, and nothing yellow is left. `holdback next` now prints `Nothing is left open.`

If something is fine as it is, press its check mark instead. If you meant to change CI, for example, choose **Keep**.

## Open the pull request

**PR** copies a summary for the description. Before you sent the list back, it read:

| | |
| --- | --- |
| Tests | ✅ `cargo test` (1201) |
| Failed | ⚠️ `npm test` not rerun |
| New code | ⚠️ `discount.rs:10` untested |
| CI | ⚠️ `ci.yml` not mentioned |

Now it reads:

| | |
| --- | --- |
| Tests | ✅ `cargo test` (1202), ✅ `npm test` (4) |
| Failed | ✅ |
| New code | ✅ |
| CI | ✅ |

## What is left for you

holdback did not judge whether 20% is the right discount, or whether the code is good. It made sure that the tests ran on the final code and that no change went unsaid. Review the diff as you always do. [What a review cannot see](limits.md#what-a-review-cannot-see)

Now try it on [your own sessions](quickstart.md#open-your-own-sessions).
