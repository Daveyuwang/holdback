"""Check holdback watch with the installed codex queue and a disposable session.

    uv run python bench/check_codex_queue.py
    uv run python bench/check_codex_queue.py --app-server

Only a loopback provider sees the synthetic task. Inspect the temporary queue and
transcript independently. A transcript entry says nothing about a model reply.
The optional app-server check exercises the desktop backend without opening the UI.
"""
import argparse
import http.client
import http.server
import json
import os
import queue
import re
import select
import sqlite3
import subprocess
import tempfile
import threading
import time
from contextlib import closing, contextmanager
from pathlib import Path
from urllib.parse import urlencode
from uuid import uuid4

from check_harnesses import BIN, OPENAI_MODEL, find_codex, make_handler


@contextmanager
def running(command, **kwargs):
    with subprocess.Popen(command, **kwargs) as proc:
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.kill()


def queued(home, thread):
    [path] = home.glob("queue_*.sqlite")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        rows = db.execute("SELECT thread_id, payload_json FROM queued_items ORDER BY queue_order")
        messages = []
        for tid, body in rows:
            if tid != thread:
                raise RuntimeError("message queued on the wrong thread")
            messages.append(json.loads(body)["UserInput"]["content"][0]["text"])
        return messages


def users(session):
    for line in session.read_text().splitlines():
        row = json.loads(line)
        if row["type"] == "response_item" and row["payload"].get("role") == "user":
            yield from (part.get("text") for part in row["payload"]["content"])


@contextmanager
def workbench(session, opts):
    cmd = [BIN, "watch", "--no-open", "--session", session, "--port", "0"]
    with running(cmd, stderr=subprocess.PIPE, **opts) as desk:
        if not select.select([desk.stderr], [], [], 5)[0]:
            raise TimeoutError("holdback watch did not start")
        address = re.search(r"127\.0\.0\.1:(\d+)/#token=([^& ]+)", desk.stderr.readline())
        if not address:
            raise RuntimeError("missing workbench address")

        def request(text=None):
            headers = {"x-holdback-secret": address[2], "content-type": "application/json"}
            with closing(http.client.HTTPConnection("127.0.0.1", int(address[1]), timeout=10)) as conn:
                if text is None:
                    conn.request("GET", "/api/session?" + urlencode({"session": str(session)}), headers=headers)
                else:
                    body = json.dumps({"do": "send", "session": str(session), "text": text})
                    conn.request("POST", "/api/do", body, headers)
                reply = conn.getresponse()
                if reply.status != 200:
                    raise RuntimeError(f"workbench returned HTTP {reply.status}")
                return json.load(reply)

        yield request


def exercise(codex, home, opts, busy, finish):
    cmd = [codex, "exec", "--skip-git-repo-check", "Check the edits."]
    with running(cmd, stderr=subprocess.DEVNULL, **opts) as agent:
        if not busy.wait(10):
            raise RuntimeError("Codex did not reach the loopback provider")
        [session] = (home / "sessions").rglob("rollout-*.jsonl")
        thread = session.stem[-36:]
        with workbench(session, opts) as request:
            first, second = "Check the diff.\n再跑一次测试。", "Check again after reopening."
            if request(first) != {"queued": True}:
                raise RuntimeError("workbench did not report queue acceptance for a busy thread")
            if queued(home, thread) != [first] or first in users(session):
                raise RuntimeError("busy thread should have one pending message")
            finish.set()
            if agent.wait(timeout=10) or queued(home, thread) or list(users(session)).count(first) != 1:
                raise RuntimeError("Codex did not record the queued input exactly once")
            if request(second) != {"queued": True}:
                raise RuntimeError("workbench did not report queue acceptance for a closed thread")
            if queued(home, thread) != [second] or second in users(session):
                raise RuntimeError("closed thread should retain its message in the queue")
            view = request()
            if view["reach"] != "queue" or view["running"] is not False or view["lost"] is not None:
                raise RuntimeError("a queued message must not make the closed thread look busy or the message lost")
            missing = [codex, "queue", "--thread", str(uuid4()), "--message", "Unknown thread."]
            result = subprocess.run(missing, stderr=subprocess.DEVNULL, timeout=5, **opts)
            if result.returncode == 0 or queued(home, thread) != [second]:
                raise RuntimeError("unknown thread was not rejected cleanly")
            print("PASS  Busy Codex recorded one message, closed thread kept one queued, unknown thread refused.")


@contextmanager
def app_server(codex, opts):
    """One local app server, with a fresh connection for each start."""
    pipes = dict(stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    with running([codex, "app-server", "--stdio"], **(opts | pipes)) as proc:
        replies = queue.Queue()

        def read():
            for line in proc.stdout:
                response = json.loads(line)
                if "id" in response:
                    replies.put(response)

        threading.Thread(target=read, daemon=True).start()

        def call(method, **params):
            message = {"method": method, "params": params}
            if method != "initialized":
                message["id"] = method
            proc.stdin.write(json.dumps(message) + "\n")
            proc.stdin.flush()
            if "id" in message:
                reply = replies.get(timeout=10)
                if reply.get("id") != method or "result" not in reply:
                    raise RuntimeError(f"unexpected app-server reply to {method}")
                return reply["result"]

        call("initialize", clientInfo={"name": "holdback_test", "version": "1"})
        call("initialized")
        yield call


def resume(codex, home, opts, busy, finish):
    settings = dict(cwd=str(home.parent), modelProvider="mock", sandbox="read-only", approvalPolicy="never")
    first, second, third = "Check while busy.", "Check while idle.", "Check after reopening."

    def recorded(message, seconds):
        until = time.monotonic() + seconds
        while time.monotonic() < until:
            if message in users(session):
                return True
            time.sleep(0.1)
        return False

    with app_server(codex, opts) as call:
        thread = call("thread/start", **settings)["thread"]["id"]
        call("turn/start", threadId=thread, input=[{"type": "text", "text": "Check the edits."}])
        if not busy.wait(10):
            raise RuntimeError("app server did not reach the loopback provider")
        [session] = (home / "sessions").rglob(f"rollout-*-{thread}.jsonl")
        with workbench(session, opts) as request:
            if request(first) != {"queued": True} or queued(home, thread) != [first] or first in users(session):
                raise RuntimeError("unexpected queue while busy")
            finish.set()
            if not recorded(first, 8):
                raise RuntimeError("busy session did not take its message")
            until = time.monotonic() + 5
            while request()["running"]:
                if time.monotonic() >= until:
                    raise RuntimeError("session did not become idle")
                time.sleep(0.1)
            if request(second) != {"queued": True}:
                raise RuntimeError("idle session refused a message")
            print("Idle session within 3 seconds:", "recorded" if recorded(second, 3) else "not recorded")
    with workbench(session, opts) as request:
        if request(third) != {"queued": True} or third not in queued(home, thread) or third in users(session):
            raise RuntimeError("a closed session should retain a message")
    with app_server(codex, opts) as call:
        call("thread/resume", threadId=thread, **settings)
        if not recorded(third, 8) or queued(home, thread):
            raise RuntimeError("resume did not drain the queue")
        if [text for text in users(session) if text in (first, second, third)] != [first, second, third]:
            raise RuntimeError("messages missing, duplicated or out of order")
        print("PASS  After resume, all three messages were recorded once in order. The queue is empty.")


def check(root, codex, test=exercise):
    busy, finish = threading.Event(), threading.Event()

    class Provider(make_handler([], [])):
        def do_POST(self):
            if self.path.endswith("/responses"):
                busy.set()
                finish.wait(30)
            super().do_POST()

    home = root / ".codex"
    home.mkdir()
    # No inherited login, proxy credentials or connection to an existing app server.
    env = dict(HOME=str(root), CODEX_HOME=str(home), PATH=os.environ["PATH"], TMPDIR=str(root),
               HTTP_PROXY="http://127.0.0.1:9", HTTPS_PROXY="http://127.0.0.1:9", NO_PROXY="127.0.0.1,localhost",
               HOLDBACK_PORT="9", DISABLE_TELEMETRY="1")
    opts = dict(cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, text=True)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        (home / "config.toml").write_text(f"""model = "{OPENAI_MODEL}"
model_provider = "mock"
check_for_update_on_startup = false
[analytics]
enabled = false
[model_providers.mock]
name = "mock"
base_url = "http://127.0.0.1:{server.server_port}/v1"
wire_api = "responses"
""")
        threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True).start()
        try:
            test(codex, home, opts, busy, finish)
        finally:
            finish.set()
            server.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app-server", action="store_true", help="check thread/resume in the desktop backend")
    args = parser.parse_args()
    client = find_codex()
    if not client or not BIN.is_file():
        raise SystemExit("Requires codex with queue support and a release build of holdback")
    with tempfile.TemporaryDirectory(prefix="holdback-queue-") as tmp:
        check(Path(tmp).resolve(), client, resume if args.app_server else exercise)
