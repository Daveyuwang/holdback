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

| Request | Answer |
| --- | --- |
| `GET` on `/models` or `/models/<id>`, and Claude Code's `HEAD /api/hello`, all without a body | Forwarded |
| CORS preflight | Answered locally |
| WebSocket upgrade | 426 |
| Unknown upstream name | 404 |
| Any other method or path, or a body where none belongs | 400. The error shows the path with IDs masked as `*` |
| Any request while the keep and replace lists cannot be read | 502 |

A refused request never reaches the upstream. `holdback status` counts forwarded and refused requests by path. A minor release can change this list.

## What passes unchanged

- **Media:** images, PDFs, encoded binary content, the source URLs of Anthropic images and documents, and OpenAI `image_url` fields outside tool arguments.
- **Top-level settings:** `model`, `tool_choice`, `metadata`, `prompt_cache_key`, `reasoning`, `include`, `thinking`, `service_tier`, `stream_options`, `response_format`, `text` and `output_config`. Claude Code puts its account, device and session IDs in `metadata`.
- **Protocol fields** outside tool arguments, such as `name`, IDs and `status`.
- **Tool definitions,** except for their descriptions, which are redacted.
- **Query strings and forwarded header values.**

The request's `user` and its stop sequences are redacted.

## Tool arguments

holdback checks the keys and the values of tool arguments. It refuses a request that has duplicate keys or whose keys would merge after redaction. If restored arguments of a reply cannot keep all their keys, the client gets HTTP 502, or the stream ends with an error.

Streamed arguments are delivered once they are complete and checked. Ordinary text keeps streaming meanwhile. One stream can hold up to 32 MiB of pending arguments. Beyond that it ends with an error.

## Status page

`http://127.0.0.1:8787/_holdback` shows that the proxy is running, its version and its detector. Type the address into your browser. For totals and counts by route, run `holdback status`. Errors name an upstream and never show its address.

The other routes under `/_holdback/` serve the `holdback` command and can change in a minor release. Use the commands instead.

## In 1.x

1.x keeps the upstream names above, the syntax of `HOLDBACK_UPSTREAMS` and the redacted paths. A minor release can add a redacted path.
