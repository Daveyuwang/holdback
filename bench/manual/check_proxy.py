"""Real end-to-end check of the proxy on three wire protocols, streaming, two-turn tool loop.

Start the test proxy in one shell:
  work=$(mktemp -d)
  export HOLDBACK_PORT=18787 HOLDBACK_STATE_DIR="$work/state" HOLDBACK_CONFIG_DIR="$work/config"
  export HOLDBACK_DUMP="$work/requests.jsonl"
  echo "$HOLDBACK_DUMP"
  HOLDBACK_UPSTREAMS=bailian=https://$BAILIAN_BASE_URL/compatible-mode holdback serve
In a second shell, run `uv run python bench/manual/check_proxy.py <printed dump path>`.
If choosing another test port, set HOLDBACK_PORT in both shells. Exit 0 means all three
returned the original tool recipient and a final reply, with both turns redacted in the dump."""
import json
import os
import re
import sys
from pathlib import Path
from uuid import uuid4

import anthropic
from openai import OpenAI

port = int(os.environ.get("HOLDBACK_PORT", 18787))
BASE = f"http://127.0.0.1:{port}"
NAME, EMAIL, PHONE = "Maria Gonzalez", "maria.gonzalez@gmail.com", "+1 415-555-0198"
PROMPT = (f"Customer record: Name: {NAME}, email {EMAIL}, phone {PHONE}. Her refund #R-4821 was approved today. "
          "Send her a short email confirming the refund using the send_email tool, then tell me in one sentence what you did.")
SCHEMA = {"type": "object", "properties": {"to": {"type": "string"}, "subject": {"type": "string"}, "body": {"type": "string"}},
          "required": ["to", "subject", "body"]}
# The proxy preserves tool definitions. This identifies our two turns in a shared request dump.
TOOL_DESCRIPTION = f"Send an email. Test run {uuid4()}."


def anthropic_case(model):
    c = anthropic.Anthropic(base_url=f"{BASE}/anthropic", max_retries=0)
    tools = [{"name": "send_email", "description": TOOL_DESCRIPTION, "input_schema": SCHEMA}]
    msgs = [{"role": "user", "content": PROMPT}]
    with c.messages.stream(model=model, max_tokens=1024, tools=tools, messages=msgs) as s:
        m1 = s.get_final_message()
    tu = next(b for b in m1.content if b.type == "tool_use")
    msgs += [{"role": "assistant", "content": [b.model_dump(exclude_none=True) for b in m1.content]},
             {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tu.id, "content": f"Email sent to {tu.input['to']}."}]}]
    with c.messages.stream(model=model, max_tokens=1024, tools=tools, messages=msgs) as s:
        m2 = s.get_final_message()
    return tu.input["to"], "".join(b.text for b in m2.content if b.type == "text")


def chat_case(model):
    c = OpenAI(base_url=f"{BASE}/deepseek/v1", api_key=os.environ["DEEPSEEK_API_KEY"], max_retries=0)
    tools = [{"type": "function", "function": {"name": "send_email", "description": TOOL_DESCRIPTION, "parameters": SCHEMA}}]
    msgs = [{"role": "user", "content": PROMPT}]
    kw = dict(model=model, tools=tools, extra_body={"thinking": {"type": "disabled"}})
    stream = c.chat.completions.create(messages=msgs, stream=True, **kw)
    args, call_id, text = "", None, ""
    for ch in stream:
        d = ch.choices[0].delta if ch.choices else None
        if d and d.tool_calls:
            for tc in d.tool_calls:
                call_id = tc.id or call_id
                args += tc.function.arguments or ""
        if d and d.content:
            text += d.content
    to = json.loads(args)["to"]
    msgs += [{"role": "assistant", "content": text or None, "tool_calls": [{"id": call_id, "type": "function", "function": {"name": "send_email", "arguments": args}}]},
             {"role": "tool", "tool_call_id": call_id, "content": f"Email sent to {to}."}]
    r2 = c.chat.completions.create(messages=msgs, **kw)
    return to, r2.choices[0].message.content or ""


def responses_case(model):
    c = OpenAI(base_url=f"{BASE}/bailian/v1", api_key=os.environ["BAILIAN_API_KEY"], max_retries=0)
    tools = [{"type": "function", "name": "send_email", "description": TOOL_DESCRIPTION, "parameters": SCHEMA}]
    inp = [{"role": "user", "content": PROMPT}]
    kw = dict(model=model, tools=tools, extra_body={"enable_thinking": False})
    with c.responses.stream(input=inp, **kw) as s:
        r1 = s.get_final_response()
    call = next(o for o in r1.output if o.type == "function_call")
    to = json.loads(call.arguments)["to"]
    inp += [o.model_dump(exclude_none=True) for o in r1.output]
    inp.append({"type": "function_call_output", "call_id": call.call_id, "output": f"Email sent to {to}."})
    with c.responses.stream(input=inp, **kw) as s:
        r2 = s.get_final_response()
    return to, r2.output_text or ""


def check_capture(dump: Path, start: int, model: str):
    with dump.open("rb") as f:
        f.seek(start)
        requests = [json.loads(line) for line in f if TOOL_DESCRIPTION.encode() in line]
    rows = [r for r in requests if r["model"] == model]
    if len(rows) != 2:
        raise ValueError(f"expected two new {model} requests in the dump, found {len(rows)}")
    key = "input" if "input" in rows[0] else "messages"
    if rows[0][key][0] != rows[1][key][0]:
        raise ValueError("turn 2 mutated turn 1's resent message prefix (prompt cache broken)")
    for turn, row in enumerate(rows, 1):
        sent = json.dumps(row, ensure_ascii=False)
        if any(value in sent for value in (NAME, EMAIL, PHONE, "415-555-0198")):
            raise ValueError(f"request {turn} contains an original fixture value")
        email = re.search(r"email (\[[A-Z][A-Z_]*_\d+\]), phone", sent)
        if not email:
            raise ValueError(f"request {turn} is missing the email placeholder in the customer record")
        has_receipt = f"Email sent to {email[1]}." in sent
        if has_receipt != (turn == 2):
            raise ValueError(f"request {turn} does not match its turn in the tool loop")


def main():
    if port == 8787:
        sys.exit("Port 8787 is for daily use. Start the test proxy on a separate port.")
    path = sys.argv[1] if len(sys.argv) == 2 else os.environ.get("HOLDBACK_DUMP")
    if not path or len(sys.argv) > 2:
        sys.exit("Usage: check_proxy.py <test proxy dump file>, or set HOLDBACK_DUMP")
    dump = Path(path)
    cases = [(anthropic_case, "claude-haiku-5-5"), (chat_case, "deepseek-flash"), (responses_case, "qwen3.8-flash")]
    passed = 0
    for case, model in cases:
        try:
            start = dump.stat().st_size if dump.exists() else 0
            to, final = case(model)
            if to != EMAIL or not final.strip():
                raise ValueError("expected the restored tool recipient and a final reply")
            check_capture(dump, start, model)
            print(f"PASS  {model}: recipient restored, final reply received, two redacted requests recorded")
            passed += 1
        except Exception as e:
            print(f"FAIL  {model}: {type(e).__name__}: {str(e)[:300]}")
    print(f"{passed}/{len(cases)} passed")
    return 0 if passed == len(cases) else 1


if __name__ == "__main__":
    sys.exit(main())
