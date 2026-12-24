# Troubleshooting

Start with `holdback doctor`. Its last line names the next step.

## What doctor checks

A listening port does not mean that anything is protected, so doctor reports four facts:

| Line | Means |
| --- | --- |
| model ready | The pinned detector files are cached and match their SHA-256 sums. Doctor never downloads them. |
| proxy listening | A holdback of this version answers on the port. Doctor names another version, or another program that holds the port. |
| client configured | Which clients send their requests to the proxy, which use hook mode, and which keep their own gateway. |
| traffic observed | Requests redacted and sent upstream, and hook events answered, since the proxy started. |

Doctor ends with one `next:` step. With `--json`, stdout stays parseable and adds `state`, `next`, `readiness` and `limits` to the earlier fields. When something needs fixing, the exit status is 1 and stderr repeats the next step.

## What doctor says

| `state` | What happened | Next step |
| --- | --- | --- |
| `ready` | The proxy runs and has seen traffic, or the configured clients need no proxy | `holdback status` shows what was replaced |
| `port_in_use` | Another program holds the port | Doctor names the `lsof` command that finds it and a free port for `holdback serve --port` and `holdback init --port` |
| `stale_binary` | The running proxy is another version than this binary | Since 1.1.9 it changes over by itself after an hour without requests. `holdback service install --port <port>` does it now |
| `missing_model` | A client needs the proxy and the detector is not cached | `holdback serve --port <port>` downloads it once (about 115 MB); `HF_ENDPOINT` picks a mirror |
| `missing_key` | Codex is routed to the proxy without an API key | Set the key, or `holdback init --undo --harness codex`. With ChatGPT sign-in, `holdback watch` reviews a session afterwards and protects no request |
| `proxy_down` | Clients are routed to the proxy and nothing answers | `holdback service install` or `holdback serve` |
| `custom_gateway` | A client keeps its own gateway URL | `HOLDBACK_UPSTREAMS="gateway=<URL>" holdback service install --port <port>`, then point the client at `http://127.0.0.1:<port>/gateway` |
| `needs_fix` | Another check failed | The fix that check names |
| `not_configured` | No client is set up | `holdback init` |

`holdback status` starts with the proxy's version, port and detector and ends with the traffic since it started. `holdback serve` checks the port before it loads the model, so a taken port fails at once with the same advice.

## A message does not reach the agent

- The page copies the text and leaves it in the box, so nothing is lost.
- The plugin must be 1.1.0 or newer. [Update it](install.md#update), and restart the session.
- OpenCode, closed sessions and sessions without the plugin get the text through your clipboard. [Where your words go](send.md#where-your-words-go)

## The page asks for a new link

Every start has its own key. Run `holdback` again and open the link that it prints.

## Yellow stays after the test passed

holdback counts a run when it covers the failure: the same command or a larger one, after the last change. It leaves out a run whose result it cannot see, for example when the output goes through a pipe and shows no summary. [Name your own test commands](project.md#name-your-checks), and close what is fine with its check mark.

## Every tool call is refused

Hook mode lets no tool run and no request leave when it cannot check them. Claude Code shows why. Run `holdback doctor`. If the `holdback` command is gone, install it again or switch hook mode off in `~/.claude/settings.json`.

## An answer names a bug in holdback

holdback stopped at this one request or session. Nothing of the request was sent, and everything else goes on. The output of `holdback serve` or of the workbench names the place in the source and none of your text. Please [report that line](https://github.com/Daveyuwang/holdback/issues). For the background service, `holdback service status` says where its log is.

## A value is missed or wrongly replaced

[Correct it](correct.md), and [report it](correct.md#report-a-mistake) with a made-up example.
