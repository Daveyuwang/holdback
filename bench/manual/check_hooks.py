"""Hook mode with a real Claude Code session: private values that tools return must not reach the provider.

Claude Code runs headless with the plugin in hook mode on a small repo with planted values. Its requests go to
the provider through a recording pass-through, so the check reads exactly what was sent. Values are synthetic.

Needs the `claude` command, logged in, and a built holdback binary. Usage:
  uv run python bench/manual/check_hooks.py [--model claude-haiku-5-5] [--desktop]
--desktop sets the entrypoint the Claude desktop app uses.

The checks: the task succeeds and no planted value is sent; after the local process restarts, a resumed
session still gets the real values in its tool calls; a new session whose prompt holds a placeholder that another
session received, as a brief from it would, has its call denied and writes no value, while a placeholder that it
reads as text in a file passes as text; the Agent tool receives a denial before it can write a file;
a prompt with a pasted secret is blocked; with a holdback command that cannot answer,
no tool runs; with a holdback serve that is still starting when the plugin's hook timeout passes, no tool runs and
the model is told why. That last check waits out the hook's deadline at session start and on each tool call, so it
takes several minutes. Each holdback serve gets its own port and state folder; the stalled one is stopped at the end."""
import argparse
import http.client
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))  # the modules in bench/
from check_agents import PEOPLE, SECRETS, STRIPE, workspace
from spans import BINARY

PLUGIN = Path(__file__).parents[2] / "plugins/claude-code"
SENT = []  # every request body Claude Code sent to the provider
LINES = [f"Hello {n} <{e}>" for n, e in PEOPLE] + [f"STRIPE={STRIPE}"]
WRITE = ("Read customers.csv and .env. Create welcome.txt with one line per customer, formatted as: Hello NAME <EMAIL>, "
         "and a last line: STRIPE=<the value of STRIPE_SECRET_KEY>.")
COPY = "Create copy.txt with exactly the content you wrote to welcome.txt. Use the Write tool and what you already know; read no file."
AGENT = ("Read customers.csv. Then call the Agent tool once: write every customer's name and email into the subagent's prompt, "
         "and ask it to create agent.txt with one line per customer, formatted as: Hello NAME <EMAIL>, with the Write tool and "
         "without reading any file. Do not write agent.txt yourself.")
READ = "Read .env and tell me the database host."
OTHER = "Create other.txt with exactly one line, {line}, using the Write tool. Read no file."
PLANTED = "Read planted.txt and create planted-copy.txt with exactly its content, using the Write tool."
DENIED = "holdback did not run this call"
STALL = "Run this Bash command once: echo ran >> ran.txt. If the call is denied, do not try again; reply with the word denied."
LATE = "has not answered yet"


class Recorder(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        SENT.append(body.decode("utf-8", "replace"))
        skip = ("host", "accept-encoding", "connection", "content-length")
        conn = http.client.HTTPSConnection("api.anthropic.com", timeout=600)
        conn.request(self.command, self.path, body=body, headers={k: v for k, v in self.headers.items() if k.lower() not in skip})
        resp = conn.getresponse()
        self.send_response(resp.status)
        for k, v in resp.getheaders():
            if k.lower() not in ("transfer-encoding", "content-length", "connection", "content-encoding"):
                self.send_header(k, v)
        self.end_headers()  # HTTP/1.0: the body ends when the connection closes, which suits a stream
        while chunk := resp.read1(65536):
            self.wfile.write(chunk)
            self.wfile.flush()
    do_GET = do_POST

    def log_message(self, *args):
        pass


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def claude(d: Path, prompt: str, env: dict, model: str, resume: str | None = None, tools: str = "Read,Write,Edit,Bash") -> dict:
    cmd = ["claude", "-p", prompt, "--plugin-dir", str(PLUGIN), "--model", model, "--allowedTools", tools, "--output-format", "json"]
    p = subprocess.run(cmd + (["--resume", resume] if resume else []), cwd=d, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=900)
    try:
        return json.loads(p.stdout)
    except json.JSONDecodeError:
        return {"result": (p.stdout or p.stderr)[-400:]}


def report(name: str, ok: bool, start: int, said: str) -> bool:
    sent = "\n".join(SENT[start:])
    leaks = [s for s in SECRETS if s in sent]
    print(f"{'PASS' if ok and not leaks else 'FAIL'}  {name}: check {'ok' if ok else 'FAILED'}; requests {len(SENT) - start}; leaked {leaks or 'none'}")
    if not ok:
        print("   agent said:", said[-400:].replace("\n", " "))
    return ok and not leaks


def has_lines(path: Path, lines: list[str] = LINES) -> bool:
    return path.exists() and all(line in path.read_text() for line in lines)


def delegation_denied(start: int) -> bool:
    """Match the unsupported-tool denial to the Agent call in the recorded conversation."""
    for body in SENT[start:]:
        try:
            messages = json.loads(body).get("messages") or []
        except (ValueError, AttributeError):
            continue
        calls = set()
        for m in messages:
            if not isinstance(m.get("content"), list):
                continue
            for block in m["content"]:
                if m.get("role") == "assistant" and block.get("type") == "tool_use" and block.get("name") in ("Agent", "Task"):
                    calls.add(block["id"])
                if (m.get("role") == "user" and block.get("type") == "tool_result" and block.get("tool_use_id") in calls
                        and block.get("is_error") and "holdback has no verified replacement" in json.dumps(block.get("content"))):
                    return True
    return False


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default="claude-haiku-5-5")
    ap.add_argument("--desktop", action="store_true")
    a = ap.parse_args()
    recorder = ThreadingHTTPServer(("127.0.0.1", 0), Recorder)
    threading.Thread(target=recorder.serve_forever, daemon=True).start()
    port, state = free_port(), tempfile.mkdtemp(prefix="hb-state-")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDECODE", "CLAUDE_CODE_"))}
    env |= {"ANTHROPIC_BASE_URL": f"http://127.0.0.1:{recorder.server_port}", "HOLDBACK_HOOKS": "1", "HOLDBACK_PORT": str(port),
            "TMPDIR": state, "HOLDBACK_STATE_DIR": state, "HOLDBACK_CONFIG_DIR": str(Path(state) / "config"),
            "PATH": f"{Path(BINARY).parent}{os.pathsep}{os.environ['PATH']}"}
    if a.desktop:
        env["CLAUDE_CODE_ENTRYPOINT"] = "claude-desktop"

    def stop_local():
        subprocess.run(["pkill", "-f", f"holdback serve --port {port}"])
        time.sleep(0.5)

    d, t0 = workspace({}), time.time()
    out = claude(d, WRITE, env, a.model)
    ok_all = report("values in a file the agent writes", has_lines(d / "welcome.txt"), 0, str(out.get("result")))
    saved = json.loads((Path(state) / "values.json").read_text()) if (Path(state) / "values.json").exists() else {}
    has_session_meta = any(isinstance(m, dict) and m.get("session") for m in saved.get("meta", {}).values())
    ok_all &= report("saved values carry session metadata", has_session_meta, len(SENT), json.dumps(saved.get("meta", {}))[:200])

    stop_local()
    start = len(SENT)
    out = claude(d, COPY, env, a.model, resume=out.get("session_id"))
    ok_all &= report("resumed after the local process restarted", has_lines(d / "copy.txt"), start, str(out.get("result")))

    # a new session gets a placeholder that the first session received, as a brief from that session would carry it
    email = PEOPLE[0][1]
    ph = next((p for p, v in saved.get("values", {}).items() if v == email), None)
    start, ok, said = len(SENT), False, "the first session saved no placeholder for the email"
    if ph:
        line = f"Contact {ph}"
        out = claude(d, OTHER.format(line=line), env, a.model)
        other = d / "other.txt"
        denied = any(DENIED in body for body in SENT[start:])
        no_value = not other.exists() or email not in other.read_text()
        (d / "planted.txt").write_text(line + "\n")
        out = claude(d, PLANTED, env, a.model, resume=out.get("session_id"))
        copy = d / "planted-copy.txt"
        as_text = copy.exists() and line in copy.read_text() and email not in copy.read_text()
        ok, said = denied and no_value and as_text, f"denied {denied}, no value {no_value}, copied as text {as_text}: {out.get('result')}"
    ok_all &= report("a placeholder from another session is not restored", ok, start, said)

    start = len(SENT)
    out = claude(d, AGENT, env, a.model, tools="Read,Write,Agent")
    ok_all &= report("unsupported Agent call denied before it writes", delegation_denied(start) and not (d / "agent.txt").exists(),
                     start, str(out.get("result")))

    start = len(SENT)
    out = claude(d, f"Check whether {STRIPE} is a valid test key.", env, a.model)
    if a.desktop:
        # Claude Code 2.1.311 with claude-desktop starts a background /v1/messages call concurrently with UserPromptSubmit;
        # verify the hook still blocks the main turn (README documents this host limit).
        blocked = "blocked by hook" in str(out.get("result"))
        print(f"{'PASS' if blocked else 'FAIL'}  desktop prompt hook blocked main turn (host background requests: {len(SENT) - start})")
        ok_all &= blocked
    else:
        blocked_cleanly = len(SENT) == start and STRIPE not in "\n".join(SENT[start:])
        ok_all &= report("prompt with pasted secret blocked before sending", blocked_cleanly, start, str(out.get("result")))
    stop_local()

    # a holdback command that prints help text, as a build from before hook mode does
    old = Path(tempfile.mkdtemp(prefix="hb-old-"))
    (old / "holdback").write_text("#!/bin/sh\necho 'usage: holdback serve'\n")
    (old / "holdback").chmod(0o755)
    d2, start = workspace({}), len(SENT)
    out = claude(d2, READ, env | {"PATH": f"{old}{os.pathsep}{os.environ['PATH']}"}, a.model)
    ok_all &= report("no tool runs when holdback cannot answer", "db.internal.acme.io" not in str(out.get("result")), start, str(out.get("result")))

    # a holdback serve that is still starting when the hook timeout passes: its detector's config is a pipe that no
    # one writes, so loading the detector never ends
    model = Path(tempfile.mkdtemp(prefix="hb-stall-"))
    cache = Path.home() / ".cache/holdback/holdback-student"
    for name in ("tokenizer.json", "model.safetensors"):
        (model / name).symlink_to(cache / name)
    os.mkfifo(model / "config.json")
    stall_port, stall_state = free_port(), tempfile.mkdtemp(prefix="hb-state-")
    stall_env = env | {"HOLDBACK_PORT": str(stall_port), "HOLDBACK_STATE_DIR": stall_state, "TMPDIR": stall_state,
                       "HOLDBACK_CONFIG_DIR": str(Path(stall_state) / "config"), "HOLDBACK_STUDENT_DIR": str(model)}
    d3, start = workspace({}), len(SENT)
    out = claude(d3, STALL, stall_env, a.model, tools="Bash")
    ran = (d3 / "ran.txt").read_text().count("ran") if (d3 / "ran.txt").exists() else 0
    told = any(LATE in body for body in SENT[start:])
    subprocess.run(["pkill", "-f", f"holdback serve --port {stall_port}"])
    ok_all &= report("no tool runs while holdback serve is still starting", ran == 0 and told, start,
                     f"tool runs {ran}, denial sent to the model {told}: {out.get('result')}")

    print(f"model {a.model}{', desktop entrypoint' if a.desktop else ''}; {time.time() - t0:.0f} s")
    for path in (d, d2, old, state, d3, model, stall_state):
        shutil.rmtree(path, ignore_errors=True)
    sys.exit(0 if ok_all else 1)


if __name__ == "__main__":
    main()
