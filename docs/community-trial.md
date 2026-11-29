# Community trial for holdback 0.2.3

## Bluesky · Rust developers

```text
When a coding agent reads Cargo.toml, it needs the crate version. The maintainer’s email can stay on your machine. Try holdback 0.2.3 on a made-up line of Rust output. What did it hide that your agent needed? #RustLang

https://github.com/Daveyuwang/holdback#install
```

## Hugging Face · holdback-student model discussions

**Which parts of a developer log should a privacy filter keep?**

A coding agent reading a support ticket might need the port number to fix a connection error. The email
address next to it can stay on the user's machine. In holdback, a 28M-parameter model marks candidate
spans, then rules decide which text the agent still needs. Try both steps locally on macOS or Linux.
The first run downloads the model and needs no API key.

```bash
curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/v0.2.3/install.sh | HOLDBACK_VERSION=v0.2.3 sh
printf '%s\n' '{"texts":["Email dev@example.com about port 5432."]}' | ~/.local/bin/holdback spans /dev/stdin
```

For this input, both `detected` and `refined` contain just `[6,21,"private_email"]`. That span covers the
email address. The port is still available to the agent. Try the Rust line
`const TEST_SEED: u128 = 19999999999999999999999999999999999991;`. The detector marks the last 22
digits as an account number. The rules extend that span to all 38 digits. A coding agent working on the
test would need the seed intact. [Model card](https://huggingface.co/limbo23/holdback-student)

Which ordinary tool output have you seen a detector get wrong? A short invented example, the span it picked,
and the text you wanted it to keep would help us choose the next test case. You can also file a made-up example
with its `refined` array. [Report a wrong replacement or a missed value](https://github.com/Daveyuwang/holdback/issues/new/choose)

If holdback detected a value and still sent it upstream, please report it privately. [Private reporting](https://github.com/Daveyuwang/holdback/security/advisories/new)

## Maintainer notes

The [Hugging Face discussion](https://huggingface.co/limbo23/holdback-student/discussions/1) opened on November 26, 2026.
The Bluesky post is pending. Reply to reports within two days. Summarize the Hugging Face feedback on December 10.
[Bluesky guidelines](https://bsky.social/about/support/community-guidelines) · [Model discussions](https://huggingface.co/limbo23/holdback-student/discussions) · [Hub discussion guide](https://huggingface.co/docs/hub/repositories-pull-requests-discussions)
