# Set up a project

holdback works without a configuration. Tell it about your own scripts to make it exact.

## Name your checks

holdback recognizes common test, lint, type check and build commands. Name others in `.holdback.toml` at the root of the repository:

```toml
[oversight]
test_runners = ["scripts/verify_all.sh", "make check"]
lint_runners = ["make lint"]
not_checks = ["scripts/seed_db.sh"]
coverage_paths = ["coverage/lcov.info"]
```

`typecheck_runners` and `build_runners` work the same way. When holdback sees a command that sounds like a test, the page asks you, and your answer goes into this file.

## Use a coverage report

With a coverage report, holdback marks the changed lines that no test reached. It reads LCOV, coverage.py JSON, LLVM JSON and Go coverprofile files, and looks in the usual places when `coverage_paths` is not set. A report that is older than the code it describes is left out.

`holdback watch` and `holdback audit` also take a file with `--coverage`.

## Lock what you have reviewed

Lock a file once you have reviewed it. If an agent changes it later, it turns yellow. A lock does not prevent the change.

```bash
holdback lock tests/billing_test.rs
```

`holdback lock --list` shows the locks and `--unlock ID` removes one. `holdback steer --reject "Keep the old rounding"` prints your locks and that instruction as text for an agent.

## What is not read

A subagent of Claude Code keeps a record of its own, which holdback does not read yet. Its edits and tests do not count.
