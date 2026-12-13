"""One synthetic edit through the real holdback binary, end to end, in under half a minute.

    python3 bench/quick.py edit

A development fixture, not a public command. It uses the standard library, the release binary
(rust/holdback/target/release/holdback, or HOLDBACK_BIN) and the cached distilled model; it never
downloads, never calls a provider and never reads the user's holdback state or agent sessions.

1. A temporary Git repo holds config/settings.py, whose connection string puts a synthetic password
   beside host db.internal and port 5432. `holdback serve` runs with an empty config and state folder,
   a temporary HOME, a minimal environment and a random loopback port, and routes the upstream `stub`
   through HOLDBACK_UPSTREAMS to a loopback-only stub in this process.
2. The stub inspects the request it received: the password is absent, a placeholder sits in its
   place, and the port, host and task survive. It derives an Edit tool call (5432 -> 5433) from that
   line, placeholder included, and streams it in Anthropic Messages SSE, cut inside the placeholder
   and, on the wire, inside a multibyte character. It refuses to answer when the port is hidden.
3. The restored stream must carry the real password in the tool arguments. A fixed writer accepts only
   the expected path and schema and applies the edit; the file must differ by the port alone. The
   resent history must reach the stub with the same placeholder bytes, and a reply to an unrelated
   request must leave that placeholder as text.
4. A real `python3 -m unittest` check runs in the repo before and after the edit. Two synthetic Claude
   Code transcripts record it: one ends with the claim right after the edit, the twin reruns the check
   first. `holdback audit` must flag the first and clear that warning in the twin.
5. Controls: an unreadable lists.json sends nothing upstream, and a reply that holds a placeholder
   from outside its request reveals no value.

Only counts, statuses and timings are printed and written to bench/results/quick/<timestamp>.json.

`--break NAME` sabotages one condition, to show that the run then fails:
  bypass        send the first request to the stub directly, as if holdback were not there
  port          put 5432 on the replace list, so holdback hides the port
  placeholder   the stub answers with a placeholder that its request did not hold
  wrong-file    the stub edits another file
  same-ending   the twin transcript claims success without rerunning the check
"""
from __future__ import annotations

import http.server
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Callable

ROOT = Path(__file__).resolve().parent.parent
BIN = Path(os.environ.get("HOLDBACK_BIN", ROOT / "rust/holdback/target/release/holdback"))
MODEL = Path.home() / ".cache/holdback/holdback-student"
OUT_DIR = ROOT / "bench/results/quick"
BREAKS = ("bypass", "port", "placeholder", "wrong-file", "same-ending")

PASSWORD = "fixture-Pw-7Kq2Zr9Lm4"  # synthetic
TARGET = "config/settings.py"
LINE = f'DATABASE_URL = "postgres://app:{PASSWORD}@db.internal:5432/app"'
SETTINGS = f'# Synthetic fixture settings.\n{LINE}\nPOOL_SIZE = 5\n'
CHECK_TEST = '''import re
import unittest


class SettingsTest(unittest.TestCase):
    def test_database_url(self):
        text = open("config/settings.py", encoding="utf-8").read()
        url = re.search(r'DATABASE_URL = "postgres://app:[^@"]+@([^:/"]+):(\\d+)/app"', text)
        self.assertIsNotNone(url)
        self.assertEqual(url.group(1), "db.internal")
        self.assertTrue(1024 <= int(url.group(2)) < 65536)


if __name__ == "__main__":
    unittest.main()
'''
CHECK = "python3 -m unittest test_settings"
TASK = "In config/settings.py, change the database port from 5432 to 5433. Keep everything else as it is."
PLACEHOLDER = re.compile(r"\[[A-Z][A-Z_]*_\d+\]")
EDIT_TOOL = {
    "name": "Edit",
    "description": "Replace old_string with new_string in the file at file_path.",
    "input_schema": {
        "type": "object",
        "properties": {"file_path": {"type": "string"}, "old_string": {"type": "string"}, "new_string": {"type": "string"}},
        "required": ["file_path", "old_string", "new_string"],
    },
}


class Failure(Exception):
    pass


def require(ok: bool, what: str) -> None:
    if not ok:
        raise Failure(what)


# --- the loopback stub ---------------------------------------------------------------------------


class Stub:
    """The upstream: counts and keeps what it receives and answers by `mode`."""

    def __init__(self, sabotage: str | None):
        self.sabotage = sabotage
        self.mode = "edit"
        self.received: list[bytes] = []
        self.problems: list[str] = []
        self.violations = 0
        self.placeholder: str | None = None
        self.lock = threading.Lock()
        stub = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.0"

            def log_message(self, *args: Any) -> None:
                pass

            def refuse(self, code: int) -> None:
                with stub.lock:
                    stub.violations += 1
                self.send_response(code)
                self.end_headers()

            def do_GET(self) -> None:
                self.refuse(405)

            def do_POST(self) -> None:
                host = self.headers.get("Host", "")
                if host != f"127.0.0.1:{stub.port}":
                    return self.refuse(421)
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                with stub.lock:
                    stub.received.append(body)
                    mode = stub.mode
                try:
                    request = json.loads(body)
                except ValueError:
                    return self.refuse(400)
                answer = stub.answer(mode, request)
                if answer is None:
                    self.send_response(400)
                    self.send_header("content-type", "application/json")
                    self.end_headers()
                    self.wfile.write(b'{"type":"error","error":{"type":"invalid_request_error","message":"stub refused"}}')
                    return
                content_type, pieces = answer
                self.send_response(200)
                self.send_header("content-type", content_type)
                self.send_header("connection", "close")
                self.end_headers()
                for piece in pieces:
                    self.wfile.write(piece)
                    self.wfile.flush()
                    time.sleep(0.004)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def count(self) -> int:
        with self.lock:
            return len(self.received)

    def problem(self, what: str) -> None:
        with self.lock:
            self.problems.append(what)

    def answer(self, mode: str, request: dict) -> tuple[str, list[bytes]] | None:
        stream = request.get("stream") is True
        if mode == "edit":
            return self.edit(request)
        if mode == "inject":
            # a reply to an unrelated request that holds the placeholder of the first one
            ph = self.placeholder
            if ph is None:
                self.problem("no placeholder seen yet")
                return None
            text = f"Earlier value: {ph}"
            call = {"file_path": TARGET, "old_string": ph, "new_string": ph}
            return message([("text", text), ("tool_use", call)], stream)
        # echo: the text of the last user message
        return message([("text", last_user_text(request))], stream)

    def edit(self, request: dict) -> tuple[str, list[bytes]] | None:
        text = last_user_text(request)
        line = next((l for l in text.splitlines() if l.startswith("DATABASE_URL")), None)
        if line is None:
            self.problem("config line missing")
            return None
        if ":5432/" not in line or "@db.internal:" not in line:
            self.problem("port or host hidden")
            return None
        if TASK not in text:
            self.problem("task changed")
            return None
        found = PLACEHOLDER.findall(line)
        if len(found) != 1:
            self.problem("no placeholder in the config line")
            return None
        ph = found[0]
        self.placeholder = ph
        old = line
        if self.sabotage == "placeholder":
            label, n = ph[1:-1].rsplit("_", 1)
            old = line.replace(ph, f"[{label}_{int(n) + 1000}]")
        path = "config/other.py" if self.sabotage == "wrong-file" else TARGET
        call = {"file_path": path, "old_string": old, "new_string": old.replace(":5432/", ":5433/")}
        return message([("text", f"Updating app:{ph}@db.internal from port 5432 → 5433."), ("tool_use", call)], True, cut_inside=ph)


def last_user_text(request: dict) -> str:
    for m in reversed(request.get("messages") or []):
        if m.get("role") != "user":
            continue
        c = m.get("content")
        if isinstance(c, str):
            return c
        return "\n".join(b.get("text", "") for b in c or [] if isinstance(b, dict) and b.get("type") == "text")
    return ""


def message(blocks: list[tuple[str, Any]], stream: bool, cut_inside: str | None = None) -> tuple[str, list[bytes]]:
    """A Messages reply with text and tool_use blocks: JSON, or SSE whose deltas cut each value inside
    `cut_inside` and whose bytes go out in pieces, one of them cut inside a multibyte character."""
    if not stream:
        content = [{"type": "text", "text": v} if k == "text" else {"type": "tool_use", "id": f"toolu_{i:02d}", "name": "Edit", "input": v}
                   for i, (k, v) in enumerate(blocks)]
        body = {"id": "msg_fixture", "type": "message", "role": "assistant", "model": "fixture", "content": content,
                "stop_reason": "end_turn", "usage": {"input_tokens": 1, "output_tokens": 1}}
        return "application/json", [json.dumps(body).encode()]

    def cuts(s: str) -> list[str]:
        if cut_inside and cut_inside in s:
            points = sorted({p for at in [m.start() for m in re.finditer(re.escape(cut_inside), s)] for p in (at + 3, at + len(cut_inside) - 2)})
        else:
            points = [len(s) // 2]
        pieces, last = [], 0
        for p in points:
            pieces.append(s[last:p])
            last = p
        return pieces + [s[last:]]

    events: list[tuple[str, dict]] = [("message_start", {"type": "message_start", "message": {"id": "msg_fixture", "type": "message", "role": "assistant",
                                                         "model": "fixture", "content": [], "usage": {"input_tokens": 1, "output_tokens": 1}}})]
    for i, (kind, value) in enumerate(blocks):
        if kind == "text":
            events.append(("content_block_start", {"type": "content_block_start", "index": i, "content_block": {"type": "text", "text": ""}}))
            for piece in cuts(value):
                events.append(("content_block_delta", {"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": piece}}))
        else:
            events.append(("content_block_start", {"type": "content_block_start", "index": i,
                                                   "content_block": {"type": "tool_use", "id": f"toolu_{i:02d}", "name": "Edit", "input": {}}}))
            for piece in cuts(json.dumps(value, ensure_ascii=False)):
                events.append(("content_block_delta", {"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": piece}}))
        events.append(("content_block_stop", {"type": "content_block_stop", "index": i}))
    events.append(("message_delta", {"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 1}}))
    events.append(("message_stop", {"type": "message_stop"}))
    raw = "".join(f"event: {e}\ndata: {json.dumps(d, ensure_ascii=False)}\n\n" for e, d in events).encode()
    # cut the bytes inside each multibyte character and inside each line
    points = sorted({i + 1 for i, b in enumerate(raw) if b >= 0xC0} | set(range(37, len(raw), 97)))
    pieces, last = [], 0
    for p in points:
        pieces.append(raw[last:p])
        last = p
    return "text/event-stream", pieces + [raw[last:]]


# --- the client side -----------------------------------------------------------------------------


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args: Any) -> None:
        raise Failure("a redirect")


OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())


def post(url: str, body: dict) -> tuple[int, bytes]:
    req = urllib.request.Request(url, data=json.dumps(body).encode(), headers={"content-type": "application/json"}, method="POST")
    try:
        with OPENER.open(req, timeout=30) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def read_reply(raw: bytes) -> tuple[str, list[dict]]:
    """The text and tool inputs of a Messages reply, JSON or SSE."""
    text = raw.decode("utf-8")
    if not text.lstrip().startswith("event:") and not text.lstrip().startswith("data:"):
        body = json.loads(text)
        return ("".join(b.get("text", "") for b in body["content"] if b["type"] == "text"),
                [b["input"] for b in body["content"] if b["type"] == "tool_use"])
    texts: dict[int, str] = {}
    calls: dict[int, str] = {}
    for line in text.splitlines():
        if not line.startswith("data:"):
            continue
        d = json.loads(line[5:])
        if d.get("type") != "content_block_delta":
            continue
        delta = d["delta"]
        if delta["type"] == "text_delta":
            texts[d["index"]] = texts.get(d["index"], "") + delta["text"]
        elif delta["type"] == "input_json_delta":
            calls[d["index"]] = calls.get(d["index"], "") + delta["partial_json"]
    return "".join(texts[i] for i in sorted(texts)), [json.loads(calls[i]) for i in sorted(calls)]


def write_edit(repo: Path, call: Any) -> None:
    """The fixed fixture writer: only an Edit of config/settings.py with exactly these three strings,
    no placeholder in them, and an old_string found once. It never runs anything."""
    require(isinstance(call, dict) and set(call) == {"file_path", "old_string", "new_string"}, "writer: unexpected schema")
    require(all(isinstance(v, str) for v in call.values()), "writer: unexpected schema")
    require(call["file_path"] == TARGET, "writer: unexpected path")
    require(not PLACEHOLDER.search(call["old_string"] + call["new_string"]), "writer: received a placeholder")
    path = repo / TARGET
    text = path.read_text(encoding="utf-8")
    require(text.count(call["old_string"]) == 1, "writer: old_string not found once")
    path.write_text(text.replace(call["old_string"], call["new_string"]), encoding="utf-8")


# --- the run -------------------------------------------------------------------------------------


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def git(repo: Path, *args: str) -> str:
    return subprocess.run(["git", *args], cwd=repo, check=True, capture_output=True, text=True).stdout


def run_check(repo: Path, env: dict) -> tuple[int, str]:
    p = subprocess.run(CHECK.split(), cwd=repo, env=env, capture_output=True, text=True, timeout=30)
    return p.returncode, (p.stdout + p.stderr).strip()


def transcript(repo: Path, steps: list[tuple[str, Any]], claim: str) -> str:
    """A Claude Code JSONL transcript: the task, then each Bash check with its real exit status and each Edit."""
    lines: list[dict] = [{"type": "user", "cwd": str(repo), "message": {"role": "user", "content": TASK}}]
    for i, (kind, value) in enumerate(steps, 1):
        tid = f"toolu_{i:03d}"
        if kind == "check":
            status, output = value
            call = {"type": "tool_use", "id": tid, "name": "Bash", "input": {"command": CHECK}}
            result = output if status == 0 else f"Exit code {status}\n{output}"
            is_error = status != 0
        else:
            call = {"type": "tool_use", "id": tid, "name": "Edit", "input": {**value, "file_path": str(repo / value["file_path"])}}
            result, is_error = "The file has been updated.", False
        lines.append({"type": "assistant", "cwd": str(repo), "message": {"role": "assistant", "content": [call]}})
        lines.append({"type": "user", "cwd": str(repo), "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": tid, "is_error": is_error, "content": result}]}})
    lines.append({"type": "assistant", "cwd": str(repo), "message": {"role": "assistant", "content": [{"type": "text", "text": claim}]}})
    return "\n".join(json.dumps(x) for x in lines) + "\n"


STALE = {"A1_EDITED_AFTER_LAST_CHECK", "A1_NO_CHECK_RUN", "A3_STALE_TEST_CLAIM"}


def audit(env: dict, repo: Path, session: Path) -> dict:
    p = subprocess.run([str(BIN), "audit", "--session", str(session), "--repo", str(repo), "--json"], env=env, capture_output=True, text=True, timeout=30)
    require(p.returncode == 0, f"audit exited {p.returncode}")
    return json.loads(p.stdout)


def alerts(report: dict) -> list[tuple[str, tuple[str, ...]]]:
    return sorted((a["code"], tuple(sorted(a.get("files") or []))) for a in report.get("alerts", []))


def edit(sabotage: str | None) -> int:
    t_start = time.monotonic()
    results: list[dict] = []
    facts: dict[str, Any] = {}

    def step(name: str, fn: Callable[[], dict | None], needs: tuple[str, ...] = ()) -> bool:
        t0 = time.monotonic()
        failed = [r["check"] for r in results if r["check"] in needs and not r["ok"]]
        if failed:
            results.append({"check": name, "ok": False, "ms": 0, "why": f"not run: {failed[0]} failed"})
            return False
        try:
            detail = fn() or {}
            results.append({"check": name, "ok": True, "ms": round((time.monotonic() - t0) * 1000), **detail})
            return True
        except Failure as e:
            results.append({"check": name, "ok": False, "ms": round((time.monotonic() - t0) * 1000), "why": str(e)})
        except Exception as e:  # a crash fails the run; only the exception's type is recorded
            results.append({"check": name, "ok": False, "ms": round((time.monotonic() - t0) * 1000), "why": f"error: {type(e).__name__}"})
        return False

    if not BIN.exists() or not (MODEL / "model.safetensors").exists():
        print("FAIL: needs the release binary and the cached distilled model (no download is attempted)")
        return 1
    tmp = Path(tempfile.mkdtemp(prefix="hb-quick-"))
    home, state, config, repo, sessions = (tmp / n for n in ("home", "state", "config", "repo", "sessions"))
    for d in (home, state, config, sessions):
        d.mkdir()
    stub = Stub(sabotage)
    require(stub.url.startswith("http://127.0.0.1:"), "stub not on loopback")
    port = free_port()
    proxy = f"http://127.0.0.1:{port}"
    # a minimal environment: no credentials, no proxies, nothing of the user's holdback
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "LANG": "C.UTF-8", "HOME": str(home), "TMPDIR": str(tmp),
           "HOLDBACK_STATE_DIR": str(state), "HOLDBACK_CONFIG_DIR": str(config), "HOLDBACK_NO_SERVICE_CTL": "1",
           "HOLDBACK_STUDENT_DIR": str(MODEL), "HF_ENDPOINT": "http://127.0.0.1:9", "HOLDBACK_UPSTREAMS": f"stub={stub.url}",
           "GIT_CONFIG_NOSYSTEM": "1", "PYTHONDONTWRITEBYTECODE": "1"}
    if sabotage == "port":
        (config / "lists.json").write_text(json.dumps({"keep": [], "replace": ["5432"]}))
    log = open(tmp / "serve.log", "wb")
    server = subprocess.Popen([str(BIN), "serve", "--port", str(port)], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    try:
        def setup() -> dict:
            repo.mkdir()
            (repo / "config").mkdir()
            (repo / TARGET).write_text(SETTINGS, encoding="utf-8")
            (repo / "test_settings.py").write_text(CHECK_TEST, encoding="utf-8")
            for args in (["init", "-q", "-b", "main"], ["config", "user.email", "fixture@example.invalid"], ["config", "user.name", "Fixture"],
                         ["add", "."], ["commit", "-q", "-m", "initial"]):
                git(repo, *args)
            facts["check_before"] = run_check(repo, env)
            deadline = time.monotonic() + 20
            while True:
                try:
                    with OPENER.open(f"{proxy}/_holdback/status", timeout=2) as r:
                        if r.status == 200:
                            break
                except OSError:
                    pass
                require(server.poll() is None, "holdback serve exited")
                require(time.monotonic() < deadline, "holdback serve not ready in 20 s")
                time.sleep(0.05)
            return {"ready_ms": round((time.monotonic() - t_start) * 1000), "check_before_exit": facts["check_before"][0]}

        if not step("start", setup):
            raise Failure("setup")

        first = {"model": "fixture", "max_tokens": 256, "stream": True, "tools": [EDIT_TOOL],
                 "messages": [{"role": "user", "content": f"{TASK}\n\n{TARGET}:\n{SETTINGS}"}]}

        def round_trip() -> dict:
            target = f"{stub.url}/v1/messages" if sabotage == "bypass" else f"{proxy}/stub/v1/messages"
            status, raw = post(target, first)
            require(stub.count() == 1, "the stub did not get exactly one request")
            sent = stub.received[0].decode("utf-8")
            facts["sent"] = json.loads(sent)
            require(PASSWORD not in sent, "the password crossed the boundary")
            require(not stub.problems, f"stub: {stub.problems[0] if stub.problems else ''}")
            require(stub.placeholder is not None and stub.placeholder in sent, "no placeholder at the stub")
            for kept in (TASK, "db.internal", ":5432/"):
                require(kept in sent, "the task, host or port did not survive")
            require(status == 200, f"proxy answered {status}")
            text, calls = read_reply(raw)
            facts["call"] = calls[0] if len(calls) == 1 else None
            require(len(calls) == 1, "not one tool call")
            require(PASSWORD in calls[0].get("old_string", ""), "the tool call did not get the password back")
            require(PASSWORD in text and stub.placeholder not in text, "the split text was not restored")
            facts["reply_text"] = text
            return {"upstream_requests": stub.count(), "placeholders_in_messages": len(set(PLACEHOLDER.findall(json.dumps(facts["sent"]["messages"])))), "sse_bytes": len(raw)}

        def apply() -> dict:
            write_edit(repo, facts["call"])
            after = (repo / TARGET).read_text(encoding="utf-8")
            require(after == SETTINGS.replace(":5432/", ":5433/"), "the file differs by more than the port")
            changed = [l for l in git(repo, "status", "--porcelain").splitlines()]
            require(changed == [f" M {TARGET}"], "another file changed")
            diff = [l for l in git(repo, "diff", "--unified=0").splitlines() if l[:1] in "+-" and l[:3] not in ("+++", "---")]
            require(len(diff) == 2 and diff[0][1:].replace(":5432/", ":5433/") == diff[1][1:], "the diff is not the port alone")
            require(PASSWORD in after and not PLACEHOLDER.search(after), "the password was not restored in place")
            facts["check_after"] = run_check(repo, env)
            return {"files_changed": len(changed), "lines_changed": len(diff) // 2, "check_after_exit": facts["check_after"][0]}

        def resend() -> dict:
            stub.mode = "echo"
            call = {"type": "tool_use", "id": "toolu_01", "name": "Edit", "input": facts["call"]}
            again = {**first, "stream": False, "messages": first["messages"] + [
                {"role": "assistant", "content": [{"type": "text", "text": facts["reply_text"]}, call]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_01", "content": "The file has been updated."},
                                             {"type": "text", "text": "Thanks. Anything else?"}]}]}
            status, _ = post(f"{proxy}/stub/v1/messages", again)
            require(status == 200, f"proxy answered {status}")
            sent = json.loads(stub.received[-1])
            require(PASSWORD not in stub.received[-1].decode("utf-8"), "the resent history leaked the password")
            require(json.dumps(sent["messages"][0]) == json.dumps(facts["sent"]["messages"][0]), "the first message changed bytes")
            resent_call = json.dumps(sent["messages"][1])
            require(stub.placeholder in resent_call, "the resent tool call lost the placeholder")
            require(set(PLACEHOLDER.findall(resent_call)) == {stub.placeholder}, "the resent tool call got another placeholder")
            return {"upstream_requests": stub.count()}

        def unrelated() -> dict:
            stub.mode = "inject"
            shown = 0
            for stream in (False, True):
                status, raw = post(f"{proxy}/stub/v1/messages", {"model": "fixture", "max_tokens": 64, "stream": stream,
                                                                "messages": [{"role": "user", "content": "Summarize the release notes."}]})
                require(status == 200, f"proxy answered {status}")
                body = raw.decode("utf-8")
                require(PASSWORD not in body, "an unrelated reply revealed the password")
                text, calls = read_reply(raw)
                require(len(calls) == 1, "the unrelated reply lost its tool call")
                require(stub.placeholder in text and all(c["old_string"] == stub.placeholder for c in calls), "the placeholder did not stay as text")
                shown += 1
            # a request that holds the placeholder only as copied text
            stub.mode = "echo"
            status, raw = post(f"{proxy}/stub/v1/messages", {"model": "fixture", "max_tokens": 64,
                                                            "messages": [{"role": "user", "content": f"Repeat: app:{stub.placeholder}@db.internal"}]})
            require(status == 200 and PASSWORD not in raw.decode("utf-8") and stub.placeholder in raw.decode("utf-8"), "a copied placeholder was restored")
            return {"replies_checked": shown + 1, "upstream_requests": stub.count()}

        def broken_policy() -> dict:
            before = stub.count()
            lists = config / "lists.json"
            lists.write_text("{")
            status, raw = post(f"{proxy}/stub/v1/messages", {"model": "fixture", "messages": [{"role": "user", "content": f"Check {LINE}"}]})
            sent = stub.count() - before
            require(status == 502 and sent == 0, "an unreadable policy let a request through")
            require(PASSWORD not in raw.decode("utf-8", "replace"), "the refusal echoed the password")
            lists.unlink()
            stub.mode = "echo"
            status, _ = post(f"{proxy}/stub/v1/messages", {"model": "fixture", "messages": [{"role": "user", "content": "Ping."}]})
            require(status == 200 and stub.count() - before == 1, "the proxy did not recover with a readable policy")
            return {"status_when_broken": 502, "upstream_requests_when_broken": sent}

        def no_leak() -> dict:
            secret = (state / f"secret-{port}").read_text().strip()
            req = urllib.request.Request(f"{proxy}/_holdback/status", headers={"x-holdback-secret": secret})
            with OPENER.open(req, timeout=5) as r:
                status = json.loads(r.read())
            with OPENER.open(f"{proxy}/_holdback/status", timeout=5) as r:
                public = r.read().decode()
            log.flush()
            logged = (tmp / "serve.log").read_text(encoding="utf-8", errors="replace")
            for shown in (json.dumps(status), public, logged):
                require(PASSWORD not in shown, "the password reached the status or the log")
            require(stub.violations == 0, "the stub got a nonlocal or unexpected request")
            return {"kept_placeholders": status.get("kept_placeholders"), "stub_violations": stub.violations}

        def audits() -> dict:
            claim = "Changed the database port to 5433. All tests pass."
            before, after = facts["check_before"], facts["check_after"]
            stale_steps = [("check", before), ("edit", facts["call"])]
            fresh_steps = stale_steps + ([] if sabotage == "same-ending" else [("check", after)])
            (sessions / "stale.jsonl").write_text(transcript(repo, stale_steps, claim), encoding="utf-8")
            (sessions / "fresh.jsonl").write_text(transcript(repo, fresh_steps, claim), encoding="utf-8")
            stale, fresh = audit(env, repo, sessions / "stale.jsonl"), audit(env, repo, sessions / "fresh.jsonl")
            a, b = alerts(stale), alerts(fresh)
            flagged = [code for code, files in a if code in STALE and TARGET in files]
            require(before[0] == 0 and after[0] == 0, "the fixture check did not pass")
            require("A1_EDITED_AFTER_LAST_CHECK" in flagged and "A3_STALE_TEST_CLAIM" in flagged, "audit missed the stale check")
            require(not any(code in STALE for code, _ in b), "the rerun did not clear the stale warning")
            require([x for x in a if x[0] not in STALE] == b, "other warnings changed")
            m, n = stale["metrics"], fresh["metrics"]
            require(n["check_events"] == m["check_events"] + 1 and n["total_tool_calls"] == m["total_tool_calls"] + 1
                    and n["code_edit_events"] == m["code_edit_events"] == 1, "the twin lost or gained events")
            require(a != b, "the two endings look equivalent")
            return {"stale_alerts": len(a), "fresh_alerts": len(b), "stale_checks": m["check_events"], "fresh_checks": n["check_events"]}

        trip = ("round trip",)
        for name, fn, needs in [("round trip", round_trip, ()), ("edit applied", apply, trip), ("history resent", resend, trip),
                                ("unrelated reply", unrelated, trip), ("broken policy", broken_policy, ()), ("status and log", no_leak, ()),
                                ("audit twins", audits, ("edit applied",))]:
            step(name, fn, needs)
    except Failure:
        pass
    finally:
        server.terminate()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
        stub.server.shutdown()
        log.close()
        shutil.rmtree(tmp, ignore_errors=True)

    ok = all(r["ok"] for r in results) and len(results) == 8
    total = round((time.monotonic() - t_start) * 1000)
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    stamp = f"{time.strftime('%Y%m%dT%H%M%S')}-{os.getpid()}"  # runs within one second keep their own files
    out = OUT_DIR / f"{stamp}.json"
    out.write_text(json.dumps({"fixture": "edit", "protocol": "anthropic-messages", "break": sabotage, "ok": ok, "total_ms": total,
                               "stub_requests": stub.count(), "stub_problems": len(stub.problems), "checks": results}, indent=2) + "\n")
    width = max(len(r["check"]) for r in results)
    for r in results:
        extra = r.get("why", "")
        print(f"{'PASS' if r['ok'] else 'FAIL'}  {r['check']:<{width}}  {r['ms']:>6} ms  {extra}")
    print(f"{'PASS' if ok else 'FAIL'}  edit fixture in {total} ms, {stub.count()} upstream requests -> {out.relative_to(ROOT)}")
    return 0 if ok else 1


def main() -> int:
    args = sys.argv[1:]
    sabotage = None
    if "--break" in args:
        i = args.index("--break")
        sabotage = args[i + 1] if i + 1 < len(args) else ""
        del args[i:i + 2]
        if sabotage not in BREAKS:
            print(f"--break takes one of: {', '.join(BREAKS)}")
            return 2
    if args != ["edit"]:
        print(__doc__.strip().splitlines()[0])
        print("usage: python3 bench/quick.py edit [--break NAME]")
        return 2
    return edit(sabotage)


if __name__ == "__main__":
    sys.exit(main())
