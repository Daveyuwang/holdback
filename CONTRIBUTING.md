# Contribute to holdback

Small fixes are welcome as a pull request. For a larger change, open an issue first, so that nobody works in vain.

## The most useful help

- **A value that was missed or wrongly replaced.** [Open an issue](https://github.com/Daveyuwang/holdback/issues/new/choose) with a made-up example.
- **Yellow that was wrong,** or something open that holdback did not show. Say which client you use and which command ran.
- **A step in the guide where you got stuck.**

Report a leak or a way around the protection privately, as [SECURITY.md](SECURITY.md) says.

## Build and test

You need Rust 1.88 or later.

```bash
cd rust/holdback
cargo build --release
cargo clippy --release --all-targets -- -D warnings
cargo test --release
```

The tests run two detector models. Start each once, so that it is downloaded: `holdback serve` (about 115 MB) and `HOLDBACK_DETECTOR=privacy-filter holdback serve` (about 0.9 GB).

| You changed | Also run |
| --- | --- |
| The page in `web/oversight` | `npm run build` there, then `cargo build --release`, then `npm test` |
| What is replaced (`precision.rs`, `credentials.rs`) | `uv run python bench/credential_eval.py --check` |
| What counts as open (`oversight/`) | `uv run python bench/review_eval.py --check` |
| Hook mode or the plugin | `uv run python bench/check_hook_tools.py`, which needs `claude` but no account |
| The guide or the site | `uv run website/build.py` and `node --test website/site.test.mjs` |

## Before you open a pull request

- Use made-up values only. No real name, address or key belongs in code, tests or issues.
- Add a test that fails without your change.
- Keep `docs/en` and `docs/zh` alike: the same pages with the same headings. If you write only one of the two languages, say so, and we add the other.
- holdback must never send what it could not check. When in doubt, refuse.
