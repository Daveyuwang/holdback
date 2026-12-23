# Proxy routes

Clients reach the proxy at `http://127.0.0.1:<port>/<upstream>/`, followed by the provider's own path. The port is 8787 unless you choose another.

## Upstreams

| Upstream name | Forwards to |
| --- | --- |
| `anthropic` | `https://api.anthropic.com` |
| `openai` | `https://api.openai.com` |
| `deepseek` | `https://api.deepseek.com` |
| `deepseek-anthropic` | `https://api.deepseek.com/anthropic` |

Add upstreams with `HOLDBACK_UPSTREAMS="name=https://host/base,other=http://127.0.0.1:8080"`. Your API key passes through to the upstream unchanged.

## What is checked

holdback redacts three protocols over HTTP, with plain JSON or streamed replies: Anthropic Messages, OpenAI Chat Completions and OpenAI Responses.

| Protocol | Redacted `POST` paths end in |
| --- | --- |
| Anthropic Messages | `/messages`, `/messages/count_tokens` |
| OpenAI Chat Completions | `/chat/completions` |
| OpenAI Responses | `/responses` |

## What is passed on or refused

holdback forwards bodyless `GET` requests on paths ending in `/models` or `/models/<id>` and the bodyless `HEAD /api/hello` that Claude Code sends at startup. The proxy handles preflights locally. It rejects WebSocket upgrades with 426 and unknown upstream names with 404. For a known upstream, an unsupported method or path, or a body on a bodyless route, returns 400. The error shows the method and a path with IDs masked as `*`. If the correction policy cannot be read, an otherwise eligible request returns 502. None of these refusals reaches the upstream. `holdback status` counts forwarded and refused requests by path. A minor release can change this list.

## Status page

The public page at `http://127.0.0.1:8787/_holdback` shows that the proxy is running, its version and its detector. Type its address into your browser. Run `holdback status` for replacement totals and route counts. The authenticated status endpoint also supplies recent request details. Status and connection errors identify configured upstreams by name and omit their addresses.

The routes under `/_holdback/` serve the `holdback` command and the status page and can change in a minor release: use the commands instead.

## In 1.x

1.x keeps the upstream names above, the syntax of `HOLDBACK_UPSTREAMS` and the redacted paths. A minor release can add a redacted path.
